//! Drawing onto a premultiplied pixel buffer. Callers use logical pixels; the canvas scales and
//! snaps to device pixels.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI};
use std::process::Command;
use std::rc::Rc;
use std::sync::OnceLock;

use fontdue::{Font, FontSettings};
use tiny_skia::{
    BlendMode, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, PixmapMut, Stroke, Transform,
};

use crate::icons::{Icon, SLASH};
use crate::theme::Color;
use crate::ui::{Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Medium,
    Bold,
}

/// Byte order of the target buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    #[cfg_attr(not(test), allow(dead_code))]
    Rgba,
    /// wl_shm Argb8888 on little-endian.
    Bgra,
}

pub struct Canvas<'a> {
    data: &'a mut [u8],
    width: u32,
    height: u32,
    scale: f32,
    order: Order,
}

const KAPPA: f32 = 0.5522847;

impl<'a> Canvas<'a> {
    /// `width` and `height` are device pixels; `data` holds `width * height * 4` bytes.
    pub fn new(data: &'a mut [u8], width: u32, height: u32, scale: f32, order: Order) -> Self {
        let row = width as usize * 4;
        let height = data.len().checked_div(row).map_or(0, |rows| height.min(rows as u32));
        let data = &mut data[..row * height as usize];
        let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        Self { data, width, height, scale, order }
    }

    /// Overwrites the whole buffer, alpha included. Must be a plain fill, not a blend.
    pub fn clear(&mut self, color: Color) {
        let a = color.a;
        let mut px = [premul(color.r, a), premul(color.g, a), premul(color.b, a), a];
        if self.order == Order::Bgra {
            px.swap(0, 2);
        }
        let buf = &mut *self.data;
        if buf.len() < 4 {
            return;
        }
        buf[..4].copy_from_slice(&px);
        let mut filled = 4;
        while filled < buf.len() {
            let n = filled.min(buf.len() - filled);
            buf.copy_within(0..n, filled);
            filled += n;
        }
    }

    /// Overwrites `rect` with full transparency. Edges snap to device pixels. `radius` 0 is a plain
    /// row fill; a positive radius clears the same rounded shape that `round_rect` draws.
    pub fn punch(&mut self, rect: Rect, radius: f32) {
        if radius > 0.0 {
            self.punch_rounded(rect, radius);
            return;
        }
        let [x0, y0, x1, y1] = self.edges(rect);
        let (w, h) = (self.width as f32, self.height as f32);
        let (x0, x1) = (x0.clamp(0.0, w) as usize, x1.clamp(0.0, w) as usize);
        let (y0, y1) = (y0.clamp(0.0, h) as usize, y1.clamp(0.0, h) as usize);
        if x1 <= x0 {
            return;
        }
        let stride = self.width as usize * 4;
        for y in y0..y1 {
            self.data[y * stride + x0 * 4..y * stride + x1 * 4].fill(0);
        }
    }

