#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod gpu;

use eframe::egui::{
    self, Align2, Color32, ColorImage, CursorIcon, FontFamily, FontId, Key, Painter, Pos2, Rect,
    Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, ViewportBuilder,
    ViewportCommand, pos2, vec2,
};
use image::{DynamicImage, ImageBuffer, Rgba, imageops};
use rayon::prelude::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

// ---- Constants & helpers ----------------------------------------------------
const APP_NAME: &str = "Candela";
const FROST: (u8, u8, u8, u8) = (0x3A, 0x40, 0x46, 0x80);

static HAS_SEMI: AtomicBool = AtomicBool::new(false);

fn white(a: u8) -> Color32 { Color32::from_white_alpha(a) }
fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 { Color32::from_rgba_unmultiplied(r, g, b, a) }
fn soft(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    let m = |c: u8| (c as u16 * a as u16 / 255) as u8;
    Color32::from_rgba_premultiplied(m(r), m(g), m(b), a)
}
/// Faint white for surfaces. `white()` brightens far more than its alpha suggests, so keep it for text and lines.
fn tint(a: u8) -> Color32 { soft(255, 255, 255, a) }
fn sans(size: f32) -> FontId { FontId::new(size, FontFamily::Proportional) }
fn semibold(size: f32) -> FontId {
    if HAS_SEMI.load(Ordering::Relaxed) {
        FontId::new(size, FontFamily::Name("semibold".into()))
    } else {
        FontId::new(size, FontFamily::Proportional)
    }
}

fn f0(v: f32) -> String { format!("{v:+.0}") }
fn f2(v: f32) -> String { format!("{v:+.2}") }
fn fkelvin(v: f32) -> String { format!("{:.0}K", 5500.0 + v * 20.0) }

fn lerp_a(a: u8, b: u8, t: f32) -> u8 { (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0)) as u8 }
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    Color32::from_rgb(lerp_a(a.r(), b.r(), t), lerp_a(a.g(), b.g(), t), lerp_a(a.b(), b.b(), t))
}
/// Very short hover fade so the UI feels alive but never laggy.
fn hv(ctx: &egui::Context, id: &str, on: bool) -> f32 {
    ctx.animate_bool_with_time(egui::Id::new(("hv", id)), on, 0.09)
}

/// Inter, bundled so it looks the same on every machine.
fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, bytes) in [
        ("inter", &include_bytes!("../assets/Inter-Regular.ttf")[..]),
        ("inter_sb", &include_bytes!("../assets/Inter-SemiBold.ttf")[..]),
    ] {
        fonts.font_data.insert(name.to_owned(), Arc::new(egui::FontData::from_static(bytes)));
    }
    let base = fonts.families.entry(FontFamily::Proportional).or_default();
    base.insert(0, "inter".to_owned());
    let mut semi = vec!["inter_sb".to_owned()];
    semi.extend(base.iter().cloned());
    fonts.families.insert(FontFamily::Name("semibold".into()), semi);
    HAS_SEMI.store(true, Ordering::Relaxed);
    ctx.set_fonts(fonts);
}

// NOTE: the default egui font has no glyphs for arrows / triangles / stars, so every icon is drawn as shapes.

fn fill_under(p: &Painter, pts: &[Pos2], base_y: f32, col: Color32) {
    if pts.len() < 2 { return; }
    let mut m = egui::Mesh::default();
    for (i, pt) in pts.iter().enumerate() {
        m.colored_vertex(*pt, col);
        m.colored_vertex(pos2(pt.x, base_y), col);
        if i > 0 {
            let k = (i * 2) as u32;
            m.add_triangle(k - 2, k - 1, k);
            m.add_triangle(k - 1, k + 1, k);
        }
    }
    p.add(m);
}

fn grad_bar(p: &Painter, r: Rect, c0: Color32, c1: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(r.left_top(), c0);
    m.colored_vertex(r.right_top(), c1);
    m.colored_vertex(r.right_bottom(), c1);
    m.colored_vertex(r.left_bottom(), c0);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(m);
}

/// Height-animated section body.
fn collapse(ui: &mut egui::Ui, key: &str, open: bool, add: impl FnOnce(&mut egui::Ui)) {
    let id = egui::Id::new(("collapse", key));
    let t = ui.ctx().animate_bool_with_time(id, open, 0.2);
    if t <= 0.0 {
        return;
    }
    let t = t * t * (3.0 - 2.0 * t);
    let full: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
    let w = ui.available_width();
    let start = ui.cursor().min;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(start, vec2(w, 4000.0))));
    if t < 1.0 {
        let clip = Rect::from_min_size(start, vec2(w, full * t)).expand2(vec2(8.0, 0.0));
        child.set_clip_rect(clip.intersect(ui.clip_rect()));
        child.multiply_opacity(t);
    }
    add(&mut child);
    let h = child.min_rect().height();
    ui.data_mut(|d| d.insert_temp(id, h));
    ui.allocate_space(vec2(w, h * t));
}

const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn icon_rgba(size: u32) -> image::RgbaImage {
    let img = image::load_from_memory(ICON_PNG).expect("bundled icon is a valid PNG");
    img.resize_exact(size, size, imageops::FilterType::Lanczos3).to_rgba8()
}

/// Polyline with round caps and joints.
fn round_line(p: &Painter, pts: Vec<Pos2>, col: Color32) {
    for end in [pts[0], pts[pts.len() - 1]] {
        p.circle_filled(end, 0.8, col);
    }
    p.add(Shape::line(pts, Stroke::new(1.6_f32, col)));
}

/// Arrowhead whose tip sits at `tip`, pointing along `dir`.
fn arrow_head(p: &Painter, tip: Pos2, dir: egui::Vec2, size: f32, col: Color32) {
    let d = dir.normalized();
    let n = vec2(-d.y, d.x);
    let (c, s) = (0.8_f32, 0.6_f32); // ~37 degrees
    round_line(p, vec![tip - (d * c + n * s) * size, tip, tip - (d * c - n * s) * size], col);
}

/// Undo: a hook that leaves the arrowhead and loops back below it; `flip` mirrors it for redo.
fn curl_arrow(p: &Painter, c: Pos2, flip: bool, col: Color32) {
    let sx = if flip { -1.0 } else { 1.0 };
    let at = |x: f32, y: f32| pos2(c.x + sx * x, c.y + y - 2.5);
    let (cx, cy, r) = (1.5_f32, 2.5_f32, 3.5_f32);
    let mut path = vec![at(-5.5, -1.0), at(cx, -1.0)];
    for i in 1..=10 {
        let a = (-90.0 + 18.0 * i as f32).to_radians();
        path.push(at(cx + r * a.cos(), cy + r * a.sin()));
    }
    path.push(at(-3.5, 6.0));
    round_line(p, path, col);
    arrow_head(p, at(-5.5, -1.0), vec2(-sx, 0.0), 3.6, col);
}

/// Reset: an open circle with a solid arrowhead, turning anticlockwise.
fn reset_icon(p: &Painter, c: Pos2, col: Color32) {
    let r = 5.2_f32;
    let at = |deg: f32| {
        let a = deg.to_radians();
        c + vec2(a.cos(), a.sin()) * r
    };
    round_line(p, (0..=28).map(|i| at(-120.0 - i as f32 / 28.0 * 285.0)).collect(), col);
    let a = (-50.0_f32).to_radians();
    let dir = vec2(a.sin(), -a.cos());
    let n = vec2(-dir.y, dir.x);
    let base = at(-50.0) + dir * 0.6;
    p.add(Shape::convex_polygon(vec![base + dir * 3.4, base + n * 2.9, base - n * 2.9], col, Stroke::NONE));
}

fn folder_icon(p: &Painter, c: Pos2, col: Color32) {
    let (l, r, t, b) = (c.x - 8.0, c.x + 8.0, c.y - 5.5, c.y + 6.0);
    let pts = vec![
        pos2(l, b),
        pos2(l, t),
        pos2(l + 6.0, t),
        pos2(l + 8.0, t + 2.4),
        pos2(r, t + 2.4),
        pos2(r, b),
        pos2(l, b),
    ];
    p.add(Shape::line(pts, Stroke::new(1.5_f32, col)));
}

fn share_icon(p: &Painter, c: Pos2, col: Color32) {
    let st = Stroke::new(1.5_f32, col);
    let pts = vec![
        pos2(c.x - 5.0, c.y - 1.0),
        pos2(c.x - 5.0, c.y + 5.5),
        pos2(c.x + 5.0, c.y + 5.5),
        pos2(c.x + 5.0, c.y - 1.0),
    ];
    p.add(Shape::line(pts, st));
    p.line_segment([pos2(c.x, c.y + 3.0), pos2(c.x, c.y - 6.0)], st);
    p.add(Shape::line(
        vec![pos2(c.x - 3.0, c.y - 3.2), pos2(c.x, c.y - 6.2), pos2(c.x + 3.0, c.y - 3.2)],
        st,
    ));
}

fn smooth_tex() -> TextureOptions {
    TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR }
}

/// The wheel with a one-pixel soft rim, so its edge never steps.
fn wheel_image(n: usize) -> ColorImage {
    let half = n as f32 / 2.0;
    let mut px = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - half, y as f32 + 0.5 - half);
            let d = (dx * dx + dy * dy).sqrt();
            let t = (d / half).min(1.0);
            let (r, g, b) = hsv_to_rgb(dx.atan2(-dy).to_degrees().rem_euclid(360.0), 0.75, 0.6);
            let ch = |v: f32| ((0.15 + (v - 0.15) * t) * 255.0) as u8;
            let a = ((half - d) / 2.0).clamp(0.0, 1.0);
            px.extend_from_slice(&[ch(r), ch(g), ch(b), (a * 255.0) as u8]);
        }
    }
    ColorImage::from_rgba_unmultiplied([n, n], &px)
}

/// Hue 0 sits at the top and runs clockwise.
fn color_wheel(p: &Painter, c: Pos2, r: f32, hue: f32, amt: f32) {
    let id = egui::Id::new("wheel_tex");
    let tex: TextureHandle = p.ctx().data(|d| d.get_temp(id)).unwrap_or_else(|| {
        let t = p.ctx().load_texture("wheel", wheel_image(256), smooth_tex());
        p.ctx().data_mut(|d| d.insert_temp(id, t.clone()));
        t
    });
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    p.image(tex.id(), Rect::from_center_size(c, vec2(r * 2.0, r * 2.0)), uv, Color32::WHITE);
    let (sn, cs) = hue.to_radians().sin_cos();
    let dot = c + vec2(sn, -cs) * (r * amt / 100.0);
    let (dr, dg, db) = hsv_to_rgb(hue, amt / 100.0, 1.0);
    let fill = rgba((dr * 255.0) as u8, (dg * 255.0) as u8, (db * 255.0) as u8, 255);
    p.circle(dot, 4.5, fill, Stroke::new(1.5_f32, Color32::WHITE));
}

// ---- Tone curve (any number of points, kept monotone) -----------------------
const MAX_PTS: usize = 8;

#[derive(Clone, Copy, PartialEq)]
struct Curve {
    n: usize,
    pts: [(f32, f32); MAX_PTS],
}

impl Default for Curve {
    fn default() -> Self {
        let mut pts = [(0.0_f32, 0.0_f32); MAX_PTS];
        pts[1] = (1.0, 1.0);
        Self { n: 2, pts }
    }
}

impl Curve {
    fn is_identity(&self) -> bool {
        self.n == 2 && self.pts[0] == (0.0, 0.0) && self.pts[1] == (1.0, 1.0)
    }

    fn insert(&mut self, x: f32, y: f32) -> usize {
        let mut idx = 1;
        while idx < self.n - 1 && self.pts[idx].0 < x { idx += 1; }
        let mut k = self.n;
        while k > idx {
            self.pts[k] = self.pts[k - 1];
            k -= 1;
        }
        self.pts[idx] = (x, y);
        self.n += 1;
        self.move_pt(idx, x, y);
        idx
    }

    fn remove(&mut self, i: usize) {
        for k in i..self.n - 1 {
            self.pts[k] = self.pts[k + 1];
        }
        self.n -= 1;
    }

    /// Moves a point while keeping x ordered and y non-decreasing (a proper tone curve).
    fn move_pt(&mut self, i: usize, x: f32, y: f32) {
        if i >= self.n { return; }
        let nx = if i == 0 {
            0.0
        } else if i == self.n - 1 {
            1.0
        } else {
            x.clamp(self.pts[i - 1].0 + 0.03, self.pts[i + 1].0 - 0.03)
        };
        let lo = if i > 0 { self.pts[i - 1].1 } else { 0.0 };
        let hi = if i + 1 < self.n { self.pts[i + 1].1 } else { 1.0 };
        let ny = y.clamp(lo.min(hi), hi.max(lo));
        self.pts[i] = (nx, ny);
    }
}

fn curve_eval(c: &Curve, x: f32) -> f32 {
    let n = c.n;
    let x = x.clamp(0.0, 1.0);
    if n < 2 { return x; }
    let mut d = [0.0_f32; MAX_PTS];
    for i in 0..n - 1 {
        let dx = (c.pts[i + 1].0 - c.pts[i].0).max(1e-4);
        d[i] = (c.pts[i + 1].1 - c.pts[i].1) / dx;
    }
    let mut m = [0.0_f32; MAX_PTS];
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for i in 1..n - 1 {
        m[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) * 0.5 };
    }
    for i in 0..n - 1 {
        if d[i].abs() < 1e-6 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let a = m[i] / d[i];
            let b = m[i + 1] / d[i];
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    let mut i = 0;
    while i < n - 2 && x > c.pts[i + 1].0 { i += 1; }
    let (x0, y0) = c.pts[i];
    let (x1, y1) = c.pts[i + 1];
    let h = (x1 - x0).max(1e-4);
    let t = ((x - x0) / h).clamp(0.0, 1.0);
    let t2 = t * t;
    let t3 = t2 * t;
    (2.0 * t3 - 3.0 * t2 + 1.0) * y0
        + (t3 - 2.0 * t2 + t) * h * m[i]
        + (-2.0 * t3 + 3.0 * t2) * y1
        + (t3 - t2) * h * m[i + 1]
}

fn lut_sample(lut: &[f32], v: f32) -> f32 {
    let t = v.clamp(0.0, 1.0) * 255.0;
    let i = t as usize;
    let f = t - i as f32;
    let a = lut[i.min(255)];
    let b = lut[(i + 1).min(255)];
    a + (b - a) * f
}

