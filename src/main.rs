#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
const APP_NAME: &str = "Lumina";
const FROST: (u8, u8, u8, u8) = (0x3A, 0x40, 0x46, 0xA0);
const ACCENT: Color32 = Color32::from_rgb(82, 168, 255);

static HAS_SEMI: AtomicBool = AtomicBool::new(false);

fn white(a: u8) -> Color32 { Color32::from_white_alpha(a) }
fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 { Color32::from_rgba_unmultiplied(r, g, b, a) }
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
fn fpct(v: f32) -> String { format!("{v:.0}%") }
fn fkelvin(v: f32) -> String { format!("{:.0}K", 5500.0 + v * 20.0) }

/// Uses Segoe UI (closest thing to the reference's system font) when it exists on the machine.
fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut changed = false;
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts.font_data.insert("segoe".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
        if let Some(f) = fonts.families.get_mut(&FontFamily::Proportional) {
            f.insert(0, "segoe".to_owned());
        }
        changed = true;
        if let Ok(b2) = std::fs::read(r"C:\Windows\Fonts\seguisb.ttf") {
            fonts.font_data.insert("segoe_sb".to_owned(), Arc::new(egui::FontData::from_owned(b2)));
            let mut fam = vec!["segoe_sb".to_owned()];
            if let Some(p) = fonts.families.get(&FontFamily::Proportional) {
                fam.extend(p.clone());
            }
            fonts.families.insert(FontFamily::Name("semibold".into()), fam);
            HAS_SEMI.store(true, Ordering::Relaxed);
        }
    }
    if changed {
        ctx.set_fonts(fonts);
    }
}

/// Soft pastel backdrop used until a photo is loaded (a loaded photo replaces it with its own blur).
fn default_ambient(ctx: &egui::Context) -> TextureHandle {
    let stops: [(f32, [f32; 3]); 5] = [
        (0.0, [208.0, 202.0, 214.0]),
        (0.30, [204.0, 190.0, 190.0]),
        (0.58, [150.0, 142.0, 146.0]),
        (0.80, [178.0, 176.0, 182.0]),
        (1.0, [198.0, 198.0, 204.0]),
    ];
    let (w, h) = (32usize, 20usize);
    let mut bytes = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let t = y as f32 / (h - 1) as f32;
        let mut c = stops[4].1;
        for i in 0..4 {
            if t >= stops[i].0 && t <= stops[i + 1].0 {
                let f = (t - stops[i].0) / (stops[i + 1].0 - stops[i].0);
                for k in 0..3 {
                    c[k] = stops[i].1[k] + (stops[i + 1].1[k] - stops[i].1[k]) * f;
                }
                break;
            }
        }
        for _ in 0..w {
            bytes.extend_from_slice(&[c[0] as u8, c[1] as u8, c[2] as u8, 255]);
        }
    }
    ctx.load_texture("ambient_default", ColorImage::from_rgba_unmultiplied([w, h], &bytes), TextureOptions::LINEAR)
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

fn star(p: &Painter, c: Pos2, r: f32, col: Color32) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(c, col);
    for i in 0..10 {
        let ang = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::PI / 5.0;
        let rr = if i % 2 == 0 { r } else { r * 0.42 };
        m.colored_vertex(pos2(c.x + rr * ang.cos(), c.y + rr * ang.sin()), col);
    }
    for i in 0..10u32 {
        m.add_triangle(0, 1 + i, 1 + ((i + 1) % 10));
    }
    p.add(m);
}

fn curl_arrow(p: &Painter, c: Pos2, flip: bool, col: Color32) {
    let s = if flip { -1.0 } else { 1.0 };
    let r = 4.6_f32;
    let mut pts = Vec::with_capacity(16);
    for i in 0..=14 {
        let a = -2.5 + (i as f32 / 14.0) * 3.7;
        pts.push(pos2(c.x + s * r * a.cos(), c.y + 1.0 + r * a.sin()));
    }
    let tip = pts[0];
    p.add(Shape::line(pts, Stroke::new(1.2_f32, col)));
    let a0 = -2.5_f32;
    let dir = vec2(s * a0.sin(), -a0.cos());
    for th in [0.65_f32, -0.65_f32] {
        let (sn, cs) = th.sin_cos();
        let d = vec2(dir.x * cs - dir.y * sn, dir.x * sn + dir.y * cs);
        p.line_segment([tip, tip - d * 3.6], Stroke::new(1.2_f32, col));
    }
}

fn folder_icon(p: &Painter, c: Pos2, col: Color32) {
    let (l, r, t, b) = (c.x - 7.5, c.x + 7.5, c.y - 5.0, c.y + 5.5);
    let pts = vec![
        pos2(l, b),
        pos2(l, t),
        pos2(l + 5.5, t),
        pos2(l + 7.5, t + 2.2),
        pos2(r, t + 2.2),
        pos2(r, b),
        pos2(l, b),
    ];
    p.add(Shape::line(pts, Stroke::new(1.2_f32, col)));
}

fn share_icon(p: &Painter, c: Pos2, col: Color32) {
    let st = Stroke::new(1.2_f32, col);
    let pts = vec![
        pos2(c.x - 4.5, c.y - 1.0),
        pos2(c.x - 4.5, c.y + 5.0),
        pos2(c.x + 4.5, c.y + 5.0),
        pos2(c.x + 4.5, c.y - 1.0),
    ];
    p.add(Shape::line(pts, st));
    p.line_segment([pos2(c.x, c.y + 2.5), pos2(c.x, c.y - 5.5)], st);
    p.add(Shape::line(
        vec![pos2(c.x - 2.6, c.y - 3.0), pos2(c.x, c.y - 5.6), pos2(c.x + 2.6, c.y - 3.0)],
        st,
    ));
}

// ---- Color Grade, Curve & Effect State -------------------------------------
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
    curve_lo: f32,  // output at x = 0.25 (default 0.25)
    curve_mid: f32, // output at x = 0.50 (default 0.50)
    curve_hi: f32,  // output at x = 0.75 (default 0.75)
    texture: f32,
    clarity: f32,
    dehaze: f32,
    vignette: f32,
    grain: f32,
    halftone: f32,
    scanlines: f32,
    chrome: f32,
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
            curve_lo: 0.25,
            curve_mid: 0.5,
            curve_hi: 0.75,
            texture: 0.0,
            clarity: 0.0,
            dehaze: 0.0,
            vignette: 0.0,
            grain: 0.0,
            halftone: 0.0,
            scanlines: 0.0,
            chrome: 0.0,
        }
    }
}

