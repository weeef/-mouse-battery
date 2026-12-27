//! Pixel drawing: the taskbar widget, the hover card, the battery history chart and the
//! small pixel-art tray icon. Pixels are 0xAARRGGBB, top-down rows.

use crate::config::Style;
use crate::devices::Kind;
use crate::history::{Sample, GAP};
use crate::state::{Entry, Info};
use std::sync::OnceLock;

pub type Rgb = (u8, u8, u8);

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

impl Canvas {
    pub fn new(w: usize, h: usize, fill: u32) -> Canvas {
        Canvas { w, h, px: vec![fill; w.max(1) * h.max(1)] }
    }

    fn blend(&mut self, x: i32, y: i32, c: Rgb, a: f32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || a <= 0.0 {
            return;
        }
        let a = a.min(1.0);
        let i = y as usize * self.w + x as usize;
        let p = self.px[i];
        let mix = |src: u8, dst: u32| (src as f32 * a + dst as f32 * (1.0 - a)).round() as u32;
        let r = mix(c.0, (p >> 16) & 0xFF);
        let g = mix(c.1, (p >> 8) & 0xFF);
        let b = mix(c.2, p & 0xFF);
        self.px[i] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }

    /// Anti-aliased rounded rectangle, filled with `c` at opacity `a`.
    fn round_rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: Rgb, a: f32) {
        let r = r.min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        for py in (y0.floor() as i32)..=(y1.ceil() as i32) {
            for px in (x0.floor() as i32)..=(x1.ceil() as i32) {
                let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                let qx = (fx - fx.clamp(x0 + r, x1 - r)).abs();
                let qy = (fy - fy.clamp(y0 + r, y1 - r)).abs();
                let d = if r > 0.0 {
                    qx.hypot(qy) - r
                } else {
                    (x0 - fx).max(fx - x1).max(y0 - fy).max(fy - y1)
                };
                self.blend(px, py, c, (0.5 - d).clamp(0.0, 1.0) * a);
            }
        }
    }

    /// Anti-aliased line segment of width `w`.
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: Rgb) {
        let pad = w.ceil() as i32 + 1;
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        for py in (y0.min(y1) as i32 - pad)..=(y0.max(y1) as i32 + pad) {
            for px in (x0.min(x1) as i32 - pad)..=(x0.max(x1) as i32 + pad) {
                let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                let t = (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0.0, 1.0);
                let d = (fx - (x0 + t * dx)).hypot(fy - (y0 + t * dy));
                self.blend(px, py, c, coverage(d, w / 2.0));
            }
        }
    }

    /// Filled polygon, 4x4 supersampled. Points are absolute pixels.
    fn polygon(&mut self, pts: &[(f32, f32)], c: Rgb) {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in pts {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        let inside = |x: f32, y: f32| {
            let mut odd = false;
            let mut j = pts.len() - 1;
            for i in 0..pts.len() {
                let ((xi, yi), (xj, yj)) = (pts[i], pts[j]);
                if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                    odd = !odd;
                }
                j = i;
            }
            odd
        };
        for py in (y0.floor() as i32)..=(y1.ceil() as i32) {
            for px in (x0.floor() as i32)..=(x1.ceil() as i32) {
                let mut hits = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        if inside(px as f32 + (sx as f32 + 0.5) / 4.0, py as f32 + (sy as f32 + 0.5) / 4.0) {
                            hits += 1;
                        }
                    }
                }
                self.blend(px, py, c, hits as f32 / 16.0);
            }
        }
    }
}

pub fn rgb_u32(c: Rgb) -> u32 {
    0xFF00_0000 | ((c.0 as u32) << 16) | ((c.1 as u32) << 8) | c.2 as u32
}

fn coverage(dist: f32, half_width: f32) -> f32 {
    (half_width - dist + 0.5).clamp(0.0, 1.0)
}

fn is_light(bg: Rgb) -> bool {
    0.299 * bg.0 as f32 + 0.587 * bg.1 as f32 + 0.114 * bg.2 as f32 > 140.0
}

// ------------------------------------------------------------------ colours

/// Colours of the widget for a dark or light taskbar.
struct Ink {
    normal: Rgb,
    dim: Rgb,
    low: Rgb,
    charge: Rgb,
    full: Rgb,
}

fn ink(bg: Rgb) -> Ink {
    if is_light(bg) {
        Ink { normal: (20, 20, 20), dim: (125, 125, 125), low: (196, 43, 28), charge: (0, 103, 192), full: (16, 124, 16) }
    } else {
        Ink {
            normal: (255, 255, 255),
            dim: (150, 150, 150),
            low: (255, 99, 99),
            charge: (96, 180, 255),
            full: (108, 203, 95),
        }
    }
}

