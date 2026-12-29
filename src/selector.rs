//! Region selection and hover-to-pick window selection.

use std::time::Duration;

use crate::canvas::{Canvas, Weight, ellipsize, measure};
use crate::theme::{Color, DIM, Theme};
use crate::ui::{Cursor, Event, Flow, Key, Mods, Output, Point, Rect, Screen};
use crate::wm::WindowInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Screenshot,
    Recording,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    /// Global, whole logical pixels, at least 1x1.
    pub rect: Rect,
    pub copy_only: bool,
    pub cursor: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickedWindow {
    pub window: WindowInfo,
    pub cursor: bool,
}

/// How close a press must be to an edge or corner to drag it.
const EDGE: f32 = 10.0;
/// A drag this small in both directions is a stray click.
const STRAY: f32 = 4.0;
const CROSS_ARM: f32 = 12.0;
const LABEL_FONT: f32 = 13.0;
const PILL_H: f32 = 28.0;
const PILL_PAD: f32 = 12.0;
const LABEL_GAP: f32 = 10.0;
const HINT_H: f32 = 42.0;
const HINT_BOTTOM: f32 = 32.0;
const HINT_PAD: f32 = 20.0;
const HINT_ITEM_GAP: f32 = 22.0;
const HINT_KEY_GAP: f32 = 4.0;
const HINT_NEAR: f32 = 12.0;
const WINDOW_RADIUS: f32 = 12.0;
const WINDOW_LABEL_MAX: f32 = 280.0;
/// Radius of the white handles drawn at the corners while Ctrl is held.
const HANDLE_R: f32 = 7.0;
/// A handle is drawn on an output only when its centre is within this distance of that output.
const HANDLE_NEAR: f32 = 10.0;

/// Bounding box of all outputs, in global space.
fn bounds(outputs: &[Output]) -> Rect {
    if outputs.is_empty() {
        return Rect::default();
    }
    let x0 = outputs.iter().map(|o| o.rect.x).fold(f32::INFINITY, f32::min);
    let y0 = outputs.iter().map(|o| o.rect.y).fold(f32::INFINITY, f32::min);
    let x1 = outputs.iter().map(|o| o.rect.x + o.rect.w).fold(f32::NEG_INFINITY, f32::max);
    let y1 = outputs.iter().map(|o| o.rect.y + o.rect.h).fold(f32::NEG_INFINITY, f32::max);
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

fn clamp_point(p: Point, b: Rect) -> Point {
    Point { x: p.x.clamp(b.x, b.x + b.w), y: p.y.clamp(b.y, b.y + b.h) }
}

/// Moves `d` so that `r` stays inside `b`, or leaves it alone when `r` is larger than `b`.
fn clamp_delta(r: Rect, d: Point, b: Rect) -> Point {
    let axis = |pos: f32, size: f32, bpos: f32, bsize: f32, delta: f32| {
        if size >= bsize { 0.0 } else { delta.clamp(bpos - pos, bpos + bsize - pos - size) }
    };
    Point { x: axis(r.x, r.w, b.x, b.w, d.x), y: axis(r.y, r.h, b.y, b.h, d.y) }
}

/// The rectangle spanned by two opposite corners, which may be given in either order.
fn normalize(a: Point, b: Point) -> Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    Rect::new(x0, y0, a.x.max(b.x) - x0, a.y.max(b.y) - y0)
}

/// Whole pixels: left and top round down, right and bottom round up, at least 1x1.
fn to_pixels(r: Rect) -> Rect {
    let x0 = r.x.floor();
    let y0 = r.y.floor();
    let x1 = (r.x + r.w).ceil();
    let y1 = (r.y + r.h).ceil();
    Rect::new(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
}

fn is_stray(c: [Point; 2]) -> bool {
    (c[0].x - c[1].x).abs() < STRAY && (c[0].y - c[1].y).abs() < STRAY
}

/// True when `r` lies fully inside `outer`.
fn encloses(outer: Rect, r: Rect) -> bool {
    r.x >= outer.x && r.y >= outer.y && r.x + r.w <= outer.x + outer.w && r.y + r.h <= outer.y + outer.h
}

/// The box the selector opens with. `initial` is kept when it fits on screen: fully inside one output, or
/// inside the bounding box with all four corners on some output. Otherwise a box centred on the first
/// output, at half its width and height.
fn start_box(initial: Option<Rect>, outputs: &[Output]) -> Rect {
    let Some(first) = outputs.first() else { return Rect::default() };
    if let Some(r) = initial {
        let right = r.x + r.w - 0.5;
        let bottom = r.y + r.h - 0.5;
        let corners = [
            Point { x: r.x, y: r.y },
            Point { x: right, y: r.y },
            Point { x: r.x, y: bottom },
            Point { x: right, y: bottom },
        ];
        let on_screen = corners.iter().all(|&c| outputs.iter().any(|o| o.rect.contains(c)));
        if outputs.iter().any(|o| encloses(o.rect, r)) || (encloses(bounds(outputs), r) && on_screen) {
            return r;
        }
    }
    let o = first.rect;
    to_pixels(Rect::new(o.x + o.w / 4.0, o.y + o.h / 4.0, o.w / 2.0, o.h / 2.0))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    Outside,
    Inside,
    /// Which corner point moves on each axis. Indices refer to the raw corners, so a
    /// handle keeps moving the same point after it crosses the opposite edge.
    Handle {
        x: Option<usize>,
        y: Option<usize>,
    },
}

fn hit(c: [Point; 2], p: Point) -> Hit {
    let r = normalize(c[0], c[1]);
    let (top, bottom, left, right) = (r.y, r.y + r.h, r.x, r.x + r.w);
    let near_x = p.x >= left - EDGE && p.x <= right + EDGE;
    let near_y = p.y >= top - EDGE && p.y <= bottom + EDGE;
    let l = near_y && (p.x - left).abs() <= EDGE;
    let rt = near_y && (p.x - right).abs() <= EDGE;
    let t = near_x && (p.y - top).abs() <= EDGE;
    let b = near_x && (p.y - bottom).abs() <= EDGE;
    if !(l || rt || t || b) {
        return if r.contains(p) { Hit::Inside } else { Hit::Outside };
    }
    let left_idx = if c[0].x <= c[1].x { 0 } else { 1 };
    let top_idx = if c[0].y <= c[1].y { 0 } else { 1 };
    let x = if l && (!rt || (p.x - left).abs() <= (p.x - right).abs()) {
        Some(left_idx)
    } else if rt {
        Some(1 - left_idx)
    } else {
        None
    };
    let y = if t && (!b || (p.y - top).abs() <= (p.y - bottom).abs()) {
        Some(top_idx)
    } else if b {
        Some(1 - top_idx)
    } else {
        None
    };
    Hit::Handle { x, y }
}

fn apply_handle(c: &mut [Point; 2], x: Option<usize>, y: Option<usize>, p: Point) {
    if let Some(i) = x {
        c[i].x = p.x;
    }
    if let Some(i) = y {
        c[i].y = p.y;
    }
}

/// Where the size label goes: below the selection, else above, else inside at the bottom.
fn size_label_place(sel: Rect, size: (f32, f32), home: Rect) -> Rect {
    let (w, h) = size;
    let x = sel.x + sel.w / 2.0 - w / 2.0;
    let below = sel.y + sel.h + LABEL_GAP;
    if below + h <= home.y + home.h {
        return Rect::new(x, below, w, h);
    }
    let above = sel.y - LABEL_GAP - h;
    if above >= home.y {
        return Rect::new(x, above, w, h);
    }
    Rect::new(x, sel.y + sel.h - LABEL_GAP - h, w, h)
}

/// The lowest selected pixel row, centre column. Decides which output shows the label.
fn label_anchor(sel: Rect) -> Point {
    Point { x: sel.x + sel.w / 2.0, y: sel.y + sel.h - 0.5 }
}

fn hint_rect(output: Rect, width: f32) -> Rect {
    Rect::new(output.x + (output.w - width) / 2.0, output.y + output.h - HINT_BOTTOM - HINT_H, width, HINT_H)
}

/// False while the selection or the pointer is within 12 px of the bar.
fn hint_visible(bar: Rect, sel: Option<Rect>, pointer: Option<Point>) -> bool {
    let near_rect = |b: Rect| {
        let a = bar.inset(-HINT_NEAR);
        b.x < a.x + a.w && a.x < b.x + b.w && b.y < a.y + a.h && a.y < b.y + b.h
    };
    let near_point = |p: Point| bar.inset(-HINT_NEAR).contains(p);
    !(sel.is_some_and(near_rect) || pointer.is_some_and(near_point))
}

/// Index of the first window containing `p`. The list is topmost first.
fn hover_index(windows: &[WindowInfo], p: Point) -> Option<usize> {
    windows.iter().position(|w| w.rect.contains(p))
}

/// Next or previous index, wrapping. From no current item, forward gives the first and back the last.
fn step(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match (current, forward) {
        (None, true) => 0,
        (None, false) => len - 1,
        (Some(i), true) => (i + 1) % len,
        (Some(i), false) => (i + len - 1) % len,
    })
}