    /// Anti-aliased clear of a rounded rect. The canvas clips the part outside the buffer.
    fn punch_rounded(&mut self, rect: Rect, radius: f32) {
        let [x0, y0, x1, y1] = self.edges(rect);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let radii = clamp_radii([radius * self.scale; 4], x1 - x0, y1 - y0);
        let Some(path) = rounded_path(x0, y0, x1, y1, radii) else {
            return;
        };
        let paint = Paint { anti_alias: true, blend_mode: BlendMode::Clear, ..Paint::default() };
        if let Some(mut pm) = self.pixmap() {
            pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }

    /// `radii`: top-left, top-right, bottom-right, bottom-left.
    pub fn round_rect(&mut self, rect: Rect, radii: [f32; 4], color: Color) {
        let [x0, y0, x1, y1] = self.edges(rect);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let radii = clamp_radii(radii.map(|r| r * self.scale), x1 - x0, y1 - y0);
        if let Some(path) = rounded_path(x0, y0, x1, y1, radii) {
            self.fill(&path, color, Transform::identity());
        }
    }

    /// Border drawn fully inside `rect`.
    pub fn stroke_rect(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        self.border(rect, radius, width, None, color);
    }

    /// Like `stroke_rect`, drawn as dashes of `dash` on and `gap` off (logical pixels). Falls back
    /// to a solid border if the dash pattern is rejected.
    pub fn dashed_rect(&mut self, rect: Rect, radius: f32, width: f32, dash: f32, gap: f32, color: Color) {
        let pattern = (dash * self.scale, gap * self.scale);
        self.border(rect, radius, width, Some(pattern), color);
    }

    /// Shared body of `stroke_rect` and `dashed_rect`. `dash` is (on, off) in device pixels.
    fn border(&mut self, rect: Rect, radius: f32, width: f32, dash: Option<(f32, f32)>, color: Color) {
        let [x0, y0, x1, y1] = self.edges(rect);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let sw = (width * self.scale).round().max(1.0);
        let inset = sw / 2.0;
        let (ix0, iy0, ix1, iy1) = (x0 + inset, y0 + inset, x1 - inset, y1 - inset);
        if ix1 <= ix0 || iy1 <= iy0 {
            return;
        }
        let r = (radius * self.scale - inset).max(0.0);
        let radii = clamp_radii([r; 4], ix1 - ix0, iy1 - iy0);
        let Some(path) = rounded_path(ix0, iy0, ix1, iy1, radii) else {
            return;
        };
        let dash = dash.and_then(|(on, off)| tiny_skia::StrokeDash::new(vec![on, off], 0.0));
        let stroke = Stroke { width: sw, dash, ..Stroke::default() };
        self.stroke(&path, color, &stroke, Transform::identity());
    }

    pub fn line(&mut self, from: Point, to: Point, width: f32, color: Color) {
        let s = self.scale;
        let w = width * s;
        if w.is_nan() || w <= 0.0 {
            return;
        }
        if from.y == to.y || from.x == to.x {
            self.axis_line(from, to, w, color);
            return;
        }
        let mut pb = PathBuilder::new();
        pb.move_to(from.x * s, from.y * s);
        pb.line_to(to.x * s, to.y * s);
        let Some(path) = pb.finish() else {
            return;
        };
        let stroke = Stroke { width: w, ..Stroke::default() };
        self.stroke(&path, color, &stroke, Transform::identity());
    }

    /// Horizontal or vertical line on whole device pixels, so it stays crisp at fractional positions.
    /// The width rounds to whole pixels and the centre snaps once, so lines at one point stay concentric.
    fn axis_line(&mut self, from: Point, to: Point, w: f32, color: Color) {
        let s = self.scale;
        let dw = w.round().max(1.0);
        let half = (dw / 2.0).floor();
        let (lo_x, hi_x) = ((from.x.min(to.x) * s).round(), (from.x.max(to.x) * s).round());
        let (lo_y, hi_y) = ((from.y.min(to.y) * s).round(), (from.y.max(to.y) * s).round());
        let (l, t, r, b) = if from.y == to.y {
            let top = (from.y * s).round() - half;
            (lo_x, top, hi_x, top + dw)
        } else {
            let left = (from.x * s).round() - half;
            (left, lo_y, left + dw, hi_y)
        };
        if r <= l || b <= t {
            return;
        }
        let Some(rect) = tiny_skia::Rect::from_ltrb(l, t, r, b) else {
            return;
        };
        self.fill(&PathBuilder::from_rect(rect), color, Transform::identity());
    }

    /// `slashed` adds the "off" slash.
    pub fn icon(&mut self, icon: Icon, center: Point, size: f32, color: Color, slashed: bool) {
        let s = self.scale;
        let k = size * s / 24.0;
        if k.is_nan() || k <= 0.0 {
            return;
        }
        let mut pb = PathBuilder::new();
        if parse_path(icon.path(), &mut pb).is_none() {
            return;
        }
        if slashed && parse_path(SLASH, &mut pb).is_none() {
            return;
        }
        let Some(path) = pb.finish() else {
            return;
        };
        let tx = ((center.x - size / 2.0) * s).round();
        let ty = ((center.y - size / 2.0) * s).round();
        let stroke =
            Stroke { width: 2.0, line_cap: LineCap::Square, line_join: LineJoin::Miter, ..Stroke::default() };
        self.stroke(&path, color, &stroke, Transform::from_row(k, 0.0, 0.0, k, tx, ty));
    }

    /// Draws one line with its left edge at `x`, vertically centred on `cy` by cap height.
    /// Returns the advance width.
    pub fn text(&mut self, text: &str, x: f32, cy: f32, size: f32, weight: Weight, color: Color) -> f32 {
        let s = self.scale;
        let dpx = size * s;
        if dpx.is_nan() || dpx <= 0.0 || text.is_empty() {
            return 0.0;
        }
        let bold = weight == Weight::Bold;
        let font = font(weight);
        let cap = font.metrics('H', dpx).bounds.height;
        let baseline = (cy * s + cap / 2.0).round() as i32;
        let start = x * s;
        let mut pen = start;
        let (w, h) = (self.width as i32, self.height as i32);
        let lanes = self.lanes();
        let a = color.a;
        let src = [premul(color.r, a) as u32, premul(color.g, a) as u32, premul(color.b, a) as u32, a as u32];
        for ch in text.chars() {
            // The pen moves in thirds of a pixel: whole pixels plus a shift of 0, 1 or 2 samples.
            let third = (pen * 3.0).round() as i64;
            let glyph = glyph(font, glyph_char(font, ch), dpx, bold, third.rem_euclid(3) as u8);
            let gx = third.div_euclid(3) as i32 + glyph.xmin;
            let gy = baseline - glyph.ymin - glyph.height as i32;
            for row in 0..glyph.height {
                let py = gy + row as i32;
                if py < 0 || py >= h {
                    continue;
                }
                for col in 0..glyph.width {
                    let cov = glyph.bitmap[row * glyph.width + col];
                    let px = gx + col as i32;
                    if cov == 0 || px < 0 || px >= w {
                        continue;
                    }
                    let off = (py * w + px) as usize * 4;
                    blend_px(&mut self.data[off..off + 4], lanes, src, cov as u32);
                }
            }
            pen += glyph.advance;
        }
        (pen - start) / s
    }

    pub fn text_centered(&mut self, text: &str, center: Point, size: f32, weight: Weight, color: Color) {
        let w = measure(text, size, weight);
        self.text(text, center.x - w / 2.0, center.y, size, weight, color);
    }

    /// Device-pixel edges of a logical rect: each edge rounds on its own, so neighbours share seams.
    fn edges(&self, r: Rect) -> [f32; 4] {
        let s = self.scale;
        [(r.x * s).round(), (r.y * s).round(), ((r.x + r.w) * s).round(), ((r.y + r.h) * s).round()]
    }

    /// Byte index of the R, G, B and A channels inside a pixel.
    fn lanes(&self) -> [usize; 4] {
        match self.order {
            Order::Rgba => [0, 1, 2, 3],
            Order::Bgra => [2, 1, 0, 3],
        }
    }

    /// Paint in the buffer's byte order: swapping R and B makes tiny-skia write B first for Bgra.
    fn paint(&self, color: Color) -> Paint<'static> {
        let (r, b) = match self.order {
            Order::Rgba => (color.r, color.b),
            Order::Bgra => (color.b, color.r),
        };
        let mut paint = Paint { anti_alias: true, ..Paint::default() };
        paint.set_color_rgba8(r, color.g, b, color.a);
        paint
    }