/// Colours of the hover card and history window (follow the Windows app theme).
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Rgb,
    fg: Rgb,
    sub: Rgb,
    grid: Rgb,
    border: Rgb,
    accent: Rgb,
    track: Rgb,
    ink_bg: Rgb,
}

impl Theme {
    pub fn new(light: bool) -> Theme {
        if light {
            Theme {
                bg: (249, 249, 249),
                fg: (26, 26, 26),
                sub: (96, 96, 96),
                grid: (229, 229, 229),
                border: (208, 208, 208),
                accent: (0, 103, 192),
                track: (225, 225, 225),
                ink_bg: (249, 249, 249),
            }
        } else {
            Theme {
                bg: (39, 39, 39),
                fg: (255, 255, 255),
                sub: (170, 170, 170),
                grid: (62, 62, 62),
                border: (72, 72, 72),
                accent: (76, 194, 255),
                track: (64, 64, 64),
                ink_bg: (39, 39, 39),
            }
        }
    }
}

/// Colour of the number for one entry.
fn level_color(e: &Entry, ink: &Ink, dim_asleep: bool) -> Rgb {
    match e.level {
        None => ink.dim,
        _ if e.asleep && dim_asleep => ink.dim,
        _ if e.low => ink.low,
        _ => ink.normal,
    }
}

// ------------------------------------------------------------------ text

fn font(bold: bool) -> Option<&'static fontdue::Font> {
    static BOLD: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    static REGULAR: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    let load = |names: &[&str]| {
        let dir = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())).join("Fonts");
        names.iter().find_map(|name| {
            let bytes = std::fs::read(dir.join(name)).ok()?;
            fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
        })
    };
    if bold {
        BOLD.get_or_init(|| load(&["seguisb.ttf", "segoeui.ttf", "arial.ttf"])).as_ref()
    } else {
        REGULAR.get_or_init(|| load(&["segoeui.ttf", "seguisb.ttf", "arial.ttf"])).as_ref()
    }
}

struct Glyph {
    x: i32,   // ink left relative to pen origin
    top: i32, // ink top relative to baseline (positive = above)
    w: usize,
    h: usize,
    bmp: Vec<u8>,
}

struct Text {
    glyphs: Vec<(f32, Glyph)>, // pen x, glyph
    advance: f32,
    ink_left: i32,
    ink_right: i32,
    ink_top: i32,
    ink_bottom: i32,
}

impl Text {
    fn width(&self) -> f32 {
        (self.ink_right - self.ink_left).max(0) as f32
    }
}

fn layout(text: &str, px: f32, bold: bool) -> Option<Text> {
    let font = font(bold)?;
    let mut pen = 0.0f32;
    let mut out = Text {
        glyphs: vec![],
        advance: 0.0,
        ink_left: i32::MAX,
        ink_right: i32::MIN,
        ink_top: i32::MIN,
        ink_bottom: i32::MAX,
    };
    for ch in text.chars() {
        let (m, bmp) = font.rasterize(ch, px);
        let g = Glyph { x: m.xmin, top: m.ymin + m.height as i32, w: m.width, h: m.height, bmp };
        if g.w > 0 {
            let left = pen.round() as i32 + g.x;
            out.ink_left = out.ink_left.min(left);
            out.ink_right = out.ink_right.max(left + g.w as i32);
            out.ink_top = out.ink_top.max(g.top);
            out.ink_bottom = out.ink_bottom.min(m.ymin);
        }
        out.glyphs.push((pen, g));
        pen += m.advance_width;
    }
    out.advance = pen;
    if out.ink_left > out.ink_right {
        (out.ink_left, out.ink_right, out.ink_top, out.ink_bottom) = (0, 0, 0, 0);
    }
    Some(out)
}

fn draw_text(c: &mut Canvas, t: &Text, x: i32, baseline: i32, color: Rgb) {
    for (pen, g) in &t.glyphs {
        let gx = pen.round() as i32 + g.x + x;
        let gy = baseline - g.top;
        for row in 0..g.h {
            for col in 0..g.w {
                let a = g.bmp[row * g.w + col] as f32 / 255.0;
                c.blend(gx + col as i32, gy + row as i32, color, a);
            }
        }
    }
}

/// Draws `s` with its pen origin at `x` and returns the advance width.
fn text_at(c: &mut Canvas, s: &str, px: f32, bold: bool, x: f32, baseline: f32, color: Rgb) -> f32 {
    match layout(s, px, bold) {
        Some(t) => {
            draw_text(c, &t, x.round() as i32, baseline.round() as i32, color);
            t.advance
        }
        None => 0.0,
    }
}

fn text_advance(s: &str, px: f32, bold: bool) -> f32 {
    layout(s, px, bold).map_or(0.0, |t| t.advance)
}