// ---- HSL ---------------------------------------------------------------------
const HSL_CENTERS: [f32; 8] = [0.0, 30.0, 60.0, 120.0, 180.0, 220.0, 270.0, 320.0];
const HSL_HALF: [f32; 8] = [35.0, 30.0, 45.0, 65.0, 55.0, 50.0, 55.0, 45.0];
const HSL_COLORS: [Color32; 8] = [
    Color32::from_rgb(235, 64, 52),
    Color32::from_rgb(242, 130, 48),
    Color32::from_rgb(245, 204, 52),
    Color32::from_rgb(76, 204, 102),
    Color32::from_rgb(56, 198, 224),
    Color32::from_rgb(68, 128, 245),
    Color32::from_rgb(156, 88, 242),
    Color32::from_rgb(235, 76, 168),
];

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let h = if d < 1e-6 {
        0.0
    } else if mx == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if mx < 1e-6 { 0.0 } else { d / mx };
    (h, s, mx)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let c = v * s;
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    (r1 + m, g1 + m, b1 + m)
}

// ---- Color Grade --------------------------------------------------------------
#[derive(Clone, Copy, PartialEq)]
struct Grade {
    exposure: f32,
    contrast: f32,
    highlights: f32,
    shadows: f32,
    whites: f32,
    blacks: f32,
    temp: f32,
    tint: f32,
    vibrance: f32,
    saturation: f32,
    curve: Curve,
    hsl: [[f32; 3]; 8], // per color band: hue, saturation, luminance (-100..100)
    texture: f32,
    clarity: f32,
    dehaze: f32,
    vignette: f32,
    effect: u8, // index into EFFECTS
    strength: u8, // 0 soft, 1 medium, 2 heavy
    wheels: [[f32; 2]; 3], // shadows, midtones, highlights: hue degrees, strength 0..100
}

impl Default for Grade {
    fn default() -> Self {
        Self {
            exposure: 0.0,
            contrast: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            temp: 0.0,
            tint: 0.0,
            vibrance: 0.0,
            saturation: 0.0,
            curve: Curve::default(),
            hsl: [[0.0; 3]; 8],
            texture: 0.0,
            clarity: 0.0,
            dehaze: 0.0,
            vignette: 0.0,
            effect: 0,
            strength: 1,
            wheels: [[0.0; 2]; 3],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct CropRect {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        Self { min_x: 0.0, min_y: 0.0, max_x: 1.0, max_y: 1.0 }
    }
}

struct FilmItem {
    path: PathBuf,
    name: String,
    thumb: TextureHandle,
    born: f64,
    grade: Grade,
    crop: CropRect,
}

const EFFECTS: [&str; 39] = [
    "None", "Mono", "Sepia", "Invert", "Poster", "Grain", "Pixel", "Blur", "Glow", "Chroma",
    "Halation", "CRT", "Fisheye", "Cross Process", "Datamosh", "RGB Split", "Film Burn", "Glitch",
    "Kaleidoscope", "Prism", "Pixel Sort", "Orton", "Infrared", "ASCII Art", "Ink", "Halftone",
    "Newsprint", "Silver Gelatin", "CRT Mod", "Line Raster", "Stipple", "Neon Edge", "Dither", "Thermal",
    "Duotone", "Tilt Shift", "Crystallize", "Warp", "Emboss",
];
const PIXEL_SORT: u8 = 20;

/// Every effect's three variants, named in full. Glow keeps Soft / Medium / Heavy.
fn variant_names(effect: usize) -> Option<[&'static str; 3]> {
    Some(match effect {
        1 => ["Faded Mono", "Mono", "Red Filter"],
        2 => ["Cyanotype", "Sepia", "Selenium"],
        3 => ["Solarize", "Invert", "Luma Invert"],
        4 => ["Subtle Poster", "Poster", "Bold Poster"],
        5 => ["Fine Grain", "Film Grain", "Color Grain"],
        6 => ["Fine Pixel", "Pixel", "Pixel Grid"],
        7 => ["Motion Blur", "Blur", "Zoom Blur"],
        9 => ["Horizontal Chroma", "Radial Chroma", "Diagonal Chroma"],
        10 => ["Amber Halo", "Halation", "Crimson Halo"],
        11 => ["Flat CRT", "CRT", "Bulb CRT"],
        12 => ["Mild Fisheye", "Fisheye", "Pincushion"],
        13 => ["Teal Cross", "Cross Process", "Magenta Cross"],
        14 => ["Slip Mosh", "Datamosh", "Smear Mosh"],
        15 => ["Vertical Split", "RGB Split", "Diagonal Split"],
        16 => ["Burn Left", "Film Burn", "Burn Edges"],
        17 => ["Slip Glitch", "Glitch", "Hard Glitch"],
        18 => ["6-Fold", "8-Fold", "14-Fold"],
        19 => ["Soft Prism", "Prism", "Linear Prism"],
        20 => ["Shadow Sort", "Pixel Sort", "Highlight Sort"],
        21 => ["Subtle Orton", "Orton", "Dream Haze"],
        22 => ["Mono IR", "Infrared", "Aerochrome"],
        23 => ["Mono ASCII", "Color ASCII", "Matrix ASCII"],
        24 => ["Line Art", "Ink", "Blueprint"],
        25 => ["Mono Dots", "Halftone", "Pop Dots"],
        26 => ["Fine Print", "Newsprint", "Red Print"],
        27 => ["Soft Silver", "Silver Gelatin", "Hard Silver"],
        28 => ["Wobble Mod", "Rainbow Mod", "Rolling Mod"],
        29 => ["Phosphor Lines", "Engraving", "Hatch Lines"],
        30 => ["Fine Stipple", "Stipple", "Dust Fade"],
        31 => ["Violet Neon", "Cyan Neon", "Hot Neon"],
        32 => ["Mono Dither", "Game Boy", "Amber Dither"],
        33 => ["Rainbow Thermal", "Iron Thermal", "Arctic Thermal"],
        34 => ["Teal Orange", "Vaporwave", "Cobalt Gold"],
        35 => ["Tilt Shift", "Vertical Tilt", "Iris Blur"],
        36 => ["Crystallize", "Stained Glass", "Facets"],
        37 => ["Swirl", "Ripple", "Waves"],
        38 => ["Emboss", "Color Relief", "Metal Relief"],
        _ => return None,
    })
}

fn variant_label(effect: usize, level: usize) -> String {
    match variant_names(effect) {
        Some(names) => names[level].to_string(),
        None => format!("{} {}", ["Soft", "Medium", "Heavy"][level], EFFECTS[effect]),
    }
}

/// Sorts each row's mid-tone runs by brightness. A real sort is far quicker on the CPU than in a shader.
fn pixel_sort(rgba: &mut [u8], w: u32, strength: u8) {
    let (lo, hi) = [(5, 100), (60, 225), (150, 252)][strength.min(2) as usize];
    let luma = |p: &[u8; 4]| (p[0] as u32 * 54 + p[1] as u32 * 183 + p[2] as u32 * 19) >> 8;
    rgba.par_chunks_mut(w as usize * 4).for_each(|row| {
        let mut px: Vec<[u8; 4]> = row.chunks(4).map(|c| [c[0], c[1], c[2], c[3]]).collect();
        let inside = |p: &[u8; 4]| p[3] > 8 && (lo..hi).contains(&luma(p));
        for run in px.chunk_by_mut(|a, b| inside(a) == inside(b)) {
            if inside(&run[0]) {
                run.sort_unstable_by_key(|p| luma(p));
            }
        }
        row.copy_from_slice(px.as_flattened());
    });
}

// ---- Image Grading -------------------------------------------------------------
fn apply_grade(src: &ImageBuffer<Rgba<u8>, Vec<u8>>, g: &Grade) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let (w, h) = src.dimensions();
    let mut out = vec![0u8; (w * h * 4) as usize];
    let src_raw = src.as_raw();
    // nothing but an effect asked for: skip the per-pixel grade entirely
    let identity = Grade { effect: 0, strength: 1, ..*g } == Grade::default();

    let exp_mult = g.exposure.exp2();
    let contrast_mult = 1.0 + (g.contrast / 100.0) * 0.65;
    let hi_amt = g.highlights / 100.0;
    let sh_amt = g.shadows / 100.0;
    let wh_amt = g.whites / 100.0;
    let bl_amt = g.blacks / 100.0;
    let temp_amt = g.temp / 100.0;
    let tint_amt = g.tint / 100.0;
    let vib_amt = g.vibrance / 100.0;
    let dehaze_amt = g.dehaze / 100.0;
    let sat_mult = (1.0 + g.saturation / 100.0 + dehaze_amt * 0.15).max(0.0);
    let clarity_amt = (g.clarity + g.texture * 0.5) / 100.0;
    let vig_amt = g.vignette / 100.0;

    let curve_on = !g.curve.is_identity();
    let lut: Vec<f32> = if curve_on {
        (0..256).map(|i| curve_eval(&g.curve, i as f32 / 255.0)).collect()
    } else {
        Vec::new()
    };
    let hsl_on = g.hsl.iter().any(|b| b.iter().any(|v| v.abs() > 0.01));

    let wheel: [[f32; 3]; 3] = g.wheels.map(|[hue, amt]| {
        let (r, gr, b) = hsv_to_rgb(hue, 1.0, 1.0);
        let l = 0.2126 * r + 0.7152 * gr + 0.0722 * b;
        let k = amt / 100.0 * 0.3;
        [(r - l) * k, (gr - l) * k, (b - l) * k]
    });

    if identity {
        out.copy_from_slice(src_raw);
    } else {
    out.par_chunks_mut((w * 4) as usize)
        .enumerate()
        .for_each(|(y, row)| {
            let v = y as f32 / h.max(1) as f32;
            let row_offset = y * (w as usize) * 4;

            for x in 0..w as usize {
                let u = x as f32 / w.max(1) as f32;
                let idx = row_offset + x * 4;

                let mut r = src_raw[idx] as f32 / 255.0;
                let mut gr = src_raw[idx + 1] as f32 / 255.0;
                let mut b = src_raw[idx + 2] as f32 / 255.0;
                let a = src_raw[idx + 3];

                r = r * exp_mult * (1.0 + temp_amt * 0.16 + tint_amt * 0.08);
                gr = gr * exp_mult * (1.0 - tint_amt * 0.12);
                b = b * exp_mult * (1.0 - temp_amt * 0.16 + tint_amt * 0.08);

                let lum = (0.2126 * r + 0.7152 * gr + 0.0722 * b).clamp(0.0, 1.0);
                let sh_w = (1.0 - lum).powi(2);
                let hi_w = lum.powi(2);
                let wh_w = lum.powi(4);
                let bl_w = (1.0 - lum).powi(4);

                let tonal_delta = sh_amt * sh_w * 0.45
                    + hi_amt * hi_w * 0.40
                    + wh_amt * wh_w * 0.30
                    + bl_amt * bl_w * 0.30;

                r += tonal_delta;
                gr += tonal_delta;
                b += tonal_delta;

                let mid_punch = (lum - 0.5) * clarity_amt * 0.25;
                r = (r - 0.5) * contrast_mult + 0.5 + mid_punch;
                gr = (gr - 0.5) * contrast_mult + 0.5 + mid_punch;
                b = (b - 0.5) * contrast_mult + 0.5 + mid_punch;

                if dehaze_amt.abs() > 0.001 {
                    let f = 1.0 + dehaze_amt * 0.22;
                    let k = dehaze_amt * 0.05;
                    r = (r - k - 0.5) * f + 0.5;
                    gr = (gr - k - 0.5) * f + 0.5;
                    b = (b - k - 0.5) * f + 0.5;
                }

                if curve_on {
                    r = lut_sample(&lut, r);
                    gr = lut_sample(&lut, gr);
                    b = lut_sample(&lut, b);
                }

                let luma = 0.2126 * r + 0.7152 * gr + 0.0722 * b;
                let sat_level = (r.max(gr).max(b) - r.min(gr).min(b)).clamp(0.0, 1.0);
                let eff_sat = (sat_mult + (1.0 - sat_level) * vib_amt).max(0.0);
                r = luma + (r - luma) * eff_sat;
                gr = luma + (gr - luma) * eff_sat;
                b = luma + (b - luma) * eff_sat;

                if hsl_on {
                    let (hh, ss, vv) = rgb_to_hsv(r.clamp(0.0, 1.0), gr.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
                    if ss > 0.02 {
                        let mut dh = 0.0;
                        let mut ds = 0.0;
                        let mut dl = 0.0;
                        for i in 0..8 {
                            let mut d = (hh - HSL_CENTERS[i]).abs();
                            if d > 180.0 { d = 360.0 - d; }
                            let t = 1.0 - d / HSL_HALF[i];
                            if t > 0.0 {
                                let wgt = t * t * (3.0 - 2.0 * t);
                                dh += wgt * g.hsl[i][0];
                                ds += wgt * g.hsl[i][1];
                                dl += wgt * g.hsl[i][2];
                            }
                        }
                        let sw = (ss * 2.5).clamp(0.0, 1.0);
                        let nh = hh + dh / 100.0 * 30.0 * sw;
                        let ns = (ss * (1.0 + ds / 100.0 * sw)).clamp(0.0, 1.0);
                        let nv = (vv + dl / 100.0 * 0.25 * sw).clamp(0.0, 1.0);
                        let (nr, ng, nb) = hsv_to_rgb(nh, ns, nv);
                        r = nr;
                        gr = ng;
                        b = nb;
                    }
                }

                let l = (0.2126 * r + 0.7152 * gr + 0.0722 * b).clamp(0.0, 1.0);
                let wts = [(1.0 - l) * (1.0 - l), 4.0 * l * (1.0 - l), l * l];
                for (tint, wt) in wheel.iter().zip(wts) {
                    r += tint[0] * wt;
                    gr += tint[1] * wt;
                    b += tint[2] * wt;
                }

                if vig_amt.abs() > 0.001 {
                    let dx = u - 0.5;
                    let dy = v - 0.5;
                    let d2 = (dx * dx + dy * dy) * 2.0;
                    let factor = 1.0 + vig_amt * d2 * 0.65;
                    r *= factor;
                    gr *= factor;
                    b *= factor;
                }

                let dst = x * 4;
                row[dst] = (r.clamp(0.0, 1.0) * 255.0) as u8;
                row[dst + 1] = (gr.clamp(0.0, 1.0) * 255.0) as u8;
                row[dst + 2] = (b.clamp(0.0, 1.0) * 255.0) as u8;
                row[dst + 3] = a;
            }
        });
    }

    if g.effect == PIXEL_SORT {
        pixel_sort(&mut out, w, g.strength);
    } else if g.effect != 0 {
        // a driver panic must not take the preview thread down with it
        let fx = std::panic::catch_unwind(|| gpu::run(&out, w, h, g.effect as u32, g.strength as u32)).ok().flatten();
        if let Some(px) = fx {
            out = px;
        }
    }

    ImageBuffer::from_raw(w, h, out).unwrap()
}

fn compute_histogram(buf: &ImageBuffer<Rgba<u8>, Vec<u8>>) -> ([u32; 64], [u32; 64], [u32; 64]) {
    let mut r_bins = [0u32; 64];
    let mut g_bins = [0u32; 64];
    let mut b_bins = [0u32; 64];
    for px in buf.pixels().step_by(2) {
        r_bins[(px[0] as usize * 63) / 255] += 1;
        g_bins[(px[1] as usize * 63) / 255] += 1;
        b_bins[(px[2] as usize * 63) / 255] += 1;
    }
    (r_bins, g_bins, b_bins)
}

// ---- Export -----------------------------------------------------------------
#[derive(Clone, Copy, PartialEq)]
enum Format { Png, Jpg, Webp }

#[derive(Clone, Copy, PartialEq)]
struct ExportOpts {
    format: Format,
    scale: u32, // percent of the cropped size
    quality: u8, // JPG only: PNG and WebP are written lossless
    transparent: bool,
}

impl Default for ExportOpts {
    fn default() -> Self { Self { format: Format::Png, scale: 100, quality: 92, transparent: true } }
}

fn cropped_size(w: u32, h: u32, c: CropRect) -> (u32, u32) {
    (((c.max_x - c.min_x) * w as f32).round().max(1.0) as u32, ((c.max_y - c.min_y) * h as f32).round().max(1.0) as u32)
}

fn scaled(v: u32, pct: u32) -> u32 { (v * pct / 100).max(1) }

/// Grade, crop, resize, flatten and encode.
fn encode(src: &ImageBuffer<Rgba<u8>, Vec<u8>>, g: &Grade, crop: CropRect, o: ExportOpts) -> image::ImageResult<Vec<u8>> {
    let mut img = apply_grade(src, g);
    let (w, h) = img.dimensions();
    if crop != CropRect::default() {
        let x = ((crop.min_x * w as f32).round() as u32).min(w - 1);
        let y = ((crop.min_y * h as f32).round() as u32).min(h - 1);
        let (cw, ch) = cropped_size(w, h, crop);
        img = imageops::crop_imm(&img, x, y, cw.min(w - x), ch.min(h - y)).to_image();
    }
    if o.scale < 100 {
        img = imageops::resize(&img, scaled(img.width(), o.scale), scaled(img.height(), o.scale), imageops::FilterType::Lanczos3);
    }
    if !o.transparent || o.format == Format::Jpg {
        for px in img.pixels_mut() {
            let a = px[3] as u32;
            for i in 0..3 {
                px[i] = ((px[i] as u32 * a + 255 * (255 - a)) / 255) as u8;
            }
            px[3] = 255;
        }
    }
    let mut out = Vec::new();
    let img = DynamicImage::ImageRgba8(img);
    match o.format {
        Format::Png => img.write_with_encoder(image::codecs::png::PngEncoder::new(&mut out))?,
        Format::Jpg => DynamicImage::ImageRgb8(img.to_rgb8())
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, o.quality))?,
        Format::Webp => img.write_with_encoder(image::codecs::webp::WebPEncoder::new_lossless(&mut out))?,
    }
    Ok(out)
}