fn window_name(w: &WindowInfo) -> &str {
    if !w.title.is_empty() {
        &w.title
    } else if !w.app_id.is_empty() {
        &w.app_id
    } else {
        "Window"
    }
}

/// `kept`: a selection is on screen with the button up, so Space or Enter confirms it.
fn region_hints(purpose: Purpose, cursor: bool, kept: bool) -> Vec<(&'static str, &'static str)> {
    let p = if cursor { "hide cursor" } else { "show cursor" };
    match (purpose, kept) {
        (Purpose::Screenshot, false) => vec![
            ("Drag", "to select, release to capture"),
            ("Ctrl+C", "copy only"),
            ("Ctrl", "resize or move"),
            ("P", p),
            ("Esc", "cancel"),
        ],
        (Purpose::Screenshot, true) => vec![
            ("Space/Enter", "to capture"),
            ("Drag", "new area"),
            ("Ctrl+C", "copy only"),
            ("Ctrl", "resize or move"),
            ("P", p),
            ("Esc", "cancel"),
        ],
        (Purpose::Recording, false) => vec![
            ("Drag", "to select, release to record"),
            ("Ctrl", "resize or move"),
            ("P", p),
            ("Esc", "cancel"),
        ],
        (Purpose::Recording, true) => vec![
            ("Space/Enter", "to record"),
            ("Drag", "new area"),
            ("Ctrl", "resize or move"),
            ("P", p),
            ("Esc", "cancel"),
        ],
    }
}

fn picker_hints(purpose: Purpose, cursor: bool) -> Vec<(&'static str, &'static str)> {
    let click = match purpose {
        Purpose::Screenshot => "to capture",
        Purpose::Recording => "to record",
    };
    let p = if cursor { "hide cursor" } else { "show cursor" };
    vec![("Click", click), ("Tab", "next window"), ("P", p), ("Esc", "cancel")]
}

fn local(r: Rect, on: &Output) -> Rect {
    r.translate(-on.rect.x, -on.rect.y)
}

fn local_point(p: Point, on: &Output) -> Point {
    Point { x: p.x - on.rect.x, y: p.y - on.rect.y }
}

fn hint_width(items: &[(&str, &str)]) -> f32 {
    let content: f32 = items
        .iter()
        .map(|(k, r)| {
            measure(k, LABEL_FONT, Weight::Bold) + HINT_KEY_GAP + measure(r, LABEL_FONT, Weight::Medium)
        })
        .sum();
    content + HINT_ITEM_GAP * items.len().saturating_sub(1) as f32 + 2.0 * HINT_PAD
}

/// `bar` is in local coordinates.
fn paint_hint_bar(canvas: &mut Canvas, theme: &Theme, bar: Rect, items: &[(&str, &str)]) {
    canvas.round_rect(bar, [HINT_H / 2.0; 4], theme.surface);
    let cy = bar.y + HINT_H / 2.0;
    let mut x = bar.x + HINT_PAD;
    for (i, (key, rest)) in items.iter().enumerate() {
        if i > 0 {
            x += HINT_ITEM_GAP;
        }
        x += canvas.text(key, x, cy, LABEL_FONT, Weight::Bold, theme.text) + HINT_KEY_GAP;
        x += canvas.text(rest, x, cy, LABEL_FONT, Weight::Medium, theme.text_variant);
    }
}

fn label_width(text: &str) -> f32 {
    measure(text, LABEL_FONT, Weight::Bold) + 2.0 * PILL_PAD
}

/// `pill` is in local coordinates.
fn paint_pill(canvas: &mut Canvas, theme: &Theme, pill: Rect, text: &str) {
    canvas.round_rect(pill, [PILL_H / 2.0; 4], theme.surface);
    canvas.text_centered(text, pill.center(), LABEL_FONT, Weight::Bold, theme.text);
}

/// Crosshair centred on `c` (local coordinates): black underneath, white on top.
fn crosshair(canvas: &mut Canvas, c: Point) {
    let h = (Point { x: c.x - CROSS_ARM, y: c.y }, Point { x: c.x + CROSS_ARM, y: c.y });
    let v = (Point { x: c.x, y: c.y - CROSS_ARM }, Point { x: c.x, y: c.y + CROSS_ARM });
    let black = Color::hex(0x000000);
    canvas.line(h.0, h.1, 4.0, black);
    canvas.line(v.0, v.1, 4.0, black);
    canvas.line(h.0, h.1, 2.0, Color::WHITE);
    canvas.line(v.0, v.1, 2.0, Color::WHITE);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    /// The second corner follows the pointer.
    New,
    /// Ctrl went down during a new drag that is not a stray click yet: the whole selection follows the pointer
    /// until Ctrl is released.
    Carry { last: Point },
    /// Ctrl was held when the press landed inside the selection.
    Move { last: Point },
    /// Ctrl was held when the press landed on an edge or corner.
    Handle { x: Option<usize>, y: Option<usize> },
}