/// Draws `s` right-aligned so its advance ends at `right`.
fn text_right(c: &mut Canvas, s: &str, px: f32, bold: bool, right: f32, baseline: f32, color: Rgb) {
    let w = text_advance(s, px, bold);
    text_at(c, s, px, bold, right - w, baseline, color);
}

// ------------------------------------------------------------------ marks

/// Mouse outline: a stadium (rounded rectangle with radius = width/2) plus the button split line.
fn draw_mouse(c: &mut Canvas, x0: f32, y0: f32, w: f32, h: f32, lw: f32, color: Rgb) {
    let r = w / 2.0;
    let cx = x0 + r;
    let (cy0, cy1) = (y0 + r, y0 + h - r);
    let line_end = y0 + h * 0.36;
    let pad = lw.ceil() as i32 + 1;
    for py in (y0 as i32 - pad)..=((y0 + h) as i32 + pad) {
        for px in (x0 as i32 - pad)..=((x0 + w) as i32 + pad) {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let outline = ((fx - cx).hypot(fy - fy.clamp(cy0, cy1)) - r).abs();
            let line = (fx - cx).hypot(fy - fy.clamp(y0, line_end));
            let a = coverage(outline, lw / 2.0).max(coverage(line, lw / 2.0));
            c.blend(px, py, color, a);
        }
    }
}

/// Headset outline: a headband arc and two ear cups, in the box (x0, y0, w, h).
fn draw_headset(c: &mut Canvas, x0: f32, y0: f32, w: f32, h: f32, lw: f32, color: Rgb) {
    let cx = x0 + w / 2.0;
    let r = w / 2.0 - lw / 2.0;
    let cy = y0 + r + lw / 2.0;
    let pad = lw.ceil() as i32 + 1;
    // headband: the upper half of a circle, carried down the sides to the cups
    let band_bottom = y0 + h * 0.62;
    for py in (y0 as i32 - pad)..=((y0 + h) as i32 + pad) {
        for px in (x0 as i32 - pad)..=((x0 + w) as i32 + pad) {
            let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
            let d = if fy <= cy {
                ((fx - cx).hypot(fy - cy) - r).abs()
            } else if fy <= band_bottom {
                ((fx - cx).abs() - r).abs()
            } else {
                f32::MAX
            };
            c.blend(px, py, color, coverage(d, lw / 2.0));
        }
    }
    // ear cups
    let (cw, top, bottom) = (w * 0.30, y0 + h * 0.55, y0 + h);
    let rad = cw * 0.35;
    c.round_rect(x0, top, x0 + cw, bottom, rad, color, 1.0);
    c.round_rect(x0 + w - cw, top, x0 + w, bottom, rad, color, 1.0);
}

fn draw_device(c: &mut Canvas, kind: Kind, x0: f32, y0: f32, w: f32, h: f32, lw: f32, color: Rgb) {
    match kind {
        Kind::Mouse => draw_mouse(c, x0, y0, w, h, lw, color),
        Kind::Headset => draw_headset(c, x0, y0, w, h, lw, color),
    }
}

/// Icon width for a device kind at scale 1 (mouse 11 px, headset 15 px).
fn icon_width(kind: Kind) -> f32 {
    match kind {
        Kind::Mouse => 11.0,
        Kind::Headset => 15.0,
    }
}

/// Lightning bolt in the box (x, y, w, h).
fn draw_bolt(c: &mut Canvas, x: f32, y: f32, w: f32, h: f32, color: Rgb) {
    let p = |u: f32, v: f32| (x + u * w, y + v * h);
    c.polygon(&[p(0.62, 0.0), p(0.08, 0.58), p(0.46, 0.58), p(0.34, 1.0), p(0.92, 0.40), p(0.54, 0.40), p(0.70, 0.0)], color);
}

/// Check mark in the box (x, y, w, h).
fn draw_check(c: &mut Canvas, x: f32, y: f32, w: f32, h: f32, lw: f32, color: Rgb) {
    let p = |u: f32, v: f32| (x + u * w, y + v * h);
    let (a, b, d) = (p(0.06, 0.55), p(0.38, 0.86), p(0.96, 0.18));
    c.line(a.0, a.1, b.0, b.1, lw, color);
    c.line(b.0, b.1, d.0, d.1, lw, color);
}

/// Ring of diameter `d` centred at (cx, cy) filled clockwise from the top to `level`%.
fn draw_ring(c: &mut Canvas, cx: f32, cy: f32, d: f32, thick: f32, level: Option<u8>, color: Rgb, track: Rgb) {
    let r = d / 2.0 - thick / 2.0;
    let frac = level.unwrap_or(0) as f32 / 100.0;
    let pad = (d / 2.0).ceil() as i32 + 1;
    for py in (cy as i32 - pad)..=(cy as i32 + pad) {
        for px in (cx as i32 - pad)..=(cx as i32 + pad) {
            let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            let a = coverage((dx.hypot(dy) - r).abs(), thick / 2.0);
            if a <= 0.0 {
                continue;
            }
            let mut ang = dx.atan2(-dy) / std::f32::consts::TAU;
            if ang < 0.0 {
                ang += 1.0;
            }
            if ang <= frac {
                c.blend(px, py, color, a);
            } else {
                c.blend(px, py, track, a * 0.45);
            }
        }
    }
}