    fn pixmap(&mut self) -> Option<PixmapMut<'_>> {
        PixmapMut::from_bytes(&mut *self.data, self.width, self.height)
    }

    fn fill(&mut self, path: &Path, color: Color, transform: Transform) {
        let paint = self.paint(color);
        if let Some(mut pm) = self.pixmap() {
            pm.fill_path(path, &paint, FillRule::Winding, transform, None);
        }
    }

    fn stroke(&mut self, path: &Path, color: Color, stroke: &Stroke, transform: Transform) {
        let paint = self.paint(color);
        if let Some(mut pm) = self.pixmap() {
            pm.stroke_path(path, &paint, stroke, transform, None);
        }
    }
}

/// Width in logical pixels.
pub fn measure(text: &str, size: f32, weight: Weight) -> f32 {
    let font = font(weight);
    text.chars().map(|c| font.metrics(glyph_char(font, c), size).advance_width).sum()
}

/// Shortens with "…" until the text fits `max` logical pixels.
pub fn ellipsize(text: &str, size: f32, weight: Weight, max: f32) -> String {
    if measure(text, size, weight) <= max {
        return text.to_string();
    }
    let ellipsis = measure("…", size, weight);
    if ellipsis > max {
        return String::new();
    }
    let mut keep = 0;
    let mut acc = 0.0;
    for (i, c) in text.char_indices() {
        if acc + ellipsis <= max {
            keep = i;
        }
        acc += measure(c.encode_utf8(&mut [0; 4]), size, weight);
    }
    format!("{}…", &text[..keep])
}

fn premul(c: u8, a: u8) -> u8 {
    div255(c as u32 * a as u32) as u8
}

fn div255(x: u32) -> u32 {
    ((x + 128) * 257) >> 16
}

/// Src-over of a premultiplied RGBA colour, scaled by coverage, onto one destination pixel.
fn blend_px(dst: &mut [u8], lanes: [usize; 4], src: [u32; 4], cov: u32) {
    let sa = div255(src[3] * cov);
    let inv = 255 - sa;
    for ch in 0..3 {
        let s = div255(src[ch] * cov);
        let d = dst[lanes[ch]] as u32;
        dst[lanes[ch]] = (s + div255(d * inv)).min(255) as u8;
    }
    let d = dst[lanes[3]] as u32;
    dst[lanes[3]] = (sa + div255(d * inv)).min(255) as u8;
}

fn clamp_radii(r: [f32; 4], w: f32, h: f32) -> [f32; 4] {
    let max = w.min(h) / 2.0;
    r.map(|v| v.clamp(0.0, max.max(0.0)))
}

fn corner(pb: &mut PathBuilder, s: (f32, f32), q: (f32, f32), e: (f32, f32)) {
    pb.cubic_to(
        s.0 + (q.0 - s.0) * KAPPA,
        s.1 + (q.1 - s.1) * KAPPA,
        e.0 + (q.0 - e.0) * KAPPA,
        e.1 + (q.1 - e.1) * KAPPA,
        e.0,
        e.1,
    );
}

/// Device-space rounded rectangle; `r` is top-left, top-right, bottom-right, bottom-left.
fn rounded_path(x0: f32, y0: f32, x1: f32, y1: f32, r: [f32; 4]) -> Option<Path> {
    let [tl, tr, br, bl] = r;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + tl, y0);
    pb.line_to(x1 - tr, y0);
    corner(&mut pb, (x1 - tr, y0), (x1, y0), (x1, y0 + tr));
    pb.line_to(x1, y1 - br);
    corner(&mut pb, (x1, y1 - br), (x1, y1), (x1 - br, y1));
    pb.line_to(x0 + bl, y1);
    corner(&mut pb, (x0 + bl, y1), (x0, y1), (x0, y1 - bl));
    pb.line_to(x0, y0 + tl);
    corner(&mut pb, (x0, y0 + tl), (x0, y0), (x0 + tl, y0));
    pb.close();
    pb.finish()
}

