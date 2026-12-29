//! The menu panel: Screenshot and Screen Recording tabs. While a recording runs, the recording tab shows its status.

use std::time::Duration;

use crate::audio::{self, Devices};
use crate::canvas::{self, Canvas, Weight};
use crate::config::{Container, Device, RecordOptions};
use crate::icons::Icon;
use crate::record::{self, Status};
use crate::theme::{Color, DIM, Theme};
use crate::ui::{Cursor, Event, Flow, Key, Mods, Output, Point, Rect, Screen};

#[derive(Clone, Debug, PartialEq)]
pub enum MenuAction {
    ShotRegion,
    /// The output the menu is on.
    ShotFullscreen(String),
    ShotWindow,
    ShotLastRegion,
    ShotAllOutputs,
    ShotOutput(String),
    RecordRegion,
    RecordFullscreen(String),
    RecordWindow,
    StopRecording,
    DiscardRecording,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Screenshot,
    Recording,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tile {
    Region,
    Fullscreen,
    Window,
    LastRegion,
    Scrolling,
    AllOutputs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Page(Page),
    Tile(Tile),
    /// Index into the outputs list.
    Chip(usize),
    /// The on/off toggle of the microphone row.
    Mic,
    /// The on/off toggle of the audio row.
    Audio,
    /// The device field of the microphone row, shown while it is on.
    MicField,
    /// The device field of the audio row, shown while it is on.
    AudioField,
    /// A row of the open device list. Index into its entries; 0 is the default device.
    Choice(usize),
    Format,
    Container(Container),
    Fps(u32),
    /// The status view's buttons, shown while a recording runs.
    Pause,
    Stop,
    Discard,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    pub control: Control,
    /// Panel-local logical pixels.
    pub rect: Rect,
    pub enabled: bool,
    /// Corner radius used for the keyboard focus ring.
    pub radius: f32,
}

#[derive(Debug, PartialEq)]
pub struct Layout {
    pub height: f32,
    /// In reading order. Disabled items are kept so they can be drawn.
    pub items: Vec<Item>,
    /// Screenshot tab: the "Specific Output" row.
    pub output_row: Option<Rect>,
    /// Recording tab with the format box open.
    pub format_box: Option<Rect>,
    /// Chip labels include the pixel size (false: names only).
    pub chip_pixels: bool,
}

type Measure<'a> = &'a dyn Fn(&str, f32, Weight) -> f32;

const PANEL_W: f32 = 502.0;
const PANEL_R: f32 = 24.0;
const PAD: f32 = 13.0;
const CONTENT_W: f32 = 476.0;
const CONTENT_RIGHT: f32 = PAD + CONTENT_W;
const BASE_H: f32 = 361.0;
const EXPANDED_EXTRA: f32 = 103.0;
const TILE_GAP: f32 = 9.0;
const TILE_W: f32 = (CONTENT_W - 2.0 * TILE_GAP) / 3.0;
const TILE_H: f32 = 101.0;
const REC_TILE_H: f32 = 105.0;
const TILE_ROWS: [f32; 2] = [68.0, 178.0];
const SEG_H: f32 = 34.0;
const SEG_GAP: f32 = 2.0;
const CHIP_RIGHT: f32 = CONTENT_RIGHT - PAD;
const SLIDE_SECS: f32 = 0.18;
const MIC_ROW: Rect = Rect::new(PAD, 182.0, CONTENT_W, 57.0);
const AUDIO_ROW: Rect = Rect::new(PAD, 241.0, CONTENT_W, 57.0);
const FORMAT_ROW: Rect = Rect::new(PAD, 300.0, CONTENT_W, 48.0);
/// Width of the round on/off icon at the left of a device row that is on.
const TOGGLE_W: f32 = 58.0;
const FIELD_R: f32 = 21.0;
const CHOICE_R: f32 = 12.0;
const DROP_ROW_H: f32 = 38.0;
/// Inner padding of the open list, and the gap between the field and the list.
const DROP_PAD: f32 = 6.0;
const DROP_GAP: f32 = 6.0;
/// The list never goes below this distance from the bottom of the output.
const DROP_MARGIN: f32 = 8.0;
const WHITE: Color = Color::hex(0xffffff);
const STATUS_CARD: Rect = Rect::new(PAD, 69.0, CONTENT_W, 141.0);
const STATUS_INFO: Rect = Rect::new(PAD, 212.0, CONTENT_W, 136.0);
/// Pause, Stop and Discard: 40 px squares, 44 px apart.
const BUTTON_XS: [f32; 3] = [187.0, 231.0, 275.0];
const BUTTON_Y: f32 = 139.0;

fn item(control: Control, rect: Rect, enabled: bool, radius: f32) -> Item {
    Item { control, rect, enabled, radius }
}

fn tile_rect(col: usize, y: f32, h: f32) -> Rect {
    Rect::new(PAD + col as f32 * (TILE_W + TILE_GAP), y, TILE_W, h)
}

fn tile_enabled(t: Tile, has_last_region: bool) -> bool {
    match t {
        Tile::LastRegion => has_last_region,
        Tile::Scrolling => false,
        _ => true,
    }
}

fn tile_look(t: Tile) -> (Icon, &'static str) {
    match t {
        Tile::Region => (Icon::Region, "Region"),
        Tile::Fullscreen => (Icon::Fullscreen, "Fullscreen"),
        Tile::Window => (Icon::Window, "Window"),
        Tile::LastRegion => (Icon::LastRegion, "Last Region"),
        Tile::Scrolling => (Icon::Scrolling, "Scrolling"),
        Tile::AllOutputs => (Icon::AllOutputs, "All Outputs"),
    }
}

fn container_label(c: Container) -> &'static str {
    match c {
        Container::Mp4 => "MP4",
        Container::Mkv => "MKV",
        Container::Webm => "WebM",
    }
}

fn segment_width(text: &str, measure: Measure) -> f32 {
    measure(text, 13.0, Weight::Bold) + 26.0
}

/// Right-aligned inside the format box, 9 px from its edge.
fn push_segments(items: &mut Vec<Item>, y: f32, cells: &[(Control, String)], measure: Measure) {
    let widths: Vec<f32> = cells.iter().map(|(_, t)| segment_width(t, measure)).collect();
    let total: f32 = widths.iter().sum::<f32>() + SEG_GAP * (cells.len() - 1) as f32;
    let mut x = CONTENT_RIGHT - 9.0 - total;
    for ((control, _), w) in cells.iter().zip(widths) {
        items.push(item(*control, Rect::new(x, y, w, SEG_H), true, 17.0));
        x += w + SEG_GAP;
    }
}

fn place_chips(labels: &[String], start: f32, measure: Measure) -> Vec<Rect> {
    let mut rects = Vec::new();
    let mut x = start;
    for label in labels {
        let w = 51.0 + measure(label, 14.0, Weight::Medium);
        if x + w > CHIP_RIGHT {
            break;
        }
        rects.push(Rect::new(x, 298.0, w, 40.0));
        x += w + 6.0;
    }
    rects
}

/// All outputs with pixel sizes if they fit, else names only, dropping trailing chips that do not fit.
fn chip_rects(outputs: &[Output], measure: Measure) -> (Vec<Rect>, bool) {
    let start = PAD + 55.0 + measure("Specific Output", 14.0, Weight::Bold) + 10.0;
    let full: Vec<String> =
        outputs.iter().map(|o| format!("{} · {}×{}", o.name, o.pixels.0, o.pixels.1)).collect();
    let all = place_chips(&full, start, measure);
    if all.len() == outputs.len() {
        return (all, true);
    }
    let names: Vec<String> = outputs.iter().map(|o| o.name.clone()).collect();
    (place_chips(&names, start, measure), false)
}

/// The field inside a device row that is on: right of the toggle, 9 px from the row's right edge.
fn field_rect(row: Rect) -> Rect {
    Rect::new(row.x + TOGGLE_W, row.y + 7.0, row.w - TOGGLE_W - 9.0, row.h - 14.0)
}

/// A device row is one toggle over the whole row while off, and a toggle plus a field while on.
fn side_items(items: &mut Vec<Item>, on: bool, toggle: Control, field: Control, row: Rect, radius: f32) {
    if on {
        items.push(item(toggle, Rect::new(row.x, row.y, TOGGLE_W, row.h), true, radius));
        items.push(item(field, field_rect(row), true, FIELD_R));
    } else {
        items.push(item(toggle, row, true, radius));
    }
}