// ------------------------------------------------------------------ taskbar widget

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WidgetLook {
    pub style: Style,
    pub bar: bool,
    pub dim_asleep: bool,
}

/// The widget picture, plus the x range of each mouse in it (for clicks and hover).
pub struct Widget {
    pub canvas: Canvas,
    pub hits: Vec<(&'static str, i32, i32)>,
}

pub fn render_widget(entries: &[Entry], look: WidgetLook, bg: Rgb, scale: f32, height: usize) -> Widget {
    let none = [Entry { key: "", kind: Kind::Mouse, level: None, charging: false, asleep: false, low: false, full: false }];
    let entries = if entries.is_empty() { &none[..] } else { entries };
    let s = scale;
    let (pad, icon_h, gap, between, lw) = (6.0 * s, 16.0 * s, 5.0 * s, 12.0 * s, 1.5 * s);
    let (mark_w, mark_gap) = (8.0 * s, 2.5 * s);
    let ring_d = (height as f32 - 6.0 * s).clamp(18.0 * s, 28.0 * s);
    let ink = ink(bg);
    let bar = look.bar && look.style != Style::Ring;

    struct Item {
        key: &'static str,
        text: Option<Text>,
        color: Rgb,
        e: Entry,
        width: f32,
    }
    let font_px = match look.style {
        Style::Ring => (ring_d * 0.40).max(8.0 * s),
        _ => 14.0 * s,
    };
    let items: Vec<Item> = entries
        .iter()
        .map(|e| {
            let label = match (e.level, look.style) {
                (Some(l), Style::Ring) => l.to_string(),
                (Some(l), _) => format!("{l}%"),
                (None, Style::Ring) => "--".into(),
                (None, _) => "--%".into(),
            };
            let text = layout(&label, font_px, true);
            let tw = text.as_ref().map_or(0.0, |t| t.width());
            let mark = if e.charging { mark_gap + mark_w } else { 0.0 };
            let width = match look.style {
                Style::Icon => icon_width(e.kind) * s + gap + tw + mark,
                Style::Compact => tw + mark,
                Style::Ring => ring_d + mark,
            };
            Item { key: e.key, text, color: level_color(e, &ink, look.dim_asleep), e: *e, width }
        })
        .collect();

    let width = 2.0 * pad + items.iter().map(|i| i.width).sum::<f32>() + between * (items.len() as f32 - 1.0);
    let mut c = Canvas::new(width.round() as usize, height, rgb_u32(bg));
    let mut hits = vec![];
    let mut x = pad;
    let bar_h = (2.5 * s).max(2.0);
    let bar_gap = 3.0 * s;
    let mid = height as f32 / 2.0;
    for it in &items {
        let start = x;
        let mut text_x = x;
        if look.style == Style::Icon {
            let icon_w = icon_width(it.e.kind) * s;
            draw_device(&mut c, it.e.kind, x, mid - icon_h / 2.0, icon_w, icon_h, lw, it.color);
            text_x += icon_w + gap;
        }
        let mut after = text_x;
        if let Some(t) = &it.text {
            let ink_h = (t.ink_top - t.ink_bottom) as f32;
            let tw = t.width();
            if look.style == Style::Ring {
                let cx = x + ring_d / 2.0;
                let ring_color = if it.e.charging && !it.e.low { ink.charge } else { it.color };
                draw_ring(&mut c, cx, mid, ring_d, (2.2 * s).max(2.0), it.e.level, ring_color, ink.dim);
                let baseline = (mid - ink_h / 2.0).round() + t.ink_top as f32;
                draw_text(&mut c, t, (cx - tw / 2.0).round() as i32 - t.ink_left, baseline as i32, it.color);
                after = x + ring_d;
            } else {
                let group_h = ink_h + if bar { bar_gap + bar_h } else { 0.0 };
                let top = (mid - group_h / 2.0).round();
                let baseline = top + t.ink_top as f32;
                draw_text(&mut c, t, text_x.round() as i32 - t.ink_left, baseline as i32, it.color);
                if bar {
                    let by = top + ink_h + bar_gap;
                    let level = it.e.level.unwrap_or(0) as f32 / 100.0;
                    let fill = if it.e.low { ink.low } else if it.e.charging { ink.charge } else { it.color };
                    c.round_rect(text_x, by, text_x + tw, by + bar_h, bar_h / 2.0, ink.dim, 0.45);
                    if level > 0.0 {
                        c.round_rect(text_x, by, text_x + (tw * level).max(bar_h), by + bar_h, bar_h / 2.0, fill, 1.0);
                    }
                }
                after = text_x + tw;
            }
        }
        if it.e.charging {
            let mh = 12.0 * s;
            let mx = after + mark_gap;
            if it.e.full {
                draw_check(&mut c, mx, mid - mh / 2.0 + s, mark_w, mh * 0.8, 1.8 * s, ink.full);
            } else {
                draw_bolt(&mut c, mx, mid - mh / 2.0, mark_w, mh, ink.charge);
            }
        }
        x += it.width;
        hits.push((it.key, (start - between / 2.0).round() as i32, (x + between / 2.0).round() as i32));
        x += between;
    }
    Widget { canvas: c, hits }
}

// ------------------------------------------------------------------ hover card

fn card_level_color(e: Option<Entry>, t: &Theme) -> Rgb {
    let ink = ink(t.ink_bg);
    match e {
        None => t.sub,
        Some(e) if e.asleep => t.sub,
        Some(e) if e.low => ink.low,
        Some(e) if e.full => ink.full,
        Some(e) if e.charging => ink.charge,
        Some(_) => t.fg,
    }
}

pub fn render_card(infos: &[Info], t: &Theme, s: f32) -> Canvas {
    let w = 300.0 * s;
    let pad = 14.0 * s;
    let row_h = 58.0 * s;
    let rows = infos.len().max(1) as f32;
    let h = pad * 2.0 + rows * row_h + (rows - 1.0) * 10.0 * s + 22.0 * s;
    let mut c = Canvas::new(w.round() as usize, h.round() as usize, rgb_u32(t.bg));
    // 1px border
    let (cw, ch) = (c.w as f32, c.h as f32);
    c.line(0.5, 0.5, cw - 0.5, 0.5, 1.0, t.border);
    c.line(0.5, ch - 0.5, cw - 0.5, ch - 0.5, 1.0, t.border);
    c.line(0.5, 0.5, 0.5, ch - 0.5, 1.0, t.border);
    c.line(cw - 0.5, 0.5, cw - 0.5, ch - 0.5, 1.0, t.border);

    let mut y = pad;
    if infos.is_empty() {
        text_at(&mut c, "No supported mouse found", 13.0 * s, true, pad, y + 18.0 * s, t.fg);
        text_at(&mut c, "Plug in the receiver and move the mouse.", 11.5 * s, false, pad, y + 38.0 * s, t.sub);
        y += row_h + 10.0 * s;
    }
    for info in infos {
        let e = info.entry;
        let color = card_level_color(e, t);
        // icon
        let ink = ink(t.ink_bg);
        let icon_w = icon_width(info.kind) * 1.2 * s;
        draw_device(&mut c, info.kind, pad, y + 4.0 * s, icon_w, 19.0 * s, 1.6 * s, if e.is_some() { t.fg } else { t.sub });
        let tx = pad + 22.0 * s;
        text_at(&mut c, &info.name, 13.0 * s, true, tx, y + 14.0 * s, t.fg);
        text_at(&mut c, &info.status(), 11.5 * s, false, tx, y + 32.0 * s, t.sub);
        let level = e.and_then(|e| e.level);
        let big = level.map_or("--%".to_string(), |l| format!("{l}%"));
        text_right(&mut c, &big, 22.0 * s, true, w - pad, y + 26.0 * s, color);
        if e.is_some_and(|e| e.charging) {
            let bw = 9.0 * s;
            let bx = w - pad - text_advance(&big, 22.0 * s, true) - bw - 4.0 * s;
            if e.is_some_and(|e| e.full) {
                draw_check(&mut c, bx, y + 10.0 * s, bw, 11.0 * s, 1.8 * s, ink.full);
            } else {
                draw_bolt(&mut c, bx, y + 8.0 * s, bw, 15.0 * s, ink.charge);
            }
        }
        // level bar
        let by = y + 44.0 * s;
        let bh = 5.0 * s;
        let (bx0, bx1) = (tx, w - pad);
        c.round_rect(bx0, by, bx1, by + bh, bh / 2.0, t.track, 1.0);
        if let Some(l) = level.filter(|l| *l > 0) {
            let fill = if e.is_some_and(|e| e.low) { ink.low } else if e.is_some_and(|e| e.asleep) { t.sub } else { t.accent };
            c.round_rect(bx0, by, bx0 + ((bx1 - bx0) * l as f32 / 100.0).max(bh), by + bh, bh / 2.0, fill, 1.0);
        }
        y += row_h + 10.0 * s;
    }
    let hint = "Click for battery history  \u{b7}  Right-click for menu";
    text_at(&mut c, hint, 10.5 * s, false, pad, ch - pad, t.sub);
    c
}

// ------------------------------------------------------------------ history window

/// Everything the history chart needs; `ticks` are x-axis label positions (unix secs).
pub struct Chart<'a> {
    pub name: &'a str,
    pub summary: &'a str,
    pub samples: &'a [Sample],
    pub from: u64,
    pub to: u64,
    pub ticks: &'a [(u64, String)],
    pub tabs: &'a [&'a str],
    pub tab: usize,
    pub low_at: u8,
}