/// Smooth monotone curve through (0,0) (.25,lo) (.5,mid) (.75,hi) (1,1).
fn curve_eval(g: &Grade, x: f32) -> f32 {
    let xs = [0.0_f32, 0.25, 0.5, 0.75, 1.0];
    let ys = [0.0_f32, g.curve_lo, g.curve_mid, g.curve_hi, 1.0];
    let x = x.clamp(0.0, 1.0);
    let mut d = [0.0_f32; 4];
    for i in 0..4 {
        d[i] = (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]);
    }
    let mut m = [0.0_f32; 5];
    m[0] = d[0];
    m[4] = d[3];
    for i in 1..4 {
        m[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) * 0.5 };
    }
    for i in 0..4 {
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
    while i < 3 && x > xs[i + 1] { i += 1; }
    let h = xs[i + 1] - xs[i];
    let t = (x - xs[i]) / h;
    let t2 = t * t;
    let t3 = t2 * t;
    (2.0 * t3 - 3.0 * t2 + 1.0) * ys[i]
        + (t3 - 2.0 * t2 + t) * h * m[i]
        + (-2.0 * t3 + 3.0 * t2) * ys[i + 1]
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
    stars: u8,
    grade: Grade,
    crop: CropRect,
}

struct EffectCard {
    name: &'static str,
    swatch: Color32,
    is_active: fn(&Grade) -> bool,
    toggle: fn(&mut Grade),
}

const EFFECTS_STRIP: &[EffectCard] = &[
    EffectCard {
        name: "Chrome",
        swatch: Color32::from_rgb(130, 195, 255),
        is_active: |g| g.chrome > 1.0,
        toggle: |g| g.chrome = if g.chrome > 1.0 { 0.0 } else { 65.0 },
    },
    EffectCard {
        name: "Halftone",
        swatch: Color32::from_rgb(245, 195, 70),
        is_active: |g| g.halftone > 1.0,
        toggle: |g| g.halftone = if g.halftone > 1.0 { 0.0 } else { 55.0 },
    },
    EffectCard {
        name: "Scanlines",
        swatch: Color32::from_rgb(95, 225, 175),
        is_active: |g| g.scanlines > 1.0,
        toggle: |g| g.scanlines = if g.scanlines > 1.0 { 0.0 } else { 45.0 },
    },
    EffectCard {
        name: "Grain",
        swatch: Color32::from_rgb(235, 145, 95),
        is_active: |g| g.grain > 1.0,
        toggle: |g| g.grain = if g.grain > 1.0 { 0.0 } else { 32.0 },
    },
    EffectCard {
        name: "Vignette",
        swatch: Color32::from_rgb(175, 130, 245),
        is_active: |g| g.vignette.abs() > 1.0,
        toggle: |g| g.vignette = if g.vignette.abs() > 1.0 { 0.0 } else { -35.0 },
    },
    EffectCard {
        name: "Portra",
        swatch: Color32::from_rgb(245, 165, 110),
        is_active: |g| (g.temp - 18.0).abs() < 1.0 && (g.highlights + 22.0).abs() < 1.0,
        toggle: |g| {
            let active = (g.temp - 18.0).abs() < 1.0 && (g.highlights + 22.0).abs() < 1.0;
            if active {
                g.temp = 0.0;
                g.highlights = 0.0;
                g.shadows = 0.0;
            } else {
                g.temp = 18.0;
                g.highlights = -22.0;
                g.shadows = 18.0;
            }
        },
    },
    EffectCard {
        name: "Noir",
        swatch: Color32::from_rgb(210, 215, 220),
        is_active: |g| (g.saturation + 100.0).abs() < 1.0 && (g.contrast - 26.0).abs() < 1.0,
        toggle: |g| {
            let active = (g.saturation + 100.0).abs() < 1.0 && (g.contrast - 26.0).abs() < 1.0;
            if active {
                g.saturation = 0.0;
                g.contrast = 0.0;
            } else {
                g.saturation = -100.0;
                g.contrast = 26.0;
            }
        },
    },
];