fn segmented(ui: &mut egui::Ui, id: &str, r: Rect, labels: &[&str], sel: usize) -> Option<usize> {
    let mut picked = None;
    ui.painter().rect_filled(r, 7.0, tint(16));
    let w = r.width() / labels.len() as f32;
    for (i, label) in labels.iter().enumerate() {
        let cell = Rect::from_min_size(pos2(r.left() + w * i as f32, r.top()), vec2(w, r.height()));
        let resp = ui.interact(cell, egui::Id::new((id, i)), Sense::click());
        if resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
        if resp.clicked() { picked = Some(i); }
        let on = i == sel;
        if on { ui.painter().rect_filled(cell.shrink(2.0), 5.0, tint(38)); }
        let ink = white(if on { 255 } else if resp.hovered() { 225 } else { 150 });
        ui.painter().text(cell.center(), Align2::CENTER_CENTER, *label, semibold(11.0), ink);
    }
    picked
}

fn dialog_button(ui: &mut egui::Ui, label: &str, r: Rect, primary: bool) -> bool {
    let resp = ui.interact(r, egui::Id::new(("export_dlg", label)), Sense::click());
    if resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
    let h = resp.hovered();
    ui.painter().rect_filled(r, 8.0, tint(if primary { if h { 56 } else { 32 } } else if h { 24 } else { 8 }));
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, semibold(11.0), white(if primary { 250 } else { 190 }));
    resp.clicked()
}

// ---- Background Worker & App State -----------------------------------------
type ThumbMsg = (usize, ImageBuffer<Rgba<u8>, Vec<u8>>);

#[allow(clippy::large_enum_variant)]
enum WorkerMsg {
    Load(DynamicImage),
    Grade(Grade, bool), // true = quick draft while the mouse is held
}

struct EditorApp {
    glass: bool,
    wake: Arc<std::sync::OnceLock<egui::Context>>,
    thumbs: Vec<Option<TextureHandle>>,
    thumb_asked: [bool; EFFECTS.len() * 3],
    fx_sub: Option<u8>,   // effect whose variants are showing
    fx_sub_shown: u8,     // kept while the substrip fades out
    fx_cursor: usize,     // keyboard highlight in the effects list
    fx_kb_until: f64,     // keeps the list open after an arrow key
    fx_anim: bool,        // list is gliding to the cursor
    fx_off_anim: f32,
    fx_offset: f32,
    tile_scale: f32,      // one-shot inputs for effect_tile
    tile_tilt: egui::Vec2,
    thumb_tx: Sender<(u8, u8)>,
    thumb_rx: Receiver<ThumbMsg>,
    fx_rect: Rect,
    logo: Option<TextureHandle>,
    filmstrip: Vec<FilmItem>,
    active_idx: Option<usize>,
    full_res: Option<ImageBuffer<Rgba<u8>, Vec<u8>>>,
    orig_tex: Option<TextureHandle>,
    edit_tex: Option<TextureHandle>,
    glass_tex: Option<TextureHandle>, // blurred, 2px transparent frame: frosted backing for every floating panel
    hist: ([u32; 64], [u32; 64], [u32; 64]),

    export_open: bool,
    export_blur: Option<TextureHandle>, // soft copy of the photo, shown through the export menu
    photo_rect: Rect,
    export_opts: ExportOpts,
    export_est: Option<(ExportOpts, usize)>,
    hist_shown: [[f32; 64]; 3], // eases toward `hist`

    grade: Grade,
    last_sent: Grade,
    sent_draft: bool,
    crop: CropRect,
    crop_mode: bool,
    before_mode: bool,
    zoom: f32,
    view_pct: f32,
    history: Vec<(Grade, CropRect)>,
    redo_stack: Vec<(Grade, CropRect)>,

    open_light: bool,
    open_color: bool,
    open_curve: bool,
    open_wheels: bool,
    open_detail: bool,
    selected_hsl: usize,
    curve_sel: usize,
    status: String,

    strip_scroll: f32,
    strip_suppressed: bool,

    tx: Sender<WorkerMsg>,
    rx: Receiver<ImageBuffer<Rgba<u8>, Vec<u8>>>,
}

impl EditorApp {
    fn new(glass: bool) -> Self {
        let (tx_job, rx_job) = mpsc::channel::<WorkerMsg>();
        let (tx_done, rx_done) = mpsc::channel::<ImageBuffer<Rgba<u8>, Vec<u8>>>();

        let wake = Arc::new(std::sync::OnceLock::<egui::Context>::new());
        let worker_wake = wake.clone();
        thread::spawn(move || {
            let wake = worker_wake;
            let mut draft_src: Option<ImageBuffer<Rgba<u8>, Vec<u8>>> = None;
            let mut cached: Option<ImageBuffer<Rgba<u8>, Vec<u8>>> = None;
            while let Ok(first) = rx_job.recv() {
                // skip stale grades, but never a photo load: every later grade depends on it
                let mut pending = None;
                for msg in std::iter::once(first).chain(rx_job.try_iter()) {
                    match msg {
                        WorkerMsg::Load(img) => {
                            cached = Some(img.thumbnail(1400, 1400).to_rgba8());
                            draft_src = Some(img.thumbnail(700, 700).to_rgba8());
                            pending = None;
                        }
                        WorkerMsg::Grade(g, draft) => pending = Some((g, draft)),
                    }
                }
                if let Some((g, draft)) = pending {
                    let Some(src) = (if draft { &draft_src } else { &cached }) else { continue };
                    let _ = tx_done.send(apply_grade(src, &g));
                    if let Some(ctx) = wake.get() {
                        ctx.request_repaint(); // show the result even if the mouse is still
                    }
                }
            }
        });

        let (thumb_tx, thumb_jobs) = mpsc::channel::<(u8, u8)>();
        let (thumb_done, thumb_rx) = mpsc::channel();
        let thumb_wake = wake.clone();
        thread::spawn(move || {
            let src = image::load_from_memory(include_bytes!("../assets/thumb.png")).expect("bundled thumbnail").to_rgba8();
            while let Ok((effect, strength)) = thumb_jobs.recv() {
                let _ = thumb_done.send((effect as usize * 3 + strength as usize, apply_grade(&src, &Grade { effect, strength, ..Grade::default() })));
                if let Some(ctx) = thumb_wake.get() {
                    ctx.request_repaint();
                }
            }
        });

        Self {
            thumbs: vec![None; EFFECTS.len() * 3],
            thumb_asked: [false; EFFECTS.len() * 3],
            fx_sub: None,
            fx_sub_shown: 0,
            fx_cursor: 0,
            fx_kb_until: 0.0,
            fx_anim: false,
            fx_off_anim: 0.0,
            fx_offset: 0.0,
            tile_scale: 1.0,
            tile_tilt: egui::Vec2::ZERO,
            thumb_tx,
            thumb_rx,
            fx_rect: Rect::NOTHING,
            wake,
            glass,
            logo: None,
            filmstrip: Vec::new(),
            active_idx: None,
            full_res: None,
            orig_tex: None,
            edit_tex: None,
            glass_tex: None,
            hist: ([0; 64], [0; 64], [0; 64]),
            export_open: false,
            export_blur: None,
            photo_rect: Rect::NOTHING,
            export_opts: ExportOpts::default(),
            export_est: None,
            hist_shown: [[0.0; 64]; 3],
            grade: Grade::default(),
            last_sent: Grade::default(),
            sent_draft: false,
            crop: CropRect::default(),
            crop_mode: false,
            before_mode: false,
            zoom: 1.0,
            view_pct: 100.0,
            history: Vec::new(),
            redo_stack: Vec::new(),
            open_light: true,
            open_color: true,
            open_curve: true,
            open_wheels: true,
            open_detail: true,
            selected_hsl: 0,
            curve_sel: usize::MAX,
            status: String::new(),
            strip_scroll: 0.0,
            strip_suppressed: false,
            tx: tx_job,
            rx: rx_done,
        }
    }

    fn undo(&mut self) {
        if let Some((g, c)) = self.history.pop() {
            self.redo_stack.push((self.grade, self.crop));
            self.grade = g;
            self.crop = c;
        }
    }

    fn redo(&mut self) {
        if let Some((g, c)) = self.redo_stack.pop() {
            self.history.push((self.grade, self.crop));
            self.grade = g;
            self.crop = c;
        }
    }

    fn pick_and_load(&mut self, ctx: &egui::Context) {
        if let Some(paths) = rfd::FileDialog::new()
            .add_filter("Images", &["png", "jpg", "jpeg", "webp", "bmp"])
            .pick_files()
        {
            self.load_images(paths, ctx);
        }
    }