/// Returns the picture and the rectangles of the range tabs (x0, y0, x1, y1).
pub fn render_history(ch: &Chart, t: &Theme, s: f32, w: usize, h: usize) -> (Canvas, Vec<(i32, i32, i32, i32)>) {
    let mut c = Canvas::new(w, h, rgb_u32(t.bg));
    let (wf, hf) = (w as f32, h as f32);
    let ink = ink(t.ink_bg);
    let pad = 20.0 * s;

    text_at(&mut c, ch.name, 17.0 * s, true, pad, pad + 16.0 * s, t.fg);
    text_at(&mut c, ch.summary, 12.0 * s, false, pad, pad + 38.0 * s, t.sub);

    // range tabs, right-aligned
    let mut rects = vec![];
    let (tab_h, tab_pad, tab_gap) = (26.0 * s, 12.0 * s, 6.0 * s);
    let widths: Vec<f32> = ch.tabs.iter().map(|l| text_advance(l, 12.0 * s, true) + 2.0 * tab_pad).collect();
    let mut tx = wf - pad - widths.iter().sum::<f32>() - tab_gap * (widths.len() as f32 - 1.0);
    let ty = pad;
    for (i, (label, tw)) in ch.tabs.iter().zip(&widths).enumerate() {
        let selected = i == ch.tab;
        let (fill, fg) = if selected { (t.accent, if t.bg.0 > 128 { (255, 255, 255) } else { (0, 0, 0) }) } else { (t.track, t.fg) };
        c.round_rect(tx, ty, tx + tw, ty + tab_h, tab_h / 2.0, fill, 1.0);
        text_at(&mut c, label, 12.0 * s, true, tx + tab_pad, ty + tab_h / 2.0 + 4.5 * s, fg);
        rects.push((tx as i32, ty as i32, (tx + tw) as i32, (ty + tab_h) as i32));
        tx += tw + tab_gap;
    }

    // legend
    let ly = pad + 38.0 * s;
    let mut lx = wf - pad;
    for (label, color) in [("Charging", ink.full), ("On battery", t.accent)] {
        let lw = text_advance(label, 11.0 * s, false);
        lx -= lw;
        text_at(&mut c, label, 11.0 * s, false, lx, ly, t.sub);
        lx -= 12.0 * s;
        c.round_rect(lx, ly - 7.0 * s, lx + 8.0 * s, ly + 1.0 * s, 4.0 * s, color, 1.0);
        lx -= 14.0 * s;
    }

    // plot area
    let (px0, py0, px1, py1) = (pad + 36.0 * s, pad + 66.0 * s, wf - pad, hf - pad - 18.0 * s);
    let xs = |time: u64| px0 + (px1 - px0) * ((time.saturating_sub(ch.from)) as f32 / (ch.to - ch.from).max(1) as f32);
    let ys = |level: u8| py1 - (py1 - py0) * level as f32 / 100.0;
    for l in [0u8, 25, 50, 75, 100] {
        let y = ys(l).round() + 0.5;
        c.line(px0, y, px1, y, 1.0, t.grid);
        text_right(&mut c, &format!("{l}%"), 10.5 * s, false, px0 - 8.0 * s, y + 4.0 * s, t.sub);
    }
    if ch.low_at > 0 {
        // dashed line at the alert threshold
        let y = ys(ch.low_at).round() + 0.5;
        let mut x = px0;
        while x < px1 {
            c.line(x, y, (x + 5.0 * s).min(px1), y, 1.0, ink.low);
            x += 9.0 * s;
        }
    }
    for (time, label) in ch.ticks {
        let x = xs(*time);
        if x < px0 - 1.0 || x > px1 + 1.0 {
            continue;
        }
        c.line(x.round() + 0.5, py0, x.round() + 0.5, py1, 1.0, t.grid);
        let lw = text_advance(label, 10.5 * s, false);
        let lx = (x - lw / 2.0).clamp(px0 - 10.0 * s, wf - pad - lw);
        text_at(&mut c, label, 10.5 * s, false, lx, py1 + 16.0 * s, t.sub);
    }

    let pts: Vec<&Sample> = ch.samples.iter().filter(|p| p.t >= ch.from && p.t <= ch.to).collect();
    if pts.is_empty() {
        let msg = "No history for this range yet. It fills in as the mouse reports its battery.";
        let mw = text_advance(msg, 12.0 * s, false);
        text_at(&mut c, msg, 12.0 * s, false, (px0 + px1 - mw) / 2.0, (py0 + py1) / 2.0, t.sub);
        return (c, rects);
    }
    // area under the line, then the line itself
    // each pixel column once, from the segment that covers its centre
    let mut seg = 0;
    for col in (px0.floor() as i32)..(px1.ceil() as i32) {
        let x = col as f32 + 0.5;
        while seg + 1 < pts.len() && xs(pts[seg + 1].t) < x {
            seg += 1;
        }
        let (Some(a), Some(b)) = (pts.get(seg), pts.get(seg + 1)) else { break };
        let (x0, x1) = (xs(a.t), xs(b.t));
        if b.t - a.t > GAP || x < x0 || x > x1 {
            continue;
        }
        let f = (x - x0) / (x1 - x0).max(1e-3);
        let y = ys(a.level) + (ys(b.level) - ys(a.level)) * f;
        let color = if a.charging { ink.full } else { t.accent };
        for py in (y.round() as i32)..(py1 as i32) {
            c.blend(col, py, color, 0.14);
        }
    }
    for pair in pts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b.t - a.t > GAP {
            continue;
        }
        let color = if a.charging { ink.full } else { t.accent };
        c.line(xs(a.t), ys(a.level), xs(b.t), ys(b.level), 2.0 * s, color);
    }
    // a lone sample (no neighbour within GAP) still shows as a dot
    for (i, p) in pts.iter().enumerate() {
        let near = |j: usize| pts.get(j).is_some_and(|q| q.t.abs_diff(p.t) <= GAP);
        if !(i > 0 && near(i - 1)) && !near(i + 1) {
            let (x, y) = (xs(p.t), ys(p.level));
            let r = 2.5 * s;
            c.round_rect(x - r, y - r, x + r, y + r, r, if p.charging { ink.full } else { t.accent }, 1.0);
        }
    }
    (c, rects)
}