/// Pure layout in panel-local coordinates. Painting, hit testing and focus all use this list.
/// `recording` true: the Recording tab shows the status view instead of the setup.
pub fn layout_for(
    page: Page,
    expanded: bool,
    outputs: &[Output],
    has_last_region: bool,
    options: &RecordOptions,
    recording: bool,
    measure: Measure,
) -> Layout {
    let mut items = vec![
        item(Control::Page(Page::Screenshot), Rect::new(PAD, PAD, CONTENT_W / 2.0, 42.0), true, 18.0),
        item(
            Control::Page(Page::Recording),
            Rect::new(PAD + CONTENT_W / 2.0, PAD, CONTENT_W / 2.0, 42.0),
            true,
            18.0,
        ),
    ];
    let mut output_row = None;
    let mut format_box = None;
    let mut chip_pixels = false;
    let mut height = BASE_H;
    match page {
        Page::Screenshot => {
            const GRID: [(Tile, usize, usize); 6] = [
                (Tile::Region, 0, 0),
                (Tile::Fullscreen, 1, 0),
                (Tile::Window, 2, 0),
                (Tile::LastRegion, 0, 1),
                (Tile::Scrolling, 1, 1),
                (Tile::AllOutputs, 2, 1),
            ];
            for (t, col, row) in GRID {
                let rect = tile_rect(col, TILE_ROWS[row], TILE_H);
                items.push(item(Control::Tile(t), rect, tile_enabled(t, has_last_region), 18.0));
            }
            output_row = Some(Rect::new(PAD, 288.0, CONTENT_W, 60.0));
            let (chips, pixels) = chip_rects(outputs, measure);
            chip_pixels = pixels;
            for (i, rect) in chips.into_iter().enumerate() {
                items.push(item(Control::Chip(i), rect, true, 20.0));
            }
        }
        Page::Recording if recording => {
            for (x, c) in BUTTON_XS.into_iter().zip([Control::Pause, Control::Stop, Control::Discard]) {
                items.push(item(c, Rect::new(x, BUTTON_Y, 40.0, 40.0), true, 16.0));
            }
        }
        Page::Recording => {
            for (col, t) in [Tile::Region, Tile::Fullscreen, Tile::Window].into_iter().enumerate() {
                items.push(item(Control::Tile(t), tile_rect(col, TILE_ROWS[0], REC_TILE_H), true, 18.0));
            }
            side_items(&mut items, options.mic, Control::Mic, Control::MicField, MIC_ROW, 18.0);
            side_items(&mut items, options.audio, Control::Audio, Control::AudioField, AUDIO_ROW, 5.0);
            items.push(item(Control::Format, FORMAT_ROW, true, 5.0));
            if expanded {
                format_box = Some(Rect::new(PAD, 350.0, CONTENT_W, 101.0));
                height = BASE_H + EXPANDED_EXTRA;
                let containers = [Container::Mp4, Container::Mkv, Container::Webm]
                    .map(|c| (Control::Container(c), container_label(c).to_string()));
                push_segments(&mut items, 362.0, &containers, measure);
                let fps = [30, 60, 120].map(|f| (Control::Fps(f), f.to_string()));
                push_segments(&mut items, 405.0, &fps, measure);
            }
        }
    }
    Layout { height, items, output_row, format_box, chip_pixels }
}

/// Which entries the open list shows, in order. When `selected` is past the cap it replaces the last row.
fn rows_shown(total: usize, selected: usize, max_rows: usize) -> Vec<usize> {
    let n = total.min(max_rows.max(1));
    let mut rows: Vec<usize> = (0..n).collect();
    if let Some(last) = rows.last_mut()
        && selected >= n
    {
        *last = selected;
    }
    rows
}

fn field_control(side: Side) -> Control {
    match side {
        Side::Mic => Control::MicField,
        Side::Audio => Control::AudioField,
    }
}

fn origin_for(out: &Output, height: f32) -> Point {
    Point { x: (out.rect.w - PANEL_W) / 2.0, y: (out.rect.h - height) / 2.0 }
}

fn target(page: Page) -> f32 {
    match page {
        Page::Screenshot => 0.0,
        Page::Recording => 1.0,
    }
}

fn lighten(c: Color) -> Color {
    let f = |v: u8| (v as f32 * 1.12).min(255.0).round() as u8;
    Color { r: f(c.r), g: f(c.g), b: f(c.b), a: c.a }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color { r: f(a.r, b.r), g: f(a.g, b.g), b: f(a.b, b.b), a: f(a.a, b.a) }
}

fn place(r: Rect, o: Point) -> Rect {
    r.translate(o.x, o.y)
}