    fn load_images(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let before = self.filmstrip.len();
        for path in paths {
            if let Ok(dyn_img) = image::open(&path) {
                let thumb_rgba = dyn_img.thumbnail(200, 140).to_rgba8();
                let (tw, th) = thumb_rgba.dimensions();
                let t_img = ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], thumb_rgba.as_raw());
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Photo".into());
                let handle = ctx.load_texture(format!("film_{}", self.filmstrip.len()), t_img, TextureOptions::LINEAR);
                self.filmstrip.push(FilmItem {
                    path,
                    name,
                    thumb: handle,
                    born: ctx.input(|i| i.time),
                    grade: Grade::default(),
                    crop: CropRect::default(),
                });
            }
        }
        if self.filmstrip.len() > before {
            let last = self.filmstrip.len() - 1;
            self.select_film(last, ctx);
            // slide the strip away after importing; hover the bottom edge to bring it back
            self.strip_suppressed = true;
            self.strip_scroll = f32::MAX;
        }
    }

    fn select_film(&mut self, idx: usize, ctx: &egui::Context) {
        if let Some(item) = self.filmstrip.get(idx) {
            self.active_idx = Some(idx);
            self.grade = item.grade;
            self.crop = item.crop;
            self.crop_mode = false;
            self.before_mode = false;
            self.curve_sel = usize::MAX;
            self.history.clear();
            self.redo_stack.clear();

            if let Ok(dyn_img) = image::open(&item.path) {
                let full = dyn_img.to_rgba8();
                let preview = dyn_img.thumbnail(1400, 1400).to_rgba8();
                let (pw, ph) = preview.dimensions();
                let cimg = ColorImage::from_rgba_unmultiplied([pw as usize, ph as usize], preview.as_raw());
                self.orig_tex = Some(ctx.load_texture("orig", cimg.clone(), TextureOptions::LINEAR));
                self.edit_tex = Some(ctx.load_texture("edit", cimg, TextureOptions::LINEAR));
                self.hist = compute_histogram(&preview);

                let _ = self.tx.send(WorkerMsg::Load(dyn_img));
                let _ = self.tx.send(WorkerMsg::Grade(self.grade, false));
                self.last_sent = self.grade;
                self.sent_draft = false;

                let (fw, fh) = full.dimensions();
                self.full_res = Some(full);
                self.status = format!("{} x {} px", fw, fh);
            }
        }
    }

    /// Blurred photo behind a floating panel, clipped to where the two overlap. Draw the glass tint over it.
    fn frost(&self, p: &Painter, r: Rect, radius: u8, alpha: f32) {
        let Some(tex) = &self.glass_tex else { return };
        let photo = self.photo_rect;
        if !photo.is_positive() { return; }
        let under = r.intersect(photo);
        if !under.is_positive() { return; }
        let [tw, th] = tex.size();
        let (sw, sh) = ((tw - 4) as f32, (th - 4) as f32);
        let uv = |q: Pos2| pos2(
            (2.0 + (q.x - photo.left()) / photo.width() * sw) / tw as f32,
            (2.0 + (q.y - photo.top()) / photo.height() * sh) / th as f32,
        );
        let round = |x: f32, y: f32| if (x == r.left() || x == r.right()) && (y == r.top() || y == r.bottom()) { radius } else { 0 };
        let corners = egui::CornerRadius {
            nw: round(under.left(), under.top()),
            ne: round(under.right(), under.top()),
            sw: round(under.left(), under.bottom()),
            se: round(under.right(), under.bottom()),
        };
        let uvr = Rect::from_min_max(uv(under.min), uv(under.max));
        p.add(Shape::Rect(egui::epaint::RectShape::filled(under, corners, Color32::WHITE.gamma_multiply(alpha)).with_texture(tex.id(), uvr)));
    }

    /// A 4:3 effect thumbnail; the selection ring goes round the picture only.
    #[allow(clippy::too_many_arguments)]
    fn effect_tile(&mut self, p: &Painter, pic: Rect, effect: usize, level: usize, on: bool, hovered: bool, fade: f32) {
        let sc = std::mem::replace(&mut self.tile_scale, 1.0);
        let tilt = std::mem::replace(&mut self.tile_tilt, egui::Vec2::ZERO);
        let pic = Rect::from_center_size(pic.center(), pic.size() * sc);
        p.rect_filled(pic, 2.0, rgba(0, 0, 0, 55).gamma_multiply(fade));
        if hovered {
            p.rect_filled(pic, 2.0, tint(16).gamma_multiply(fade));
        }
        let key = effect * 3 + level;
        if let Some(tex) = &self.thumbs[key] {
            // parallax: the frame stays put, the picture drifts inside it (a rounded rect keeps the edge anti-aliased)
            let k = 0.045;
            let tuv = Rect::from_min_max(
                pos2(k + tilt.x * k, k + tilt.y * k),
                pos2(1.0 - k + tilt.x * k, 1.0 - k + tilt.y * k),
            );
            p.add(Shape::Rect(egui::epaint::RectShape::filled(pic, 2.0, Color32::WHITE.gamma_multiply(fade)).with_texture(tex.id(), tuv)));
            if on {
                // the selection frame belongs to the card: it sits a little further back, so it drifts with the picture
                let off = -tilt * k * pic.size() * 1.6;
                let ring = pic.expand(3.5).translate(off);
                p.rect_stroke(ring, 4.0, Stroke::new(2.5_f32, white(80).gamma_multiply(fade)), StrokeKind::Middle);
                p.rect_stroke(ring.shrink(1.25), 3.0, Stroke::new(0.8_f32, white(60).gamma_multiply(fade)), StrokeKind::Middle);
            }
        } else if !self.thumb_asked[key] {
            self.thumb_asked[key] = true;
            let _ = self.thumb_tx.send((effect as u8, level as u8));
        }
    }

    fn export_dialog(&mut self, ctx: &egui::Context) {
        if !self.export_open { return; }
        let Some(ref full) = self.full_res else { return };
        let (cw, ch) = cropped_size(full.width(), full.height(), self.crop);
        let mut o = self.export_opts;
        let blur = self.export_blur.get_or_insert_with(|| {
            let k = 160.0 / full.width().max(full.height()) as f32;
            let small = imageops::thumbnail(full, ((full.width() as f32 * k) as u32).max(1), ((full.height() as f32 * k) as u32).max(1));
            let small = if self.crop != CropRect::default() {
                let (sw, sh) = small.dimensions();
                let (cw, ch) = cropped_size(sw, sh, self.crop);
                let x = ((self.crop.min_x * sw as f32).round() as u32).min(sw - 1);
                let y = ((self.crop.min_y * sh as f32).round() as u32).min(sh - 1);
                imageops::crop_imm(&small, x, y, cw.min(sw - x), ch.min(sh - y)).to_image()
            } else {
                small
            };
            let soft_img = imageops::blur(&apply_grade(&small, &self.grade), 4.0);
            let size = [soft_img.width() as usize, soft_img.height() as usize];
            ctx.load_texture("export_blur", ColorImage::from_rgba_unmultiplied(size, soft_img.as_raw()), TextureOptions::LINEAR)
        });
        let (blur_id, photo) = (blur.id(), self.photo_rect);
        let (mut close, mut go) = (false, false);
        let frame = egui::Frame::NONE
            .corner_radius(12.0);
        let modal = egui::Modal::new(egui::Id::new("export_modal"))
            .frame(frame)
            .backdrop_color(rgba(0, 0, 0, 40))
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(420.0, 312.0), Sense::hover());
                let at = |x: f32, y: f32| r.min + vec2(x, y);
                // frosted backing: the blurred photo where it sits behind the menu, then the glass tint
                let under = r.intersect(photo);
                if under.is_positive() {
                    let uv = |q: Pos2| pos2((q.x - photo.left()) / photo.width(), (q.y - photo.top()) / photo.height());
                    let round = |x: f32, y: f32| if (x == r.left() || x == r.right()) && (y == r.top() || y == r.bottom()) { 12 } else { 0 };
                    let corners = egui::CornerRadius {
                        nw: round(under.left(), under.top()),
                        ne: round(under.right(), under.top()),
                        sw: round(under.left(), under.bottom()),
                        se: round(under.right(), under.bottom()),
                    };
                    egui::Image::new((blur_id, under.size()))
                        .uv(Rect::from_min_max(uv(under.min), uv(under.max)))
                        .corner_radius(corners)
                        .paint_at(ui, under);
                }
                ui.painter().rect_filled(r, 12.0, rgba(34, 38, 42, 165));
                let label = |ui: &egui::Ui, y: f32, t: &str| {
                    ui.painter().text(at(22.0, y), Align2::LEFT_CENTER, t, sans(11.0), white(170));
                };
                share_icon(ui.painter(), at(30.0, 28.0), white(235));
                ui.painter().text(at(50.0, 28.0), Align2::LEFT_CENTER, "EXPORT", semibold(10.5), white(215));
                let x_r = Rect::from_center_size(at(394.0, 28.0), vec2(28.0, 28.0));
                let x = ui.interact(x_r, egui::Id::new("export_x"), Sense::click());
                if x.hovered() { ui.painter().rect_filled(x_r, 7.0, tint(24)); }
                ui.painter().text(x_r.center(), Align2::CENTER_CENTER, "\u{00D7}", sans(19.0), white(220));
                close |= x.clicked();

                let field = |y: f32| Rect::from_min_max(at(128.0, y - 16.0), at(398.0, y + 16.0));

                label(ui, 74.0, "Format");
                let formats = [Format::Png, Format::Jpg, Format::Webp];
                let sel = formats.iter().position(|f| *f == o.format).unwrap_or(0);
                if let Some(i) = segmented(ui, "fmt", field(74.0), &["PNG", "JPG", "WebP"], sel) {
                    o.format = formats[i];
                }

                label(ui, 116.0, "Size");
                let scales = [100, 75, 50, 25];
                let sel = scales.iter().position(|v| *v == o.scale).unwrap_or(0);
                if let Some(i) = segmented(ui, "size", field(116.0), &["Original", "75%", "50%", "25%"], sel) {
                    o.scale = scales[i];
                }
                ui.painter().text(at(398.0, 143.0), Align2::RIGHT_CENTER, format!("{} \u{00D7} {} px", scaled(cw, o.scale), scaled(ch, o.scale)), sans(11.0), white(125));

                label(ui, 168.0, "Quality");
                if o.format == Format::Jpg {
                    let (l, rr) = (r.left() + 136.0, r.left() + 342.0);
                    let cy = r.top() + 168.0;
                    let resp = ui.interact(Rect::from_min_max(pos2(l - 8.0, cy - 12.0), pos2(rr + 8.0, cy + 12.0)), egui::Id::new("quality"), Sense::click_and_drag());
                    if resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                    if let Some(pp) = resp.interact_pointer_pos() {
                        o.quality = (1.0 + ((pp.x - l) / (rr - l)).clamp(0.0, 1.0) * 99.0).round() as u8;
                    }
                    let kx = l + (o.quality - 1) as f32 / 99.0 * (rr - l);
                    ui.painter().line_segment([pos2(l, cy), pos2(rr, cy)], Stroke::new(2.0_f32, white(55)));
                    ui.painter().line_segment([pos2(l, cy), pos2(kx, cy)], Stroke::new(2.0_f32, white(210)));
                    ui.painter().circle(pos2(kx, cy), 5.0, rgba(84, 88, 94, 255), Stroke::new(1.2_f32, rgba(212, 208, 206, 255)));
                    ui.painter().text(at(398.0, 168.0), Align2::RIGHT_CENTER, format!("{}%", o.quality), sans(12.0), white(225));
                } else {
                    ui.painter().text(at(136.0, 168.0), Align2::LEFT_CENTER, "Lossless", sans(12.0), white(125));
                }

                ui.painter().line_segment([at(22.0, 196.0), at(398.0, 196.0)], Stroke::new(1.0_f32, white(26)));
                label(ui, 222.0, "Transparent background");
                let can = o.format != Format::Jpg;
                let on = can && o.transparent;
                let tg = Rect::from_min_size(at(358.0, 211.0), vec2(40.0, 22.0));
                let resp = ui.interact(tg, egui::Id::new("alpha"), Sense::click());
                if can && resp.clicked() { o.transparent = !o.transparent; }
                ui.painter().rect_filled(tg, 11.0, tint(if on { 70 } else if can { 22 } else { 10 }));
                let knob = if on { tg.right() - 11.0 } else { tg.left() + 11.0 };
                ui.painter().circle_filled(pos2(knob, tg.center().y), 7.5, if on { rgba(212, 208, 206, 255) } else { rgba(128, 132, 138, 255) });
                if !can {
                    ui.painter().text(at(348.0, 222.0), Align2::RIGHT_CENTER, "not in JPG", sans(11.0), white(110));
                }

                ui.painter().line_segment([at(22.0, 250.0), at(398.0, 250.0)], Stroke::new(1.0_f32, white(26)));
                let est = match self.export_est {
                    Some((_, bytes)) if bytes >= 1_000_000 => format!("Est. size: {:.1} MB", bytes as f32 / 1e6),
                    Some((_, bytes)) => format!("Est. size: {} KB", (bytes / 1000).max(1)),
                    None => String::new(),
                };
                ui.painter().text(at(22.0, 281.0), Align2::LEFT_CENTER, est, sans(11.0), white(140));
                close |= dialog_button(ui, "Cancel", Rect::from_min_size(at(202.0, 265.0), vec2(92.0, 32.0)), false);
                go |= dialog_button(ui, "Export", Rect::from_min_size(at(306.0, 265.0), vec2(92.0, 32.0)), true);
            });
        self.export_opts = o;

        // estimate from a preview-sized encode, and not while a slider is being dragged
        if self.export_est.map(|(k, _)| k) != Some(o) && !ctx.input(|i| i.pointer.primary_down()) {
            if let Some(ref full) = self.full_res {
                let k = (1400.0 / full.width().max(full.height()) as f32).min(1.0);
                let small = imageops::thumbnail(full, ((full.width() as f32 * k) as u32).max(1), ((full.height() as f32 * k) as u32).max(1));
                if let Ok(bytes) = encode(&small, &self.grade, self.crop, o) {
                    let ratio = (full.width() as f64 * full.height() as f64) / (small.width() as f64 * small.height() as f64);
                    self.export_est = Some((o, (bytes.len() as f64 * ratio) as usize));
                    ctx.request_repaint();
                }
            }
        }

        if go {
            self.export_open = false;
            self.export_image();
        } else if close || modal.should_close() {
            self.export_open = false;
        }
    }

    fn export_image(&mut self) {
        let Some(ref full) = self.full_res else { return };
        let o = self.export_opts;
        let (kind, ext) = match o.format {
            Format::Png => ("PNG", "png"),
            Format::Jpg => ("JPEG", "jpg"),
            Format::Webp => ("WebP", "webp"),
        };
        let stem = self
            .active_idx
            .and_then(|i| self.filmstrip.get(i))
            .and_then(|f| f.path.file_stem())
            .map(|s| format!("edited_{}", s.to_string_lossy()))
            .unwrap_or_else(|| "export".into());

        if let Some(mut path) = rfd::FileDialog::new()
            .add_filter(kind, &[ext])
            .set_file_name(format!("{stem}.{ext}"))
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension(ext);
            }
            let gpu_ok = self.grade.effect == 0 || self.grade.effect == PIXEL_SORT || gpu::run(&[0; 4], 1, 1, 0, 1).is_some();
            let result = if gpu_ok { encode(full, &self.grade, self.crop, o).map_err(|e| e.to_string()) } else { Err("no usable GPU for this effect".into()) };
            let result = result
                .and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()));
            self.status = match result {
                Ok(()) => format!("Exported {}", path.display()),
                Err(e) => format!("Export error: {e}"),
            };
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lr_slider(
    ui: &mut egui::Ui,
    label: &str,
    val: &mut f32,
    min: f32,
    max: f32,
    default: f32,
    fmt: impl Fn(f32) -> String,
    undo_history: &mut Vec<(Grade, CropRect)>,
    grade: Grade,
    crop: CropRect,
    grad: Option<(Color32, Color32)>,
) -> bool {
    let mut changed = false;
    let row_h = ui.spacing().interact_size.y;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), row_h), Sense::click_and_drag());
    let hover_t = ui.ctx().animate_bool_with_time(resp.id.with("hv"), resp.hovered() || resp.dragged(), 0.09);
    let p = ui.painter();

    let wdt = rect.width();
    let track_l = rect.left() + wdt * 0.30;
    let track_r = rect.left() + wdt * 0.82;

    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.drag_started() {
        undo_history.push((grade, crop));
    }
    if resp.double_clicked() {
        undo_history.push((grade, crop));
        *val = default;
        changed = true;
    } else if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if track_r > track_l {
                let nt = ((pos.x - track_l) / (track_r - track_l)).clamp(0.0, 1.0);
                *val = min + nt * (max - min);
                changed = true;
            }
        }
    }

    p.text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, label, sans(11.0), white(170));

    let cy = rect.center().y;
    if track_r > track_l {
        let t = ((*val - min) / (max - min)).clamp(0.0, 1.0);
        let zt = ((default - min) / (max - min)).clamp(0.0, 1.0);
        let time = if resp.dragged() { 0.0 } else { 0.16 };
        let t = ui.ctx().animate_value_with_time(egui::Id::new(("knob", label)), t, time);
        let x_val = track_l + t * (track_r - track_l);
        let x_zero = track_l + zt * (track_r - track_l);

        if let Some((c0, c1)) = grad {
            grad_bar(p, Rect::from_min_max(pos2(track_l, cy - 1.4), pos2(track_r, cy + 1.4)), c0, c1);
        } else {
            p.rect_filled(Rect::from_min_max(pos2(track_l, cy - 0.6), pos2(track_r, cy + 0.6)), 0.6_f32, white(48));
            p.rect_filled(
                Rect::from_min_max(pos2(x_zero.min(x_val), cy - 0.8), pos2(x_zero.max(x_val), cy + 0.8)),
                0.8_f32,
                white(140),
            );
        }
        let r_thumb = 4.6 + hover_t * 1.0;
        p.circle(pos2(x_val, cy), r_thumb, rgba(84, 88, 94, 255), Stroke::new(1.2_f32, soft(212, 208, 206, 255)));
    }

    let val_col = if (*val - default).abs() > 0.005 { white(235) } else { white(155) };
    p.text(pos2(rect.right(), cy), Align2::RIGHT_CENTER, fmt(*val), sans(10.5), val_col);
    changed
}