// ------------------------------------------------------------------ tray icon (16x16 pixel art)

const MOUSE: [&str; 16] = [
    "...#####...", ".#########.", ".#########.", "###########", "###########", "###########",
    "###########", "###########", "###########", "###########", "###########", "###########",
    "###########", ".#########.", ".#########.", "...#####...",
];
const MOUSE_X: i32 = 2;
const SPLIT: i32 = 5; // row of the line between buttons and palm

fn digit(ch: char) -> &'static str {
    // 3x5 pixel digits; "1" is 1 pixel wide
    match ch {
        '0' => "111101101101111",
        '1' => "11111",
        '2' => "111001111100111",
        '3' => "111001111001111",
        '4' => "101101111001001",
        '5' => "111100111001111",
        '6' => "111100111101111",
        '7' => "111001001001001",
        '8' => "111101111101111",
        '9' => "111101111001111",
        _ => "000000111000000",
    }
}

fn tray_color(e: Option<&Entry>) -> Rgb {
    match e {
        Some(e) if e.level.is_some() && !e.asleep => {
            if e.charging {
                (80, 170, 255)
            } else if e.low {
                (240, 70, 70)
            } else if e.level.unwrap_or(0) <= 35 {
                (245, 190, 50)
            } else {
                (90, 210, 110)
            }
        }
        _ => (150, 150, 150),
    }
}