/// "MM:SS", or "H:MM:SS" from one hour.
fn elapsed_text(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

/// Whether the status view would look different. The clock only counts whole seconds.
fn visibly_changed(a: Option<&Status>, b: Option<&Status>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => {
            x.elapsed.as_secs() != y.elapsed.as_secs()
                || x.paused != y.paused
                || x.area != y.area
                || x.mic != y.mic
                || x.audio != y.audio
                || x.container != y.container
                || x.fps != y.fps
        }
        (None, None) => false,
        _ => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Mic,
    Audio,
}

/// One row of the open list. `device` None is the system default.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    device: Option<Device>,
    /// What the row shows. It can differ from the device's label, for a device that is not connected.
    label: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Dropdown {
    side: Side,
    entries: Vec<Entry>,
    /// Index into `entries` of the device that is stored in the options.
    selected: usize,
}

#[derive(Clone, Copy, Debug)]
struct Slide {
    from: f32,
    to: f32,
    /// None until the next paint, which is when the slide starts.
    start: Option<Duration>,
}

pub struct Menu {
    pub options: RecordOptions,
    theme: Theme,
    has_last_region: bool,
    measure: fn(&str, f32, Weight) -> f32,
    /// Loads the devices every time a device list opens.
    list_devices: fn() -> Result<Devices, String>,
    /// Re-read on every tick and after a pause.
    read_status: fn() -> Option<Status>,
    toggle_pause: fn() -> Result<(), String>,
    /// Set while a recording runs; the Recording tab then shows the status view.
    status: Option<Status>,
    /// The first Discard press sets it; the next Discard press discards.
    discard_armed: bool,
    outputs: Vec<Output>,
    /// Index into `outputs` of the output that shows the panel.
    active: usize,
    page: Page,
    expanded: bool,
    /// The open device list. While it is open only its rows respond.
    open: Option<Dropdown>,
    /// Set by a press that closed the list, so its release does nothing.
    list_closed: bool,
    hover: Option<Control>,
    pressed: Option<Control>,
    press_outside: bool,
    focus: Option<Control>,
    keyboard_used: bool,
    slide: Option<Slide>,
    /// Highlighter position (0 Screenshot, 1 Recording) at the last paint.
    last_pos: f32,
}

impl Menu {
    /// `has_last_region` false disables that tile. A running recording opens the menu on its status view.
    pub fn new(theme: Theme, options: RecordOptions, has_last_region: bool) -> Self {
        Self::with_measure(
            theme,
            options,
            has_last_region,
            canvas::measure,
            record::status,
            record::toggle_pause,
        )
    }

    fn with_measure(
        theme: Theme,
        options: RecordOptions,
        has_last_region: bool,
        measure: fn(&str, f32, Weight) -> f32,
        read_status: fn() -> Option<Status>,
        toggle_pause: fn() -> Result<(), String>,
    ) -> Self {
        let status = read_status();
        let recording = status.is_some();
        let page = if recording { Page::Recording } else { Page::Screenshot };
        Self {
            options,
            theme,
            has_last_region,
            measure,
            list_devices: audio::list,
            read_status,
            toggle_pause,
            status,
            discard_armed: false,
            outputs: Vec::new(),
            active: 0,
            page,
            expanded: false,
            open: None,
            list_closed: false,
            hover: None,
            pressed: None,
            press_outside: false,
            // Starts on Region without a visible ring, so Enter straight after opening captures a region.
            // A recording starts on Stop instead, with no slide.
            focus: Some(if recording { Control::Stop } else { Control::Tile(Tile::Region) }),
            keyboard_used: false,
            slide: None,
            last_pos: target(page),
        }
    }

    /// The panel's items, plus the rows of the open device list.
    fn layout_now(&self) -> Layout {
        let mut lay = layout_for(
            self.page,
            self.expanded,
            &self.outputs,
            self.has_last_region,
            &self.options,
            self.status.is_some(),
            &self.measure,
        );
        let geometry = self.drop_geometry(&lay);
        if let Some((_, rows)) = geometry {
            for (i, rect) in rows {
                lay.items.push(item(Control::Choice(i), rect, true, CHOICE_R));
            }
        }
        lay
    }

    /// The open list's box and its visible rows (entry index, rect), in panel-local coordinates.
    /// The list sits under its field and stops 8 px above the bottom of the output.
    fn drop_geometry(&self, lay: &Layout) -> Option<(Rect, Vec<(usize, Rect)>)> {
        let drop = self.open.as_ref()?;
        let f = lay.items.iter().find(|i| i.control == field_control(drop.side))?.rect;
        let out = self.outputs.get(self.active)?;
        let o = origin_for(out, lay.height);
        let top = f.y + f.h + DROP_GAP;
        let bottom = out.rect.h - o.y - DROP_MARGIN;
        let max_rows = ((bottom - top - 2.0 * DROP_PAD) / DROP_ROW_H).floor().max(1.0) as usize;
        let shown = rows_shown(drop.entries.len(), drop.selected, max_rows);
        let boxr = Rect::new(f.x, top, f.w, 2.0 * DROP_PAD + shown.len() as f32 * DROP_ROW_H);
        let rows: Vec<(usize, Rect)> = shown
            .into_iter()
            .enumerate()
            .map(|(k, i)| {
                let y = top + DROP_PAD + k as f32 * DROP_ROW_H;
                (i, Rect::new(f.x + DROP_PAD, y, f.w - 2.0 * DROP_PAD, DROP_ROW_H))
            })
            .collect();
        Some((boxr, rows))
    }

    fn origin(&self, lay: &Layout) -> Point {
        self.outputs.get(self.active).map_or(Point::default(), |o| origin_for(o, lay.height))
    }

    /// While a list is open only its rows can be hit, hovered or focused.
    fn reachable(&self, i: &Item) -> bool {
        i.enabled && (self.open.is_none() || matches!(i.control, Control::Choice(_)))
    }

    fn hit(&self, lay: &Layout, o: Point, local: Point) -> Option<Control> {
        lay.items.iter().find(|i| self.reachable(i) && place(i.rect, o).contains(local)).map(|i| i.control)
    }

    fn set_hover(&mut self, hit: Option<Control>) -> Flow<MenuAction> {
        if hit == self.hover {
            return Flow::Idle;
        }
        self.hover = hit;
        Flow::Redraw
    }

    fn fill(&self, c: Control, base: Color) -> Color {
        if self.hover == Some(c) { lighten(base) } else { base }
    }

    fn focus_ring(&self, c: &mut Canvas, item: &Item, r: Rect) {
        if self.keyboard_used && item.enabled && self.focus == Some(item.control) {
            c.stroke_rect(r.inset(1.0), (item.radius - 1.0).max(0.0), 2.0, self.theme.text);
        }
    }

    fn action(&self, t: Tile) -> Option<MenuAction> {
        let name = self.outputs.get(self.active).map(|o| o.name.clone()).unwrap_or_default();
        match (self.page, t) {
            (Page::Screenshot, Tile::Region) => Some(MenuAction::ShotRegion),
            (Page::Screenshot, Tile::Fullscreen) => Some(MenuAction::ShotFullscreen(name)),
            (Page::Screenshot, Tile::Window) => Some(MenuAction::ShotWindow),
            (Page::Screenshot, Tile::LastRegion) => Some(MenuAction::ShotLastRegion),
            (Page::Screenshot, Tile::AllOutputs) => Some(MenuAction::ShotAllOutputs),
            (Page::Recording, Tile::Region) => Some(MenuAction::RecordRegion),
            (Page::Recording, Tile::Fullscreen) => Some(MenuAction::RecordFullscreen(name)),
            (Page::Recording, Tile::Window) => Some(MenuAction::RecordWindow),
            _ => None,
        }
    }

    fn select_page(&mut self, p: Page) -> Flow<MenuAction> {
        if p == self.page {
            return Flow::Idle;
        }
        self.page = p;
        self.expanded = false;
        self.open = None;
        self.slide = Some(Slide { from: self.last_pos, to: target(p), start: None });
        self.settle_focus();
        Flow::Redraw
    }

    /// Any activation other than a second Discard disarms Discard.
    fn activate(&mut self, c: Control) -> Flow<MenuAction> {
        let disarm = std::mem::take(&mut self.discard_armed);
        if disarm && c == Control::Discard {
            return Flow::Done(MenuAction::DiscardRecording);
        }
        let flow = self.activate_control(c);
        if disarm && flow == Flow::Idle { Flow::Redraw } else { flow }
    }

    fn activate_control(&mut self, c: Control) -> Flow<MenuAction> {
        match c {
            Control::Page(p) => self.select_page(p),
            Control::Tile(t) => self.action(t).map_or(Flow::Idle, Flow::Done),
            Control::Chip(i) => match self.outputs.get(i) {
                Some(o) => Flow::Done(MenuAction::ShotOutput(o.name.clone())),
                None => Flow::Idle,
            },
            Control::Mic => {
                self.options.mic = !self.options.mic;
                if !self.options.mic {
                    self.close_if_open(Side::Mic);
                }
                self.settle_focus();
                Flow::Redraw
            }
            Control::Audio => {
                self.options.audio = !self.options.audio;
                if !self.options.audio {
                    self.close_if_open(Side::Audio);
                }
                self.settle_focus();
                Flow::Redraw
            }
            Control::MicField => self.open_list(Side::Mic),
            Control::AudioField => self.open_list(Side::Audio),
            Control::Choice(i) => self.pick(i),
            Control::Format => {
                self.expanded = !self.expanded;
                Flow::Redraw
            }
            Control::Container(ct) => {
                self.options.container = ct;
                Flow::Redraw
            }
            Control::Fps(f) => {
                self.options.fps = f;
                Flow::Redraw
            }
            Control::Pause => {
                if let Err(e) = (self.toggle_pause)() {
                    eprintln!("skreenshot: {e}");
                }
                self.sync();
                Flow::Redraw
            }
            Control::Stop => Flow::Done(MenuAction::StopRecording),
            Control::Discard => {
                self.discard_armed = true;
                Flow::Redraw
            }
        }
    }

    /// Re-reads the status. Returns whether the view looks different. Starting or ending a recording
    /// changes the layout, so it also closes the open list or disarms Discard and settles focus.
    fn sync(&mut self) -> bool {
        let next = (self.read_status)();
        let changed = visibly_changed(self.status.as_ref(), next.as_ref());
        let (was, is) = (self.status.is_some(), next.is_some());
        self.status = next;
        match (was, is) {
            (true, false) => {
                self.discard_armed = false;
                self.settle_focus();
                true
            }
            (false, true) => {
                self.open = None;
                self.expanded = false;
                self.settle_focus();
                true
            }
            _ => changed,
        }
    }

    /// Loads the devices, then opens the list with the default entry first and the chosen one selected.
    fn open_list(&mut self, side: Side) -> Flow<MenuAction> {
        let devices = match (self.list_devices)() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("skreenshot: {e}");
                Devices::default()
            }
        };
        let (default_label, list, chosen) = match side {
            Side::Mic => ("Default Microphone", devices.inputs, self.options.mic_device.clone()),
            Side::Audio => ("Default Output", devices.outputs, self.options.audio_device.clone()),
        };
        let mut entries = vec![Entry { device: None, label: default_label.to_string() }];
        entries.extend(list.into_iter().map(|d| Entry { label: d.label.clone(), device: Some(d) }));
        let selected = match chosen {
            None => 0,
            Some(d) => match entries.iter().position(|e| e.device.as_ref().is_some_and(|x| x.id == d.id)) {
                Some(i) => i,
                None => {
                    entries.push(Entry { label: format!("{} (not connected)", d.label), device: Some(d) });
                    entries.len() - 1
                }
            },
        };
        self.expanded = false;
        self.open = Some(Dropdown { side, entries, selected });
        self.focus = Some(Control::Choice(selected));
        Flow::Redraw
    }

    /// Stores the entry's device, closes the list and returns focus to its field.
    fn pick(&mut self, i: usize) -> Flow<MenuAction> {
        let Some(drop) = &self.open else { return Flow::Idle };
        let Some(choice) = drop.entries.get(i).map(|e| e.device.clone()) else { return Flow::Idle };
        match drop.side {
            Side::Mic => self.options.mic_device = choice,
            Side::Audio => self.options.audio_device = choice,
        }
        self.close_list();
        Flow::Redraw
    }

    fn close_list(&mut self) {
        if let Some(d) = self.open.take() {
            self.focus = Some(field_control(d.side));
        }
    }

    fn close_if_open(&mut self, side: Side) {
        if self.open.as_ref().is_some_and(|d| d.side == side) {
            self.close_list();
        }
    }

    /// If the focused control no longer exists, moves focus to its row's toggle or to the first control.
    fn settle_focus(&mut self) {
        let lay = self.layout_now();
        let live = |c: Control| lay.items.iter().any(|i| i.control == c && self.reachable(i));
        let Some(f) = self.focus else { return };
        if live(f) {
            return;
        }
        let next = match f {
            Control::MicField if live(Control::Mic) => Some(Control::Mic),
            Control::AudioField if live(Control::Audio) => Some(Control::Audio),
            _ => lay.items.iter().find(|i| self.reachable(i)).map(|i| i.control),
        };
        self.focus = next;
    }

    fn key(&mut self, k: Key, mods: Mods) -> Flow<MenuAction> {
        // The first Tab or arrow only shows the focus ring, on the Region tile; the next one moves.
        let navigation = matches!(k, Key::Tab | Key::BackTab | Key::Left | Key::Right | Key::Up | Key::Down);
        if navigation && !self.keyboard_used {
            self.keyboard_used = true;
            return Flow::Redraw;
        }
        match k {
            Key::Escape => {
                if std::mem::take(&mut self.discard_armed) {
                    Flow::Redraw
                } else if self.open.is_some() {
                    self.close_list();
                    Flow::Redraw
                } else {
                    Flow::Cancel
                }
            }
            Key::Tab => self.step_focus(mods.shift),
            Key::BackTab => self.step_focus(true),
            Key::Left => self.arrow(-1.0, 0.0),
            Key::Right => self.arrow(1.0, 0.0),
            Key::Up => self.arrow(0.0, -1.0),
            Key::Down => self.arrow(0.0, 1.0),
            Key::Enter | Key::Space => match self.focus {
                Some(c) => self.activate(c),
                None => Flow::Idle,
            },
            Key::Char(_) => Flow::Idle,
        }
    }

    fn step_focus(&mut self, backward: bool) -> Flow<MenuAction> {
        let lay = self.layout_now();
        let order: Vec<Control> = lay.items.iter().filter(|i| self.reachable(i)).map(|i| i.control).collect();
        let n = order.len();
        if n == 0 {
            return Flow::Idle;
        }
        let cur = self.focus.and_then(|f| order.iter().position(|c| *c == f));
        let next = match (cur, backward) {
            (None, false) => 0,
            (None, true) => n - 1,
            (Some(i), false) => (i + 1) % n,
            (Some(i), true) => (i + n - 1) % n,
        };
        self.focus = Some(order[next]);
        Flow::Redraw
    }

    /// Moves focus to the nearest reachable control whose centre lies in the given direction.
    fn arrow(&mut self, sx: f32, sy: f32) -> Flow<MenuAction> {
        let lay = self.layout_now();
        let Some(cur) = self.focus.and_then(|f| lay.items.iter().find(|i| i.control == f)).copied() else {
            let first = lay.items.iter().find(|i| self.reachable(i)).map(|i| i.control);
            self.focus = first;
            return Flow::Redraw;
        };
        let from = cur.rect.center();
        let best = lay
            .items
            .iter()
            .filter(|i| self.reachable(i) && i.control != cur.control)
            .filter_map(|i| {
                let c = i.rect.center();
                let (dx, dy) = (c.x - from.x, c.y - from.y);
                let along = dx * sx + dy * sy;
                let across = if sx != 0.0 { dy.abs() } else { dx.abs() };
                (along > 0.0).then_some((i.control, along + 2.0 * across))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((c, _)) => {
                self.focus = Some(c);
                Flow::Redraw
            }
            None => Flow::Idle,
        }
    }

    fn is_active(&self, on: &Output) -> bool {
        self.outputs.get(self.active).is_some_and(|o| o.name == on.name)
    }

    /// Advances the highlighter and returns its position in 0..=1.
    fn slide_pos(&mut self, now: Duration) -> f32 {
        let Some(s) = self.slide else {
            self.last_pos = target(self.page);
            return self.last_pos;
        };
        let start = s.start.unwrap_or(now);
        let t = (now.saturating_sub(start).as_secs_f32() / SLIDE_SECS).min(1.0);
        let pos = s.from + (s.to - s.from) * (1.0 - (1.0 - t).powi(3));
        self.slide = (t < 1.0).then_some(Slide { start: Some(start), ..s });
        self.last_pos = pos;
        pos
    }

    fn paint_tabs(&self, c: &mut Canvas, o: Point, pos: f32, lay: &Layout) {
        let th = &self.theme;
        let track = place(Rect::new(PAD, PAD, CONTENT_W, 42.0), o);
        let track_fill = if matches!(self.hover, Some(Control::Page(_))) {
            lighten(th.container_high)
        } else {
            th.container_high
        };
        c.round_rect(track, [21.0; 4], track_fill);
        // While recording, the pill slides from primary to error as the Recording tab is reached.
        let recording = self.status.is_some();
        let hl = Rect::new(track.x + 3.0 + 235.0 * pos, track.y + 3.0, 235.0, 36.0);
        let pill = if recording { mix(th.primary, th.error, pos) } else { th.primary };
        c.round_rect(hl, [18.0; 4], pill);
        let rec_label = if recording { "Recording..." } else { "Screen Recording" };
        let rec_on = if recording { th.on_error } else { th.on_primary };
        let tabs = [
            (Page::Screenshot, Icon::Camera, "Screenshot", 1.0 - pos, th.on_primary),
            (Page::Recording, Icon::Video, rec_label, pos, rec_on),
        ];
        for (page, icon, text, sel, on) in tabs {
            let color = mix(th.text_variant, on, sel);
            let weight = if sel >= 0.5 { Weight::Bold } else { Weight::Medium };
            let half = lay
                .items
                .iter()
                .find(|i| i.control == Control::Page(page))
                .map_or(track, |i| place(i.rect, o));
            let group = 26.0 + (self.measure)(text, 14.0, weight);
            let left = half.x + (half.w - group) / 2.0;
            let cy = half.y + half.h / 2.0;
            c.icon(icon, Point { x: left + 9.0, y: cy }, 18.0, color, false);
            c.text(text, left + 26.0, cy, 14.0, weight, color);
            if let Some(i) = lay.items.iter().find(|i| i.control == Control::Page(page)) {
                self.focus_ring(c, i, half);
            }
        }
    }

    fn paint_tile(&self, c: &mut Canvas, item: &Item, o: Point, t: Tile) {
        let th = &self.theme;
        let r = place(item.rect, o);
        c.round_rect(r, [18.0; 4], self.fill(item.control, th.container_high));
        let top = r.y + (r.h - 70.0) / 2.0;
        let circle = Rect::new(r.x + (r.w - 42.0) / 2.0, top, 42.0, 42.0);
        c.round_rect(circle, [21.0; 4], th.container_highest);
        let (icon, label) = tile_look(t);
        let fg = if item.enabled { th.text } else { th.text.alpha(97) };
        c.icon(icon, circle.center(), 22.0, fg, false);
        c.text_centered(label, Point { x: r.center().x, y: top + 61.0 }, 14.0, Weight::Medium, fg);
        self.focus_ring(c, item, r);
    }

    fn paint_chip(&self, c: &mut Canvas, item: &Item, o: Point, i: usize, pixels: bool) {
        let Some(out) = self.outputs.get(i) else { return };
        let th = &self.theme;
        let r = place(item.rect, o);
        c.round_rect(r, [20.0; 4], self.fill(item.control, th.container_highest));
        c.icon(Icon::Monitor, Point { x: r.x + 21.5, y: r.center().y }, 15.0, th.primary, false);
        let label = if pixels {
            format!("{} · {}×{}", out.name, out.pixels.0, out.pixels.1)
        } else {
            out.name.clone()
        };
        c.text(&label, r.x + 37.0, r.center().y, 14.0, Weight::Medium, th.text);
        self.focus_ring(c, item, r);
    }

    fn paint_output_row(&self, c: &mut Canvas, row: Rect) {
        let th = &self.theme;
        c.round_rect(row, [18.0; 4], th.container_high);
        let circle = Rect::new(row.x + 13.0, row.y + 14.0, 32.0, 32.0);
        c.round_rect(circle, [16.0; 4], th.secondary_container);
        c.icon(Icon::Monitor, circle.center(), 17.0, th.on_secondary_container, false);
        c.text("Specific Output", row.x + 55.0, row.center().y, 14.0, Weight::Bold, th.text);
    }

    /// The round toggle, and the row behind it. The row is always the full row, even when the toggle is only its left part.
    fn paint_side(&self, c: &mut Canvas, item: &Item, o: Point, side: Side) {
        let th = &self.theme;
        let (row, radii, icon, on, off_text) = match side {
            Side::Mic => (MIC_ROW, [18.0, 18.0, 5.0, 5.0], Icon::Mic, self.options.mic, "Microphone · Off"),
            Side::Audio => (AUDIO_ROW, [5.0; 4], Icon::Speaker, self.options.audio, "Audio · Off"),
        };
        let r = place(row, o);
        c.round_rect(r, radii, self.fill(item.control, th.container_high));
        let circle = Rect::new(r.x + 7.0, r.y + (r.h - 44.0) / 2.0, 44.0, 44.0);
        let (cfill, ifg) =
            if on { (th.primary, th.on_primary) } else { (th.container_highest, th.text_variant) };
        c.round_rect(circle, [22.0; 4], cfill);
        c.icon(icon, circle.center(), 20.0, ifg, !on);
        if !on {
            c.text(off_text, r.x + 69.0, r.center().y, 14.0, Weight::Medium, th.text_variant);
        }
        self.focus_ring(c, item, place(item.rect, o));
    }

    fn field_label(&self, side: Side) -> String {
        match side {
            Side::Mic => self
                .options
                .mic_device
                .as_ref()
                .map_or_else(|| "Default Microphone".to_string(), |d| d.label.clone()),
            Side::Audio => self
                .options
                .audio_device
                .as_ref()
                .map_or_else(|| "Default Output".to_string(), |d| d.label.clone()),
        }
    }

    /// The pill that shows the chosen device. Its outline turns primary while the list is open.
    fn paint_field(&self, c: &mut Canvas, item: &Item, o: Point, side: Side) {
        let th = &self.theme;
        let r = place(item.rect, o);
        let open = self.open.as_ref().is_some_and(|d| d.side == side);
        let (color, width) = if open { (th.primary, 2.0) } else { (th.text_variant.alpha(110), 1.0) };
        c.stroke_rect(r, FIELD_R, width, color);
        // Room for the label: 16 px left padding, then the arrow (9 px either side of its centre) and 8 px of gap.
        let text = canvas::ellipsize(&self.field_label(side), 14.0, Weight::Medium, r.w - 53.0);
        c.text(&text, r.x + 16.0, r.center().y, 14.0, Weight::Medium, th.text);
        let arrow = if open { Icon::ArrowUp } else { Icon::ArrowDown };
        c.icon(arrow, Point { x: r.x + r.w - 20.0, y: r.center().y }, 18.0, th.text, false);
        self.focus_ring(c, item, r);
    }

    fn paint_format(&self, c: &mut Canvas, item: &Item, o: Point, row: Rect) {
        let th = &self.theme;
        let r = place(row, o);
        let radii = if self.expanded { [5.0; 4] } else { [5.0, 5.0, 18.0, 18.0] };
        c.round_rect(r, radii, self.fill(item.control, th.container_high));
        c.icon(Icon::Movie, Point { x: r.x + 23.0, y: r.center().y }, 18.0, th.primary, false);
        c.text("Output Format", r.x + 42.0, r.center().y, 14.0, Weight::Medium, th.text_variant);
        let text = format!("{} · {} FPS", container_label(self.options.container), self.options.fps);
        let tw = (self.measure)(&text, 13.0, Weight::Bold);
        let pw = 48.0 + tw;
        let pill = Rect::new(r.x + r.w - 9.0 - pw, r.y + 9.0, pw, 30.0);
        c.round_rect(pill, [15.0; 4], th.secondary_container);
        c.text(&text, pill.x + 14.0, pill.center().y, 13.0, Weight::Bold, th.on_secondary_container);
        let arrow = if self.expanded { Icon::ArrowUp } else { Icon::ArrowDown };
        c.icon(
            arrow,
            Point { x: pill.x + 29.0 + tw, y: pill.center().y },
            18.0,
            th.on_secondary_container,
            false,
        );
        self.focus_ring(c, item, r);
    }

    fn paint_segment(&self, c: &mut Canvas, item: &Item, o: Point, label: &str, selected: bool) {
        let th = &self.theme;
        let r = place(item.rect, o);
        let (fill, text, weight, radius) = if selected {
            (th.primary, th.on_primary, Weight::Bold, 17.0)
        } else {
            (th.container_highest, th.text_variant, Weight::Medium, 6.0)
        };
        c.round_rect(r, [radius; 4], self.fill(item.control, fill));
        c.text_centered(label, r.center(), 13.0, weight, text);
        self.focus_ring(c, item, r);
    }

    /// The red card with the elapsed time, and the info box under it. The buttons are drawn by `paint_content`.
    fn paint_status(&self, c: &mut Canvas, o: Point, st: &Status) {
        let th = &self.theme;
        c.round_rect(place(STATUS_CARD, o), [18.0, 18.0, 5.0, 5.0], th.error_container);
        let label = if self.discard_armed {
            "PRESS AGAIN TO DISCARD"
        } else if st.paused {
            "PAUSED"
        } else {
            "RECORDING"
        };
        let time = (!self.discard_armed).then(|| elapsed_text(st.elapsed));
        let label_w = (self.measure)(label, 14.0, Weight::Bold);
        let time_w = time.as_ref().map_or(0.0, |t| 10.0 + (self.measure)(t, 22.0, Weight::Bold));
        let total = 9.0 + 8.0 + label_w + time_w;
        let x = o.x + PAD + (CONTENT_W - total) / 2.0;
        let cy = o.y + 115.0;
        c.round_rect(Rect::new(x, cy - 4.5, 9.0, 9.0), [4.5; 4], th.error);
        c.text(label, x + 17.0, cy, 14.0, Weight::Bold, th.error);
        if let Some(t) = time {
            c.text(&t, x + 17.0 + label_w + 10.0, cy, 22.0, Weight::Bold, WHITE);
        }

        c.round_rect(place(STATUS_INFO, o), [5.0, 5.0, 18.0, 18.0], th.container_high);
        let rows = [
            (236.0, Icon::Window, th.primary, "Display", Some(st.area.clone()), false),
            (265.0, Icon::Mic, th.text_variant, "Microphone", st.mic.clone(), st.mic.is_none()),
            (293.0, Icon::Speaker, th.text_variant, "Audio", st.audio.clone(), st.audio.is_none()),
            (
                321.0,
                Icon::Movie,
                th.primary,
                "Output Format",
                Some(format!("{} · {} FPS", container_label(st.container), st.fps)),
                false,
            ),
        ];
        for (row_y, icon, color, label, value, slashed) in rows {
            let cy = o.y + row_y;
            c.icon(icon, Point { x: o.x + 33.0, y: cy }, 16.0, color, slashed);
            c.text(label, o.x + 47.0, cy, 14.0, Weight::Medium, th.text_variant);
            let (value, vcolor) = match value {
                Some(v) => (v, th.text),
                None => ("Off".to_string(), th.text_variant),
            };
            let text = canvas::ellipsize(&value, 14.0, Weight::Medium, 300.0);
            let w = (self.measure)(&text, 14.0, Weight::Medium);
            c.text(&text, o.x + 476.0 - w, cy, 14.0, Weight::Medium, vcolor);
        }
    }

    /// Pause, Stop and Discard. Discard turns white and red once armed.
    fn paint_button(&self, c: &mut Canvas, item: &Item, o: Point) {
        let r = place(item.rect, o);
        let th = &self.theme;
        let (fill, fg, icon) = match item.control {
            Control::Pause => {
                let paused = self.status.as_ref().is_some_and(|s| s.paused);
                let icon = if paused { Icon::Play } else { Icon::Pause };
                (th.primary, th.surface, icon)
            }
            Control::Stop => (th.error, th.surface, Icon::Stop),
            _ if self.discard_armed => (WHITE, th.error_container, Icon::Close),
            _ => (th.text_variant.alpha(41), th.text_variant, Icon::Close),
        };
        c.round_rect(r, [16.0; 4], self.fill(item.control, fill));
        c.icon(icon, r.center(), 20.0, fg, false);
        self.focus_ring(c, item, r);
    }

    fn paint_content(&self, c: &mut Canvas, o: Point, lay: &Layout) {
        let th = &self.theme;
        if let Some(row) = lay.output_row {
            self.paint_output_row(c, place(row, o));
        }
        if let Some(b) = lay.format_box {
            let b = place(b, o);
            c.round_rect(b, [5.0, 5.0, 18.0, 18.0], th.container_high);
            c.text("Container", b.x + 14.0, b.y + 29.0, 13.0, Weight::Medium, th.text_variant);
            c.text("Frame rate", b.x + 14.0, b.y + 72.0, 13.0, Weight::Medium, th.text_variant);
        }
        for item in &lay.items {
            match item.control {
                Control::Tile(t) => self.paint_tile(c, item, o, t),
                Control::Chip(i) => self.paint_chip(c, item, o, i, lay.chip_pixels),
                Control::Mic => self.paint_side(c, item, o, Side::Mic),
                Control::Audio => self.paint_side(c, item, o, Side::Audio),
                Control::MicField => self.paint_field(c, item, o, Side::Mic),
                Control::AudioField => self.paint_field(c, item, o, Side::Audio),
                Control::Format => self.paint_format(c, item, o, FORMAT_ROW),
                Control::Container(ct) => {
                    let sel = self.options.container == ct;
                    self.paint_segment(c, item, o, container_label(ct), sel);
                }
                Control::Fps(f) => {
                    self.paint_segment(c, item, o, &f.to_string(), self.options.fps == f);
                }
                Control::Pause | Control::Stop | Control::Discard => self.paint_button(c, item, o),
                Control::Page(_) | Control::Choice(_) => {}
            }
        }
    }

    /// The open device list, drawn last so it can extend below the panel.
    fn paint_dropdown(&self, c: &mut Canvas, o: Point, lay: &Layout) {
        let (Some(drop), Some((boxr, rows))) = (self.open.as_ref(), self.drop_geometry(lay)) else {
            return;
        };
        let th = &self.theme;
        c.round_rect(place(boxr, o), [18.0; 4], th.container_highest);
        c.stroke_rect(place(boxr, o), 18.0, 1.0, th.text_variant.alpha(110));
        for (i, row) in rows {
            let r = place(row, o);
            let selected = i == drop.selected;
            let hovered = self.hover == Some(Control::Choice(i));
            let (text, weight) = if selected {
                c.round_rect(r, [CHOICE_R; 4], th.primary);
                (th.on_primary, Weight::Bold)
            } else {
                if hovered {
                    c.round_rect(r, [CHOICE_R; 4], th.container_high);
                }
                (th.text, Weight::Medium)
            };
            let label = canvas::ellipsize(&drop.entries[i].label, 14.0, weight, r.w - 28.0);
            c.text(&label, r.x + 14.0, r.center().y, 14.0, weight, text);
            if let Some(it) = lay.items.iter().find(|x| x.control == Control::Choice(i)) {
                self.focus_ring(c, it, r);
            }
        }
    }

    fn release(&mut self, lay: &Layout, o: Point, local: Point, panel: Rect) -> Flow<MenuAction> {
        let pressed = self.pressed.take();
        let outside = std::mem::take(&mut self.press_outside);
        if std::mem::take(&mut self.list_closed) {
            return Flow::Idle;
        }
        if outside && !panel.contains(local) {
            return Flow::Cancel;
        }
        match (pressed, self.hit(lay, o, local)) {
            (Some(a), Some(b)) if a == b => self.activate(a),
            _ => Flow::Idle,
        }
    }

    /// A press while a list is open: a row is pressed, the list's padding does nothing, and anything else closes the list.
    fn press_while_open(&mut self, lay: &Layout, o: Point, l: Point) -> Flow<MenuAction> {
        self.press_outside = false;
        let hit = self.hit(lay, o, l);
        if hit.is_some() {
            self.pressed = hit;
            self.focus = hit;
            return self.set_hover(hit);
        }
        self.pressed = None;
        let on_box = self.drop_geometry(lay).is_some_and(|(b, _)| place(b, o).contains(l));
        if on_box {
            return self.set_hover(None);
        }
        self.close_list();
        self.list_closed = true;
        self.hover = None;
        Flow::Redraw
    }

    fn handle(&mut self, event: Event) -> Flow<MenuAction> {
        let lay = self.layout_now();
        let o = self.origin(&lay);
        let out = self.outputs[self.active].rect;
        let local = |p: Point| Point { x: p.x - out.x, y: p.y - out.y };
        let panel = Rect::new(o.x, o.y, PANEL_W, lay.height);
        match event {
            Event::Motion(p) => {
                let hit = self.hit(&lay, o, local(p));
                self.set_hover(hit)
            }
            Event::Leave => self.set_hover(None),
            Event::Press(p) => {
                let l = local(p);
                if self.open.is_some() {
                    return self.press_while_open(&lay, o, l);
                }
                self.pressed = self.hit(&lay, o, l);
                if let Some(c) = self.pressed {
                    self.focus = Some(c);
                }
                self.press_outside = !panel.contains(l);
                let hit = self.pressed;
                self.set_hover(hit)
            }
            Event::Release(p) => self.release(&lay, o, local(p), panel),
            Event::Key(k, mods) => self.key(k, mods),
            Event::Mods(_) => Flow::Idle,
        }
    }
}