// ---- Image Grading + Effect Applier ----------------------------------------
fn apply_grade(src: &ImageBuffer<Rgba<u8>, Vec<u8>>, g: &Grade) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let (w, h) = src.dimensions();
    let mut out = vec![0u8; (w * h * 4) as usize];
    let src_raw = src.as_raw();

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
    let chrome_amt = (g.chrome / 100.0).clamp(0.0, 1.0);
    let halftone_amt = (g.halftone / 100.0).clamp(0.0, 1.0);
    let scan_amt = (g.scanlines / 100.0).clamp(0.0, 1.0);
    let grain_amt = (g.grain / 100.0).clamp(0.0, 1.0);
    let vig_amt = g.vignette / 100.0;

    let curve_on = (g.curve_lo - 0.25).abs() > 1e-4
        || (g.curve_mid - 0.5).abs() > 1e-4
        || (g.curve_hi - 0.75).abs() > 1e-4;
    let lut: Vec<f32> = if curve_on {
        (0..256).map(|i| curve_eval(g, i as f32 / 255.0)).collect()
    } else {
        Vec::new()
    };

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

                if chrome_amt > 0.001 {
                    let s_curve = |c: f32| {
                        let t = c.clamp(0.0, 1.0);
                        let sm = t * t * (3.0 - 2.0 * t);
                        t + (sm - t) * chrome_amt
                    };
                    r = s_curve(r);
                    gr = s_curve(gr) * (1.0 + chrome_amt * 0.03);
                    b = s_curve(b) * (1.0 + chrome_amt * 0.08);
                }

                let luma = 0.2126 * r + 0.7152 * gr + 0.0722 * b;
                let sat_level = (r.max(gr).max(b) - r.min(gr).min(b)).clamp(0.0, 1.0);
                let eff_sat = (sat_mult + (1.0 - sat_level) * vib_amt).max(0.0);
                r = luma + (r - luma) * eff_sat;
                gr = luma + (gr - luma) * eff_sat;
                b = luma + (b - luma) * eff_sat;

                if halftone_amt > 0.01 {
                    let cell = 4.0 + halftone_amt * 7.0;
                    let gx = ((x as f32 % cell) / cell) - 0.5;
                    let gy = ((y as f32 % cell) / cell) - 0.5;
                    let dist = (gx * gx + gy * gy).sqrt() * 1.414;
                    let dot_r = (0.2126 * r + 0.7152 * gr + 0.0722 * b).clamp(0.0, 1.0);
                    let m = if dist < dot_r { 1.12 } else { 1.0 - halftone_amt * 0.6 };
                    r *= m;
                    gr *= m;
                    b *= m;
                }

                if scan_amt > 0.01 && (y % 3 == 0) {
                    let m = 1.0 - scan_amt * 0.42;
                    r *= m;
                    gr *= m;
                    b *= m;
                }

                if grain_amt > 0.001 {
                    let mut hv = (x as u32).wrapping_mul(374761393)
                        ^ (y as u32).wrapping_mul(668265263);
                    hv = (hv ^ (hv >> 13)).wrapping_mul(1274126177);
                    let n = ((hv & 0xFFFF) as f32 / 32768.0) - 1.0;
                    let g_add = n * grain_amt * 0.14;
                    r += g_add;
                    gr += g_add;
                    b += g_add;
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

// ---- Background Worker & App State -----------------------------------------
enum WorkerMsg {
    Load(DynamicImage),
    Grade(Grade),
}

struct EditorApp {
    glass: bool,
    filmstrip: Vec<FilmItem>,
    active_idx: Option<usize>,
    full_res: Option<ImageBuffer<Rgba<u8>, Vec<u8>>>,
    orig_tex: Option<TextureHandle>,
    edit_tex: Option<TextureHandle>,
    ambient_tex: Option<TextureHandle>,
    hist: ([u32; 64], [u32; 64], [u32; 64]),

    grade: Grade,
    last_sent: Grade,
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
    open_detail: bool,
    open_fx: bool,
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

        thread::spawn(move || {
            let mut cached: Option<ImageBuffer<Rgba<u8>, Vec<u8>>> = None;
            while let Ok(mut msg) = rx_job.recv() {
                while let Ok(newer) = rx_job.try_recv() {
                    msg = newer;
                }
                match msg {
                    WorkerMsg::Load(img) => cached = Some(img.thumbnail(1400, 1400).to_rgba8()),
                    WorkerMsg::Grade(g) => {
                        if let Some(ref src) = cached {
                            let _ = tx_done.send(apply_grade(src, &g));
                        }
                    }
                }
            }
        });

        Self {
            glass,
            filmstrip: Vec::new(),
            active_idx: None,
            full_res: None,
            orig_tex: None,
            edit_tex: None,
            ambient_tex: None,
            hist: ([0; 64], [0; 64], [0; 64]),
            grade: Grade::default(),
            last_sent: Grade::default(),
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
            open_detail: true,
            open_fx: true,
            selected_hsl: usize::MAX,
            curve_sel: 1,
            status: "Drop photos here or press + below to import".into(),
            strip_scroll: 0.0,
            strip_suppressed: false,
            tx: tx_job,
            rx: rx_done,
        }
    }

    fn push_undo(&mut self) {
        self.history.push((self.grade, self.crop));
        self.redo_stack.clear();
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
                let thumb_rgba = dyn_img.thumbnail(140, 96).to_rgba8();
                let (tw, th) = thumb_rgba.dimensions();
                let t_img = ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], thumb_rgba.as_raw());
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Photo".into());
                let handle = ctx.load_texture(format!("film_{}", self.filmstrip.len()), t_img, TextureOptions::LINEAR);
                self.filmstrip.push(FilmItem {
                    path,
                    name,
                    thumb: handle,
                    stars: 4,
                    grade: Grade::default(),
                    crop: CropRect::default(),
                });
            }
        }
        if self.filmstrip.len() > before {
            let last = self.filmstrip.len() - 1;
            self.select_film(last, ctx);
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

                let amb = imageops::resize(&preview, 32, 20, imageops::FilterType::Triangle);
                let amb_img = ColorImage::from_rgba_unmultiplied([32, 20], amb.as_raw());
                self.ambient_tex = Some(ctx.load_texture("ambient", amb_img, TextureOptions::LINEAR));

                let _ = self.tx.send(WorkerMsg::Load(dyn_img));
                let _ = self.tx.send(WorkerMsg::Grade(self.grade));
                self.last_sent = self.grade;

                let (fw, fh) = full.dimensions();
                self.full_res = Some(full);
                self.status = format!("{}  ·  {} x {} px", item.name, fw, fh);
            }
        }
    }

    fn export_image(&mut self) {
        let Some(ref full) = self.full_res else { return };
        let default_name = self
            .active_idx
            .and_then(|i| self.filmstrip.get(i))
            .map(|f| format!("edited_{}", f.name))
            .unwrap_or_else(|| "export.png".into());

        if let Some(mut path) = rfd::FileDialog::new()
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("png");
            }
            let mut graded = apply_grade(full, &self.grade);
            let (fw, fh) = graded.dimensions();
            if self.crop != CropRect::default() {
                let x = (self.crop.min_x * fw as f32).round() as u32;
                let y = (self.crop.min_y * fh as f32).round() as u32;
                let cw = ((self.crop.max_x - self.crop.min_x) * fw as f32).max(1.0).round() as u32;
                let ch = ((self.crop.max_y - self.crop.min_y) * fh as f32).max(1.0).round() as u32;
                graded = imageops::crop_imm(&graded, x.min(fw - 1), y.min(fh - 1), cw.min(fw - x), ch.min(fh - y)).to_image();
            }
            match graded.save(&path) {
                Ok(()) => self.status = format!("Exported {}", path.display()),
                Err(e) => self.status = format!("Export error: {e}"),
            }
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
    let p = ui.painter();

    let wdt = rect.width();
    let track_l = rect.left() + wdt * 0.273;
    let track_r = rect.left() + wdt * 0.823;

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

    p.text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, label, sans(10.5), white(215));

    let cy = rect.center().y;
    if track_r > track_l {
        let t = ((*val - min) / (max - min)).clamp(0.0, 1.0);
        let zt = ((default - min) / (max - min)).clamp(0.0, 1.0);
        let x_val = track_l + t * (track_r - track_l);
        let x_zero = track_l + zt * (track_r - track_l);

        if let Some((c0, c1)) = grad {
            grad_bar(p, Rect::from_min_max(pos2(track_l, cy - 1.5), pos2(track_r, cy + 1.5)), c0, c1);
        } else {
            p.rect_filled(Rect::from_min_max(pos2(track_l, cy - 0.8), pos2(track_r, cy + 0.8)), 1.0_f32, white(40));
            p.rect_filled(
                Rect::from_min_max(pos2(x_zero.min(x_val), cy - 0.9), pos2(x_zero.max(x_val), cy + 0.9)),
                1.0_f32,
                white(150),
            );
        }
        let r_thumb = if resp.hovered() || resp.dragged() { 5.6 } else { 5.0 };
        p.circle(pos2(x_val, cy), r_thumb, rgba(60, 61, 65, 255), Stroke::new(1.3_f32, rgba(226, 228, 232, 255)));
    }

    let val_col = if (*val - default).abs() > 0.005 { white(225) } else { white(150) };
    p.text(pos2(rect.right(), cy), Align2::RIGHT_CENTER, fmt(*val), sans(10.0), val_col);
    changed
}