pub struct RegionSelector {
    theme: Theme,
    purpose: Purpose,
    outputs: Vec<Output>,
    show_cursor: bool,
    pointer: Option<Point>,
    ctrl: bool,
    /// Two opposite corners in global space. They may be inverted while dragging across an edge.
    corners: Option<[Point; 2]>,
    drag: Option<Drag>,
    /// The box to show when the selector opens. Placed once, when the first outputs arrive.
    initial: Option<Rect>,
    placed: bool,
    /// The box that was on screen before the current new drag, so a stray click can restore it.
    previous: Option<[Point; 2]>,
}

impl RegionSelector {
    /// `initial` is the box to open with, if it fits on screen. Otherwise a centred default is used.
    pub fn new(theme: Theme, purpose: Purpose, initial: Option<Rect>) -> Self {
        Self {
            theme,
            purpose,
            outputs: Vec::new(),
            show_cursor: purpose == Purpose::Recording,
            pointer: None,
            ctrl: false,
            corners: None,
            drag: None,
            initial,
            placed: false,
            previous: None,
        }
    }

    /// The selection as it is drawn. During a stray drag this is the previous box, if any.
    fn shown(&self) -> Option<Rect> {
        let c = self.corners?;
        if self.drag == Some(Drag::New) && is_stray(c) {
            let p = self.previous?;
            return Some(to_pixels(normalize(p[0], p[1])));
        }
        Some(to_pixels(normalize(c[0], c[1])))
    }

    /// The selection that Enter, Space or Ctrl+C captures. Always the same rect as `shown()`.
    fn result(&self, copy_only: bool) -> Option<Selection> {
        let rect = self.shown()?;
        Some(Selection { rect, copy_only, cursor: self.show_cursor })
    }

    /// A selection exists and no button is down, so it waits to be confirmed or adjusted.
    fn kept(&self) -> bool {
        self.corners.is_some() && self.drag.is_none()
    }

    fn state(&self) -> (Option<Point>, Option<[Point; 2]>, bool, bool) {
        (self.pointer, self.corners, self.ctrl, self.show_cursor)
    }

    fn handle(&mut self, event: Event) -> Option<Flow<Selection>> {
        match event {
            Event::Motion(p) => self.move_to(p),
            Event::Press(p) => self.press(p),
            Event::Release(p) => return self.release(p),
            Event::Leave => {}
            Event::Mods(m) => self.set_ctrl(m.ctrl),
            Event::Key(k, m) => {
                self.set_ctrl(m.ctrl);
                return self.key(k, m);
            }
        }
        None
    }

    fn set_ctrl(&mut self, ctrl: bool) {
        if ctrl == self.ctrl {
            return;
        }
        self.ctrl = ctrl;
        // A stray new drag stays New, so Ctrl does not turn a click into a carry.
        let stray = self.corners.is_some_and(is_stray);
        self.drag = match self.drag {
            Some(Drag::New) if ctrl && !stray => Some(Drag::Carry { last: self.pointer.unwrap_or_default() }),
            Some(Drag::Carry { .. }) if !ctrl => Some(Drag::New),
            other => other,
        };
    }

    fn move_to(&mut self, p: Point) {
        let bbox = bounds(&self.outputs);
        let p = clamp_point(p, bbox);
        self.pointer = Some(p);
        match self.drag {
            Some(Drag::New) => {
                if let Some(c) = self.corners.as_mut() {
                    c[1] = p;
                }
            }
            Some(Drag::Carry { last }) => {
                self.shift(last, p);
                self.drag = Some(Drag::Carry { last: p });
            }
            Some(Drag::Move { last }) => {
                self.shift(last, p);
                self.drag = Some(Drag::Move { last: p });
            }
            Some(Drag::Handle { x, y }) => {
                if let Some(c) = self.corners.as_mut() {
                    apply_handle(c, x, y, p);
                }
            }
            None => {}
        }
    }

    fn shift(&mut self, from: Point, to: Point) {
        let bbox = bounds(&self.outputs);
        let Some(c) = self.corners.as_mut() else { return };
        let r = normalize(c[0], c[1]);
        let d = clamp_delta(r, Point { x: to.x - from.x, y: to.y - from.y }, bbox);
        for pt in c.iter_mut() {
            pt.x += d.x;
            pt.y += d.y;
        }
    }

    fn press(&mut self, p: Point) {
        let p = clamp_point(p, bounds(&self.outputs));
        self.pointer = Some(p);
        if self.ctrl
            && let Some(c) = self.corners
        {
            match hit(c, p) {
                Hit::Handle { x, y } => {
                    self.drag = Some(Drag::Handle { x, y });
                    return;
                }
                Hit::Inside => {
                    self.drag = Some(Drag::Move { last: p });
                    return;
                }
                Hit::Outside => {}
            }
        }
        self.previous = self.corners;
        self.corners = Some([p, p]);
        self.drag = Some(Drag::New);
    }

    fn release(&mut self, p: Point) -> Option<Flow<Selection>> {
        let p = clamp_point(p, bounds(&self.outputs));
        self.pointer = Some(p);
        if self.drag.take() != Some(Drag::New) {
            self.previous = None;
            return None;
        }
        let mut c = self.corners?;
        c[1] = p;
        if is_stray(c) {
            // A click, not a drag: put back the box that was there before.
            self.corners = self.previous.take();
            return None;
        }
        self.previous = None;
        self.corners = Some(c);
        if self.ctrl {
            return None;
        }
        self.result(false).map(Flow::Done)
    }

    fn key(&mut self, key: Key, mods: Mods) -> Option<Flow<Selection>> {
        match key {
            Key::Escape => Some(Flow::Cancel),
            Key::Enter | Key::Space => self.result(false).map(Flow::Done),
            Key::Char('c') if mods.ctrl && self.purpose == Purpose::Screenshot => {
                self.result(true).map(Flow::Done)
            }
            Key::Char('p') => {
                self.show_cursor = !self.show_cursor;
                None
            }
            _ => None,
        }
    }
}

impl Screen for RegionSelector {
    type Out = Selection;