impl Screen for Menu {
    type Out = MenuAction;

    fn outputs(&mut self, outputs: &[Output]) {
        let keep = self.outputs.get(self.active).map(|o| o.name.clone());
        self.outputs = outputs.to_vec();
        self.active = keep.and_then(|n| self.outputs.iter().position(|o| o.name == n)).unwrap_or(0);
        self.hover = None;
        self.pressed = None;
    }

    fn event(&mut self, on: &Output, event: Event) -> Flow<MenuAction> {
        let Some(idx) = self.outputs.iter().position(|o| o.name == on.name) else {
            return Flow::Idle;
        };
        let switched = idx != self.active;
        if switched {
            self.active = idx;
            self.hover = None;
            self.pressed = None;
        }
        let flow = self.handle(event);
        if switched && matches!(flow, Flow::Idle) { Flow::Redraw } else { flow }
    }

    fn paint(&mut self, on: &Output, canvas: &mut Canvas, now: Duration) -> bool {
        canvas.clear(DIM);
        if !self.is_active(on) {
            return false;
        }
        let pos = self.slide_pos(now);
        let me: &Menu = self;
        let lay = me.layout_now();
        let o = origin_for(on, lay.height);
        canvas.round_rect(place(Rect::new(0.0, 0.0, PANEL_W, lay.height), o), [PANEL_R; 4], me.theme.surface);
        me.paint_tabs(canvas, o, pos, &lay);
        if let Some(st) = me.status.as_ref().filter(|_| me.page == Page::Recording) {
            me.paint_status(canvas, o, st);
        }
        me.paint_content(canvas, o, &lay);
        me.paint_dropdown(canvas, o, &lay);
        self.slide.is_some()
    }