struct Fonts {
    medium: Font,
    bold: Font,
    /// Both weights came from one file (no bold face, or a variable font), so bold is drawn thicker.
    fake_bold: bool,
}

const FONT_HINT: &str = "Choose another sans-serif font; `fc-match sans-serif` shows the current one";

static FONTS: OnceLock<Result<Fonts, String>> = OnceLock::new();

/// The user's `sans-serif` face at `weight`, as fontconfig picks it: file path and face in the file.
fn system_font(weight: &str) -> Result<(String, u32), String> {
    let out = Command::new("fc-match")
        .args(["-f", "%{index}\n%{file}", &format!("sans-serif:weight={weight}")])
        .output()
        .map_err(|e| format!("cannot run fc-match ({e}); install fontconfig"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (index, path) = text.split_once('\n').ok_or("fc-match found no font; install one")?;
    // The upper half of the index names a variable font's instance, which fontdue cannot apply.
    let index = index.parse::<u32>().map_err(|_| "fc-match gave no font index")? & 0xffff;
    Ok((path.to_string(), index))
}

fn load_font((path, index): &(String, u32)) -> Result<Font, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read font {path}: {e}. {FONT_HINT}"))?;
    // Substitution glyphs are only reachable through shaping, which we do not do.
    let settings =
        FontSettings { collection_index: *index, load_substitutions: false, ..FontSettings::default() };
    Font::from_bytes(bytes, settings).map_err(|e| format!("cannot use font {path}: {e}. {FONT_HINT}"))
}

fn fonts() -> &'static Result<Fonts, String> {
    FONTS.get_or_init(|| {
        let (medium, bold) = (system_font("medium")?, system_font("bold")?);
        let fake_bold = medium == bold;
        // Parsing a full system font takes tens of milliseconds, so the two run side by side.
        let (medium, bold) = std::thread::scope(|s| {
            let bold = s.spawn(|| load_font(&bold));
            (load_font(&medium), bold.join().expect("font thread"))
        });
        Ok(Fonts { medium: medium?, bold: bold?, fake_bold })
    })
}

/// Loads the system font. Call before drawing, so that a failure can be reported.
pub fn load_fonts() -> Result<(), String> {
    fonts().as_ref().map(|_| ()).map_err(Clone::clone)
}

fn font(weight: Weight) -> &'static Font {
    let fonts = fonts().as_ref().expect("load_fonts is checked before drawing");
    match weight {
        Weight::Medium => &fonts.medium,
        Weight::Bold => &fonts.bold,
    }
}

fn glyph_char(font: &Font, c: char) -> char {
    if font.lookup_glyph_index(c) == 0 { '?' } else { c }
}

struct Glyph {
    xmin: i32,
    ymin: i32,
    width: usize,
    height: usize,
    advance: f32,
    bitmap: Vec<u8>,
}

/// Character, size, bold, and the pen's third-of-a-pixel step (0, 1 or 2).
type GlyphKey = (char, u32, bool, u8);

thread_local! {
    static GLYPHS: RefCell<HashMap<GlyphKey, Rc<Glyph>>> = RefCell::new(HashMap::new());
}

fn glyph(font: &Font, c: char, px: f32, bold: bool, step: u8) -> Rc<Glyph> {
    let key = (c, px.to_bits(), bold, step);
    GLYPHS.with(|cache| {
        if let Some(g) = cache.borrow().get(&key) {
            return g.clone();
        }
        let (m, samples) = font.rasterize_subpixel(c, px);
        let (mut width, mut bitmap) = shift_thirds(&samples, m.width, m.height, step as usize);
        if bold && fonts().as_ref().is_ok_and(|f| f.fake_bold) {
            (width, bitmap) = embolden(&bitmap, width, m.height);
        }
        let g = Rc::new(Glyph {
            xmin: m.xmin,
            ymin: m.ymin,
            width,
            height: m.height,
            advance: m.advance_width,
            bitmap,
        });
        cache.borrow_mut().insert(key, g.clone());
        g
    })
}

/// Smears coverage one pixel to the right, for a system font without a bold face.
fn embolden(src: &[u8], width: usize, height: usize) -> (usize, Vec<u8>) {
    let new_w = width + 1;
    let mut out = vec![0u8; new_w * height];
    for row in 0..height {
        for col in 0..width {
            let v = src[row * width + col];
            let at = row * new_w + col;
            out[at] = out[at].max(v);
            out[at + 1] = v / 2;
        }
    }
    (new_w, out)
}