    /// The first non-empty list places the starting box. Later calls only update the outputs.
    fn outputs(&mut self, outputs: &[Output]) {
        self.outputs = outputs.to_vec();
        if !self.placed && !self.outputs.is_empty() {
            self.placed = true;
            let r = start_box(self.initial, &self.outputs);
            self.corners = Some([Point { x: r.x, y: r.y }, Point { x: r.x + r.w, y: r.y + r.h }]);
        }
    }

    fn event(&mut self, _on: &Output, event: Event) -> Flow<Selection> {
        let before = self.state();
        if let Some(flow) = self.handle(event) {
            return flow;
        }
        if self.state() == before { Flow::Idle } else { Flow::Redraw }
    }

    fn paint(&mut self, on: &Output, canvas: &mut Canvas, _now: Duration) -> bool {
        canvas.clear(DIM);
        let shown = self.shown();
        if let Some(sel) = shown {
            canvas.punch(local(sel, on), 0.0);
            canvas.stroke_rect(local(sel.inset(-2.0), on), 0.0, 2.0, Color::WHITE);
            if self.ctrl {
                let near = on.rect.inset(-HANDLE_NEAR);
                let corners = [
                    Point { x: sel.x, y: sel.y },
                    Point { x: sel.x + sel.w, y: sel.y },
                    Point { x: sel.x, y: sel.y + sel.h },
                    Point { x: sel.x + sel.w, y: sel.y + sel.h },
                ];
                for c in corners.into_iter().filter(|c| near.contains(*c)) {
                    let dot = Rect::new(c.x - HANDLE_R, c.y - HANDLE_R, 2.0 * HANDLE_R, 2.0 * HANDLE_R);
                    canvas.round_rect(local(dot, on), [HANDLE_R; 4], Color::WHITE);
                }
            }
            if on.rect.contains(label_anchor(sel)) {
                let text = format!("{}×{}", sel.w as u32, sel.h as u32);
                let size = (label_width(&text), PILL_H);
                let pill = size_label_place(sel, size, on.rect);
                paint_pill(canvas, &self.theme, local(pill, on), &text);
            }
        }
        if let Some(p) = self.pointer.filter(|p| on.rect.contains(*p))
            && self.cursor() != Cursor::Move
        {
            crosshair(canvas, local_point(p, on));
        }
        let items = region_hints(self.purpose, self.show_cursor, self.kept());
        let bar = hint_rect(on.rect, hint_width(&items));
        if hint_visible(bar, shown, self.pointer) {
            paint_hint_bar(canvas, &self.theme, local(bar, on), &items);
        }
        false
    }

    fn cursor(&self) -> Cursor {
        match (self.ctrl, self.corners, self.pointer) {
            (true, Some(c), Some(p)) if hit(c, p) == Hit::Inside => Cursor::Move,
            _ => Cursor::Crosshair,
        }
    }
}

pub struct WindowPicker {
    theme: Theme,
    purpose: Purpose,
    windows: Vec<WindowInfo>,
    show_cursor: bool,
    pointer: Option<Point>,
    /// Set by Tab. Pointer motion clears it, so the pointer takes over again.
    keyboard: Option<usize>,
    /// The window under the pointer when the button went down. A click needs a release on it too.
    pressed: Option<usize>,
}

impl WindowPicker {
    /// `windows` are visible ones, topmost first.
    pub fn new(theme: Theme, purpose: Purpose, windows: Vec<WindowInfo>) -> Self {
        Self {
            theme,
            purpose,
            windows,
            show_cursor: purpose == Purpose::Recording,
            pointer: None,
            keyboard: None,
            pressed: None,
        }
    }

    fn hovered(&self) -> Option<usize> {
        self.pointer.and_then(|p| hover_index(&self.windows, p))
    }

    fn current(&self) -> Option<usize> {
        self.keyboard.or_else(|| self.hovered())
    }

    fn pick(&self, i: usize) -> PickedWindow {
        PickedWindow { window: self.windows[i].clone(), cursor: self.show_cursor }
    }

    fn state(&self) -> (Option<Point>, Option<usize>, bool) {
        (self.pointer, self.keyboard, self.show_cursor)
    }

    fn handle(&mut self, event: Event) -> Option<Flow<PickedWindow>> {
        match event {
            Event::Motion(p) => {
                self.pointer = Some(p);
                self.keyboard = None;
            }
            Event::Press(p) => {
                self.pointer = Some(p);
                self.pressed = hover_index(&self.windows, p);
            }
            Event::Release(p) => {
                self.pointer = Some(p);
                let pressed = self.pressed.take();
                // Finish only on the window that was pressed, so the release does not reach the app below.
                let i = hover_index(&self.windows, p).filter(|&i| Some(i) == pressed)?;
                return Some(Flow::Done(self.pick(i)));
            }
            Event::Leave | Event::Mods(_) => {}
            Event::Key(k, m) => return self.key(k, m),
        }
        None
    }

    fn key(&mut self, key: Key, mods: Mods) -> Option<Flow<PickedWindow>> {
        match key {
            Key::Escape => Some(Flow::Cancel),
            Key::Enter => {
                let i = self.current()?;
                Some(Flow::Done(self.pick(i)))
            }
            Key::Tab => {
                self.keyboard = step(self.current(), self.windows.len(), !mods.shift);
                None
            }
            Key::BackTab => {
                self.keyboard = step(self.current(), self.windows.len(), false);
                None
            }
            Key::Char('p') => {
                self.show_cursor = !self.show_cursor;
                None
            }
            _ => None,
        }
    }
}

impl Screen for WindowPicker {
    type Out = PickedWindow;

    fn outputs(&mut self, _outputs: &[Output]) {}

    fn event(&mut self, _on: &Output, event: Event) -> Flow<PickedWindow> {
        let before = self.state();
        if let Some(flow) = self.handle(event) {
            return flow;
        }
        if self.state() == before { Flow::Idle } else { Flow::Redraw }
    }

    fn paint(&mut self, on: &Output, canvas: &mut Canvas, _now: Duration) -> bool {
        canvas.clear(DIM);
        if let Some(i) = self.current() {
            let w = &self.windows[i];
            canvas.punch(local(w.rect, on), WINDOW_RADIUS);
            canvas.stroke_rect(local(w.rect, on), WINDOW_RADIUS, 2.0, self.theme.primary);
            if on.rect.contains(w.rect.center()) {
                let name = ellipsize(window_name(w), LABEL_FONT, Weight::Bold, WINDOW_LABEL_MAX);
                let px = to_pixels(w.rect);
                let text = format!("{} · {}×{}", name, px.w as u32, px.h as u32);
                let c = local(w.rect, on).center();
                let width = label_width(&text);
                paint_pill(
                    canvas,
                    &self.theme,
                    Rect::new(c.x - width / 2.0, c.y - PILL_H / 2.0, width, PILL_H),
                    &text,
                );
            }
        }
        let items = picker_hints(self.purpose, self.show_cursor);
        let bar = hint_rect(on.rect, hint_width(&items));
        paint_hint_bar(canvas, &self.theme, local(bar, on), &items);
        false
    }