impl eframe::App for EditorApp {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.load_images(dropped, ctx);
        }

        self.wake.get_or_init(|| ctx.clone());
        while let Ok((i, img)) = self.thumb_rx.try_recv() {
            let size = [img.width() as usize, img.height() as usize];
            let cimg = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
            self.thumbs[i] = Some(ctx.load_texture(format!("fx{i}"), cimg, smooth_tex()));
        }

        if let Some(graded) = self.rx.try_iter().last() {
            let (w, h) = graded.dimensions();
            let cimg = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], graded.as_raw());
            if let Some(ref mut tex) = self.edit_tex {
                tex.set(cimg, TextureOptions::LINEAR);
            }
            self.hist = compute_histogram(&graded);
            // tiny blurred copy for the frosted panels, padded with transparency so nothing smears past the photo's edge
            let k = 128.0 / w.max(h).max(1) as f32;
            let small = imageops::thumbnail(&graded, ((w as f32 * k) as u32).max(1), ((h as f32 * k) as u32).max(1));
            let soft = imageops::blur(&small, 3.0);
            let (sw, sh) = (soft.width() as usize, soft.height() as usize);
            let mut padded = vec![0u8; (sw + 4) * (sh + 4) * 4];
            for y in 0..sh {
                let dst = ((y + 2) * (sw + 4) + 2) * 4;
                padded[dst..dst + sw * 4].copy_from_slice(&soft.as_raw()[y * sw * 4..(y + 1) * sw * 4]);
            }
            let gimg = ColorImage::from_rgba_unmultiplied([sw + 4, sh + 4], &padded);
            match self.glass_tex {
                Some(ref mut t) => t.set(gimg, TextureOptions::LINEAR),
                None => self.glass_tex = Some(ctx.load_texture("glass", gimg, TextureOptions::LINEAR)),
            }
        }

        let ease = 1.0 - (-ctx.input(|i| i.stable_dt.min(0.05)) * 14.0).exp();
        let targets = [&self.hist.0, &self.hist.1, &self.hist.2];
        let mut moving = false;
        for (shown, target) in self.hist_shown.iter_mut().zip(targets) {
            for (v, &t) in shown.iter_mut().zip(target) {
                let d = t as f32 - *v;
                if d.abs() > 0.5 {
                    *v += d * ease;
                    moving = true;
                } else {
                    *v = t as f32;
                }
            }
        }
        if moving {
            ctx.request_repaint();
        }

        let was_crop = self.crop_mode;
        if self.crop_mode && ctx.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Escape)) {
            self.crop_mode = false;
        }
        // Shift+W zooms in, Shift+S zooms out (hold to keep going)
        let (zin, zout) = ctx.input(|i| {
            let plain = i.modifiers.shift && !i.modifiers.command && !i.modifiers.alt;
            (plain && i.key_pressed(Key::W), plain && i.key_pressed(Key::S))
        });
        if zin { self.zoom = (self.zoom * 1.12).clamp(0.25, 3.0); }
        if zout { self.zoom = (self.zoom / 1.12).clamp(0.25, 3.0); }
        // arrows: up / down walk the effects, Enter applies, left / right change photo
        if !self.export_open && !was_crop {
            let now = ctx.input(|i| i.time);
            let kb_on = now < self.fx_kb_until;
            let (up, down, left, right, enter) = ctx.input(|i| {
                (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight), i.key_pressed(Key::Enter))
            });
            if up || down {
                let base = if kb_on { self.fx_cursor } else { self.grade.effect as usize };
                self.fx_cursor = if up { base.saturating_sub(1) } else { (base + 1).min(EFFECTS.len() - 1) };
                if !self.fx_anim { self.fx_off_anim = self.fx_offset; }
                self.fx_anim = true;
                self.fx_kb_until = now + 2.5;
            } else if enter && kb_on && self.active_idx.is_some() {
                let e = self.fx_cursor as u8;
                if self.grade.effect != e || self.grade.strength != 1 {
                    self.history.push((self.grade, self.crop));
                    self.grade.effect = e;
                    self.grade.strength = 1;
                }
                self.fx_kb_until = now + 2.5;
            }
            if (left || right) && !self.filmstrip.is_empty() {
                let cur = self.active_idx.unwrap_or(0);
                let next = if right { (cur + 1).min(self.filmstrip.len() - 1) } else { cur.saturating_sub(1) };
                if next != cur || self.active_idx.is_none() {
                    self.select_film(next, ctx);
                }
            }
        }
        if ctx.input(|i| i.key_pressed(Key::Z) && i.modifiers.command && i.modifiers.shift) {
            self.redo();
        } else if ctx.input(|i| i.key_pressed(Key::Z) && i.modifiers.command) {
            self.undo();
        }

        let panel_frame = egui::Frame::NONE.inner_margin(egui::Margin::ZERO);
        egui::CentralPanel::default().frame(panel_frame).show(ctx, |ui| {
            let area = ui.max_rect();
            let (w, h) = (area.width(), area.height());
            let s = (w / 1344.0).clamp(0.78, 1.15);
            let rc = |x: f32, y: f32, ww: f32, hh: f32| Rect::from_min_size(area.min + vec2(x, y), vec2(ww, hh));
            let paint = ui.painter().clone();
            let hit = |ui: &mut egui::Ui, id: &str, rect: Rect| ui.interact(rect, egui::Id::new(id), Sense::click());

            // glass tint used by every floating surface (lets the real acrylic show through)
            let glass_panel = rgba(34, 38, 42, 120);
            let glass_bar = rgba(34, 38, 42, 128);

            // ---- 1. Acrylic window shell -------------------------------------------
            // Windows rounds the corners itself; drawing our own edge leaves a pale line
            paint.rect_filled(area, 0.0, if self.glass { rgba(112, 118, 130, 40) } else { rgba(78, 82, 90, 255) });

            let win_drag = ui.interact(rc(0.0, 0.0, w, 76.0), egui::Id::new("win_drag"), Sense::click_and_drag());
            let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

            // macOS traffic lights, glyphs appear when the group is hovered
            let group = rc(w - 78.0, 6.0, 68.0, 24.0);
            let gt = hv(ctx, "lights", ui.rect_contains_pointer(group));
            // left to right: minimise, maximise, close
            let cols = [rgba(255, 95, 87, 255), rgba(254, 188, 46, 255), rgba(40, 200, 64, 255)];
            let ppp = ctx.pixels_per_point();
            let snap = |v: f32| (v * ppp).round() / ppp;
            for (i, col) in cols.into_iter().enumerate() {
                let slot = [2.0, 0.0, 1.0][i];
                let c = area.min + vec2(w - 62.0 + 20.0 * slot, 18.0);
                let c = pos2(snap(c.x), snap(c.y)); // whole physical pixels keep edges sharp
                let resp = hit(ui, ["close", "min", "max"][i], Rect::from_center_size(c, vec2(18.0, 20.0)));
                paint.circle(c, snap(6.0), col, Stroke::new(1.0 / ppp, rgba(0, 0, 0, 90)));
                let st = Stroke::new(snap(1.4), rgba(60, 20, 10, (190.0 * gt) as u8));
                let line = |x: f32, y: f32, x2: f32, y2: f32| {
                    paint.line_segment([c + vec2(x, y), c + vec2(x2, y2)], st);
                };
                match i {
                    0 => {
                        line(-2.5, -2.5, 2.5, 2.5);
                        line(-2.5, 2.5, 2.5, -2.5);
                    }
                    1 => line(-3.0, 0.0, 3.0, 0.0),
                    _ => {
                        line(-3.0, 0.0, 3.0, 0.0);
                        line(0.0, -3.0, 0.0, 3.0);
                    }
                }
                if resp.clicked() {
                    ctx.send_viewport_cmd(match i {
                        0 => ViewportCommand::Close,
                        1 => ViewportCommand::Minimized(true),
                        _ => ViewportCommand::Maximized(!maximized),
                    });
                }
            }
            let logo = self.logo.get_or_insert_with(|| {
                let img = ColorImage::from_rgba_unmultiplied([128, 128], icon_rgba(128).as_raw());
                ctx.load_texture("logo", img, smooth_tex())
            });
            egui::Image::new((logo.id(), vec2(44.0, 44.0))).paint_at(ui, rc(11.0, 10.0, 44.0, 44.0));

            // ---- 2. Layout --------------------------------------------------------------
            let panel_w = (235.0 * s).clamp(210.0, 270.0);
            let panel_rect = Rect::from_min_size(
                pos2(area.right() - 29.0 * s - panel_w, area.top() + 40.0),
                vec2(panel_w, h - 68.0),
            );
            let stage_left = area.left() + 70.0 * s;
            let stage_right = panel_rect.left() - 72.0 * s;
            let stage_w = (stage_right - stage_left).max(260.0);

            // ---- 3. Inspector glass -------------------------------------------------------
            let shadow = egui::epaint::Shadow { offset: [0, 8], blur: 28, spread: 0, color: rgba(0, 0, 0, 36) };
            paint.add(shadow.as_shape(panel_rect, 12.0));
            self.frost(&paint, panel_rect, 12, 1.0);
            paint.rect_filled(panel_rect, 12.0, glass_panel);

            // ---- 4. Top bar (three clusters with real breathing room) --------------------
            let bar_min_x = area.left() + 60.0;
            let bar_w = 640.0_f32.min(stage_right - bar_min_x);
            let bar_rect = Rect::from_min_size(
                pos2((stage_left + (stage_w - bar_w) * 0.5).max(bar_min_x), area.top() + 28.0),
                vec2(bar_w, 42.0),
            );
            // Hand the drag to the OS only once the pointer actually moves, and never from the toolbar
            // or inspector. Starting it on the press made rapid clicks (Before / After) look like a
            // title-bar double-click, which the OS answered by maximising or minimising the window.
            if win_drag.drag_started() {
                let origin = ctx.input(|i| i.pointer.press_origin());
                if !origin.is_some_and(|o| bar_rect.expand(6.0).contains(o) || panel_rect.contains(o)) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
            }
            paint.add(shadow.as_shape(bar_rect, 12.0));
            self.frost(&paint, bar_rect, 12, 1.0);
            paint.rect_filled(bar_rect, 12.0, glass_bar);
            let cy = bar_rect.center().y;
            let pad = 14.0;

            // left cluster: folder + name / info
            let folder_r = Rect::from_center_size(pos2(bar_rect.left() + pad + 15.0, cy), vec2(32.0, 32.0));
            let folder_hit = hit(ui, "open_btn", folder_r);
            let ft = hv(ctx, "folder", folder_hit.hovered());
            if folder_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(folder_r, 8.0, tint(lerp_a(0, 26, ft)));
            folder_icon(&paint, folder_r.center(), white(lerp_a(205, 250, ft)));
            if folder_hit.clicked() {
                self.pick_and_load(ctx);
            }

            let text_x = folder_r.right() + 10.0;
            let text_w = 140.0;
            let fname_full = self
                .active_idx
                .and_then(|i| self.filmstrip.get(i))
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "No photo".into());
            let max_chars = (text_w / 6.4) as usize;
            let fname = if fname_full.chars().count() > max_chars {
                format!("{}..", fname_full.chars().take(max_chars - 2).collect::<String>())
            } else {
                fname_full
            };
            let meta = self
                .full_res
                .as_ref()
                .map(|im| format!("{} x {} px", im.width(), im.height()))
                .unwrap_or_else(|| "Open or drop a photo".into());
            paint.text(pos2(text_x, cy - 8.0), Align2::LEFT_CENTER, fname, semibold(12.0), white(245));
            paint.text(pos2(text_x, cy + 8.5), Align2::LEFT_CENTER, meta, sans(10.0), white(125));
            let left_end = text_x + text_w;

            // right cluster: undo, redo, share, export (built from the right edge)
            let exp_r = Rect::from_center_size(pos2(bar_rect.right() - pad - 32.0, cy), vec2(64.0, 30.0));
            let share_r = Rect::from_center_size(pos2(exp_r.left() - 8.0 - 38.0, cy), vec2(76.0, 30.0));
            let redo_r = Rect::from_center_size(pos2(share_r.left() - 10.0 - 15.0, cy), vec2(30.0, 30.0));
            let undo_r = Rect::from_center_size(pos2(redo_r.left() - 2.0 - 15.0, cy), vec2(30.0, 30.0));

            // middle cluster: crop, before/after, zoom (centred in the free space)
            let mid_w = 30.0 + 14.0 + 108.0 + 14.0 + 44.0;
            let mid_left = left_end + ((undo_r.left() - left_end) - mid_w) * 0.5;
            let crop_r = Rect::from_min_size(pos2(mid_left, cy - 15.0), vec2(30.0, 30.0));
            let ba_r = Rect::from_min_size(pos2(crop_r.right() + 14.0, cy - 15.0), vec2(108.0, 26.0)) .translate(vec2(0.0, 2.0));
            let zoom_c = pos2(ba_r.right() + 14.0 + 22.0, cy);

            // crop
            let crop_hit = hit(ui, "crop_btn", crop_r);
            let ct = hv(ctx, "crop", crop_hit.hovered());
            if crop_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(crop_r, 8.0, tint(if self.crop_mode { 34 } else { lerp_a(0, 18, ct) }));
            {
                let c = crop_r.center();
                let st = Stroke::new(1.5_f32, white(235));
                let line = |x: f32, y: f32, x2: f32, y2: f32| {
                    paint.line_segment([c + vec2(x, y), c + vec2(x2, y2)], st);
                };
                line(-4.0, -8.0, -4.0, 4.0);
                line(-4.0, 4.0, 8.0, 4.0);
                line(-8.0, -4.0, 4.0, -4.0);
                line(4.0, -4.0, 4.0, 8.0);
            }
            let crop_hit = crop_hit.on_hover_text("Crop");
            if crop_hit.clicked() {
                self.crop_mode = !self.crop_mode;
            }

            // before / after
            paint.rect_filled(ba_r, 7.0, soft(255, 255, 255, 16));
            let before_half = Rect::from_min_max(ba_r.min, pos2(ba_r.center().x, ba_r.max.y));
            let after_half = Rect::from_min_max(pos2(ba_r.center().x, ba_r.min.y), ba_r.max);
            let b_hit = hit(ui, "before_btn", before_half);
            let a_hit = hit(ui, "after_btn", after_half);
            if b_hit.hovered() || a_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            let sel_half = if self.before_mode { before_half } else { after_half };
            let bt = ctx.animate_bool_with_time_and_easing(egui::Id::new("ba_pill"), self.before_mode, 0.12, egui::emath::easing::quadratic_in_out);
            let sel_x = (1.0 - bt) * (after_half.left() - ba_r.left());
            let pill = Rect::from_min_size(pos2(ba_r.left() + sel_x, ba_r.top()), sel_half.size());
            paint.rect_filled(pill.shrink(2.0), 5.0, soft(255, 255, 255, 52));
            paint.text(before_half.center(), Align2::CENTER_CENTER, "Before", semibold(11.0), mix(Color32::from_gray(165), Color32::WHITE, bt));
            paint.text(after_half.center(), Align2::CENTER_CENTER, "After", semibold(11.0), mix(Color32::WHITE, Color32::from_gray(165), bt));
            if b_hit.clicked() { self.before_mode = true; }
            if a_hit.clicked() { self.before_mode = false; }

            paint.text(zoom_c, Align2::CENTER_CENTER, format!("{}%", self.view_pct.round() as i32), sans(11.0), white(175));

            // undo / redo
            let u_hit = hit(ui, "undo_btn", undo_r);
            let r_hit = hit(ui, "redo_btn", redo_r);
            let ut = hv(ctx, "undo", u_hit.hovered());
            let rt = hv(ctx, "redo", r_hit.hovered());
            if u_hit.hovered() || r_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(undo_r, 8.0, tint(lerp_a(0, 24, ut)));
            paint.rect_filled(redo_r, 8.0, tint(lerp_a(0, 24, rt)));
            curl_arrow(&paint, undo_r.center(), false, if self.history.is_empty() { white(80) } else { white(230) });
            curl_arrow(&paint, redo_r.center(), true, if self.redo_stack.is_empty() { white(80) } else { white(230) });
            if u_hit.clicked() { self.undo(); }
            if r_hit.clicked() { self.redo(); }

            // share (copies the photo's path for now)
            let sh_hit = hit(ui, "share_btn", share_r);
            let st_ = hv(ctx, "share", sh_hit.hovered());
            if sh_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(share_r, 8.0, tint(lerp_a(0, 24, st_)));
            share_icon(&paint, pos2(share_r.left() + 17.0, cy), white(215));
            paint.text(pos2(share_r.left() + 31.0, cy), Align2::LEFT_CENTER, "Share", semibold(11.0), white(235));
            if sh_hit.clicked() {
                if let Some(item) = self.active_idx.and_then(|i| self.filmstrip.get(i)) {
                    ctx.copy_text(item.path.display().to_string());
                    self.status = "Photo path copied".into();
                }
            }

            // export
            let e_hit = hit(ui, "exp_btn", exp_r);
            let et = hv(ctx, "export", e_hit.hovered());
            if e_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(exp_r, 8.0, soft(255, 255, 255, lerp_a(28, 56, et)));
            paint.text(exp_r.center(), Align2::CENTER_CENTER, "Export", semibold(11.0), white(250));
            if e_hit.clicked() {
                // the photo or its edits may have changed, so estimate again
                self.export_open = self.full_res.is_some();
                self.crop_mode = false;
                self.export_est = None;
                self.export_blur = None;
            }

            // ---- 5. Inspector content ---------------------------------------------------
            let row_h = (20.0 * s).clamp(18.0, 21.0);
            let mut p_ui = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect.shrink2(vec2(14.0 * s, 12.0))));
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(&mut p_ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.spacing_mut().interact_size.y = row_h;
                    ui.add_space(4.0 * s);

                    // histogram
                    let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0 * s), Sense::hover());
                    let hp = ui.painter().clone();
                    for q in 1..4 {
                        let gx = hr.left() + hr.width() * (q as f32 / 4.0);
                        hp.line_segment([pos2(gx, hr.top()), pos2(gx, hr.bottom())], Stroke::new(0.5_f32, soft(255, 255, 255, 9)));
                    }
                    if self.active_idx.is_some() {
                        let smooth = |b: &[f32; 64]| -> [f32; 64] {
                            std::array::from_fn(|i| {
                                let at = |d: isize| b[(i as isize + d).clamp(0, 63) as usize];
                                (at(-2) + 4.0 * at(-1) + 6.0 * at(0) + 4.0 * at(1) + at(2)) / 16.0
                            })
                        };
                        let ch = [smooth(&self.hist_shown[0]), smooth(&self.hist_shown[1]), smooth(&self.hist_shown[2])];
                        // ignore the clipped end bins so one spike can't flatten the whole graph
                        let max_c = ch.iter().flat_map(|c| c[2..62].iter()).fold(1.0_f32, |m, &v| m.max(v));
                        let lum: [f32; 64] = std::array::from_fn(|i| ch[0][i].min(ch[1][i]).min(ch[2][i]));
                        let draw_channel = |bins: &[f32; 64], col: Color32, line: Color32| {
                            let pts: Vec<Pos2> = bins
                                .iter()
                                .enumerate()
                                .map(|(i, &v)| {
                                    let x = hr.left() + (i as f32 / 63.0) * hr.width();
                                    let y = hr.bottom() - (v / max_c).min(1.0).powf(0.7) * (hr.height() - 4.0);
                                    pos2(x, y)
                                })
                                .collect();
                            fill_under(&hp, &pts, hr.bottom(), col);
                            hp.add(Shape::line(pts, Stroke::new(0.9_f32, line)));
                        };
                        draw_channel(&ch[2], soft(92, 142, 210, 96), soft(132, 176, 236, 170));
                        draw_channel(&ch[1], soft(108, 168, 128, 66), soft(138, 196, 156, 150));
                        draw_channel(&ch[0], soft(196, 118, 100, 66), soft(218, 138, 118, 150));
                        draw_channel(&lum, soft(168, 164, 166, 58), soft(196, 192, 194, 80));
                    }

                    let sec_hdr = |ui: &mut egui::Ui, title: &str, open: &mut bool| {
                        let (sr, s_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0 * s), Sense::click());
                        if s_resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                        if s_resp.clicked() { *open = !*open; }
                        let p = ui.painter();
                        let c = pos2(sr.left() + 4.0, sr.center().y);
                        let col = white(220);
                        let tri = if *open {
                            vec![pos2(c.x - 4.0, c.y - 2.4), pos2(c.x + 4.0, c.y - 2.4), pos2(c.x, c.y + 3.2)]
                        } else {
                            vec![pos2(c.x - 2.4, c.y - 4.0), pos2(c.x - 2.4, c.y + 4.0), pos2(c.x + 3.2, c.y)]
                        };
                        p.add(Shape::convex_polygon(tri, col, Stroke::NONE));
                        let up = title.to_uppercase();
                        let tpos = pos2(sr.left() + 13.0, sr.center().y);
                        p.text(tpos, Align2::LEFT_CENTER, &up, semibold(10.5), white(215));
                        if !HAS_SEMI.load(Ordering::Relaxed) {
                            p.text(tpos + vec2(0.45, 0.0), Align2::LEFT_CENTER, &up, semibold(10.5), white(215));
                        }
                    };
                    let divider = |ui: &mut egui::Ui, before: f32| {
                        ui.add_space(before);
                        let (dr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                        if dr.center().y > panel_rect.top() + 6.0 && dr.center().y < panel_rect.bottom() - 6.0 {
                            paint.rect_filled(
                                Rect::from_min_max(pos2(panel_rect.left() + 1.0, dr.top()), pos2(panel_rect.right() - 1.0, dr.bottom())),
                                0.0,
                                white(14),
                            );
                        }
                        ui.add_space(6.0 * s);
                    };

                    let snap_g = self.grade;
                    let snap_c = self.crop;

                    // ---- LIGHT
                    divider(ui, 14.0 * s);
                    sec_hdr(ui, "Light", &mut self.open_light);
                    collapse(ui, "light", self.open_light, |ui| {
                        lr_slider(ui, "Exposure", &mut self.grade.exposure, -4.0, 4.0, 0.0, f2, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Contrast", &mut self.grade.contrast, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Highlights", &mut self.grade.highlights, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Shadows", &mut self.grade.shadows, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Whites", &mut self.grade.whites, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Blacks", &mut self.grade.blacks, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    });

                    // ---- COLOR (+ working HSL)
                    divider(ui, 9.0 * s);
                    sec_hdr(ui, "Color", &mut self.open_color);
                    collapse(ui, "color", self.open_color, |ui| {
                        lr_slider(ui, "Temp", &mut self.grade.temp, -100.0, 100.0, 0.0, fkelvin, &mut self.history, snap_g, snap_c,
                            Some((rgba(62, 112, 226, 255), rgba(224, 204, 72, 255))));
                        lr_slider(ui, "Tint", &mut self.grade.tint, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                            Some((rgba(104, 196, 96, 255), rgba(214, 84, 196, 255))));
                        lr_slider(ui, "Vibrance", &mut self.grade.vibrance, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                            Some((rgba(112, 120, 138, 255), rgba(232, 140, 70, 255))));
                        lr_slider(ui, "Saturation", &mut self.grade.saturation, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                            Some((rgba(120, 120, 126, 255), rgba(226, 112, 80, 255))));

                        let wfull = ui.available_width();
                        let (hr2, hresp) = ui.allocate_exact_size(vec2(wfull, row_h + 2.0), Sense::click());
                        let k2 = wfull / 209.0;
                        ui.painter().text(pos2(hr2.left(), hr2.center().y), Align2::LEFT_CENTER, "HSL", sans(11.0), white(225));
                        for (idx, &col) in HSL_COLORS.iter().enumerate() {
                            let c = pos2(hr2.left() + (62.0 + 20.1 * idx as f32) * k2, hr2.center().y);
                            if hresp.double_clicked() {
                                if let Some(pp) = hresp.interact_pointer_pos() {
                                    if (pp - c).length() < 10.0 {
                                        self.history.push((self.grade, self.crop));
                                        self.grade.hsl[idx] = [0.0; 3];
                                        self.selected_hsl = idx;
                                    }
                                }
                            }
                            if hresp.clicked() {
                                if let Some(pp) = hresp.interact_pointer_pos() {
                                    if (pp - c).length() < 10.0 {
                                        self.selected_hsl = idx;
                                    }
                                }
                            }
                            let adjusted = self.grade.hsl[idx].iter().any(|v| v.abs() > 0.01);
                            ui.painter().circle_filled(c, 6.0, mix(col, Color32::from_gray(150), 0.18));
                            if self.selected_hsl == idx {
                                ui.painter().circle_stroke(c, 8.0, Stroke::new(1.5_f32, Color32::WHITE));
                            } else if adjusted {
                                ui.painter().circle_stroke(c, 7.6, Stroke::new(1.0_f32, white(110)));
                            }
                        }
                        if self.selected_hsl < 8 {
                            let sel = self.selected_hsl;
                            let col = HSL_COLORS[sel];
                            ui.add_space(2.0);
                            lr_slider(ui, "Hue", &mut self.grade.hsl[sel][0], -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                                Some((mix(col, Color32::from_rgb(60, 60, 200), 0.45), mix(col, Color32::from_rgb(230, 200, 60), 0.45))));
                            lr_slider(ui, "Sat", &mut self.grade.hsl[sel][1], -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                                Some((rgba(120, 120, 126, 255), col)));
                            lr_slider(ui, "Lum", &mut self.grade.hsl[sel][2], -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                                Some((mix(col, Color32::BLACK, 0.7), mix(col, Color32::WHITE, 0.7))));
                        }
                    });

                    // ---- COLOR GRADING WHEELS (drag to tint, double-click to clear)
                    divider(ui, 9.0 * s);
                    sec_hdr(ui, "Color Grading", &mut self.open_wheels);
                    collapse(ui, "wheels", self.open_wheels, |ui| {
                        let wfull = ui.available_width();
                        let (top, _) = ui.allocate_exact_size(vec2(wfull, 22.0), Sense::hover());
                        let reset_r = Rect::from_min_max(pos2(top.right() - 26.0, top.top()), top.max);
                        let reset = ui.interact(reset_r, egui::Id::new("wheel_reset"), Sense::click());
                        let dirty = self.grade.wheels != [[0.0; 2]; 3];
                        if reset.hovered() && dirty { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                        let ht = hv(ui.ctx(), "wheel_reset", reset.hovered() && dirty);
                        ui.painter().rect_filled(reset_r, 7.0, tint(lerp_a(0, 24, ht)));
                        let col = white(if !dirty { 70 } else { lerp_a(180, 250, ht) });
                        reset_icon(ui.painter(), reset_r.center(), col);
                        if reset.clicked() && self.grade.wheels != [[0.0; 2]; 3] {
                            self.history.push((self.grade, self.crop));
                            self.grade.wheels = [[0.0; 2]; 3];
                        }

                        let col_w = wfull / 3.0;
                        let r = (col_w * 0.5 - 4.0).min(36.0);
                        let (row, _) = ui.allocate_exact_size(vec2(wfull, r * 2.0 + 44.0), Sense::hover());
                        for (i, name) in ["Shadows", "Tint", "Highlights"].into_iter().enumerate() {
                            let c = pos2(row.left() + col_w * (i as f32 + 0.5), row.top() + r + 5.0);
                            let area = Rect::from_center_size(c, vec2(r * 2.0 + 6.0, r * 2.0 + 6.0));
                            let resp = ui.interact(area, egui::Id::new(("wheel", i)), Sense::click_and_drag());
                            if resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::Crosshair); }
                            if resp.drag_started() || resp.clicked() {
                                self.history.push((self.grade, self.crop));
                            }
                            if resp.double_clicked() {
                                self.grade.wheels[i] = [0.0; 2];
                            } else if resp.dragged() || resp.clicked() {
                                if let Some(pp) = resp.interact_pointer_pos() {
                                    let d = pp - c;
                                    let hue = d.x.atan2(-d.y).to_degrees().rem_euclid(360.0);
                                    self.grade.wheels[i] = [hue, (d.length() / r * 100.0).min(100.0)];
                                }
                            }
                            let [hue, amt] = self.grade.wheels[i];
                            let p = ui.painter();
                            color_wheel(p, c, r, hue, amt);
                            p.text(pos2(c.x, c.y + r + 13.0), Align2::CENTER_CENTER, name, semibold(11.0), white(235));
                            p.text(pos2(c.x, c.y + r + 28.0), Align2::CENTER_CENTER, format!("{hue:.0}\u{00B0} \u{00B7} {amt:.0}"), sans(10.0), white(125));
                        }
                    });

                    // ---- TONE CURVE (click to add a point, drag to move, double-click a point to remove it)
                    divider(ui, 9.0 * s);
                    sec_hdr(ui, "Tone Curve", &mut self.open_curve);
                    collapse(ui, "curve", self.open_curve, |ui| {
                        ui.add_space(6.0 * s);
                        let wfull = ui.available_width();
                        let side = wfull * 0.632;
                        let (row_r, c_resp) = ui.allocate_exact_size(vec2(wfull, side), Sense::click_and_drag());
                        let cr = Rect::from_center_size(row_r.center(), vec2(side, side));
                        let cp = ui.painter().clone();

                        cp.rect_filled(cr, 3.0, rgba(0, 0, 0, 56));
                        if self.active_idx.is_some() {
                            let mut sil = Vec::with_capacity(64);
                            for i in 0..64 {
                                let v = (self.hist_shown[0][i] + self.hist_shown[1][i] + self.hist_shown[2][i]) / 3.0;
                                let x = cr.left() + (i as f32 / 63.0) * cr.width();
                                let max_c = self.hist_shown.iter().flatten().fold(1.0_f32, |m, &v| m.max(v));
                                let y = cr.bottom() - (v / max_c).sqrt() * cr.height() * 0.8;
                                sil.push(pos2(x, y));
                            }
                            fill_under(&cp, &sil, cr.bottom(), white(16));
                        }
                        for q in 1..4 {
                            let f = q as f32 / 4.0;
                            let gx = cr.left() + cr.width() * f;
                            let gy = cr.top() + cr.height() * f;
                            cp.line_segment([pos2(gx, cr.top()), pos2(gx, cr.bottom())], Stroke::new(0.6_f32, white(22)));
                            cp.line_segment([pos2(cr.left(), gy), pos2(cr.right(), gy)], Stroke::new(0.6_f32, white(22)));
                        }
                        cp.line_segment([pos2(cr.left(), cr.bottom()), pos2(cr.right(), cr.top())], Stroke::new(0.8_f32, white(34)));
                        cp.rect_stroke(cr, 3.0, Stroke::new(0.8_f32, white(34)), StrokeKind::Inside);

                        let to_scr = |p: (f32, f32)| pos2(cr.left() + p.0 * cr.width(), cr.bottom() - p.1 * cr.height());
                        let nearest = |pp: Pos2, c: &Curve| -> Option<usize> {
                            let mut best = None;
                            let mut bd = 12.0;
                            for (i, &pt) in c.pts.iter().enumerate().take(c.n) {
                                let d = (to_scr(pt) - pp).length();
                                if d < bd { bd = d; best = Some(i); }
                            }
                            best
                        };
                        let pos = c_resp.interact_pointer_pos();
                        if c_resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::Crosshair); }

                        if c_resp.double_clicked() {
                            if let Some(pp) = pos {
                                if let Some(i) = nearest(pp, &self.grade.curve) {
                                    if i > 0 && i + 1 < self.grade.curve.n {
                                        self.history.push((self.grade, self.crop));
                                        self.grade.curve.remove(i);
                                        self.curve_sel = usize::MAX;
                                    }
                                }
                            }
                        } else {
                            if c_resp.drag_started() || c_resp.clicked() {
                                if let Some(pp) = pos {
                                    match nearest(pp, &self.grade.curve) {
                                        Some(i) => {
                                            self.curve_sel = i;
                                            if c_resp.drag_started() {
                                                self.history.push((self.grade, self.crop));
                                            }
                                        }
                                        None => {
                                            if self.grade.curve.n < MAX_PTS {
                                                self.history.push((self.grade, self.crop));
                                                let nx = ((pp.x - cr.left()) / cr.width().max(1.0)).clamp(0.03, 0.97);
                                                let ny = (1.0 - (pp.y - cr.top()) / cr.height().max(1.0)).clamp(0.0, 1.0);
                                                self.curve_sel = self.grade.curve.insert(nx, ny);
                                            }
                                        }
                                    }
                                }
                            }
                            if c_resp.dragged() {
                                if let Some(pp) = pos {
                                    if self.curve_sel < self.grade.curve.n {
                                        let nx = (pp.x - cr.left()) / cr.width().max(1.0);
                                        let ny = 1.0 - (pp.y - cr.top()) / cr.height().max(1.0);
                                        let sel = self.curve_sel;
                                        self.grade.curve.move_pt(sel, nx, ny);
                                    }
                                }
                            }
                        }

                        let mut curve_pts = Vec::with_capacity(65);
                        for i in 0..=64 {
                            let xn = i as f32 / 64.0;
                            let yn = curve_eval(&self.grade.curve, xn).clamp(0.0, 1.0);
                            curve_pts.push(pos2(cr.left() + xn * cr.width(), cr.bottom() - yn * cr.height()));
                        }
                        cp.add(Shape::line(curve_pts, Stroke::new(1.2_f32, white(170))));
                        for i in 0..self.grade.curve.n {
                            let c = to_scr(self.grade.curve.pts[i]);
                            let fill = if self.curve_sel == i { rgba(244, 244, 246, 255) } else { rgba(46, 48, 52, 245) };
                            cp.circle(c, 4.2, fill, Stroke::new(1.2_f32, soft(212, 208, 206, 255)));
                        }
                    });

                    // ---- DETAIL
                    divider(ui, 15.0 * s);
                    sec_hdr(ui, "Detail", &mut self.open_detail);
                    collapse(ui, "detail", self.open_detail, |ui| {
                        lr_slider(ui, "Texture", &mut self.grade.texture, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Clarity", &mut self.grade.clarity, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Dehaze", &mut self.grade.dehaze, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Vignette", &mut self.grade.vignette, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    });
                    ui.add_space(10.0);
                });

            // ---- 6. Photo stage -----------------------------------------------------------
            let stage_rect = Rect::from_min_max(
                pos2(stage_left, bar_rect.bottom() + 26.0),
                pos2(stage_right, area.bottom() - 76.0),
            );

            let mut st_ui = ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
            st_ui.set_clip_rect(stage_rect.expand(2.0).intersect(st_ui.clip_rect()));
            let sp = st_ui.painter().clone();

            let full_w = self.full_res.as_ref().map(|f| f.width() as f32).unwrap_or(1.0);
            let tex_opt = if self.before_mode { self.orig_tex.as_ref() } else { self.edit_tex.as_ref() };
            if let Some(tex) = tex_opt {
                let tsz = self.orig_tex.as_ref().map_or_else(|| tex.size_vec2(), |t| t.size_vec2());
                // while cropping show the whole photo; otherwise only the kept part
                let vc = if self.crop_mode { CropRect::default() } else { self.crop };
                let view_uv = Rect::from_min_max(pos2(vc.min_x, vc.min_y), pos2(vc.max_x, vc.max_y));
                let sz = vec2(tsz.x * (vc.max_x - vc.min_x), tsz.y * (vc.max_y - vc.min_y));
                let fit = (stage_rect.width() / sz.x.max(1.0)).min(stage_rect.height() / sz.y.max(1.0));
                let disp = sz * fit * self.zoom.clamp(0.25, 3.0);
                let img_r = Rect::from_center_size(stage_rect.center(), disp);
                self.view_pct = disp.x / (full_w * (vc.max_x - vc.min_x)).max(1.0) * 100.0;
                self.photo_rect = img_r;

                let stage_hover = ui.interact(stage_rect, egui::Id::new("stage_hover"), Sense::hover());
                if stage_hover.hovered() && !ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| self.fx_rect.contains(p)) {
                    let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y != 0.0 {
                        self.zoom = (self.zoom * (1.0 + scroll_y * 0.0015)).clamp(0.25, 3.0);
                    }
                }

                for q in 1..=4 {
                    sp.rect_filled(img_r.expand(q as f32 * 3.0), 12.0 + q as f32 * 3.0, rgba(0, 0, 0, 7));
                }
                egui::Image::new((tex.id(), disp))
                    .uv(view_uv)
                    .corner_radius(12.0)
                    .paint_at(&st_ui, img_r);

                if self.crop_mode {
                    let c_min = pos2(
                        img_r.left() + self.crop.min_x * img_r.width(),
                        img_r.top() + self.crop.min_y * img_r.height(),
                    );
                    let c_max = pos2(
                        img_r.left() + self.crop.max_x * img_r.width(),
                        img_r.top() + self.crop.max_y * img_r.height(),
                    );
                    let crop_box = Rect::from_min_max(c_min, c_max);

                    sp.rect_filled(img_r, 12.0, rgba(0, 0, 0, 120));
                    sp.image(
                        tex.id(),
                        crop_box,
                        Rect::from_min_max(pos2(self.crop.min_x, self.crop.min_y), pos2(self.crop.max_x, self.crop.max_y)),
                        Color32::WHITE,
                    );
                    sp.rect_stroke(crop_box, 0.0, Stroke::new(1.5_f32, Color32::WHITE), StrokeKind::Inside);

                    for q in 1..3 {
                        let f = q as f32 / 3.0;
                        let vx = crop_box.left() + crop_box.width() * f;
                        let hy_line = crop_box.top() + crop_box.height() * f;
                        sp.line_segment([pos2(vx, crop_box.top()), pos2(vx, crop_box.bottom())], Stroke::new(0.7_f32, white(90)));
                        sp.line_segment([pos2(crop_box.left(), hy_line), pos2(crop_box.right(), hy_line)], Stroke::new(0.7_f32, white(90)));
                    }

                    let min_sz = 0.05;
                    // drag inside the box to move it
                    let body = ui.interact(crop_box, egui::Id::new("crop_body"), Sense::drag());
                    if body.hovered() || body.dragged() { ctx.set_cursor_icon(CursorIcon::Move); }
                    if body.drag_started() { self.history.push((self.grade, self.crop)); }
                    if body.dragged() {
                        let d = body.drag_delta() / img_r.size().max(vec2(1.0, 1.0));
                        let (cw, ch) = (self.crop.max_x - self.crop.min_x, self.crop.max_y - self.crop.min_y);
                        let nx = (self.crop.min_x + d.x).clamp(0.0, 1.0 - cw);
                        let ny = (self.crop.min_y + d.y).clamp(0.0, 1.0 - ch);
                        self.crop = CropRect { min_x: nx, min_y: ny, max_x: nx + cw, max_y: ny + ch };
                    }
                    // eight handles: corners and edge midpoints
                    let hs: [(i32, i32); 8] = [(-1, -1), (1, -1), (1, 1), (-1, 1), (0, -1), (1, 0), (0, 1), (-1, 0)];
                    for (i, (fx, fy)) in hs.into_iter().enumerate() {
                        let pt = pos2(
                            match fx { -1 => crop_box.left(), 1 => crop_box.right(), _ => crop_box.center().x },
                            match fy { -1 => crop_box.top(), 1 => crop_box.bottom(), _ => crop_box.center().y },
                        );
                        let resp = ui.interact(Rect::from_center_size(pt, vec2(20.0, 20.0)), egui::Id::new(("crop_h", i)), Sense::drag());
                        if resp.hovered() || resp.dragged() {
                            ctx.set_cursor_icon(match (fx, fy) {
                                (0, _) => CursorIcon::ResizeVertical,
                                (_, 0) => CursorIcon::ResizeHorizontal,
                                (a, b) if a == b => CursorIcon::ResizeNwSe,
                                _ => CursorIcon::ResizeNeSw,
                            });
                        }
                        if resp.drag_started() { self.history.push((self.grade, self.crop)); }
                        if resp.dragged() {
                            let d = resp.drag_delta() / img_r.size().max(vec2(1.0, 1.0));
                            let c = &mut self.crop;
                            if fx == -1 { c.min_x = (c.min_x + d.x).clamp(0.0, c.max_x - min_sz); }
                            if fx == 1 { c.max_x = (c.max_x + d.x).clamp(c.min_x + min_sz, 1.0); }
                            if fy == -1 { c.min_y = (c.min_y + d.y).clamp(0.0, c.max_y - min_sz); }
                            if fy == 1 { c.max_y = (c.max_y + d.y).clamp(c.min_y + min_sz, 1.0); }
                        }
                        paint.circle(pt, 4.5, Color32::WHITE, Stroke::new(1.0_f32, rgba(0, 0, 0, 120)));
                    }
                }
            } else {
                self.view_pct = 100.0;
            }

            // ---- 7. Auto-hiding filmstrip with + import button ------------------------------
            let n = self.filmstrip.len();
            let strip_h = 78.0;
            let cell_h: f32 = 50.0;
            let cell = vec2((cell_h * 16.0 / 9.0).round(), cell_h); // 16:9
            let cell_pitch = cell.x + 10.0;
            let content_w = (n + 1) as f32 * cell_pitch - 10.0;
            let strip_w = (stage_w * 0.647).clamp(340.0, 760.0).min(stage_w);
            let strip_final = Rect::from_min_size(
                pos2(stage_left + (stage_w - strip_w) * 0.5, area.bottom() - 29.0 - strip_h),
                vec2(strip_w, strip_h),
            );

            let pointer = ctx.input(|i| i.pointer.hover_pos());
            let zone = Rect::from_min_max(pos2(stage_left, area.bottom() - 125.0), pos2(stage_right, area.bottom()));
            let in_zone = pointer.is_some_and(|p| zone.contains(p));
            if !in_zone {
                self.strip_suppressed = false;
            }
            let want = n == 0 || (in_zone && !self.strip_suppressed);
            let t_raw = ctx.animate_bool_with_time(egui::Id::new("strip_vis"), want, 0.22);
            let t = t_raw * t_raw * (3.0 - 2.0 * t_raw);

            if n > 0 && t < 0.98 {
                let a = (1.0 - t).clamp(0.0, 1.0);
                paint.rect_filled(
                    Rect::from_center_size(pos2(stage_left + stage_w * 0.5, area.bottom() - 14.0), vec2(48.0, 4.0)),
                    2.0,
                    white(110).gamma_multiply(a),
                );
            }

            if t > 0.01 {
                let slide = (1.0 - t) * (strip_h + 45.0);
                let sr = strip_final.translate(vec2(0.0, slide));
                let interactive = t > 0.7;

                self.frost(&paint, sr, 14, t);
                paint.rect_filled(sr, 14.0, glass_bar.gamma_multiply(t));

                let inner = sr.shrink2(vec2(12.0, 0.0));
                let max_scroll = (content_w - inner.width()).max(0.0);
                if interactive && pointer.is_some_and(|p| sr.contains(p)) {
                    let d = ctx.input(|i| i.smooth_scroll_delta);
                    self.strip_scroll -= d.x + d.y;
                }
                self.strip_scroll = self.strip_scroll.clamp(0.0, max_scroll);

                let mut st = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                st.set_clip_rect(inner.intersect(st.clip_rect()));
                let tp = st.painter().clone();

                // centred while it fits, scrolls once it doesn't
                let pad = ((inner.width() - content_w) * 0.5).max(0.0);
                let pad = ctx.animate_value_with_time(egui::Id::new("strip_pad"), pad, 0.22);
                let x0 = inner.left() + pad - self.strip_scroll;
                let top = sr.center().y - cell.y * 0.5;
                let now = ctx.input(|i| i.time);

                let mut clicked: Option<usize> = None;
                for i in 0..n {
                    let base = Rect::from_min_size(pos2(x0 + i as f32 * cell_pitch, top), cell);
                    if base.right() < inner.left() || base.left() > inner.right() {
                        continue;
                    }
                    let is_sel = self.active_idx == Some(i);
                    let mut hovered = false;
                    if interactive {
                        let r = ui.interact(base.intersect(inner), egui::Id::new(("film", i)), Sense::click());
                        hovered = r.hovered();
                        if hovered { ctx.set_cursor_icon(CursorIcon::PointingHand); }
                        if r.clicked() { clicked = Some(i); }
                    }
                    let born = ((now - self.filmstrip[i].born) / 0.3).clamp(0.0, 1.0) as f32;
                    if born < 1.0 { ctx.request_repaint(); }
                    let lift = ctx.animate_bool_with_time(egui::Id::new(("lift", i)), is_sel || hovered, 0.14);
                    let grow = 0.85 + 0.15 * born + 0.05 * lift;
                    let draw_r = Rect::from_center_size(base.center(), cell * grow);
                    let thumb = &self.filmstrip[i].thumb;
                    // cover-crop so photos are never stretched
                    let sz = thumb.size_vec2();
                    let k = (sz.x / sz.y) / (cell.x / cell.y);
                    let uv = vec2((1.0 / k).min(1.0), k.min(1.0));
                    egui::Image::new((thumb.id(), draw_r.size()))
                        .uv(Rect::from_center_size(pos2(0.5, 0.5), uv))
                        .corner_radius(6.0)
                        .tint(Color32::WHITE.gamma_multiply((0.78 + 0.22 * lift) * born * t))
                        .paint_at(&st, draw_r);
                    if is_sel {
                        tp.rect_stroke(draw_r.expand(1.0), 7.0, Stroke::new(1.5_f32, Color32::WHITE.gamma_multiply(t)), StrokeKind::Outside);
                    }
                }

                // 16:9 import tile: centred when empty, after the last photo otherwise
                let plus_r = Rect::from_min_size(pos2(x0 + n as f32 * cell_pitch, top), cell);
                let mut plus_clicked = false;
                let mut pt = 0.0;
                if interactive && plus_r.intersects(inner) {
                    let ph = ui.interact(plus_r.intersect(inner), egui::Id::new("strip_plus"), Sense::click());
                    pt = hv(ctx, "strip_plus", ph.hovered());
                    if ph.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
                    plus_clicked = ph.clicked();
                }
                let pr = plus_r.expand(pt * 1.5);
                tp.rect_filled(pr, 7.0, tint(lerp_a(14, 32, pt)).gamma_multiply(t));
                let c = pr.center();
                let pl = Stroke::new(1.8_f32, white(240).gamma_multiply(t));
                tp.line_segment([c - vec2(7.0, 0.0), c + vec2(7.0, 0.0)], pl);
                tp.line_segment([c - vec2(0.0, 7.0), c + vec2(0.0, 7.0)], pl);

                if let Some(i) = clicked {
                    self.select_film(i, ctx);
                }
                if plus_clicked {
                    self.pick_and_load(ctx);
                }
            }

            // ---- auto-hiding effects strip on the left
            let pitch = 82.0;
            let fx_h = (EFFECTS.len() as f32 * pitch + 50.0).min(h - 120.0);
            let fx_final = Rect::from_min_size(pos2(area.left() + 14.0, area.top() + 72.0), vec2(100.0, fx_h));
            let was_open = self.fx_rect.is_positive();
            let zone = Rect::from_min_max(
                pos2(area.left(), fx_final.top()),
                pos2(if was_open { fx_final.right() + if self.fx_sub.is_some() { 124.0 } else { 12.0 } } else { area.left() + 56.0 }, fx_final.bottom()),
            );
            let kb_now = ctx.input(|i| i.time) < self.fx_kb_until;
            if kb_now { ctx.request_repaint_after(std::time::Duration::from_millis(120)); }
            let want = kb_now || ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| zone.contains(p));
            self.fx_rect = if want { zone } else { Rect::NOTHING };
            if !want || ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.fx_sub = None;
            }
            let t = ctx.animate_bool_with_time(egui::Id::new("fx_vis"), want, 0.22);
            let t = t * t * (3.0 - 2.0 * t);
            if t < 0.98 {
                let pill = Rect::from_center_size(pos2(area.left() + 14.0, fx_final.center().y), vec2(4.0, 48.0));
                paint.rect_filled(pill, 2.0, white(110).gamma_multiply(1.0 - t));
            }
            if t > 0.01 {
                let fr = fx_final.translate(vec2((t - 1.0) * 120.0, 0.0));
                self.frost(&paint, fr, 16, t);
                paint.rect_filled(fr, 16.0, glass_bar.gamma_multiply(t));
                // sparkle icon
                let c = pos2(fr.left() + 25.0, fr.top() + 22.0);
                for (o, r) in [(vec2(0.0, 1.0), 7.0_f32), (vec2(8.0, -5.0), 3.5)] {
                    let p = c + o;
                    for d in [vec2(r, 0.0), vec2(0.0, r), vec2(-r, 0.0), vec2(0.0, -r)] {
                        let side = vec2(-d.y, d.x) * 0.22;
                        paint.add(Shape::convex_polygon(vec![p + d, p + side, p - side], white(235).gamma_multiply(t), Stroke::NONE));
                    }
                }
                let title = if gpu::failed() { "No GPU" } else { "Effects" };
                paint.text(pos2(fr.left() + 41.0, fr.top() + 22.0), Align2::LEFT_CENTER, title, semibold(13.0), white(240).gamma_multiply(t));

                let list = Rect::from_min_max(pos2(fr.left(), fr.top() + 40.0), pos2(fr.right(), fr.bottom() - 8.0));
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt("fx_list").max_rect(list));
                child.set_clip_rect(list);
                child.set_opacity(t);
                // a wheel scroll over the list takes over from the keyboard glide
                if ctx.input(|i| i.smooth_scroll_delta.y != 0.0) && ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| list.contains(p)) {
                    self.fx_anim = false;
                }
                let mut area_fx = egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
                if self.fx_anim {
                    let max_off = (EFFECTS.len() as f32 * pitch - list.height()).max(0.0);
                    let target = (self.fx_cursor as f32 * pitch + pitch * 0.5 - list.height() * 0.5).clamp(0.0, max_off);
                    let k = 1.0 - (-ctx.input(|i| i.stable_dt.min(0.05)) * 14.0).exp();
                    self.fx_off_anim += (target - self.fx_off_anim) * k;
                    area_fx = area_fx.vertical_scroll_offset(self.fx_off_anim);
                    if (target - self.fx_off_anim).abs() < 0.5 { self.fx_anim = false; } else { ctx.request_repaint(); }
                }
                let scrolled = area_fx
                    .show(&mut child, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        for (i, name) in EFFECTS.iter().enumerate() {
                            let (row, resp) = ui.allocate_exact_size(vec2(list.width(), pitch), Sense::click());
                            if !ui.is_rect_visible(row) {
                                continue; // off screen: neither rendered nor drawn
                            }
                            if resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                            if resp.clicked() && self.active_idx.is_some() && (self.grade.effect != i as u8 || self.grade.strength != 1) {
                                self.history.push((self.grade, self.crop));
                                self.grade.effect = i as u8;
                                self.grade.strength = 1;
                            }
                            if resp.clicked() && self.fx_sub.is_some() {
                                // an open variant strip follows whichever effect was picked
                                self.fx_sub = if i != 0 { Some(i as u8) } else { None };
                            }
                            if resp.secondary_clicked() && i != 0 {
                                self.fx_sub = if self.fx_sub == Some(i as u8) { None } else { Some(i as u8) };
                            }
                            let pic = Rect::from_center_size(pos2(row.center().x, row.top() + 31.0), vec2(72.0, 54.0));
                            let on = self.grade.effect == i as u8;
                            let p = ui.painter().clone();
                            // carousel feel: whatever sits mid-list is biggest and brightest, rows fall away either side
                            let dn = ((row.center().y - list.center().y).abs() / (pitch * 1.6)).min(1.0);
                            let focus = 1.0 - dn * dn * (3.0 - 2.0 * dn);
                            let hov = ui.ctx().animate_bool_with_time(egui::Id::new(("fx_hov", i)), resp.hovered() || (kb_now && self.fx_cursor == i), 0.16);
                            let hov = hov * hov * (3.0 - 2.0 * hov);
                            let mut tilt = vec2(0.0, 0.0);
                            if let Some(mp) = ui.ctx().input(|i| i.pointer.hover_pos()) {
                                if resp.hovered() {
                                    tilt = ((mp - pic.center()) / (pic.size() * 0.5)).clamp(vec2(-1.0, -1.0), vec2(1.0, 1.0));
                                }
                            }
                            tilt.x = ui.ctx().animate_value_with_time(egui::Id::new(("fx_tx", i)), tilt.x, 0.1);
                            tilt.y = ui.ctx().animate_value_with_time(egui::Id::new(("fx_ty", i)), tilt.y, 0.1);
                            self.tile_scale = (0.94 + 0.16 * focus) * (1.0 + 0.07 * hov);
                            self.tile_tilt = tilt;
                            let dim = 0.62 + 0.38 * focus;
                            self.effect_tile(&p, pic, i, 1, on, resp.hovered(), dim);
                            p.text(pos2(row.center().x, row.top() + 69.0), Align2::CENTER_CENTER, *name, if on { semibold(11.0) } else { sans(11.0) }, white(if on { 255 } else { 190 }).gamma_multiply(dim));
                        }
                    });
                self.fx_offset = scrolled.state.offset.y;
            }

            // ---- right-click substrip: three strengths of one effect
            if let Some(e) = self.fx_sub {
                self.fx_sub_shown = e;
            }
            let st = ctx.animate_bool_with_time(egui::Id::new("fx_sub"), self.fx_sub.is_some(), 0.16);
            if st > 0.01 && t > 0.01 {
                let e = self.fx_sub_shown as usize;
                let slide = 1.0 - (1.0 - st).powi(3);
                let fade = (st * 1.5).min(1.0) * t;
                let sub_h = 3.0 * pitch + 46.0;
                let sub_top = (fx_final.center().y - sub_h * 0.5).clamp(area.top() + 8.0, (area.bottom() - sub_h - 8.0).max(area.top() + 8.0));
                let sr = Rect::from_min_size(pos2(fx_final.right() + 8.0 - (1.0 - slide) * 22.0, sub_top), vec2(108.0, sub_h));
                self.frost(&paint, sr, 16, fade);
                paint.rect_filled(sr, 16.0, glass_bar.gamma_multiply(fade));
                paint.text(pos2(sr.center().x, sr.top() + 20.0), Align2::CENTER_CENTER, EFFECTS[e], semibold(12.0), white(240).gamma_multiply(fade));
                for level in 0..3usize {
                    let row = Rect::from_min_size(pos2(sr.left(), sr.top() + 38.0 + level as f32 * pitch), vec2(sr.width(), pitch));
                    let pic = Rect::from_center_size(pos2(row.center().x, row.top() + 31.0), vec2(72.0, 54.0));
                    let mut hovered = false;
                    if self.fx_sub.is_some() {
                        let resp = ui.interact(row, egui::Id::new(("fx_level", level)), Sense::click());
                        hovered = resp.hovered();
                        if hovered { ctx.set_cursor_icon(CursorIcon::PointingHand); }
                        let new = (e as u8, level as u8);
                        if resp.clicked() && self.active_idx.is_some() && (self.grade.effect, self.grade.strength) != new {
                            self.history.push((self.grade, self.crop));
                            (self.grade.effect, self.grade.strength) = new;
                        }
                    }
                    let on = self.grade.effect == e as u8 && self.grade.strength == level as u8;
                    let hov = ctx.animate_bool_with_time(egui::Id::new(("sub_hov", level)), hovered, 0.16);
                    self.tile_scale = 1.0 + 0.07 * hov * hov * (3.0 - 2.0 * hov);
                    self.effect_tile(&paint, pic, e, level, on, hovered, fade);
                    paint.text(pos2(row.center().x, row.top() + 69.0), Align2::CENTER_CENTER, variant_label(e, level), if on { semibold(10.0) } else { sans(10.0) }, white(if on { 255 } else { 190 }).gamma_multiply(fade));
                }
            }

            self.export_dialog(ctx);

            // ---- 8. Sync per-photo state + push grade to the worker ---------------------------
            if let Some(idx) = self.active_idx {
                if let Some(item) = self.filmstrip.get_mut(idx) {
                    item.grade = self.grade;
                    item.crop = self.crop;
                }
            }
            // half-size drafts keep up with a drag; the sharp preview follows on release
            let held = ctx.input(|i| i.pointer.primary_down());
            // nothing to draw while minimised, so don't render; the change is sent on restore
            let hidden = ctx.input(|i| i.viewport().minimized == Some(true));
            if !hidden && (self.grade != self.last_sent || (self.sent_draft && !held)) {
                self.last_sent = self.grade;
                self.sent_draft = held;
                let _ = self.tx.send(WorkerMsg::Grade(self.grade, held));
                ctx.request_repaint();
            }
        });
    }
}