/// Turns fontdue's 3x-wide subpixel coverage into greyscale pixels, moved right by `step` samples.
/// Each pixel is the average of its three samples, so no colour fringes. Returns the new width.
fn shift_thirds(samples: &[u8], width: usize, height: usize, step: usize) -> (usize, Vec<u8>) {
    let old_w = width * 3;
    let new_w = (old_w + step).div_ceil(3);
    let mut out = vec![0u8; new_w * height];
    for row in 0..height {
        let src = &samples[row * old_w..(row + 1) * old_w];
        for col in 0..new_w {
            let mut sum = 0u32;
            for k in 0..3 {
                let j = 3 * col + k;
                if let Some(v) = j.checked_sub(step).and_then(|i| src.get(i)) {
                    sum += *v as u32;
                }
            }
            out[row * new_w + col] = ((sum + 1) / 3) as u8;
        }
    }
    (new_w, out)
}

/// Parses SVG path data (M m L l H h V v C c S s A a Z z) and appends it to `pb`.
fn parse_path(d: &str, pb: &mut PathBuilder) -> Option<()> {
    let mut lx = Lexer { s: d.as_bytes(), i: 0 };
    let (mut cx, mut cy, mut sx, mut sy) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    // Last cubic control point, used to reflect for S.
    let mut ctrl: Option<(f32, f32)> = None;
    let mut cmd = 0u8;
    while let Some(next) = lx.peek() {
        if next.is_ascii_alphabetic() {
            cmd = next;
            lx.i += 1;
        } else if cmd == 0 || cmd.eq_ignore_ascii_case(&b'z') {
            return None;
        } else if cmd == b'M' {
            cmd = b'L';
        } else if cmd == b'm' {
            cmd = b'l';
        }
        let rel = cmd.is_ascii_lowercase();
        let prev_ctrl = ctrl.take();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                pb.move_to(x, y);
                (cx, cy, sx, sy) = (x, y, x, y);
            }
            b'L' => {
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                pb.line_to(x, y);
                (cx, cy) = (x, y);
            }
            b'H' => {
                let x = lx.number()? + ox;
                pb.line_to(x, cy);
                cx = x;
            }
            b'V' => {
                let y = lx.number()? + oy;
                pb.line_to(cx, y);
                cy = y;
            }
            b'C' => {
                let (x1, y1) = (lx.number()? + ox, lx.number()? + oy);
                let (x2, y2) = (lx.number()? + ox, lx.number()? + oy);
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                (ctrl, cx, cy) = (Some((x2, y2)), x, y);
            }
            b'S' => {
                let (x1, y1) = match prev_ctrl {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (x2, y2) = (lx.number()? + ox, lx.number()? + oy);
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                pb.cubic_to(x1, y1, x2, y2, x, y);
                (ctrl, cx, cy) = (Some((x2, y2)), x, y);
            }
            b'A' => {
                let (rx, ry) = (lx.number()?, lx.number()?);
                let rot = lx.number()?;
                let large = lx.flag()?;
                let sweep = lx.flag()?;
                let (x, y) = (lx.number()? + ox, lx.number()? + oy);
                arc(pb, (cx, cy), (rx, ry, rot, large, sweep), (x, y));
                (cx, cy) = (x, y);
            }
            b'Z' => {
                pb.close();
                (cx, cy) = (sx, sy);
            }
            _ => return None,
        }
    }
    Some(())
}

struct Lexer<'a> {
    s: &'a [u8],
    i: usize,
}