    fn tick(&mut self) -> Flow<MenuAction> {
        if self.sync() { Flow::Redraw } else { Flow::Idle }
    }

    fn cursor(&self) -> Cursor {
        if self.hover.is_some() { Cursor::Pointer } else { Cursor::Default }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(text: &str, _size: f32, _weight: Weight) -> f32 {
        text.chars().count() as f32 * 7.0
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

    fn out(name: &str) -> Output {
        Output { name: name.into(), rect: Rect::new(0.0, 0.0, 900.0, 620.0), pixels: (1920, 1080) }
    }

    fn dev(id: &str, label: &str) -> Device {
        Device { id: id.into(), label: label.into() }
    }

    fn devices() -> Devices {
        Devices {
            inputs: vec![
                dev("alsa_input.usb", "Usb Audio Device Mono"),
                dev("alsa_input.pci", "Built-in Analog"),
            ],
            outputs: vec![
                dev("alsa_output.pci.monitor", "Monitor of Built-in Audio"),
                dev("alsa_output.usb.monitor", "Monitor of USB Speakers"),
            ],
        }
    }

    fn fake_list() -> Result<Devices, String> {
        Ok(devices())
    }

    fn failing_list() -> Result<Devices, String> {
        Err("gpu-screen-recorder failed: boom".to_string())
    }

    fn many_list() -> Result<Devices, String> {
        let inputs = (0..9).map(|i| dev(&format!("alsa_input.{i}"), &format!("Mic {i}"))).collect();
        Ok(Devices { inputs, outputs: Vec::new() })
    }

    fn no_status() -> Option<Status> {
        None
    }

    fn running_status() -> Option<Status> {
        Some(sample(false))
    }

    fn no_toggle() -> Result<(), String> {
        Ok(())
    }

    fn sample(paused: bool) -> Status {
        Status {
            elapsed: Duration::from_secs(754),
            paused,
            area: "682 × 468".into(),
            mic: None,
            audio: None,
            container: Container::Mp4,
            fps: 60,
        }
    }

    fn menu(has_last: bool) -> Menu {
        let mut m =
            Menu::with_measure(theme(), RecordOptions::default(), has_last, fake, no_status, no_toggle);
        m.outputs(&[out("eDP-1")]);
        m
    }

    /// A menu that starts while a recording runs.
    fn running_menu() -> Menu {
        let mut m =
            Menu::with_measure(theme(), RecordOptions::default(), true, fake, running_status, no_toggle);
        m.outputs(&[out("eDP-1")]);
        m
    }

    /// A Recording-tab menu whose device list is the fake one.
    fn recording_menu() -> Menu {
        let mut m = menu(true);
        m.select_page(Page::Recording);
        m.list_devices = fake_list;
        m
    }

    fn lay(page: Page, expanded: bool, outputs: &[Output], has_last: bool) -> Layout {
        layout_for(page, expanded, outputs, has_last, &RecordOptions::default(), false, &fake)
    }

    fn has(m: &Menu, c: Control) -> bool {
        m.layout_now().items.iter().any(|i| i.control == c)
    }

    fn choices(m: &Menu) -> Vec<Control> {
        m.layout_now()
            .items
            .iter()
            .filter(|i| matches!(i.control, Control::Choice(_)))
            .map(|i| i.control)
            .collect()
    }

    fn labels(m: &Menu) -> Vec<String> {
        m.open.as_ref().expect("list is open").entries.iter().map(|e| e.label.clone()).collect()
    }

    fn center_of(m: &Menu, c: Control) -> Point {
        let l = m.layout_now();
        let o = m.origin(&l);
        let it = l.items.iter().find(|i| i.control == c).expect("control exists");
        place(it.rect, o).center()
    }

    fn click(m: &mut Menu, at: Point) -> Flow<MenuAction> {
        let o = out("eDP-1");
        m.event(&o, Event::Press(at));
        m.event(&o, Event::Release(at))
    }

    fn click_control(m: &mut Menu, c: Control) -> Flow<MenuAction> {
        let at = center_of(m, c);
        click(m, at)
    }

    fn tab_key(m: &mut Menu, shift: bool) -> Flow<MenuAction> {
        m.event(&out("eDP-1"), Event::Key(Key::Tab, Mods { ctrl: false, shift }))
    }

    fn key(m: &mut Menu, k: Key) -> Flow<MenuAction> {
        m.event(&out("eDP-1"), Event::Key(k, Mods::default()))
    }

    fn enabled_controls(m: &Menu) -> Vec<Control> {
        m.layout_now().items.iter().filter(|i| i.enabled).map(|i| i.control).collect()
    }

    #[test]
    fn panel_heights() {
        let o = [out("eDP-1")];
        assert_eq!(lay(Page::Screenshot, false, &o, true).height, 361.0);
        assert_eq!(lay(Page::Recording, false, &o, true).height, 361.0);
        assert_eq!(lay(Page::Recording, true, &o, true).height, 464.0);
    }

    #[test]
    fn tiles_are_equal_and_span_content() {
        let o = [out("eDP-1")];
        for (page, h) in [(Page::Screenshot, 101.0), (Page::Recording, 105.0)] {
            let l = lay(page, false, &o, true);
            let tiles: Vec<Rect> =
                l.items.iter().filter(|i| matches!(i.control, Control::Tile(_))).map(|i| i.rect).collect();
            assert!(tiles.iter().all(|r| (r.w - TILE_W).abs() < 1e-3 && r.h == h));
            let left = tiles.iter().map(|r| r.x).fold(f32::MAX, f32::min);
            let right = tiles.iter().map(|r| r.x + r.w).fold(f32::MIN, f32::max);
            assert_eq!(left, PAD);
            assert!((right - CONTENT_RIGHT).abs() < 1e-3);
        }
    }

    #[test]
    fn clicking_tiles_fires_actions() {
        let mut m = menu(true);
        assert_eq!(click_control(&mut m, Control::Tile(Tile::Region)), Flow::Done(MenuAction::ShotRegion));
        assert_eq!(
            click_control(&mut m, Control::Tile(Tile::Fullscreen)),
            Flow::Done(MenuAction::ShotFullscreen("eDP-1".into()))
        );
        assert_eq!(click_control(&mut m, Control::Tile(Tile::Window)), Flow::Done(MenuAction::ShotWindow));
        assert_eq!(
            click_control(&mut m, Control::Tile(Tile::LastRegion)),
            Flow::Done(MenuAction::ShotLastRegion)
        );
        assert_eq!(
            click_control(&mut m, Control::Tile(Tile::AllOutputs)),
            Flow::Done(MenuAction::ShotAllOutputs)
        );
        m.select_page(Page::Recording);
        assert_eq!(click_control(&mut m, Control::Tile(Tile::Region)), Flow::Done(MenuAction::RecordRegion));
        assert_eq!(
            click_control(&mut m, Control::Tile(Tile::Fullscreen)),
            Flow::Done(MenuAction::RecordFullscreen("eDP-1".into()))
        );
        assert_eq!(click_control(&mut m, Control::Tile(Tile::Window)), Flow::Done(MenuAction::RecordWindow));
    }

    #[test]
    fn scrolling_and_disabled_last_region_never_fire() {
        let mut m = menu(false);
        assert_eq!(click_control(&mut m, Control::Tile(Tile::Scrolling)), Flow::Idle);
        assert_eq!(click_control(&mut m, Control::Tile(Tile::LastRegion)), Flow::Idle);
        let order = enabled_controls(&m);
        assert!(!order.contains(&Control::Tile(Tile::Scrolling)));
        assert!(!order.contains(&Control::Tile(Tile::LastRegion)));
    }

    #[test]
    fn disabled_control_gets_no_hover() {
        let mut m = menu(false);
        let at = center_of(&m, Control::Tile(Tile::LastRegion));
        assert_eq!(m.event(&out("eDP-1"), Event::Motion(at)), Flow::Idle);
        assert_eq!(m.cursor(), Cursor::Default);
    }

    #[test]
    fn press_and_release_on_different_controls_do_nothing() {
        let mut m = menu(true);
        let o = out("eDP-1");
        m.event(&o, Event::Press(center_of(&m, Control::Tile(Tile::Region))));
        let flow = m.event(&o, Event::Release(center_of(&m, Control::Tile(Tile::Window))));
        assert_eq!(flow, Flow::Idle);
    }

    #[test]
    fn outside_click_cancels() {
        let mut m = menu(true);
        assert_eq!(click(&mut m, Point { x: 2.0, y: 2.0 }), Flow::Cancel);
    }

    #[test]
    fn escape_cancels() {
        let mut m = menu(true);
        assert_eq!(m.event(&out("eDP-1"), Event::Key(Key::Escape, Mods::default())), Flow::Cancel);
    }

    #[test]
    fn toggles_change_options() {
        let mut m = menu(true);
        m.select_page(Page::Recording);
        assert_eq!(click_control(&mut m, Control::Mic), Flow::Redraw);
        assert!(m.options.mic);
        assert_eq!(click_control(&mut m, Control::Audio), Flow::Redraw);
        assert!(m.options.audio);
        click_control(&mut m, Control::Format);
        assert_eq!(m.layout_now().height, 464.0);
        click_control(&mut m, Control::Container(Container::Webm));
        assert_eq!(m.options.container, Container::Webm);
        click_control(&mut m, Control::Fps(120));
        assert_eq!(m.options.fps, 120);
    }

    #[test]
    fn region_is_focused_but_hidden_and_enter_captures_it() {
        let mut m = menu(true);
        assert_eq!(m.focus, Some(Control::Tile(Tile::Region)));
        assert!(!m.keyboard_used, "no ring until a Tab or arrow");
        assert_eq!(
            m.event(&out("eDP-1"), Event::Key(Key::Enter, Mods::default())),
            Flow::Done(MenuAction::ShotRegion)
        );
    }

    #[test]
    fn first_navigation_key_only_shows_the_ring() {
        let mut m = menu(true);
        let o = out("eDP-1");
        assert_eq!(tab_key(&mut m, false), Flow::Redraw);
        assert_eq!(m.focus, Some(Control::Tile(Tile::Region)));
        assert!(m.keyboard_used);
        m.event(&o, Event::Key(Key::Right, Mods::default()));
        assert_eq!(m.focus, Some(Control::Tile(Tile::Fullscreen)), "the next key moves");
    }

    #[test]
    fn first_arrow_only_shows_the_ring_too() {
        let mut m = menu(true);
        let o = out("eDP-1");
        m.event(&o, Event::Key(Key::Down, Mods::default()));
        assert_eq!(m.focus, Some(Control::Tile(Tile::Region)));
        assert!(m.keyboard_used);
    }

    #[test]
    fn keyboard_tab_switch_keeps_focus_on_the_tab() {
        let mut m = menu(true);
        let o = out("eDP-1");
        m.keyboard_used = true;
        m.focus = Some(Control::Page(Page::Recording));
        m.event(&o, Event::Key(Key::Enter, Mods::default()));
        assert_eq!(m.page, Page::Recording);
        assert_eq!(m.focus, Some(Control::Page(Page::Recording)));
    }

    #[test]
    fn mouse_click_moves_focus_to_the_control() {
        let mut m = menu(true);
        let o = out("eDP-1");
        let at = center_of(&m, Control::Tile(Tile::Window));
        m.event(&o, Event::Press(at));
        assert_eq!(m.focus, Some(Control::Tile(Tile::Window)));
    }

    #[test]
    fn full_tab_cycle_returns_to_start() {
        let mut m = menu(true);
        m.focus = None;
        m.keyboard_used = true;
        let order = enabled_controls(&m);
        let n = order.len();
        let mut seen = Vec::new();
        for _ in 0..n {
            tab_key(&mut m, false);
            seen.push(m.focus.expect("focused"));
        }
        assert_eq!(seen, order);
        tab_key(&mut m, false);
        assert_eq!(m.focus, Some(order[0]));
        for _ in 0..n {
            tab_key(&mut m, false);
        }
        assert_eq!(m.focus, Some(order[0]));
    }

    #[test]
    fn shift_tab_goes_backwards() {
        let mut m = menu(true);
        m.focus = None;
        m.keyboard_used = true;
        let order = enabled_controls(&m);
        tab_key(&mut m, true);
        assert_eq!(m.focus, order.last().copied());
        m.event(&out("eDP-1"), Event::Key(Key::BackTab, Mods::default()));
        assert_eq!(m.focus, Some(order[order.len() - 2]));
    }

    #[test]
    fn arrows_move_to_nearest_enabled_control() {
        let mut m = menu(true);
        m.keyboard_used = true;
        let o = out("eDP-1");
        m.focus = Some(Control::Tile(Tile::Region));
        m.event(&o, Event::Key(Key::Right, Mods::default()));
        assert_eq!(m.focus, Some(Control::Tile(Tile::Fullscreen)));
        m.event(&o, Event::Key(Key::Left, Mods::default()));
        assert_eq!(m.focus, Some(Control::Tile(Tile::Region)));
        m.event(&o, Event::Key(Key::Down, Mods::default()));
        assert_eq!(m.focus, Some(Control::Tile(Tile::LastRegion)));
    }

    #[test]
    fn arrows_skip_disabled_controls() {
        let mut m = menu(false);
        m.keyboard_used = true;
        let o = out("eDP-1");
        m.focus = Some(Control::Tile(Tile::Region));
        m.event(&o, Event::Key(Key::Down, Mods::default()));
        assert_ne!(m.focus, Some(Control::Tile(Tile::LastRegion)));
        assert_ne!(m.focus, Some(Control::Tile(Tile::Scrolling)));
    }

    #[test]
    fn enter_activates_focus() {
        let mut m = menu(true);
        m.focus = Some(Control::Tile(Tile::Window));
        assert_eq!(
            m.event(&out("eDP-1"), Event::Key(Key::Enter, Mods::default())),
            Flow::Done(MenuAction::ShotWindow)
        );
    }

    #[test]
    fn hover_redraws_only_on_change() {
        let mut m = menu(true);
        let o = out("eDP-1");
        let at = center_of(&m, Control::Tile(Tile::Region));
        assert_eq!(m.event(&o, Event::Motion(at)), Flow::Redraw);
        assert_eq!(m.event(&o, Event::Motion(at)), Flow::Idle);
        assert_eq!(m.cursor(), Cursor::Pointer);
    }

    #[test]
    fn chips_drop_pixels_then_trailing_outputs() {
        let one = [out("eDP-1")];
        let l = lay(Page::Screenshot, false, &one, true);
        assert!(l.chip_pixels);
        let many: Vec<Output> = (0..6).map(|i| out(&format!("DP-{i}"))).collect();
        let l = lay(Page::Screenshot, false, &many, true);
        let chips = l.items.iter().filter(|i| matches!(i.control, Control::Chip(_))).count();
        assert!(!l.chip_pixels);
        assert!(chips > 0 && chips < many.len());
        assert!(
            l.items
                .iter()
                .filter(|i| matches!(i.control, Control::Chip(_)))
                .all(|i| i.rect.x + i.rect.w <= CHIP_RIGHT + 1e-3)
        );
    }

    #[test]
    fn field_exists_only_when_side_is_on() {
        let mut m = recording_menu();
        assert!(!has(&m, Control::MicField));
        assert!(!has(&m, Control::AudioField));
        click_control(&mut m, Control::Mic);
        assert!(m.options.mic);
        assert!(has(&m, Control::MicField));
        assert!(!has(&m, Control::AudioField));
        let l = m.layout_now();
        let toggle = l.items.iter().find(|i| i.control == Control::Mic).expect("toggle").rect;
        assert_eq!(toggle.w, TOGGLE_W);
        let field = l.items.iter().find(|i| i.control == Control::MicField).expect("field").rect;
        assert_eq!(field, Rect::new(PAD + 58.0, 182.0 + 7.0, CONTENT_W - 58.0 - 9.0, 57.0 - 14.0));
        click_control(&mut m, Control::Mic);
        assert!(!has(&m, Control::MicField));
    }

    #[test]
    fn opening_lists_default_and_devices() {
        let mut m = recording_menu();
        click_control(&mut m, Control::Mic);
        assert_eq!(click_control(&mut m, Control::MicField), Flow::Redraw);
        assert_eq!(labels(&m), vec!["Default Microphone", "Usb Audio Device Mono", "Built-in Analog"]);
        assert_eq!(m.focus, Some(Control::Choice(0)));
        assert_eq!(choices(&m), vec![Control::Choice(0), Control::Choice(1), Control::Choice(2)]);
    }

    #[test]
    fn picking_stores_and_closes() {
        let mut m = recording_menu();
        click_control(&mut m, Control::Mic);
        click_control(&mut m, Control::MicField);
        assert_eq!(click_control(&mut m, Control::Choice(1)), Flow::Redraw);
        assert_eq!(m.options.mic_device, Some(devices().inputs[0].clone()));
        assert!(m.open.is_none());
        assert_eq!(m.focus, Some(Control::MicField));
    }

    #[test]
    fn picking_the_default_stores_none() {
        let mut m = recording_menu();
        click_control(&mut m, Control::Audio);
        click_control(&mut m, Control::AudioField);
        click_control(&mut m, Control::Choice(1));
        assert_eq!(m.options.audio_device, Some(devices().outputs[0].clone()));
        click_control(&mut m, Control::AudioField);
        assert_eq!(click_control(&mut m, Control::Choice(0)), Flow::Redraw);
        assert_eq!(m.options.audio_device, None);
        assert!(m.open.is_none());
    }

    #[test]
    fn press_outside_closes_without_cancelling_or_activating() {
        let mut m = recording_menu();
        click_control(&mut m, Control::Mic);
        click_control(&mut m, Control::MicField);
        let o = out("eDP-1");
        let away = Point { x: 2.0, y: 2.0 };
        assert_eq!(m.event(&o, Event::Press(away)), Flow::Redraw);
        assert_eq!(m.event(&o, Event::Release(away)), Flow::Idle);
        assert!(m.open.is_none());
        assert!(m.options.mic, "the menu stays open and the toggle is untouched");
        assert_eq!(m.options.mic_device, None);

        click_control(&mut m, Control::MicField);
        let on_toggle = center_of(&m, Control::Mic);
        assert_eq!(m.event(&o, Event::Press(on_toggle)), Flow::Redraw);
        assert_eq!(m.event(&o, Event::Release(on_toggle)), Flow::Idle);
        assert!(m.options.mic, "a press outside the list does not toggle");
        assert!(m.open.is_none());
    }

    #[test]
    fn escape_closes_the_list_first_then_cancels() {
        let mut m = recording_menu();
        click_control(&mut m, Control::Mic);
        click_control(&mut m, Control::MicField);
        assert_eq!(key(&mut m, Key::Escape), Flow::Redraw);
        assert!(m.open.is_none());
        assert_eq!(m.focus, Some(Control::MicField));
        assert_eq!(key(&mut m, Key::Escape), Flow::Cancel);
    }

    #[test]
    fn keyboard_opens_moves_and_picks() {
        let mut m = recording_menu();
        m.activate(Control::Mic);
        m.keyboard_used = true;
        m.focus = Some(Control::MicField);
        assert_eq!(key(&mut m, Key::Enter), Flow::Redraw);
        assert_eq!(m.focus, Some(Control::Choice(0)));
        key(&mut m, Key::Down);
        assert_eq!(m.focus, Some(Control::Choice(1)));
        key(&mut m, Key::Tab);
        assert_eq!(m.focus, Some(Control::Choice(2)));
        key(&mut m, Key::BackTab);
        assert_eq!(m.focus, Some(Control::Choice(1)));
        assert_eq!(key(&mut m, Key::Enter), Flow::Redraw);
        assert_eq!(m.options.mic_device, Some(devices().inputs[0].clone()));
        assert!(m.open.is_none());
        assert_eq!(m.focus, Some(Control::MicField));
    }

    #[test]
    fn list_error_still_offers_the_default() {
        let mut m = recording_menu();
        m.list_devices = failing_list;
        click_control(&mut m, Control::Mic);
        click_control(&mut m, Control::MicField);
        assert_eq!(labels(&m), vec!["Default Microphone"]);
        assert_eq!(choices(&m), vec![Control::Choice(0)]);
    }

    #[test]
    fn disconnected_choice_is_still_listed_with_its_label_unchanged() {
        let mut m = recording_menu();
        m.options.mic = true;
        m.options.mic_device = Some(dev("alsa_input.gone", "Old Headset"));
        click_control(&mut m, Control::MicField);
        assert_eq!(
            labels(&m),
            vec![
                "Default Microphone",
                "Usb Audio Device Mono",
                "Built-in Analog",
                "Old Headset (not connected)"
            ]
        );
        assert_eq!(m.focus, Some(Control::Choice(3)));
        click_control(&mut m, Control::Choice(3));
        assert_eq!(m.options.mic_device, Some(dev("alsa_input.gone", "Old Headset")));
    }

    #[test]
    fn rows_shown_caps_and_keeps_the_selected_row() {
        assert_eq!(rows_shown(10, 0, 3), vec![0, 1, 2]);
        assert_eq!(rows_shown(5, 4, 3), vec![0, 1, 4], "a selected row past the cap replaces the last one");
        assert_eq!(rows_shown(2, 1, 6), vec![0, 1]);
        assert_eq!(rows_shown(10, 4, 0), vec![4], "always at least one row");
    }

    #[test]
    fn list_near_the_bottom_edge_is_capped() {
        let tall =
            Output { name: "eDP-1".into(), rect: Rect::new(0.0, 0.0, 900.0, 620.0), pixels: (1920, 1080) };
        let mut m = Menu::with_measure(theme(), RecordOptions::default(), true, fake, no_status, no_toggle);
        m.outputs(std::slice::from_ref(&tall));
        m.select_page(Page::Recording);
        m.list_devices = many_list;
        click_control(&mut m, Control::Mic);
        click_control(&mut m, Control::MicField);
        assert_eq!(labels(&m).len(), 10);
        assert_eq!(choices(&m).len(), 6, "the list stops 8 px above the bottom edge");

        m.options.mic_device = Some(dev("alsa_input.8", "Mic 8"));
        key(&mut m, Key::Escape);
        click_control(&mut m, Control::MicField);
        let shown = choices(&m);
        assert_eq!(shown.len(), 6);
        assert!(shown.contains(&Control::Choice(9)), "the selected device stays visible");
        assert!(!shown.contains(&Control::Choice(5)));

        let short =
            Output { name: "eDP-1".into(), rect: Rect::new(0.0, 0.0, 900.0, 200.0), pixels: (1920, 1080) };
        let mut m = Menu::with_measure(theme(), RecordOptions::default(), true, fake, no_status, no_toggle);
        m.outputs(std::slice::from_ref(&short));
        m.select_page(Page::Recording);
        m.list_devices = many_list;
        m.options.mic = true;
        m.open_list(Side::Mic);
        assert_eq!(choices(&m), vec![Control::Choice(0)], "at least one row even when there is no room");
    }

    #[test]
    fn toggling_a_side_off_moves_focus_off_its_field() {
        let mut m = recording_menu();
        m.options.mic = true;
        m.keyboard_used = true;
        m.focus = Some(Control::MicField);
        m.activate(Control::Mic);
        assert!(!m.options.mic);
        assert_eq!(m.focus, Some(Control::Mic));
    }

    #[test]
    fn changing_tab_closes_the_list() {
        let mut m = recording_menu();
        click_control(&mut m, Control::Mic);
        click_control(&mut m, Control::MicField);
        m.select_page(Page::Screenshot);
        assert!(m.open.is_none());
        assert!(!has(&m, Control::Choice(0)));
    }

    #[test]
    fn recording_opens_on_its_status_view_with_stop_focused() {
        let m = running_menu();
        assert_eq!(m.page, Page::Recording);
        assert_eq!(m.focus, Some(Control::Stop));
        assert!(m.slide.is_none(), "the highlighter starts in place");
        assert!(has(&m, Control::Pause) && has(&m, Control::Discard));
        assert!(!has(&m, Control::Tile(Tile::Region)), "no setup tiles while recording");
        assert_eq!(m.layout_now().height, 361.0);
    }

    #[test]
    fn enter_on_stop_stops_the_recording() {
        let mut m = running_menu();
        assert_eq!(key(&mut m, Key::Enter), Flow::Done(MenuAction::StopRecording));
    }

    #[test]
    fn discard_needs_two_activations() {
        let mut m = running_menu();
        assert_eq!(click_control(&mut m, Control::Discard), Flow::Redraw);
        assert!(m.discard_armed);
        assert_eq!(click_control(&mut m, Control::Discard), Flow::Done(MenuAction::DiscardRecording));
    }

    #[test]
    fn other_activation_or_escape_disarms_discard() {
        let mut m = running_menu();
        click_control(&mut m, Control::Discard);
        assert_eq!(click_control(&mut m, Control::Pause), Flow::Redraw);
        assert!(!m.discard_armed);
        click_control(&mut m, Control::Discard);
        assert_eq!(key(&mut m, Key::Escape), Flow::Redraw, "Escape disarms instead of closing");
        assert!(!m.discard_armed);
    }

    #[test]
    fn tick_after_the_recording_ends_restores_the_setup_view() {
        let mut m = running_menu();
        m.discard_armed = true;
        m.read_status = no_status;
        assert_eq!(m.tick(), Flow::Redraw);
        assert!(m.status.is_none() && !m.discard_armed);
        assert!(has(&m, Control::Tile(Tile::Region)));
        assert!(!has(&m, Control::Stop));
        assert_eq!(m.tick(), Flow::Idle);
    }

    type Setup = fn(&mut Menu);

    #[test]
    #[ignore]
    fn preview() {
        let Ok(dir) = std::env::var("SKREENSHOT_PREVIEW") else {
            panic!("set SKREENSHOT_PREVIEW to the directory for the PNGs");
        };
        let theme = Theme {
            source: "preview".into(),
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
        };
        let o =
            Output { name: "eDP-1".into(), rect: Rect::new(0.0, 0.0, 900.0, 620.0), pixels: (1920, 1080) };
        let scale = 1.1_f32;
        let (w, h) = ((900.0 * scale) as u32, (620.0 * scale) as u32);
        let states: [(&str, Setup); 9] = [
            ("recording-running", |m| {
                m.page = Page::Recording;
                m.status = Some(sample(false));
            }),
            ("recording-paused", |m| {
                m.page = Page::Recording;
                m.status = Some(sample(true));
            }),
            ("recording-discard", |m| {
                m.page = Page::Recording;
                m.status = Some(sample(false));
                m.discard_armed = true;
            }),
            ("screenshot", |_| {}),
            ("recording", |m| m.page = Page::Recording),
            ("recording-mic-format", |m| {
                m.page = Page::Recording;
                m.options.mic = true;
                m.expanded = true;
            }),
            ("screenshot-focus", |m| {
                m.focus = Some(Control::Tile(Tile::Fullscreen));
                m.keyboard_used = true;
            }),
            ("recording-devices", |m| {
                m.page = Page::Recording;
                m.options.mic = true;
                m.options.audio = true;
            }),
            ("recording-dropdown", |m| {
                m.page = Page::Recording;
                m.options.audio = true;
                m.list_devices = fake_list;
                m.open_list(Side::Audio);
            }),
        ];
        for (name, setup) in states {
            let mut m = Menu::with_measure(
                theme.clone(),
                RecordOptions::default(),
                true,
                canvas::measure,
                no_status,
                no_toggle,
            );
            m.outputs(std::slice::from_ref(&o));
            setup(&mut m);
            let mut buf = vec![0u8; (w * h * 4) as usize];
            {
                let mut canvas = Canvas::new(&mut buf, w, h, scale, canvas::Order::Rgba);
                m.paint(&o, &mut canvas, Duration::from_secs(1));
            }
            let pm = tiny_skia::Pixmap::from_vec(buf, tiny_skia::IntSize::from_wh(w, h).unwrap()).unwrap();
            pm.save_png(format!("{dir}/{name}.png")).unwrap();
        }
    }
}