impl eframe::App for EditorApp {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.ambient_tex.is_none() {
            self.ambient_tex = Some(default_ambient(ctx));
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.load_images(dropped, ctx);
        }

        if let Ok(graded) = self.rx.try_recv() {
            let (w, h) = graded.dimensions();
            let cimg = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], graded.as_raw());
            if let Some(ref mut tex) = self.edit_tex {
                tex.set(cimg, TextureOptions::LINEAR);
            }
            self.hist = compute_histogram(&graded);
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
            let s = (w / 1344.0).clamp(0.78, 1.15); // everything is laid out in reference pixels * s
            let rc = |x: f32, y: f32, ww: f32, hh: f32| Rect::from_min_size(area.min + vec2(x, y), vec2(ww, hh));
            let paint = ui.painter().clone();
            let hit = |ui: &mut egui::Ui, id: &str, rect: Rect| ui.interact(rect, egui::Id::new(id), Sense::click());

            // ---- 1. Window shell + blurred backdrop ---------------------------------
            let rad = 10.0;
            paint.rect_filled(area, rad, rgba(26, 30, 34, if self.glass { 38 } else { 238 }));
            if let Some(amb) = self.ambient_tex.as_ref() {
                egui::Image::new((amb.id(), area.size()))
                    .corner_radius(rad)
                    .tint(Color32::from_white_alpha(245))
                    .paint_at(ui, area);
            }
            if self.active_idx.is_some() {
                // wash the photo blur out to the pastel haze seen in the reference
                paint.rect_filled(area, rad, rgba(232, 228, 238, 92));
            }
            paint.rect_stroke(area, rad, Stroke::new(1.0_f32, white(26)), StrokeKind::Inside);

            let win_drag = ui.interact(rc(0.0, 0.0, w - 84.0, 70.0), egui::Id::new("win_drag"), Sense::click_and_drag());
            if win_drag.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let (min_r, close_r) = (rc(w - 74.0, 2.0, 30.0, 24.0), rc(w - 42.0, 2.0, 30.0, 24.0));
            let (min_hit, close_hit) = (hit(ui, "min", min_r), hit(ui, "close", close_r));
            if min_hit.hovered() { paint.rect_filled(min_r, 6.0, white(30)); }
            if close_hit.hovered() { paint.rect_filled(close_r, 6.0, rgba(232, 17, 35, 210)); }
            {
                let c = min_r.center();
                paint.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], Stroke::new(1.2_f32, white(210)));
                let c = close_r.center();
                let st = Stroke::new(1.3_f32, white(230));
                paint.line_segment([c - vec2(4.5, 4.5), c + vec2(4.5, 4.5)], st);
                paint.line_segment([c - vec2(4.5, -4.5), c + vec2(4.5, -4.5)], st);
            }
            if min_hit.clicked() { ctx.send_viewport_cmd(ViewportCommand::Minimized(true)); }
            if close_hit.clicked() { ctx.send_viewport_cmd(ViewportCommand::Close); }

            // ---- 2. Layout (reference: panel 235x699 @ right 29/top 28, image left 70, gap 72) -----
            let panel_w = (235.0 * s).clamp(200.0, 270.0);
            let panel_rect = Rect::from_min_size(
                pos2(area.right() - 29.0 * s - panel_w, area.top() + 28.0),
                vec2(panel_w, h - 56.0),
            );
            let stage_left = area.left() + 70.0 * s;
            let stage_right = panel_rect.left() - 72.0 * s;
            let stage_w = (stage_right - stage_left).max(260.0);

            // ---- 3. Inspector background ------------------------------------------------
            paint.rect_filled(panel_rect, 10.0, rgba(50, 50, 54, 224));
            paint.rect_stroke(panel_rect, 10.0, Stroke::new(1.0_f32, white(16)), StrokeKind::Inside);

            // ---- 4. Top capsule (reference: 577x42 at y=28, centred over the photo) --------
            let bar_w = (stage_w * 0.615).clamp(480.0, 720.0).min(stage_w);
            let bar_rect = Rect::from_min_size(
                pos2(stage_left + (stage_w - bar_w) * 0.5, area.top() + 28.0),
                vec2(bar_w, 42.0),
            );
            let k = bar_w / 577.0;
            let bx = |rel: f32| bar_rect.left() + rel * k;
            paint.rect_filled(bar_rect, 10.0, rgba(52, 52, 56, 224));
            paint.rect_stroke(bar_rect, 10.0, Stroke::new(1.0_f32, white(16)), StrokeKind::Inside);
            let cy = bar_rect.center().y;

            // folder + file info
            let folder_r = Rect::from_center_size(pos2(bx(23.0), cy), vec2(26.0, 26.0));
            let folder_hit = hit(ui, "open_btn", folder_r);
            if folder_hit.hovered() {
                paint.rect_filled(folder_r, 6.0, white(22));
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            folder_icon(&paint, folder_r.center(), white(205));
            if folder_hit.clicked() {
                self.pick_and_load(ctx);
            }

            let fname_full = self
                .active_idx
                .and_then(|i| self.filmstrip.get(i))
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "No_Image_Loaded".into());
            let max_chars = (((bx(166.0) - bx(42.0)) / 6.0).max(8.0)) as usize;
            let fname = if fname_full.chars().count() > max_chars {
                format!("{}..", fname_full.chars().take(max_chars - 2).collect::<String>())
            } else {
                fname_full
            };
            let meta = self
                .full_res
                .as_ref()
                .map(|im| format!("{} x {} px · sRGB · 8-bit", im.width(), im.height()))
                .unwrap_or_else(|| "Drop an image or click the folder".into());
            paint.text(pos2(bx(42.0), bar_rect.top() + 14.0), Align2::LEFT_CENTER, fname, semibold(11.0), white(240));
            paint.text(pos2(bx(42.0), bar_rect.top() + 28.5), Align2::LEFT_CENTER, meta, sans(9.5), white(120));

            // crop
            let crop_r = Rect::from_center_size(pos2(bx(194.0), cy), vec2(46.0, 22.0));
            let crop_hit = hit(ui, "crop_btn", crop_r);
            if crop_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(
                crop_r,
                6.0,
                if self.crop_mode { rgba(82, 168, 255, 70) } else { white(if crop_hit.hovered() { 26 } else { 12 }) },
            );
            if self.crop_mode {
                paint.rect_stroke(crop_r, 6.0, Stroke::new(1.0_f32, ACCENT), StrokeKind::Inside);
            }
            paint.text(crop_r.center(), Align2::CENTER_CENTER, "Crop", sans(10.5), white(235));
            if crop_hit.clicked() {
                self.crop_mode = !self.crop_mode;
            }

            // before / after segmented control
            let ba_r = Rect::from_center_size(pos2(bx(273.5), cy), vec2(90.0, 22.0));
            paint.rect_filled(ba_r, 7.0, white(12));
            let before_half = Rect::from_min_max(ba_r.min, pos2(ba_r.center().x, ba_r.max.y));
            let after_half = Rect::from_min_max(pos2(ba_r.center().x, ba_r.min.y), ba_r.max);
            let b_hit = hit(ui, "before_btn", before_half);
            let a_hit = hit(ui, "after_btn", after_half);
            if b_hit.hovered() || a_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            let sel_half = if self.before_mode { before_half } else { after_half };
            paint.rect_filled(sel_half.shrink2(vec2(1.5, 2.0)), 5.0, white(46));
            paint.text(before_half.center(), Align2::CENTER_CENTER, "Before", semibold(10.5), if self.before_mode { white(250) } else { white(165) });
            paint.text(after_half.center(), Align2::CENTER_CENTER, "After", semibold(10.5), if !self.before_mode { white(250) } else { white(165) });
            if b_hit.clicked() { self.before_mode = true; }
            if a_hit.clicked() { self.before_mode = false; }

            // zoom (% of the original pixels currently shown)
            paint.text(pos2(bx(340.0), cy), Align2::CENTER_CENTER, format!("{}%", self.view_pct.round() as i32), sans(10.5), white(175));

            // undo / redo
            let undo_r = Rect::from_center_size(pos2(bx(412.0), cy), vec2(22.0, 22.0));
            let redo_r = Rect::from_center_size(pos2(bx(437.0), cy), vec2(22.0, 22.0));
            let u_hit = hit(ui, "undo_btn", undo_r);
            let r_hit = hit(ui, "redo_btn", redo_r);
            if u_hit.hovered() { paint.rect_filled(undo_r, 5.0, white(20)); ctx.set_cursor_icon(CursorIcon::PointingHand); }
            if r_hit.hovered() { paint.rect_filled(redo_r, 5.0, white(20)); ctx.set_cursor_icon(CursorIcon::PointingHand); }
            curl_arrow(&paint, undo_r.center(), false, if self.history.is_empty() { white(80) } else { white(225) });
            curl_arrow(&paint, redo_r.center(), true, if self.redo_stack.is_empty() { white(80) } else { white(225) });
            if u_hit.clicked() { self.undo(); }
            if r_hit.clicked() { self.redo(); }

            // share (copies the photo's path to the clipboard until real sharing exists)
            let share_r = Rect::from_min_max(pos2(bx(456.0), cy - 11.0), pos2(bx(513.0), cy + 11.0));
            let sh_hit = hit(ui, "share_btn", share_r);
            if sh_hit.hovered() { paint.rect_filled(share_r, 6.0, white(18)); ctx.set_cursor_icon(CursorIcon::PointingHand); }
            share_icon(&paint, pos2(bx(468.0), cy), white(205));
            paint.text(pos2(bx(481.0), cy), Align2::LEFT_CENTER, "Share", sans(10.5), white(225));
            if sh_hit.clicked() {
                if let Some(item) = self.active_idx.and_then(|i| self.filmstrip.get(i)) {
                    ctx.copy_text(item.path.display().to_string());
                    self.status = "Photo path copied to clipboard".into();
                }
            }

            // export
            let exp_r = Rect::from_min_max(pos2(bx(519.0), cy - 11.0), pos2(bx(566.0), cy + 11.0));
            let e_hit = hit(ui, "exp_btn", exp_r);
            if e_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(exp_r, 6.0, if e_hit.hovered() { white(52) } else { white(36) });
            paint.text(exp_r.center(), Align2::CENTER_CENTER, "Export", semibold(10.5), white(245));
            if e_hit.clicked() {
                self.export_image();
            }

            // ---- 5. Inspector content -------------------------------------------------
            let row_h = (20.7 * s).clamp(18.0, 22.0);
            let mut p_ui = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect.shrink2(vec2(13.0 * s, 12.0))));
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .show(&mut p_ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.spacing_mut().interact_size.y = row_h;
                    ui.add_space(4.0 * s);

                    // histogram
                    let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 66.0 * s), Sense::hover());
                    let hp = ui.painter().clone();
                    for q in 1..4 {
                        let gx = hr.left() + hr.width() * (q as f32 / 4.0);
                        hp.line_segment([pos2(gx, hr.top()), pos2(gx, hr.bottom())], Stroke::new(0.6_f32, white(12)));
                    }
                    let max_c = self
                        .hist
                        .0
                        .iter()
                        .chain(self.hist.1.iter())
                        .chain(self.hist.2.iter())
                        .copied()
                        .max()
                        .unwrap_or(0)
                        .max(1) as f32;
                    if self.active_idx.is_some() {
                        let draw_channel = |bins: &[u32; 64], col: Color32, line: Color32| {
                            let mut pts = Vec::with_capacity(64);
                            for (i, &c) in bins.iter().enumerate() {
                                let x = hr.left() + (i as f32 / 63.0) * hr.width();
                                let y = hr.bottom() - ((c as f32 / max_c).sqrt()) * (hr.height() - 2.0);
                                pts.push(pos2(x, y));
                            }
                            fill_under(&hp, &pts, hr.bottom(), col);
                            hp.add(Shape::line(pts, Stroke::new(1.0_f32, line)));
                        };
                        draw_channel(&self.hist.0, rgba(235, 85, 85, 70), rgba(235, 85, 85, 160));
                        draw_channel(&self.hist.1, rgba(85, 220, 120, 70), rgba(85, 220, 120, 160));
                        draw_channel(&self.hist.2, rgba(85, 155, 255, 80), rgba(85, 155, 255, 170));
                    }

                    let sec_hdr = |ui: &mut egui::Ui, title: &str, open: &mut bool| {
                        let (sr, s_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0 * s), Sense::click());
                        if s_resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                        if s_resp.clicked() { *open = !*open; }
                        let p = ui.painter();
                        let c = pos2(sr.left() + 4.0, sr.center().y);
                        let col = white(215);
                        let tri = if *open {
                            vec![pos2(c.x - 3.5, c.y - 2.0), pos2(c.x + 3.5, c.y - 2.0), pos2(c.x, c.y + 3.0)]
                        } else {
                            vec![pos2(c.x - 2.0, c.y - 3.5), pos2(c.x - 2.0, c.y + 3.5), pos2(c.x + 3.0, c.y)]
                        };
                        p.add(Shape::convex_polygon(tri, col, Stroke::NONE));
                        p.text(pos2(sr.left() + 12.0, sr.center().y), Align2::LEFT_CENTER, title.to_uppercase(), semibold(10.0), white(235));
                    };
                    // full-width section divider
                    let divider = |ui: &mut egui::Ui, before: f32| {
                        ui.add_space(before);
                        let (dr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                        if dr.center().y > panel_rect.top() + 6.0 && dr.center().y < panel_rect.bottom() - 6.0 {
                            paint.rect_filled(
                                Rect::from_min_max(pos2(panel_rect.left() + 1.0, dr.top()), pos2(panel_rect.right() - 1.0, dr.bottom())),
                                0.0,
                                white(22),
                            );
                        }
                        ui.add_space(6.0 * s);
                    };

                    let snap_g = self.grade;
                    let snap_c = self.crop;

                    // ---- LIGHT
                    divider(ui, 14.0 * s);
                    sec_hdr(ui, "Light", &mut self.open_light);
                    if self.open_light {
                        lr_slider(ui, "Exposure", &mut self.grade.exposure, -4.0, 4.0, 0.0, f2, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Contrast", &mut self.grade.contrast, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Highlights", &mut self.grade.highlights, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Shadows", &mut self.grade.shadows, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Whites", &mut self.grade.whites, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Blacks", &mut self.grade.blacks, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    }

                    // ---- COLOR
                    divider(ui, 9.0 * s);
                    sec_hdr(ui, "Color", &mut self.open_color);
                    if self.open_color {
                        lr_slider(ui, "Temp", &mut self.grade.temp, -100.0, 100.0, 0.0, fkelvin, &mut self.history, snap_g, snap_c,
                            Some((rgba(78, 128, 214, 255), rgba(214, 198, 92, 255))));
                        lr_slider(ui, "Tint", &mut self.grade.tint, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                            Some((rgba(150, 90, 200, 255), rgba(120, 190, 90, 255))));
                        lr_slider(ui, "Vibrance", &mut self.grade.vibrance, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                            Some((rgba(112, 120, 138, 255), rgba(232, 140, 70, 255))));
                        lr_slider(ui, "Saturation", &mut self.grade.saturation, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                            Some((rgba(120, 120, 126, 255), rgba(226, 112, 80, 255))));

                        let swatches = [
                            Color32::from_rgb(235, 64, 52),
                            Color32::from_rgb(242, 130, 48),
                            Color32::from_rgb(245, 204, 52),
                            Color32::from_rgb(76, 204, 102),
                            Color32::from_rgb(56, 198, 224),
                            Color32::from_rgb(68, 128, 245),
                            Color32::from_rgb(156, 88, 242),
                            Color32::from_rgb(235, 76, 168),
                        ];
                        let wfull = ui.available_width();
                        let (hr2, hresp) = ui.allocate_exact_size(vec2(wfull, row_h), Sense::click());
                        let k2 = wfull / 209.0;
                        ui.painter().text(pos2(hr2.left(), hr2.center().y), Align2::LEFT_CENTER, "HSL", sans(10.5), white(215));
                        for (idx, &col) in swatches.iter().enumerate() {
                            let c = pos2(hr2.left() + (62.0 + 20.1 * idx as f32) * k2, hr2.center().y);
                            if hresp.clicked() {
                                if let Some(pp) = hresp.interact_pointer_pos() {
                                    if (pp - c).length() < 10.0 { self.selected_hsl = idx; }
                                }
                            }
                            ui.painter().circle_filled(c, 5.8, col);
                            if self.selected_hsl == idx {
                                ui.painter().circle_stroke(c, 7.4, Stroke::new(1.3_f32, Color32::WHITE));
                            }
                        }
                    }

                    // ---- TONE CURVE
                    divider(ui, 9.0 * s);
                    sec_hdr(ui, "Tone Curve", &mut self.open_curve);
                    if self.open_curve {
                        ui.add_space(6.0 * s);
                        let wfull = ui.available_width();
                        let side = wfull * 0.632;
                        let (row_r, c_resp) = ui.allocate_exact_size(vec2(wfull, side), Sense::click_and_drag());
                        let cr = Rect::from_center_size(row_r.center(), vec2(side, side));
                        let cp = ui.painter().clone();

                        // histogram silhouette behind the curve
                        if self.active_idx.is_some() {
                            let mut sil = Vec::with_capacity(64);
                            for i in 0..64 {
                                let v = (self.hist.0[i] + self.hist.1[i] + self.hist.2[i]) as f32 / 3.0;
                                let x = cr.left() + (i as f32 / 63.0) * cr.width();
                                let y = cr.bottom() - (v / max_c).sqrt() * cr.height() * 0.8;
                                sil.push(pos2(x, y));
                            }
                            fill_under(&cp, &sil, cr.bottom(), white(14));
                        }
                        for q in 1..4 {
                            let f = q as f32 / 4.0;
                            let gx = cr.left() + cr.width() * f;
                            let gy = cr.top() + cr.height() * f;
                            cp.line_segment([pos2(gx, cr.top()), pos2(gx, cr.bottom())], Stroke::new(0.6_f32, white(20)));
                            cp.line_segment([pos2(cr.left(), gy), pos2(cr.right(), gy)], Stroke::new(0.6_f32, white(20)));
                        }
                        cp.rect_stroke(cr, 2.0, Stroke::new(0.8_f32, white(30)), StrokeKind::Inside);

                        let ctrl_x = [0.25_f32, 0.5, 0.75];
                        if c_resp.double_clicked() {
                            self.history.push((self.grade, self.crop));
                            self.grade.curve_lo = 0.25;
                            self.grade.curve_mid = 0.5;
                            self.grade.curve_hi = 0.75;
                        } else {
                            if c_resp.drag_started() {
                                self.history.push((self.grade, self.crop));
                            }
                            if c_resp.drag_started() || c_resp.clicked() {
                                if let Some(pos) = c_resp.interact_pointer_pos() {
                                    let nx = ((pos.x - cr.left()) / cr.width().max(1.0)).clamp(0.0, 1.0);
                                    let mut best = 0;
                                    let mut bd = f32::MAX;
                                    for (i, &cx) in ctrl_x.iter().enumerate() {
                                        let d = (nx - cx).abs();
                                        if d < bd { bd = d; best = i; }
                                    }
                                    self.curve_sel = best;
                                }
                            }
                            if c_resp.dragged() || c_resp.clicked() {
                                if let Some(pos) = c_resp.interact_pointer_pos() {
                                    let ny = (1.0 - ((pos.y - cr.top()) / cr.height().max(1.0)).clamp(0.0, 1.0)).clamp(0.02, 0.98);
                                    match self.curve_sel {
                                        0 => self.grade.curve_lo = ny,
                                        1 => self.grade.curve_mid = ny,
                                        _ => self.grade.curve_hi = ny,
                                    }
                                }
                            }
                        }

                        let mut curve_pts = Vec::with_capacity(49);
                        for i in 0..=48 {
                            let xn = i as f32 / 48.0;
                            let yn = curve_eval(&self.grade, xn).clamp(0.0, 1.0);
                            curve_pts.push(pos2(cr.left() + xn * cr.width(), cr.bottom() - yn * cr.height()));
                        }
                        cp.add(Shape::line(curve_pts, Stroke::new(1.3_f32, white(245))));
                        let pts5 = [
                            (0.0_f32, 0.0_f32),
                            (0.25, self.grade.curve_lo),
                            (0.5, self.grade.curve_mid),
                            (0.75, self.grade.curve_hi),
                            (1.0, 1.0),
                        ];
                        for (px, py) in pts5 {
                            let c = pos2(cr.left() + px * cr.width(), cr.bottom() - py * cr.height());
                            cp.circle(c, 3.4, rgba(62, 63, 67, 255), Stroke::new(1.2_f32, rgba(232, 234, 238, 255)));
                        }
                    }

                    // ---- DETAIL
                    divider(ui, 15.0 * s);
                    sec_hdr(ui, "Detail", &mut self.open_detail);
                    if self.open_detail {
                        lr_slider(ui, "Texture", &mut self.grade.texture, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Clarity", &mut self.grade.clarity, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Dehaze", &mut self.grade.dehaze, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Vignette", &mut self.grade.vignette, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    }

                    // ---- EFFECTS (below the fold; scroll the panel to reach it)
                    divider(ui, 9.0 * s);
                    sec_hdr(ui, "Effects", &mut self.open_fx);
                    if self.open_fx {
                        ui.add_space(2.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            for card in EFFECTS_STRIP {
                                let active = (card.is_active)(&self.grade);
                                let wch = card.name.len() as f32 * 6.0 + 26.0;
                                let (chip, resp) = ui.allocate_exact_size(vec2(wch, 22.0), Sense::click());
                                if resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                                let bg = if active { rgba(82, 168, 255, 70) } else if resp.hovered() { white(24) } else { white(12) };
                                let pc = ui.painter();
                                pc.rect_filled(chip, 11.0, bg);
                                pc.rect_stroke(chip, 11.0, Stroke::new(1.0_f32, if active { ACCENT } else { white(30) }), StrokeKind::Inside);
                                pc.circle_filled(pos2(chip.left() + 10.0, chip.center().y), 3.0, card.swatch);
                                pc.text(
                                    pos2(chip.left() + 18.0, chip.center().y),
                                    Align2::LEFT_CENTER,
                                    card.name,
                                    sans(10.0),
                                    if active { Color32::WHITE } else { white(200) },
                                );
                                if resp.clicked() {
                                    self.push_undo();
                                    (card.toggle)(&mut self.grade);
                                }
                            }
                        });
                        ui.add_space(4.0);
                        lr_slider(ui, "Film Grain", &mut self.grade.grain, 0.0, 100.0, 0.0, fpct, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Halftone", &mut self.grade.halftone, 0.0, 100.0, 0.0, fpct, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Scanlines", &mut self.grade.scanlines, 0.0, 100.0, 0.0, fpct, &mut self.history, snap_g, snap_c, None);
                        lr_slider(ui, "Y2K Chrome", &mut self.grade.chrome, 0.0, 100.0, 0.0, fpct, &mut self.history, snap_g, snap_c, None);
                    }
                    ui.add_space(10.0);
                });

            // ---- 6. Photo stage (reference: top = bar+28, bottom = window-76) ---------------
            let stage_rect = Rect::from_min_max(
                pos2(stage_left, bar_rect.bottom() + 28.0),
                pos2(stage_right, area.bottom() - 76.0),
            );

            let mut st_ui = ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
            st_ui.set_clip_rect(stage_rect.expand(2.0).intersect(st_ui.clip_rect()));
            let sp = st_ui.painter().clone();

            let full_w = self.full_res.as_ref().map(|f| f.width() as f32).unwrap_or(1.0);
            let tex_opt = if self.before_mode { self.orig_tex.as_ref() } else { self.edit_tex.as_ref() };
            if let Some(tex) = tex_opt {
                let sz = tex.size_vec2();
                let fit = (stage_rect.width() / sz.x.max(1.0)).min(stage_rect.height() / sz.y.max(1.0));
                let disp = sz * fit * self.zoom.clamp(0.25, 3.0);
                let img_r = Rect::from_center_size(stage_rect.center(), disp);
                self.view_pct = disp.x / full_w.max(1.0) * 100.0;

                let stage_hover = ui.interact(stage_rect, egui::Id::new("stage_hover"), Sense::hover());
                if stage_hover.hovered() {
                    let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y != 0.0 {
                        self.zoom = (self.zoom * (1.0 + scroll_y * 0.0015)).clamp(0.25, 3.0);
                    }
                }

                for q in 1..=4 {
                    sp.rect_filled(img_r.expand(q as f32 * 3.0), 12.0 + q as f32 * 3.0, rgba(0, 0, 0, 6));
                }
                egui::Image::new((tex.id(), disp))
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

                    let handle_r = Rect::from_center_size(crop_box.max, vec2(18.0, 18.0));
                    let h_resp = ui.interact(handle_r, egui::Id::new("crop_se"), Sense::drag());
                    if h_resp.hovered() || h_resp.dragged() {
                        ctx.set_cursor_icon(CursorIcon::ResizeNwSe);
                    }
                    if h_resp.drag_started() {
                        self.history.push((self.grade, self.crop));
                    }
                    if h_resp.dragged() {
                        if let Some(pos) = h_resp.interact_pointer_pos() {
                            self.crop.max_x = ((pos.x - img_r.left()) / img_r.width().max(1.0)).clamp(self.crop.min_x + 0.1, 1.0);
                            self.crop.max_y = ((pos.y - img_r.top()) / img_r.height().max(1.0)).clamp(self.crop.min_y + 0.1, 1.0);
                        }
                    }
                }
            } else {
                self.view_pct = 100.0;
                let drop_r = Rect::from_center_size(stage_rect.center(), vec2(360.0, 120.0));
                paint.rect_filled(drop_r, 14.0, rgba(52, 52, 56, 190));
                paint.rect_stroke(drop_r, 14.0, Stroke::new(1.0_f32, white(24)), StrokeKind::Inside);
                paint.text(drop_r.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, "Drop photos here or press + below", semibold(13.0), white(225));
                paint.text(drop_r.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, "PNG · JPG · WEBP · BMP", sans(10.5), white(125));
            }

            // ---- 7. Auto-hiding filmstrip (reference: 607x70, bottom margin 29, overlaps photo) ----
            let n = self.filmstrip.len();
            let strip_h = 70.0;
            let plus_sz = 38.0;
            let cell_pitch = 73.0;
            let content_w = n as f32 * cell_pitch;
            let strip_w = (stage_w * 0.647).clamp(340.0, 760.0).min(stage_w);
            let strip_final = Rect::from_min_size(
                pos2(stage_left + (stage_w - strip_w) * 0.5, area.bottom() - 29.0 - strip_h),
                vec2(strip_w, strip_h),
            );

            let pointer = ctx.input(|i| i.pointer.hover_pos());
            let zone = Rect::from_min_max(pos2(stage_left, area.bottom() - 125.0), pos2(stage_right, area.bottom()));
            let in_zone = pointer.map_or(false, |p| zone.contains(p));
            if !in_zone {
                self.strip_suppressed = false;
            }
            let want = n == 0 || (in_zone && !self.strip_suppressed);
            let t_raw = ctx.animate_bool_with_time(egui::Id::new("strip_vis"), want, 0.28);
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

                paint.rect_filled(sr, 14.0, rgba(52, 52, 56, 218).gamma_multiply(t));
                paint.rect_stroke(sr, 14.0, Stroke::new(1.0_f32, white(22).gamma_multiply(t)), StrokeKind::Inside);

                // + button (right side)
                let plus_r = Rect::from_center_size(pos2(sr.right() - 12.0 - plus_sz * 0.5, sr.top() + 34.0), vec2(plus_sz, plus_sz));
                let divider_x = plus_r.left() - 9.0;
                paint.line_segment(
                    [pos2(divider_x, sr.top() + 16.0), pos2(divider_x, sr.bottom() - 16.0)],
                    Stroke::new(1.0_f32, white(28).gamma_multiply(t)),
                );
                let mut plus_clicked = false;
                let mut plus_hover = false;
                if interactive {
                    let ph = hit(ui, "strip_plus", plus_r);
                    plus_hover = ph.hovered();
                    if plus_hover { ctx.set_cursor_icon(CursorIcon::PointingHand); }
                    plus_clicked = ph.clicked();
                }
                paint.rect_filled(plus_r, 10.0, white(if plus_hover { 34 } else { 16 }).gamma_multiply(t));
                {
                    let c = plus_r.center();
                    let st = Stroke::new(1.6_f32, white(235).gamma_multiply(t));
                    paint.line_segment([c - vec2(6.5, 0.0), c + vec2(6.5, 0.0)], st);
                    paint.line_segment([c - vec2(0.0, 6.5), c + vec2(0.0, 6.5)], st);
                }

                // thumbnails (manual horizontal scroll, clipped to the inner area)
                let inner = Rect::from_min_max(pos2(sr.left() + 12.0, sr.top()), pos2(divider_x - 9.0, sr.bottom()));
                let max_scroll = (content_w - inner.width()).max(0.0);
                if interactive && pointer.map_or(false, |p| sr.contains(p)) {
                    let d = ctx.input(|i| i.smooth_scroll_delta);
                    self.strip_scroll -= d.x + d.y;
                }
                self.strip_scroll = self.strip_scroll.clamp(0.0, max_scroll);

                let mut st = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                st.set_clip_rect(inner.intersect(st.clip_rect()));
                let tp = st.painter().clone();

                if n == 0 {
                    tp.text(
                        pos2(inner.center().x, sr.top() + 34.0),
                        Align2::CENTER_CENTER,
                        "Drop photos or press +",
                        sans(11.0),
                        white(150).gamma_multiply(t),
                    );
                }

                let mut clicked: Option<usize> = None;
                for i in 0..n {
                    let x = inner.left() + i as f32 * cell_pitch - self.strip_scroll;
                    let cell = Rect::from_min_size(pos2(x, sr.top() + 13.0), vec2(64.0, 42.0));
                    if cell.right() < inner.left() || cell.left() > inner.right() {
                        continue;
                    }
                    let is_sel = self.active_idx == Some(i);
                    if interactive {
                        let r = ui.interact(cell.intersect(inner), egui::Id::new(("film", i)), Sense::click());
                        if r.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
                        if r.clicked() { clicked = Some(i); }
                    }
                    let draw_r = if is_sel { Rect::from_center_size(cell.center(), vec2(66.0, 46.0)) } else { cell };
                    let tex_id = self.filmstrip[i].thumb.id();
                    let stars = self.filmstrip[i].stars;
                    egui::Image::new((tex_id, draw_r.size()))
                        .corner_radius(6.0)
                        .tint(Color32::WHITE.gamma_multiply((if is_sel { 1.0 } else { 0.8 }) * t))
                        .paint_at(&st, draw_r);
                    if is_sel {
                        tp.rect_stroke(
                            draw_r.expand(1.5),
                            7.0,
                            Stroke::new(1.3_f32, Color32::WHITE.gamma_multiply(t)),
                            StrokeKind::Outside,
                        );
                        for q in 0..5 {
                            let c = pos2(draw_r.center().x + (q as f32 - 2.0) * 7.0, sr.top() + 63.0);
                            let col = if (q as u8) < stars { white(215) } else { white(60) };
                            star(&tp, c, 2.8, col.gamma_multiply(t));
                        }
                    }
                }
                if let Some(i) = clicked {
                    self.select_film(i, ctx);
                }
                if plus_clicked {
                    self.pick_and_load(ctx);
                }
            }

            // ---- 8. Sync per-photo state + push grade to the worker ---------------------------
            if let Some(idx) = self.active_idx {
                if let Some(item) = self.filmstrip.get_mut(idx) {
                    item.grade = self.grade;
                    item.crop = self.crop;
                }
            }
            if self.grade != self.last_sent {
                self.last_sent = self.grade;
                let _ = self.tx.send(WorkerMsg::Grade(self.grade));
                ctx.request_repaint();
            }
        });
    }
}

// ---- Win32 Acrylic + DWM Hook ----------------------------------------------
#[cfg(windows)]
fn acrylic(hwnd: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    use windows_sys::Win32::UI::Controls::MARGINS;

    #[repr(C)]
    struct Accent { state: i32, flags: i32, color: u32, anim: i32 }
    #[repr(C)]
    struct Data { attr: i32, data: *mut core::ffi::c_void, size: usize }
    type SetWca = unsafe extern "system" fn(*mut core::ffi::c_void, *mut Data) -> i32;

    unsafe {
        let margins = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        let corner_pref: u32 = 2;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&corner_pref as *const u32).cast(), 4);

        let user32 = LoadLibraryA(b"user32.dll\0".as_ptr());
        if user32.is_null() { return false; }
        let Some(f) = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr()) else { return false };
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
            .with_min_inner_size([960.0, 600.0])
            .with_decorations(false)
            .with_transparent(true),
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