impl Lexer<'_> {
    fn skip_sep(&mut self) {
        while matches!(self.s.get(self.i), Some(b' ' | b',' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_sep();
        self.s.get(self.i).copied()
    }

    fn digits(&self, mut i: usize) -> usize {
        while self.s.get(i).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
        }
        i
    }

    fn number(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.i;
        let mut i = start;
        if matches!(self.s.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let int_end = self.digits(i);
        let mut any = int_end > i;
        i = int_end;
        if self.s.get(i) == Some(&b'.') {
            let frac_end = self.digits(i + 1);
            any |= frac_end > i + 1;
            i = frac_end;
        }
        if !any {
            return None;
        }
        if matches!(self.s.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(self.s.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            let exp_end = self.digits(j);
            if exp_end > j {
                i = exp_end;
            }
        }
        self.i = i;
        std::str::from_utf8(&self.s[start..i]).ok()?.parse().ok()
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip_sep();
        let v = match self.s.get(self.i)? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.i += 1;
        Some(v)
    }
}

/// SVG endpoint-to-centre arc (F.6.5), split into cubics of at most a quarter turn each.
fn arc(
    pb: &mut PathBuilder,
    (x1, y1): (f32, f32),
    (rx, ry, angle, large, sweep): (f32, f32, f32, bool, bool),
    (x2, y2): (f32, f32),
) {
    if x1 == x2 && y1 == y2 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        pb.line_to(x2, y2);
        return;
    }
    let (sin, cos) = angle.to_radians().sin_cos();
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos * dx + sin * dy;
    let y1p = -sin * dx + cos * dy;
    let lambda = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry);
    if lambda > 1.0 {
        let k = lambda.sqrt();
        rx *= k;
        ry *= k;
    }
    let (rx2, ry2) = (rx * rx, ry * ry);
    let num = rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p;
    let den = rx2 * y1p * y1p + ry2 * x1p * x1p;
    let mut coef = if den == 0.0 { 0.0 } else { (num / den).max(0.0).sqrt() };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let ccx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
    let ccy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
    let (ux, uy) = ((x1p - cxp) / rx, (y1p - cyp) / ry);
    let (vx, vy) = ((-x1p - cxp) / rx, (-y1p - cyp) / ry);
    let theta1 = uy.atan2(ux);
    let mut dtheta = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= 2.0 * PI;
    } else if sweep && dtheta < 0.0 {
        dtheta += 2.0 * PI;
    }
    let segs = (dtheta.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / segs as f32;
    let t = 4.0 / 3.0 * (delta / 4.0).tan();
    let map = |px: f32, py: f32| (ccx + cos * rx * px - sin * ry * py, ccy + sin * rx * px + cos * ry * py);
    for i in 0..segs {
        let a0 = theta1 + delta * i as f32;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = (a0 + delta).sin_cos();
        let p1 = map(c0 - t * s0, s0 + t * c0);
        let p2 = map(c1 + t * s1, s1 - t * c1);
        let p3 = if i + 1 == segs { (x2, y2) } else { map(c1, s1) };
        pb.cubic_to(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = Color::hex(0xffffff);

    fn parse_all(d: &str) -> Path {
        let mut pb = PathBuilder::new();
        assert!(parse_path(d, &mut pb).is_some(), "failed to parse {d}");
        pb.finish().expect("path has segments")
    }

    fn opaque_buf(w: usize, h: usize) -> Vec<u8> {
        vec![255u8; w * h * 4]
    }

    #[test]
    fn adjacent_rects_leave_no_seam_at_scale_1_1() {
        let (w, h) = (100u32, 2u32);
        let mut buf = opaque_buf(w as usize, h as usize);
        let mut c = Canvas::new(&mut buf, w, h, 1.1, Order::Rgba);
        c.clear(WHITE);
        for i in 0..20 {
            let x = i as f32 * 3.5;
            c.punch(Rect::new(x, 0.0, 3.5, 2.0), 0.0);
        }
        let last_edge = (20.0f32 * 3.5 * 1.1).round() as usize;
        for y in 0..h as usize {
            for x in 0..w as usize {
                let a = buf[(y * w as usize + x) * 4 + 3];
                if x < last_edge {
                    assert_eq!(a, 0, "seam at x={x} y={y}");
                } else {
                    assert_eq!(a, 255, "overpaint at x={x}");
                }
            }
        }
    }

    #[test]
    fn dashed_border_has_gaps_and_stays_inside_the_rect() {
        let (w, h) = (40u32, 20u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut c = Canvas::new(&mut buf, w, h, 1.0, Order::Rgba);
        c.dashed_rect(Rect::new(0.0, 0.0, 40.0, 20.0), 0.0, 1.0, 4.0, 4.0, WHITE);
        let alpha = |x: usize, y: usize| buf[(y * w as usize + x) * 4 + 3];
        let top: Vec<u8> = (0..w as usize).map(|x| alpha(x, 0)).collect();
        assert!(top.iter().any(|&a| a > 0), "some top-edge pixels are painted");
        assert!(top.contains(&0), "some top-edge pixels are gaps");
        let inner = Rect::new(0.0, 0.0, 40.0, 20.0).inset(2.0);
        for y in inner.y as usize..(inner.y + inner.h) as usize {
            for x in inner.x as usize..(inner.x + inner.w) as usize {
                assert_eq!(alpha(x, y), 0, "painted inside at x={x} y={y}");
            }
        }
    }

    #[test]
    fn snapped_stroke_is_at_least_one_device_pixel() {
        let mut buf = vec![0u8; 8 * 8 * 4];
        let mut c = Canvas::new(&mut buf, 8, 8, 1.0, Order::Rgba);
        c.stroke_rect(Rect::new(0.0, 0.0, 8.0, 8.0), 0.0, 0.1, WHITE);
        assert!(buf[..4].iter().any(|&b| b != 0), "top-left corner pixel is drawn");
    }

    #[test]
    fn clear_writes_premultiplied_pixels_in_both_orders() {
        let c = Color { r: 200, g: 100, b: 50, a: 128 };
        let mut buf = vec![0u8; 3 * 2 * 4];
        Canvas::new(&mut buf, 3, 2, 1.0, Order::Rgba).clear(c);
        for px in buf.chunks(4) {
            assert_eq!(px, [100, 50, 25, 128]);
        }
        Canvas::new(&mut buf, 3, 2, 1.0, Order::Bgra).clear(c);
        for px in buf.chunks(4) {
            assert_eq!(px, [25, 50, 100, 128]);
        }
    }

    #[test]
    fn punch_zeroes_only_the_snapped_rect_in_both_orders() {
        for order in [Order::Rgba, Order::Bgra] {
            let mut buf = opaque_buf(4, 4);
            Canvas::new(&mut buf, 4, 4, 1.0, order).punch(Rect::new(1.0, 1.0, 2.0, 2.0), 0.0);
            for y in 0..4 {
                for x in 0..4 {
                    let inside = (1..3).contains(&x) && (1..3).contains(&y);
                    let expect = if inside { [0; 4] } else { [255; 4] };
                    assert_eq!(&buf[(y * 4 + x) * 4..][..4], expect, "pixel {x},{y} {order:?}");
                }
            }
        }
    }

    #[test]
    fn subpixel_steps_keep_total_coverage_and_shift_right() {
        let font = font(Weight::Medium);
        let (m, samples) = font.rasterize_subpixel('l', 40.0);
        assert_eq!(samples.len(), m.width * 3 * m.height, "fontdue gives 3 samples per pixel");
        let (mut totals, mut centres) = ([0f32; 3], [0f32; 3]);
        for step in 0..3u8 {
            let g = glyph(font, 'l', 40.0, false, step);
            let (mut total, mut mass) = (0f32, 0f32);
            for row in 0..g.height {
                for col in 0..g.width {
                    let v = g.bitmap[row * g.width + col] as f32;
                    total += v;
                    mass += v * (g.xmin as f32 + col as f32 + 0.5);
                }
            }
            totals[step as usize] = total;
            centres[step as usize] = mass / total;
        }
        for i in 1..3 {
            assert!((totals[i] - totals[0]).abs() / totals[0] < 0.02, "coverage {totals:?}");
            let d = centres[i] - centres[i - 1];
            assert!((d - 1.0 / 3.0).abs() < 0.05, "step {i} moved {d}");
        }
    }

    #[test]
    fn crosshair_stays_crisp_and_concentric_at_fractional_points() {
        let black = Color::hex(0x000000);
        for (x, y) in [(10.0f32, 10.0f32), (10.3, 10.4), (10.45, 10.6), (10.7, 9.8)] {
            let (w, h) = (40usize, 40usize);
            let mut buf = vec![0u8; w * h * 4];
            let mut c = Canvas::new(&mut buf, w as u32, h as u32, 1.1, Order::Rgba);
            let (hl, vl) = (
                (Point { x: x - 8.0, y }, Point { x: x + 8.0, y }),
                (Point { x, y: y - 8.0 }, Point { x, y: y + 8.0 }),
            );
            for (width, color) in [(4.0, black), (2.0, WHITE)] {
                c.line(hl.0, hl.1, width, color);
                c.line(vl.0, vl.1, width, color);
            }
            let alpha = |xx: usize, yy: usize| buf[(yy * w + xx) * 4 + 3];
            let red = |xx: usize, yy: usize| buf[(yy * w + xx) * 4];
            assert!(buf.chunks(4).all(|p| p[3] == 0 || p[3] == 255), "partial coverage at {x},{y}");
            // Profiles away from the other line: column 4 crosses the horizontal line, row 4 the vertical.
            for (dark, light) in [
                (
                    (0..h).filter(|&yy| alpha(4, yy) != 0).collect::<Vec<_>>(),
                    (0..h).filter(|&yy| red(4, yy) == 255).collect::<Vec<_>>(),
                ),
                (
                    (0..w).filter(|&xx| alpha(xx, 4) != 0).collect(),
                    (0..w).filter(|&xx| red(xx, 4) == 255).collect(),
                ),
            ] {
                let span = |v: &[usize]| (v[0], *v.last().unwrap() + 1);
                let (d0, d1) = span(&dark);
                let (l0, l1) = span(&light);
                assert_eq!(d1 - d0, 4, "black width at {x},{y}");
                assert_eq!(l1 - l0, 2, "white width at {x},{y}");
                assert_eq!(d0 + d1, l0 + l1, "white is not centred on black at {x},{y}");
            }
        }
    }

    #[test]
    fn rounded_punch_keeps_the_corner_dim_and_clears_the_centre() {
        let mut buf = vec![0u8; 40 * 40 * 4];
        for px in buf.chunks_mut(4) {
            px.copy_from_slice(&[255; 4]);
        }
        let mut c = Canvas::new(&mut buf, 40, 40, 1.0, Order::Bgra);
        c.punch(Rect::new(0.0, 0.0, 30.0, 30.0), 12.0);
        let alpha = |x: usize, y: usize| buf[(y * 40 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 255, "corner outside the rounded shape stays dimmed");
        assert_eq!(alpha(15, 15), 0, "centre is cleared");
    }

    #[test]
    fn every_icon_and_slash_parses_inside_the_grid() {
        let icons = [
            Icon::Camera,
            Icon::Video,
            Icon::Region,
            Icon::Fullscreen,
            Icon::Window,
            Icon::LastRegion,
            Icon::Scrolling,
            Icon::AllOutputs,
            Icon::Monitor,
            Icon::Mic,
            Icon::Speaker,
            Icon::Movie,
        ];
        for icon in icons {
            for d in [icon.path(), SLASH] {
                let path = parse_all(d);
                assert!(!path.is_empty());
                let b = path.bounds();
                assert!(
                    b.left() >= -1.0 && b.top() >= -1.0 && b.right() <= 25.0 && b.bottom() <= 25.0,
                    "{d} bounds {b:?}"
                );
            }
        }
    }

    #[test]
    fn ellipsize_fits_its_limit() {
        let s = "Fullscreen recording in progress";
        for max in [0.0, 10.0, 40.0, 60.0, 200.0] {
            let e = ellipsize(s, 13.0, Weight::Medium, max);
            assert!(measure(&e, 13.0, Weight::Medium) <= max, "{e:?} exceeds {max}");
        }
        assert_eq!(ellipsize("ab", 13.0, Weight::Medium, 1000.0), "ab");
        let short = ellipsize(s, 13.0, Weight::Medium, 60.0);
        assert!(short.ends_with('…'), "{short:?}");
    }

    #[test]
    fn missing_glyphs_do_not_panic() {
        let mut buf = vec![0u8; 40 * 20 * 4];
        let mut c = Canvas::new(&mut buf, 40, 20, 1.1, Order::Bgra);
        let w = c.text("日本語 ✓ \u{1F600}", 1.0, 10.0, 13.0, Weight::Medium, WHITE);
        assert!(w > 0.0);
        assert!(measure("日", 13.0, Weight::Bold) > 0.0);
    }

    #[test]
    fn drawing_outside_the_buffer_does_not_panic() {
        let mut buf = vec![0u8; 16 * 16 * 4];
        let mut c = Canvas::new(&mut buf, 16, 16, 1.1, Order::Bgra);
        c.clear(WHITE);
        c.round_rect(Rect::new(-30.0, -30.0, 100.0, 100.0), [5.0; 4], WHITE);
        c.round_rect(Rect::new(1000.0, 1000.0, 10.0, 10.0), [5.0; 4], WHITE);
        c.round_rect(Rect::new(3.0, 3.0, 0.0, -4.0), [5.0; 4], WHITE);
        c.stroke_rect(Rect::new(-10.0, 8.0, 40.0, 40.0), 6.0, 2.0, WHITE);
        c.line(Point { x: -50.0, y: -50.0 }, Point { x: 500.0, y: 3.0 }, 3.0, WHITE);
        c.icon(Icon::Camera, Point { x: -50.0, y: -50.0 }, 24.0, WHITE, true);
        c.icon(Icon::Window, Point { x: 8.0, y: 8.0 }, 100.0, WHITE, false);
        c.text("Hello", -20.0, 8.0, 14.0, Weight::Bold, WHITE);
        c.text("Hi", 500.0, 500.0, 13.0, Weight::Medium, WHITE);
        c.text_centered("Edge", Point { x: 0.0, y: 0.0 }, 13.0, Weight::Medium, WHITE);
        c.punch(Rect::new(-5.0, 2.0, 100.0, 100.0), 0.0);
    }

    #[test]
    #[ignore]
    fn preview() {
        let path = std::env::var("SKREENSHOT_PREVIEW").expect("set SKREENSHOT_PREVIEW to a PNG path");
        let (w, h) = (900u32, 400u32);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        {
            let mut c = Canvas::new(&mut buf, w, h, 1.1, Order::Rgba);
            c.clear(Color::hex(0x130d0b));
            let ink = Color::hex(0xf2e8e4);
            let icons = [
                Icon::Camera,
                Icon::Video,
                Icon::Region,
                Icon::Fullscreen,
                Icon::Window,
                Icon::LastRegion,
                Icon::Scrolling,
                Icon::AllOutputs,
                Icon::Monitor,
                Icon::Mic,
                Icon::Speaker,
                Icon::Movie,
            ];
            for (i, icon) in icons.iter().enumerate() {
                let x = 30.0 + i as f32 * 60.0;
                c.icon(*icon, Point { x, y: 30.0 }, 24.0, ink, false);
                c.icon(*icon, Point { x, y: 70.0 }, 24.0, ink, true);
            }
            let line = "Region Fullscreen Window Last Region";
            c.text(line, 30.0, 110.0, 13.0, Weight::Medium, ink);
            c.text(line, 30.0, 140.0, 13.0, Weight::Bold, ink);
            c.text(line, 30.0, 170.0, 14.0, Weight::Medium, ink);
            c.text(line, 30.0, 200.0, 14.0, Weight::Bold, ink);
            let radii = [[0.0; 4], [4.0; 4], [12.0, 2.0, 12.0, 2.0], [40.0, 8.0, 0.0, 20.0]];
            for (i, r) in radii.iter().enumerate() {
                let x = 30.0 + i as f32 * 200.0;
                let rect = Rect::new(x, 240.0, 180.0, 60.0);
                c.round_rect(rect, *r, Color::hex(0x2b211e));
                c.text_centered("Radius", Point { x: x + 90.0, y: 270.0 }, 14.0, Weight::Medium, ink);
            }
            c.stroke_rect(Rect::new(30.0, 320.0, 180.0, 40.0), 10.0, 1.0, Color::hex(0x6d5f5a));
        }
        let mut pm = tiny_skia::Pixmap::new(w, h).expect("pixmap");
        pm.data_mut().copy_from_slice(&buf);
        pm.save_png(&path).expect("write preview PNG");
    }
}