    fn cursor(&self) -> Cursor {
        if self.hovered().is_some() { Cursor::Pointer } else { Cursor::Default }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    fn out(x: f32, y: f32, w: f32, h: f32) -> Output {
        Output { name: "test".into(), rect: Rect::new(x, y, w, h), pixels: (w as i32, h as i32) }
    }

    fn theme() -> Theme {
        Theme {
            source: "test".into(),
            surface: Color::hex(0x130d0b),
            container_high: Color::hex(0x271d1c),
            container_highest: Color::hex(0x2e2321),
            text: Color::hex(0xffffff),
            text_variant: Color::hex(0xc3b5b3),
            primary: Color::hex(0xff9e8d),
            on_primary: Color::hex(0x53170e),
            secondary_container: Color::hex(0xa0655a),
            on_secondary_container: Color::hex(0xffffff),
            error: Color::hex(0xff9ba6),
            on_error: Color::hex(0x5e001c),
            error_container: Color::hex(0xd73357),
        }
    }

    /// A selector with no starting box, so the tests begin from an empty screen.
    fn region(purpose: Purpose, outputs: &[Output]) -> RegionSelector {
        let mut s = RegionSelector::new(theme(), purpose, None);
        s.outputs(outputs);
        s.corners = None;
        s
    }

    fn one() -> Output {
        out(0.0, 0.0, 1000.0, 800.0)
    }

    fn sel(rect: Rect, copy_only: bool, cursor: bool) -> Selection {
        Selection { rect, copy_only, cursor }
    }

    fn ctrl() -> Mods {
        Mods { ctrl: true, shift: false }
    }

    fn none() -> Mods {
        Mods::default()
    }

    fn current_rect(s: &RegionSelector) -> Rect {
        let c = s.corners.unwrap();
        to_pixels(normalize(c[0], c[1]))
    }

    #[test]
    fn drag_in_all_directions() {
        let cases = [
            (p(100.0, 100.0), p(300.0, 250.0)),
            (p(300.0, 250.0), p(100.0, 100.0)),
            (p(300.0, 100.0), p(100.0, 250.0)),
            (p(100.0, 250.0), p(300.0, 100.0)),
        ];
        for (a, b) in cases {
            let o = one();
            let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
            s.event(&o, Event::Press(a));
            s.event(&o, Event::Motion(b));
            let flow = s.event(&o, Event::Release(b));
            let expect = normalize(a, b);
            assert_eq!(flow, Flow::Done(sel(expect, false, false)));
        }
    }

    #[test]
    fn stray_click_drops_selection_and_stays_open() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(102.0, 101.0)));
        assert_eq!(s.event(&o, Event::Release(p(102.0, 101.0))), Flow::Redraw);
        assert!(s.corners.is_none());
        assert_eq!(s.event(&o, Event::Key(Key::Enter, none())), Flow::Idle);
    }

    #[test]
    fn four_pixels_in_one_direction_is_not_stray() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        let flow = s.event(&o, Event::Release(p(104.0, 100.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(100.0, 100.0, 4.0, 1.0), false, false)));
    }

    #[test]
    fn ctrl_release_keeps_selection_then_move_and_resize() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(200.0, 200.0)));
        let flow = s.event(&o, Event::Release(p(200.0, 200.0)));
        assert!(!matches!(flow, Flow::Done(_)));
        assert_eq!(current_rect(&s), Rect::new(100.0, 100.0, 100.0, 100.0));

        // Without Ctrl, moving does nothing.
        s.event(&o, Event::Mods(none()));
        assert!(!matches!(s.event(&o, Event::Motion(p(300.0, 300.0))), Flow::Done(_)));
        assert_eq!(current_rect(&s), Rect::new(100.0, 100.0, 100.0, 100.0));

        // Ctrl and a press inside moves the whole selection.
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Press(p(150.0, 150.0)));
        s.event(&o, Event::Motion(p(250.0, 250.0)));
        s.event(&o, Event::Release(p(250.0, 250.0)));
        assert_eq!(current_rect(&s), Rect::new(200.0, 200.0, 100.0, 100.0));

        // Ctrl and a press on the right edge resizes it, and dragging past the left edge crosses over.
        s.event(&o, Event::Press(p(303.0, 250.0)));
        s.event(&o, Event::Motion(p(150.0, 250.0)));
        s.event(&o, Event::Release(p(150.0, 250.0)));
        assert_eq!(current_rect(&s), Rect::new(150.0, 200.0, 50.0, 100.0));

        // Dragging the same handle further keeps working after the crossing.
        s.event(&o, Event::Press(p(150.0, 250.0)));
        s.event(&o, Event::Motion(p(120.0, 260.0)));
        s.event(&o, Event::Release(p(120.0, 260.0)));
        assert_eq!(current_rect(&s), Rect::new(120.0, 200.0, 80.0, 100.0));
    }

    #[test]
    fn ctrl_held_during_first_drag_moves_then_resizes() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(200.0, 200.0)));
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Motion(p(250.0, 250.0)));
        assert_eq!(current_rect(&s), Rect::new(150.0, 150.0, 100.0, 100.0));
        s.event(&o, Event::Mods(none()));
        s.event(&o, Event::Motion(p(300.0, 260.0)));
        let flow = s.event(&o, Event::Release(p(300.0, 260.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(150.0, 150.0, 150.0, 110.0), false, false)));
    }

    #[test]
    fn clamps_to_bounding_box() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(5000.0, 5000.0)));
        let flow = s.event(&o, Event::Release(p(5000.0, 5000.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(100.0, 100.0, 900.0, 700.0), false, false)));

        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(-50.0, -50.0)));
        let flow = s.event(&o, Event::Release(p(-50.0, -50.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(0.0, 0.0, 100.0, 100.0), false, false)));
    }

    #[test]
    fn ctrl_move_stays_inside_bounding_box() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(300.0, 300.0)));
        s.event(&o, Event::Release(p(300.0, 300.0)));
        s.event(&o, Event::Press(p(200.0, 200.0)));
        s.event(&o, Event::Motion(p(1500.0, 200.0)));
        s.event(&o, Event::Release(p(1500.0, 200.0)));
        assert_eq!(current_rect(&s), Rect::new(800.0, 100.0, 200.0, 200.0));
    }

    #[test]
    fn ctrl_c_copies_only_in_screenshot() {
        for purpose in [Purpose::Screenshot, Purpose::Recording] {
            let o = one();
            let mut s = region(purpose, std::slice::from_ref(&o));
            s.event(&o, Event::Mods(ctrl()));
            s.event(&o, Event::Press(p(100.0, 100.0)));
            s.event(&o, Event::Motion(p(200.0, 200.0)));
            s.event(&o, Event::Release(p(200.0, 200.0)));
            let flow = s.event(&o, Event::Key(Key::Char('c'), ctrl()));
            let rect = Rect::new(100.0, 100.0, 100.0, 100.0);
            match purpose {
                Purpose::Screenshot => {
                    assert_eq!(flow, Flow::Done(sel(rect, true, false)));
                }
                Purpose::Recording => assert_eq!(flow, Flow::Idle),
            }
        }
    }

    #[test]
    fn ctrl_c_without_selection_does_nothing() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        assert!(!matches!(s.event(&o, Event::Key(Key::Char('c'), ctrl())), Flow::Done(_)));
        assert_eq!(s.event(&o, Event::Key(Key::Enter, ctrl())), Flow::Idle);
    }

    #[test]
    fn enter_and_escape() {
        let o = one();
        let mut s = region(Purpose::Recording, std::slice::from_ref(&o));
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Press(p(10.0, 10.0)));
        s.event(&o, Event::Motion(p(50.0, 60.0)));
        s.event(&o, Event::Release(p(50.0, 60.0)));
        assert_eq!(
            s.event(&o, Event::Key(Key::Enter, none())),
            Flow::Done(sel(Rect::new(10.0, 10.0, 40.0, 50.0), false, true))
        );
        assert_eq!(s.event(&o, Event::Key(Key::Escape, none())), Flow::Cancel);
    }

    #[test]
    fn p_toggles_cursor_flag() {
        let o = one();
        let mut s = region(Purpose::Screenshot, std::slice::from_ref(&o));
        assert_eq!(s.event(&o, Event::Key(Key::Char('p'), none())), Flow::Redraw);
        s.event(&o, Event::Press(p(10.0, 10.0)));
        s.event(&o, Event::Motion(p(50.0, 60.0)));
        assert_eq!(
            s.event(&o, Event::Release(p(50.0, 60.0))),
            Flow::Done(sel(Rect::new(10.0, 10.0, 40.0, 50.0), false, true))
        );
    }

    #[test]
    fn rounding_to_whole_pixels() {
        let r = to_pixels(normalize(p(10.4, 20.6), p(51.2, 21.1)));
        assert_eq!(r, Rect::new(10.0, 20.0, 42.0, 2.0));
        let r = to_pixels(normalize(p(5.5, 5.5), p(5.5, 5.5)));
        assert_eq!(r, Rect::new(5.0, 5.0, 1.0, 1.0));
        let r = to_pixels(Rect::new(10.0, 20.0, 30.0, 40.0));
        assert_eq!(r, Rect::new(10.0, 20.0, 30.0, 40.0));
    }

    #[test]
    fn selection_across_two_outputs_with_negative_x() {
        let a = out(-800.0, 0.0, 800.0, 600.0);
        let b = out(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(bounds(&[a.clone(), b.clone()]), Rect::new(-800.0, 0.0, 2720.0, 1080.0));
        let mut s = region(Purpose::Screenshot, &[a.clone(), b.clone()]);
        s.event(&a, Event::Press(p(-300.0, 100.0)));
        s.event(&b, Event::Motion(p(400.0, 300.0)));
        let flow = s.event(&b, Event::Release(p(400.0, 300.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(-300.0, 100.0, 700.0, 200.0), false, false)));

        let mut s = region(Purpose::Screenshot, &[a.clone(), b.clone()]);
        s.event(&a, Event::Press(p(-300.0, 100.0)));
        s.event(&a, Event::Motion(p(-2000.0, 100.0)));
        let flow = s.event(&a, Event::Release(p(-2000.0, 100.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(-800.0, 100.0, 500.0, 1.0), false, false)));
    }

    #[test]
    fn label_goes_to_output_with_bottom_centre() {
        let a = out(-800.0, 0.0, 800.0, 600.0);
        let b = out(0.0, 0.0, 1920.0, 1080.0);
        let sel_rect = Rect::new(-300.0, 100.0, 700.0, 200.0);
        let anchor = label_anchor(sel_rect);
        assert!(b.rect.contains(anchor));
        assert!(!a.rect.contains(anchor));
    }

    #[test]
    fn label_placement() {
        let home = Rect::new(0.0, 0.0, 1280.0, 800.0);
        let size = (120.0, 28.0);
        // Below fits.
        assert_eq!(
            size_label_place(Rect::new(100.0, 300.0, 200.0, 80.0), size, home),
            Rect::new(140.0, 390.0, 120.0, 28.0)
        );
        // Near the bottom edge: above.
        assert_eq!(
            size_label_place(Rect::new(100.0, 700.0, 200.0, 80.0), size, home),
            Rect::new(140.0, 662.0, 120.0, 28.0)
        );
        // Neither fits: inside at the bottom.
        assert_eq!(
            size_label_place(Rect::new(100.0, 0.0, 200.0, 790.0), size, home),
            Rect::new(140.0, 752.0, 120.0, 28.0)
        );
    }

    #[test]
    fn hint_bar_hides_near_selection_or_pointer() {
        let home = Rect::new(0.0, 0.0, 1000.0, 800.0);
        let bar = hint_rect(home, 400.0);
        assert_eq!(bar, Rect::new(300.0, 726.0, 400.0, 42.0));
        assert!(hint_visible(bar, Some(Rect::new(100.0, 100.0, 100.0, 100.0)), Some(p(0.0, 0.0))));
        assert!(!hint_visible(bar, Some(Rect::new(300.0, 700.0, 200.0, 20.0)), None));
        assert!(hint_visible(bar, None, Some(p(500.0, 700.0))));
        assert!(!hint_visible(bar, None, Some(p(500.0, 715.0))));
    }

    #[test]
    fn hints_per_purpose() {
        let shot = region_hints(Purpose::Screenshot, false, false);
        assert_eq!(shot.len(), 5);
        assert!(shot.contains(&("Ctrl+C", "copy only")));
        assert!(shot.contains(&("P", "show cursor")));
        let rec = region_hints(Purpose::Recording, true, false);
        assert_eq!(rec.len(), 4);
        assert!(!rec.iter().any(|(k, _)| *k == "Ctrl+C"));
        assert!(rec.contains(&("P", "hide cursor")));
        assert!(rec.contains(&("Drag", "to select, release to record")));
    }

    #[test]
    fn kept_selection_offers_confirm_first() {
        assert_eq!(region_hints(Purpose::Screenshot, false, true)[0], ("Space/Enter", "to capture"));
        assert_eq!(region_hints(Purpose::Recording, true, true)[0], ("Space/Enter", "to record"));
        assert_eq!(region_hints(Purpose::Screenshot, false, false)[0].0, "Drag");
    }

    #[test]
    fn selection_is_kept_only_after_the_button_is_up() {
        let o = one();
        let mut s = RegionSelector::new(theme(), Purpose::Screenshot, None);
        s.outputs(std::slice::from_ref(&o));
        s.corners = None;
        assert!(!s.kept());
        // With Ctrl held, release keeps the selection on screen instead of capturing it.
        s.event(&o, Event::Mods(Mods { ctrl: true, shift: false }));
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(200.0, 200.0)));
        assert!(!s.kept(), "still dragging");
        s.event(&o, Event::Release(p(200.0, 200.0)));
        assert!(s.kept(), "button up, selection waiting");
    }

    /// A selector on one 1000x800 output, with the starting box in place.
    fn opened(initial: Option<Rect>) -> RegionSelector {
        let mut s = RegionSelector::new(theme(), Purpose::Screenshot, initial);
        s.outputs(std::slice::from_ref(&one()));
        s
    }

    fn default_box() -> Rect {
        Rect::new(250.0, 200.0, 500.0, 400.0)
    }

    #[test]
    fn opens_with_a_centred_box_at_half_size() {
        let s = opened(None);
        assert_eq!(s.shown(), Some(default_box()));
        assert!(s.kept());
    }

    #[test]
    fn opens_with_a_valid_initial_box() {
        let r = Rect::new(100.0, 100.0, 300.0, 200.0);
        assert_eq!(opened(Some(r)).shown(), Some(r));
    }

    #[test]
    fn offscreen_initial_box_falls_back_to_centre() {
        let off = Rect::new(900.0, 700.0, 300.0, 300.0);
        assert_eq!(opened(Some(off)).shown(), Some(default_box()));
    }

    #[test]
    fn enter_and_space_confirm_the_opening_box() {
        for key in [Key::Enter, Key::Space] {
            let o = one();
            let mut s = opened(None);
            assert_eq!(s.event(&o, Event::Key(key, none())), Flow::Done(sel(default_box(), false, false)));
        }
    }

    #[test]
    fn ctrl_drag_inside_moves_the_default_box() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Press(p(500.0, 400.0)));
        s.event(&o, Event::Motion(p(550.0, 450.0)));
        s.event(&o, Event::Release(p(550.0, 450.0)));
        assert_eq!(current_rect(&s), Rect::new(300.0, 250.0, 500.0, 400.0));
    }

    #[test]
    fn ctrl_drag_on_bottom_right_corner_resizes_the_default_box() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Mods(ctrl()));
        s.event(&o, Event::Press(p(750.0, 600.0)));
        s.event(&o, Event::Motion(p(700.0, 500.0)));
        s.event(&o, Event::Release(p(700.0, 500.0)));
        assert_eq!(current_rect(&s), Rect::new(250.0, 200.0, 450.0, 300.0));
    }

    #[test]
    fn plain_drag_replaces_the_default_box_and_finishes_on_release() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(300.0, 250.0)));
        let flow = s.event(&o, Event::Release(p(300.0, 250.0)));
        assert_eq!(flow, Flow::Done(sel(Rect::new(100.0, 100.0, 200.0, 150.0), false, false)));
    }

    #[test]
    fn stray_click_keeps_the_default_box() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Press(p(600.0, 500.0)));
        s.event(&o, Event::Motion(p(602.0, 501.0)));
        assert_eq!(s.shown(), Some(default_box()));
        assert_eq!(s.event(&o, Event::Release(p(602.0, 501.0))), Flow::Redraw);
        assert_eq!(current_rect(&s), default_box());
        assert_eq!(s.event(&o, Event::Key(Key::Enter, none())), Flow::Done(sel(default_box(), false, false)));
    }

    #[test]
    fn enter_during_a_stray_drag_returns_the_old_box() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Press(p(600.0, 500.0)));
        s.event(&o, Event::Motion(p(602.0, 501.0)));
        assert_eq!(s.event(&o, Event::Key(Key::Enter, none())), Flow::Done(sel(default_box(), false, false)));
    }

    #[test]
    fn ctrl_during_a_stray_drag_does_not_turn_it_into_a_carry() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Press(p(600.0, 500.0)));
        s.event(&o, Event::Motion(p(601.0, 500.0)));
        s.event(&o, Event::Mods(ctrl()));
        assert_eq!(s.drag, Some(Drag::New));
    }

    #[test]
    fn outputs_again_keeps_a_changed_box() {
        let o = one();
        let mut s = opened(None);
        s.event(&o, Event::Press(p(100.0, 100.0)));
        s.event(&o, Event::Motion(p(300.0, 300.0)));
        s.event(&o, Event::Release(p(300.0, 300.0)));
        s.outputs(std::slice::from_ref(&o));
        assert_eq!(current_rect(&s), Rect::new(100.0, 100.0, 200.0, 200.0));
    }

    #[test]
    fn picker_hover_order() {
        let a = WindowInfo { title: "A".into(), app_id: "a".into(), rect: Rect::new(0.0, 0.0, 100.0, 100.0) };
        let b =
            WindowInfo { title: "B".into(), app_id: "b".into(), rect: Rect::new(50.0, 50.0, 100.0, 100.0) };
        let list = [a.clone(), b.clone()];
        assert_eq!(hover_index(&list, p(60.0, 60.0)), Some(0));
        assert_eq!(hover_index(&list, p(120.0, 120.0)), Some(1));
        assert_eq!(hover_index(&list, p(500.0, 500.0)), None);

        let o = one();
        let mut s = WindowPicker::new(theme(), Purpose::Screenshot, list.to_vec());
        s.event(&o, Event::Motion(p(60.0, 60.0)));
        assert!(
            !matches!(s.event(&o, Event::Press(p(60.0, 60.0))), Flow::Done(_)),
            "press alone picks nothing"
        );
        assert_eq!(
            s.event(&o, Event::Release(p(60.0, 60.0))),
            Flow::Done(PickedWindow { window: a, cursor: false })
        );
        s.event(&o, Event::Press(p(500.0, 500.0)));
        assert!(!matches!(s.event(&o, Event::Release(p(500.0, 500.0))), Flow::Done(_)));
    }

    #[test]
    fn picker_click_must_release_on_the_pressed_window() {
        let a = WindowInfo { title: "A".into(), app_id: "a".into(), rect: Rect::new(0.0, 0.0, 100.0, 100.0) };
        let b =
            WindowInfo { title: "B".into(), app_id: "b".into(), rect: Rect::new(200.0, 0.0, 100.0, 100.0) };
        let o = one();
        let mut s = WindowPicker::new(theme(), Purpose::Screenshot, vec![a.clone(), b.clone()]);
        s.event(&o, Event::Press(p(10.0, 10.0)));
        assert!(
            !matches!(s.event(&o, Event::Release(p(210.0, 10.0))), Flow::Done(_)),
            "moved to another window"
        );
        s.event(&o, Event::Press(p(10.0, 10.0)));
        assert!(!matches!(s.event(&o, Event::Release(p(150.0, 10.0))), Flow::Done(_)), "released on nothing");
        s.event(&o, Event::Press(p(10.0, 10.0)));
        assert_eq!(
            s.event(&o, Event::Release(p(20.0, 20.0))),
            Flow::Done(PickedWindow { window: a, cursor: false })
        );
        assert!(!matches!(s.event(&o, Event::Release(p(210.0, 10.0))), Flow::Done(_)), "no press pending");
    }

    #[test]
    fn picker_tab_wraps_both_ways() {
        assert_eq!(step(None, 3, true), Some(0));
        assert_eq!(step(Some(2), 3, true), Some(0));
        assert_eq!(step(Some(0), 3, false), Some(2));
        assert_eq!(step(Some(1), 3, false), Some(0));

        let windows: Vec<WindowInfo> = (0..3)
            .map(|i| WindowInfo {
                title: format!("w{i}"),
                app_id: String::new(),
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            })
            .collect();
        let o = one();
        let mut s = WindowPicker::new(theme(), Purpose::Recording, windows.clone());
        for _ in 0..4 {
            s.event(&o, Event::Key(Key::Tab, none()));
        }
        assert_eq!(
            s.event(&o, Event::Key(Key::Enter, none())),
            Flow::Done(PickedWindow { window: windows[0].clone(), cursor: true })
        );
        s.event(&o, Event::Key(Key::BackTab, none()));
        assert_eq!(s.keyboard, Some(2));
        s.event(&o, Event::Key(Key::Tab, Mods { ctrl: false, shift: true }));
        assert_eq!(s.keyboard, Some(1));
    }

    #[test]
    fn picker_tab_from_hover_and_pointer_takes_back_control() {
        let windows = vec![
            WindowInfo { title: "A".into(), app_id: String::new(), rect: Rect::new(0.0, 0.0, 100.0, 100.0) },
            WindowInfo {
                title: "B".into(),
                app_id: String::new(),
                rect: Rect::new(50.0, 50.0, 100.0, 100.0),
            },
        ];
        let o = one();
        let mut s = WindowPicker::new(theme(), Purpose::Screenshot, windows.clone());
        s.event(&o, Event::Motion(p(120.0, 120.0)));
        s.event(&o, Event::Key(Key::Tab, none()));
        assert_eq!(s.keyboard, Some(0));
        s.event(&o, Event::Motion(p(120.0, 120.0)));
        assert_eq!(
            s.event(&o, Event::Key(Key::Enter, none())),
            Flow::Done(PickedWindow { window: windows[1].clone(), cursor: false })
        );
    }

    #[test]
    fn picker_empty_list() {
        let o = one();
        let mut s = WindowPicker::new(theme(), Purpose::Screenshot, Vec::new());
        assert_eq!(s.event(&o, Event::Key(Key::Tab, none())), Flow::Idle);
        assert_eq!(s.event(&o, Event::Key(Key::Enter, none())), Flow::Idle);
        assert!(!matches!(s.event(&o, Event::Press(p(10.0, 10.0))), Flow::Done(_)));
        assert_eq!(step(None, 0, true), None);
        assert_eq!(s.cursor(), Cursor::Default);
    }

    #[test]
    fn picker_cursor_and_names() {
        let w = WindowInfo {
            title: String::new(),
            app_id: "files".into(),
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
        };
        assert_eq!(window_name(&w), "files");
        let mut s = WindowPicker::new(theme(), Purpose::Screenshot, vec![w]);
        assert_eq!(s.cursor(), Cursor::Default);
        s.pointer = Some(p(5.0, 5.0));
        assert_eq!(s.cursor(), Cursor::Pointer);
    }

    /// Renders one screen over an opaque background, the way the translucent overlay looks on a desktop.
    fn composite<S: Screen>(screen: &mut S, on: &Output, w: u32, h: u32, scale: f32) -> tiny_skia::Pixmap {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        {
            let mut canvas = Canvas::new(&mut buf, w, h, scale, crate::canvas::Order::Rgba);
            screen.paint(on, &mut canvas, Duration::ZERO);
        }
        let mut pm = tiny_skia::Pixmap::new(w, h).expect("pixmap");
        let bg = [0x34u32, 0x50, 0x64];
        let out = pm.data_mut();
        for i in 0..(w * h) as usize {
            let a = buf[i * 4 + 3] as u32;
            for c in 0..3 {
                out[i * 4 + c] = (buf[i * 4 + c] as u32 + bg[c] * (255 - a) / 255) as u8;
            }
            out[i * 4 + 3] = 255;
        }
        pm
    }

    #[test]
    #[ignore]
    fn preview() {
        let dir = std::path::PathBuf::from(
            std::env::var_os("SKREENSHOT_PREVIEW").expect("set SKREENSHOT_PREVIEW to a directory"),
        );
        let o = out(0.0, 0.0, 1280.0, 800.0);
        let (w, h, scale) = (1408, 880, 1.1);

        let mut fresh = RegionSelector::new(theme(), Purpose::Screenshot, None);
        fresh.outputs(std::slice::from_ref(&o));
        composite(&mut fresh, &o, w, h, scale).save_png(dir.join("region-default.png")).expect("png");

        let mut held = RegionSelector::new(theme(), Purpose::Screenshot, None);
        held.outputs(std::slice::from_ref(&o));
        held.event(&o, Event::Mods(ctrl()));
        held.event(&o, Event::Motion(p(470.0, 260.0)));
        composite(&mut held, &o, w, h, scale).save_png(dir.join("region-ctrl.png")).expect("png");

        let mut start = region(Purpose::Screenshot, std::slice::from_ref(&o));
        start.event(&o, Event::Motion(p(470.0, 260.0)));
        composite(&mut start, &o, w, h, scale).save_png(dir.join("region-start.png")).expect("png");

        let mut drag = region(Purpose::Screenshot, std::slice::from_ref(&o));
        drag.event(&o, Event::Press(p(360.0, 170.0)));
        drag.event(&o, Event::Motion(p(920.0, 570.0)));
        composite(&mut drag, &o, w, h, scale).save_png(dir.join("region-drag.png")).expect("png");

        let windows = vec![WindowInfo {
            title: "Files".into(),
            app_id: "files".into(),
            rect: Rect::new(652.0, 48.0, 600.0, 724.0),
        }];
        let mut pick = WindowPicker::new(theme(), Purpose::Screenshot, windows);
        pick.event(&o, Event::Motion(p(952.0, 410.0)));
        composite(&mut pick, &o, w, h, scale).save_png(dir.join("window-pick.png")).expect("png");
    }
}