/// Square tray icon of `size` pixels (16 at 100% scaling), transparent background.
pub fn render_tray_icon(e: Option<&Entry>, size: usize) -> Canvas {
    let mut small = Canvas::new(16, 16, 0);
    let color = rgb_u32(tray_color(e));
    let body = |x: i32, y: i32| {
        (0..16).contains(&y) && (0..11).contains(&x) && MOUSE[y as usize].as_bytes()[x as usize] == b'#'
    };
    let put = |c: &mut Canvas, x: i32, y: i32, v: u32| {
        if (0..16).contains(&x) && (0..16).contains(&y) {
            c.px[(y * 16 + x) as usize] = v;
        }
    };
    for y in 0..16 {
        for x in 0..11 {
            if body(x, y) && ![(1, 0), (-1, 0), (0, 1), (0, -1)].iter().all(|(dx, dy)| body(x + dx, y + dy)) {
                put(&mut small, MOUSE_X + x, y, color);
            }
        }
    }
    for x in 1..10 {
        put(&mut small, MOUSE_X + x, SPLIT, color);
    }
    for y in 0..SPLIT {
        put(&mut small, MOUSE_X + 5, y, color);
    }

    let text = match e.and_then(|e| e.level) {
        Some(l) => l.to_string(),
        None => "--".into(),
    };
    let widths: Vec<i32> = text.chars().map(|c| digit(c).len() as i32 / 5).collect();
    let total = widths.iter().sum::<i32>() + widths.len() as i32 - 1;
    let mut x = MOUSE_X + (11 - total + 1) / 2;
    for (ch, w) in text.chars().zip(&widths) {
        for (i, on) in digit(ch).bytes().enumerate() {
            if on == b'1' {
                put(&mut small, x + i as i32 % w, 8 + i as i32 / w, 0xFFFF_FFFF);
            }
        }
        x += w + 1;
    }

    // bigger tray slot at >100% scaling: scale up keeping hard pixel edges
    let mut out = Canvas::new(size, size, 0);
    for y in 0..size {
        for x in 0..size {
            out.px[y * size + x] = small.px[(y * 16 / size) * 16 + x * 16 / size];
        }
    }
    out
}