// ---- Win32 Acrylic + DWM Hook ----------------------------------------------
#[cfg(windows)]
fn acrylic(hwnd: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

    #[repr(C)]
    struct Accent { state: i32, flags: i32, color: u32, anim: i32 }
    #[repr(C)]
    struct Data { attr: i32, data: *mut core::ffi::c_void, size: usize }
    type SetWca = unsafe extern "system" fn(*mut core::ffi::c_void, *mut Data) -> i32;

    unsafe {
        let corner_pref: u32 = 2;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&corner_pref as *const u32).cast(), 4);

        let user32 = LoadLibraryA(c"user32.dll".as_ptr().cast());
        if user32.is_null() { return false; }
        let Some(f) = GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr().cast()) else { return false };
        let f: SetWca = std::mem::transmute(f);
        let (r, g, b, a) = FROST;
        let mut acc = Accent {
            state: 4,
            flags: 2,
            color: (a as u32) << 24 | (b as u32) << 16 | (g as u32) << 8 | r as u32,
            anim: 0,
        };
        let mut d = Data { attr: 19, data: (&mut acc as *mut Accent).cast(), size: std::mem::size_of::<Accent>() };
        f(hwnd, &mut d) != 0
    }
}

fn blur(cc: &eframe::CreationContext) -> bool {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = cc.window_handle() {
            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                return acrylic(win32.hwnd.get() as *mut core::ffi::c_void);
            }
        }
    }
    let _ = cc;
    false
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_inner_size([1344.0, 756.0])
            .with_min_inner_size([1120.0, 640.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_icon(egui::IconData { rgba: icon_rgba(256).into_raw(), width: 256, height: 256 }),
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            setup_fonts(&cc.egui_ctx);
            let glass = blur(cc);
            Ok(Box::new(EditorApp::new(glass)))
        }),
    )
}