#[cfg(test)]
mod preview {
    //! `cargo test preview -- --ignored` with PREVIEW_DIR set writes BMP previews there.
    use super::*;

    fn save(c: &Canvas, name: &str) {
        let Some(dir) = std::env::var_os("PREVIEW_DIR") else { return };
        let (w, h) = (c.w as u32, c.h as u32);
        let mut b = Vec::new();
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&(54 + w * h * 4).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(-(h as i32)).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&32u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for p in &c.px {
            b.extend_from_slice(&p.to_le_bytes());
        }
        std::fs::write(std::path::Path::new(&dir).join(name), b).unwrap();
    }

    fn e(key: &'static str, level: u8, charging: bool, asleep: bool, low: bool) -> Entry {
        let kind = if key.starts_with('h') { Kind::Headset } else { Kind::Mouse };
        Entry { key, kind, level: Some(level), charging, asleep, low, full: charging && level >= 100 }
    }

    #[test]
    #[ignore]
    fn previews() {
        let entries = [e("a", 93, false, false, false), e("h1", 81, false, false, false), e("h2", 42, true, false, false), e("b", 15, false, false, true), e("c", 64, true, false, false), e("d", 100, true, false, false), e("e", 48, false, true, false)];
        let bg = (28, 28, 28);
        let mut rows = vec![];
        for (style, bar) in [(Style::Icon, false), (Style::Icon, true), (Style::Compact, false), (Style::Compact, true), (Style::Ring, false)] {
            for bg in [bg, (238, 238, 238)] {
                rows.push(render_widget(&entries, WidgetLook { style, bar, dim_asleep: true }, bg, 1.5, 60).canvas);
            }
        }
        let w = rows.iter().map(|r| r.w).max().unwrap();
        let mut all = Canvas { w, h: rows.iter().map(|r| r.h).sum(), px: vec![0xFF808080; w * rows.iter().map(|r| r.h).sum::<usize>()] };
        let mut y = 0;
        for r in &rows {
            for ry in 0..r.h {
                all.px[(y + ry) * w..(y + ry) * w + r.w].copy_from_slice(&r.px[ry * r.w..(ry + 1) * r.w]);
            }
            y += r.h;
        }
        save(&all, "widget.bmp");

        let infos = vec![
            Info { key: "wlmouse", kind: Kind::Mouse, name: "Beast X Mini Pro".into(), entry: Some(e("wlmouse", 64, true, false, false)), seen_secs: Some(5), hours_left: None, estimated: true },
            Info { key: "attackshark", kind: Kind::Mouse, name: "Attack Shark X3".into(), entry: Some(e("attackshark", 15, false, false, true)), seen_secs: Some(5), hours_left: Some(3.2), estimated: false },
            Info { key: "hs80", kind: Kind::Headset, name: "Corsair HS80 RGB Wireless".into(), entry: Some(e("hs80", 81, false, false, false)), seen_secs: Some(5), hours_left: Some(14.0), estimated: false },
        ];
        save(&render_card(&infos, &Theme::new(false), 1.5), "card.bmp");

        let now = 1_800_000_000u64;
        let mut samples = vec![];
        let mut level = 100i32;
        let mut t = now - DAY_SECS;
        while t < now {
            let charging = (t / 3600) % 24 > 20;
            level = if charging { (level + 8).min(100) } else { (level - 2).max(3) };
            if (t / 3600) % 24 != 9 {
                samples.push(Sample { t, level: level as u8, charging });
            }
            t += 900;
        }
        let ticks: Vec<(u64, String)> = (1..4).map(|i| (now - DAY_SECS + i * 6 * 3600, format!("{:02}:00", i * 6))).collect();
        let ch = Chart { name: "Attack Shark X3", summary: "15% now  \u{b7}  about 3 h left", samples: &samples, from: now - DAY_SECS, to: now, ticks: &ticks, tabs: &["24 hours", "7 days", "30 days"], tab: 0, low_at: 20 };
        save(&render_history(&ch, &Theme::new(false), 1.5, 1020, 600).0, "history_dark.bmp");
        save(&render_history(&ch, &Theme::new(true), 1.5, 1020, 600).0, "history_light.bmp");
    }

    const DAY_SECS: u64 = 86_400;
}
