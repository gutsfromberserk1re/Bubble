#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{
    self, Align2, Color32, ColorImage, CursorIcon, FontFamily, FontId, Key, Painter, Pos2, Rect,
    Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, ViewportBuilder,
    ViewportCommand, pos2, vec2,
};
use image::{DynamicImage, ImageBuffer, Rgba, imageops};
use rayon::prelude::*;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

// ---- Constants & helpers ----------------------------------------------------
const APP_NAME: &str = "Lumina";
const FROST: (u8, u8, u8, u8) = (0x3A, 0x40, 0x46, 0xA0);
const ACCENT: Color32 = Color32::from_rgb(82, 168, 255);

fn white(a: u8) -> Color32 { Color32::from_white_alpha(a) }
fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 { Color32::from_rgba_unmultiplied(r, g, b, a) }
fn sans(size: f32) -> FontId { FontId::new(size, FontFamily::Proportional) }
fn semibold(size: f32) -> FontId { FontId::new(size, FontFamily::Proportional) }

fn f0(v: f32) -> String { format!("{v:+.0}") }
fn f2(v: f32) -> String { format!("{v:+.2}") }
fn fpct(v: f32) -> String { format!("{v:.0}%") }
fn fkelvin(v: f32) -> String { format!("{:.0}K", 5500.0 + v * 20.0) }

// NOTE: the default egui font has no glyphs for arrows / triangles / stars, which is why
// they showed up as empty boxes. Every icon below is drawn with shapes instead.

/// Fills the area under a polyline (works for concave shapes, unlike convex_polygon).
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
    let r = 5.0_f32;
    let mut pts = Vec::with_capacity(16);
    for i in 0..=14 {
        let a = -2.5 + (i as f32 / 14.0) * 3.7;
        pts.push(pos2(c.x + s * r * a.cos(), c.y + 1.0 + r * a.sin()));
    }
    let tip = pts[0];
    p.add(Shape::line(pts, Stroke::new(1.4_f32, col)));
    let a0 = -2.5_f32;
    let dir = vec2(s * a0.sin(), -a0.cos());
    for th in [0.65_f32, -0.65_f32] {
        let (sn, cs) = th.sin_cos();
        let d = vec2(dir.x * cs - dir.y * sn, dir.x * sn + dir.y * cs);
        p.line_segment([tip, tip - d * 4.0], Stroke::new(1.4_f32, col));
    }
}

fn folder_icon(p: &Painter, c: Pos2, col: Color32) {
    let body = Rect::from_center_size(c + vec2(0.0, 1.5), vec2(15.0, 10.0));
    p.rect_stroke(body, 2.0, Stroke::new(1.2_f32, col), StrokeKind::Inside);
    p.rect_filled(Rect::from_min_size(pos2(body.left() + 0.5, body.top() - 2.5), vec2(6.0, 3.0)), 1.0, col);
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
    curve_mid: f32,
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
            curve_mid: 0.5,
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
    let curve_shift = (g.curve_mid - 0.5) * 0.6;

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

                let curve_bow = 4.0 * lum * (1.0 - lum) * curve_shift;
                let mid_punch = (lum - 0.5) * clarity_amt * 0.25;
                r = (r - 0.5) * contrast_mult + 0.5 + curve_bow + mid_punch;
                gr = (gr - 0.5) * contrast_mult + 0.5 + curve_bow + mid_punch;
                b = (b - 0.5) * contrast_mult + 0.5 + curve_bow + mid_punch;

                if dehaze_amt.abs() > 0.001 {
                    let f = 1.0 + dehaze_amt * 0.22;
                    let k = dehaze_amt * 0.05;
                    r = (r - k - 0.5) * f + 0.5;
                    gr = (gr - k - 0.5) * f + 0.5;
                    b = (b - k - 0.5) * f + 0.5;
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
    history: Vec<(Grade, CropRect)>,
    redo_stack: Vec<(Grade, CropRect)>,

    open_light: bool,
    open_color: bool,
    open_curve: bool,
    open_detail: bool,
    open_fx: bool,
    selected_hsl: usize,
    status: String,

    // auto-hiding filmstrip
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
            history: Vec::new(),
            redo_stack: Vec::new(),
            open_light: true,
            open_color: true,
            open_curve: true,
            open_detail: true,
            open_fx: true,
            selected_hsl: 0,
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
            // slide the strip away after importing; it returns when you hover the bottom again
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

                // tiny blurred copy of the photo used as the window backdrop (bilinear upscale = blur)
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
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 23.0), Sense::click_and_drag());
    let p = ui.painter();

    let track_l = rect.left() + 72.0;
    let track_r = rect.right() - 46.0;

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

    p.text(pos2(rect.left() + 2.0, rect.center().y), Align2::LEFT_CENTER, label, sans(11.0), white(205));

    let cy = rect.center().y;
    if track_r > track_l {
        let t = ((*val - min) / (max - min)).clamp(0.0, 1.0);
        let zt = ((default - min) / (max - min)).clamp(0.0, 1.0);
        let x_val = track_l + t * (track_r - track_l);
        let x_zero = track_l + zt * (track_r - track_l);

        if let Some((c0, c1)) = grad {
            grad_bar(p, Rect::from_min_max(pos2(track_l, cy - 1.5), pos2(track_r, cy + 1.5)), c0, c1);
        } else {
            p.rect_filled(Rect::from_min_max(pos2(track_l, cy - 1.0), pos2(track_r, cy + 1.0)), 1.0_f32, white(34));
            p.rect_filled(
                Rect::from_min_max(pos2(x_zero.min(x_val), cy - 1.2), pos2(x_zero.max(x_val), cy + 1.2)),
                1.0_f32,
                white(175),
            );
        }
        let r_thumb = if resp.hovered() || resp.dragged() { 5.4 } else { 4.6 };
        p.circle(pos2(x_val, cy), r_thumb, rgba(214, 216, 220, 255), Stroke::new(1.2_f32, rgba(250, 250, 252, 255)));
    }

    let val_col = if (*val - default).abs() > 0.005 { white(235) } else { white(140) };
    p.text(pos2(rect.right() - 2.0, cy), Align2::RIGHT_CENTER, fmt(*val), sans(10.5), val_col);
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
            let rc = |x: f32, y: f32, ww: f32, hh: f32| Rect::from_min_size(area.min + vec2(x, y), vec2(ww, hh));
            let paint = ui.painter().clone();
            let hit = |ui: &mut egui::Ui, id: &str, rect: Rect| ui.interact(rect, egui::Id::new(id), Sense::click());

            let quad = |x0: f32, x1: f32, y0: f32, y1: f32, c0: Color32, c1: Color32, c2: Color32, c3: Color32| {
                let mut m = egui::Mesh::default();
                m.colored_vertex(pos2(x0, y0), c0);
                m.colored_vertex(pos2(x1, y0), c1);
                m.colored_vertex(pos2(x1, y1), c2);
                m.colored_vertex(pos2(x0, y1), c3);
                m.add_triangle(0, 1, 2);
                m.add_triangle(0, 2, 3);
                paint.add(m);
            };

            // ---- 1. Window shell + blurred photo backdrop -------------------------
            let rad = 10.0;
            paint.rect_filled(area, rad, rgba(26, 30, 34, if self.glass { 38 } else { 238 }));
            if let Some(amb) = self.ambient_tex.as_ref() {
                egui::Image::new((amb.id(), area.size()))
                    .corner_radius(rad)
                    .tint(Color32::from_white_alpha(if self.glass { 225 } else { 255 }))
                    .paint_at(ui, area);
                paint.rect_filled(area, rad, rgba(18, 20, 24, 70));
            }
            quad(area.left(), area.right(), area.top(), area.top() + 300f32.min(h), white(22), white(22), white(0), white(0));
            paint.rect_stroke(area, rad, Stroke::new(1.0_f32, white(50)), StrokeKind::Inside);

            let win_drag = ui.interact(rc(0.0, 0.0, w - 84.0, 62.0), egui::Id::new("win_drag"), Sense::click_and_drag());
            if win_drag.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            let (min_r, close_r) = (rc(w - 74.0, 6.0, 30.0, 24.0), rc(w - 42.0, 6.0, 30.0, 24.0));
            let (min_hit, close_hit) = (hit(ui, "min", min_r), hit(ui, "close", close_r));
            if min_hit.hovered() { paint.rect_filled(min_r, 6.0, white(24)); }
            if close_hit.hovered() { paint.rect_filled(close_r, 6.0, rgba(232, 17, 35, 210)); }
            {
                let c = min_r.center();
                paint.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], Stroke::new(1.2_f32, white(200)));
                let c = close_r.center();
                let s = Stroke::new(1.3_f32, Color32::WHITE);
                paint.line_segment([c - vec2(4.5, 4.5), c + vec2(4.5, 4.5)], s);
                paint.line_segment([c - vec2(4.5, -4.5), c + vec2(4.5, -4.5)], s);
            }
            if min_hit.clicked() { ctx.send_viewport_cmd(ViewportCommand::Minimized(true)); }
            if close_hit.clicked() { ctx.send_viewport_cmd(ViewportCommand::Close); }

            // ---- 2. Layout --------------------------------------------------------
            let panel_w = 252.0;
            let panel_rect = rc(w - panel_w - 20.0, 38.0, panel_w, h - 58.0);
            let stage_left = area.left() + 28.0;
            let stage_right = panel_rect.left() - 24.0;
            let stage_w = (stage_right - stage_left).max(260.0);

            // ---- 3. Right inspector panel ------------------------------------------
            paint.rect_filled(panel_rect, 14.0, rgba(48, 50, 54, 206));
            paint.rect_stroke(panel_rect, 14.0, Stroke::new(1.0_f32, white(34)), StrokeKind::Inside);

            // ---- 4. Floating top capsule -------------------------------------------
            let bar_w = (stage_w * 0.68).clamp(500.0, 700.0).min(stage_w);
            let bar_rect = Rect::from_min_size(
                pos2(stage_left + (stage_w - bar_w) * 0.5, area.top() + 20.0),
                vec2(bar_w, 42.0),
            );
            paint.rect_filled(bar_rect, 12.0, rgba(48, 50, 54, 218));
            paint.rect_stroke(bar_rect, 12.0, Stroke::new(1.0_f32, white(34)), StrokeKind::Inside);
            let cy = bar_rect.center().y;

            // right-anchored controls
            let exp_r = Rect::from_center_size(pos2(bar_rect.right() - 10.0 - 33.0, cy), vec2(66.0, 26.0));
            let redo_r = Rect::from_center_size(pos2(exp_r.left() - 20.0, cy), vec2(24.0, 24.0));
            let undo_r = Rect::from_center_size(pos2(redo_r.left() - 14.0, cy), vec2(24.0, 24.0));
            let zoom_c = pos2(undo_r.left() - 28.0, cy);
            let ba_r = Rect::from_center_size(pos2(zoom_c.x - 70.0, cy), vec2(96.0, 24.0));
            let crop_r = Rect::from_center_size(pos2(ba_r.left() - 35.0, cy), vec2(46.0, 24.0));

            // folder (open)
            let folder_r = Rect::from_min_size(bar_rect.min + vec2(10.0, 7.0), vec2(28.0, 28.0));
            let folder_hit = hit(ui, "open_btn", folder_r);
            if folder_hit.hovered() {
                paint.rect_filled(folder_r, 6.0, white(24));
                ctx.set_cursor_icon(CursorIcon::PointingHand);
            }
            folder_icon(&paint, folder_r.center(), white(215));
            if folder_hit.clicked() {
                self.pick_and_load(ctx);
            }

            let fname_full = self
                .active_idx
                .and_then(|i| self.filmstrip.get(i))
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "No_Image_Loaded".into());
            let max_chars = (((crop_r.left() - bar_rect.left() - 62.0) / 6.6).max(8.0)) as usize;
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
            paint.text(bar_rect.min + vec2(46.0, 14.0), Align2::LEFT_CENTER, fname, semibold(11.5), Color32::WHITE);
            paint.text(bar_rect.min + vec2(46.0, 29.0), Align2::LEFT_CENTER, meta, sans(10.0), white(125));

            // crop
            let crop_hit = hit(ui, "crop_btn", crop_r);
            if crop_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(
                crop_r,
                6.0,
                if self.crop_mode { rgba(82, 168, 255, 70) } else { white(if crop_hit.hovered() { 26 } else { 14 }) },
            );
            paint.rect_stroke(
                crop_r,
                6.0,
                Stroke::new(1.0_f32, if self.crop_mode { ACCENT } else { white(30) }),
                StrokeKind::Inside,
            );
            paint.text(crop_r.center(), Align2::CENTER_CENTER, "Crop", sans(11.0), Color32::WHITE);
            if crop_hit.clicked() {
                self.crop_mode = !self.crop_mode;
            }

            // before / after segmented control
            paint.rect_filled(ba_r, 6.0, white(14));
            paint.rect_stroke(ba_r, 6.0, Stroke::new(1.0_f32, white(26)), StrokeKind::Inside);
            let before_half = Rect::from_min_max(ba_r.min, pos2(ba_r.center().x, ba_r.max.y));
            let after_half = Rect::from_min_max(pos2(ba_r.center().x, ba_r.min.y), ba_r.max);
            let b_hit = hit(ui, "before_btn", before_half);
            let a_hit = hit(ui, "after_btn", after_half);
            if b_hit.hovered() || a_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            if self.before_mode {
                paint.rect_filled(before_half.shrink(2.0), 5.0, white(48));
            } else {
                paint.rect_filled(after_half.shrink(2.0), 5.0, white(48));
            }
            paint.text(before_half.center(), Align2::CENTER_CENTER, "Before", sans(10.5), if self.before_mode { Color32::WHITE } else { white(160) });
            paint.text(after_half.center(), Align2::CENTER_CENTER, "After", sans(10.5), if !self.before_mode { Color32::WHITE } else { white(160) });
            if b_hit.clicked() { self.before_mode = true; }
            if a_hit.clicked() { self.before_mode = false; }

            // zoom
            paint.text(zoom_c, Align2::CENTER_CENTER, format!("{}%", (self.zoom * 100.0).round() as i32), sans(10.5), white(170));

            // undo / redo
            let u_hit = hit(ui, "undo_btn", undo_r);
            let r_hit = hit(ui, "redo_btn", redo_r);
            if u_hit.hovered() { paint.rect_filled(undo_r, 5.0, white(22)); ctx.set_cursor_icon(CursorIcon::PointingHand); }
            if r_hit.hovered() { paint.rect_filled(redo_r, 5.0, white(22)); ctx.set_cursor_icon(CursorIcon::PointingHand); }
            curl_arrow(&paint, undo_r.center(), false, if self.history.is_empty() { white(75) } else { white(220) });
            curl_arrow(&paint, redo_r.center(), true, if self.redo_stack.is_empty() { white(75) } else { white(220) });
            if u_hit.clicked() { self.undo(); }
            if r_hit.clicked() { self.redo(); }

            // export
            let e_hit = hit(ui, "exp_btn", exp_r);
            if e_hit.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
            paint.rect_filled(exp_r, 7.0, if e_hit.hovered() { white(52) } else { white(38) });
            paint.rect_stroke(exp_r, 7.0, Stroke::new(1.0_f32, white(30)), StrokeKind::Inside);
            paint.text(exp_r.center(), Align2::CENTER_CENTER, "Export", semibold(11.0), Color32::WHITE);
            if e_hit.clicked() {
                self.export_image();
            }

            // ---- 5. Inspector content -------------------------------------------
            let mut p_ui = ui.new_child(egui::UiBuilder::new().max_rect(panel_rect.shrink2(vec2(14.0, 12.0))));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut p_ui, |ui| {
                // histogram
                let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 74.0), Sense::hover());
                let hp = ui.painter().clone();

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

                let draw_channel = |bins: &[u32; 64], col: Color32, line: Color32| {
                    let inner_w = hr.width().max(1.0);
                    let inner_h = (hr.height() - 4.0).max(1.0);
                    let mut pts = Vec::with_capacity(64);
                    for (i, &c) in bins.iter().enumerate() {
                        let x = hr.left() + (i as f32 / 63.0) * inner_w;
                        let y = hr.bottom() - ((c as f32 / max_c).sqrt()) * inner_h;
                        pts.push(pos2(x, y));
                    }
                    fill_under(&hp, &pts, hr.bottom(), col);
                    hp.add(Shape::line(pts, Stroke::new(1.0_f32, line)));
                };
                draw_channel(&self.hist.0, rgba(235, 85, 85, 60), rgba(235, 85, 85, 150));
                draw_channel(&self.hist.1, rgba(85, 220, 120, 60), rgba(85, 220, 120, 150));
                draw_channel(&self.hist.2, rgba(85, 155, 255, 70), rgba(85, 155, 255, 160));

                let sec_hdr = |ui: &mut egui::Ui, title: &str, open: &mut bool| {
                    let (sr, s_resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
                    if s_resp.hovered() { ui.ctx().set_cursor_icon(CursorIcon::PointingHand); }
                    if s_resp.clicked() { *open = !*open; }
                    let p = ui.painter();
                    let c = pos2(sr.left() + 5.0, sr.center().y);
                    let col = white(190);
                    let tri = if *open {
                        vec![pos2(c.x - 3.5, c.y - 2.0), pos2(c.x + 3.5, c.y - 2.0), pos2(c.x, c.y + 3.0)]
                    } else {
                        vec![pos2(c.x - 2.0, c.y - 3.5), pos2(c.x - 2.0, c.y + 3.5), pos2(c.x + 3.0, c.y)]
                    };
                    p.add(Shape::convex_polygon(tri, col, Stroke::NONE));
                    p.text(pos2(sr.left() + 16.0, sr.center().y), Align2::LEFT_CENTER, title.to_uppercase(), semibold(10.0), white(205));
                };
                let divider = |ui: &mut egui::Ui| {
                    ui.add_space(6.0);
                    let (dr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(dr, 0.0, white(18));
                    ui.add_space(6.0);
                };

                divider(ui);

                let snap_g = self.grade;
                let snap_c = self.crop;

                // ---- LIGHT
                sec_hdr(ui, "Light", &mut self.open_light);
                if self.open_light {
                    lr_slider(ui, "Exposure", &mut self.grade.exposure, -4.0, 4.0, 0.0, f2, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Contrast", &mut self.grade.contrast, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Highlights", &mut self.grade.highlights, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Shadows", &mut self.grade.shadows, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Whites", &mut self.grade.whites, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Blacks", &mut self.grade.blacks, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                }
                divider(ui);

                // ---- COLOR
                sec_hdr(ui, "Color", &mut self.open_color);
                if self.open_color {
                    lr_slider(ui, "Temp", &mut self.grade.temp, -100.0, 100.0, 0.0, fkelvin, &mut self.history, snap_g, snap_c,
                        Some((rgba(70, 130, 230, 255), rgba(235, 190, 70, 255))));
                    lr_slider(ui, "Tint", &mut self.grade.tint, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                        Some((rgba(90, 200, 110, 255), rgba(220, 90, 190, 255))));
                    lr_slider(ui, "Vibrance", &mut self.grade.vibrance, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                        Some((rgba(120, 130, 150, 255), rgba(240, 150, 70, 255))));
                    lr_slider(ui, "Saturation", &mut self.grade.saturation, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c,
                        Some((rgba(120, 125, 135, 255), rgba(240, 120, 80, 255))));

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
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(2.0);
                        ui.label(egui::RichText::new("HSL").size(11.0).color(white(205)));
                        ui.add_space(18.0);
                        for (idx, &col) in swatches.iter().enumerate() {
                            let (sr, s_hit) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                            if s_hit.clicked() { self.selected_hsl = idx; }
                            ui.painter().circle_filled(sr.center(), 5.5, col);
                            if self.selected_hsl == idx {
                                ui.painter().circle_stroke(sr.center(), 7.0, Stroke::new(1.3_f32, Color32::WHITE));
                            }
                        }
                    });
                }
                divider(ui);

                // ---- TONE CURVE
                sec_hdr(ui, "Tone Curve", &mut self.open_curve);
                if self.open_curve {
                    ui.add_space(4.0);
                    let side = (ui.available_width() * 0.62).clamp(96.0, 150.0);
                    let avail = ui.available_width();
                    let (cr_full, c_resp) = ui.allocate_exact_size(vec2(avail, side), Sense::click_and_drag());
                    let cr = Rect::from_center_size(cr_full.center(), vec2(side, side));
                    let cp = ui.painter().clone();
                    cp.rect_filled(cr, 4.0, rgba(20, 23, 26, 120));

                    for k in 1..4 {
                        let f = k as f32 / 4.0;
                        let gx = cr.left() + cr.width() * f;
                        let gy = cr.top() + cr.height() * f;
                        cp.line_segment([pos2(gx, cr.top()), pos2(gx, cr.bottom())], Stroke::new(0.6_f32, white(20)));
                        cp.line_segment([pos2(cr.left(), gy), pos2(cr.right(), gy)], Stroke::new(0.6_f32, white(20)));
                    }
                    cp.rect_stroke(cr, 4.0, Stroke::new(0.8_f32, white(30)), StrokeKind::Inside);

                    if c_resp.drag_started() {
                        self.history.push((self.grade, self.crop));
                    }
                    if c_resp.double_clicked() {
                        self.history.push((self.grade, self.crop));
                        self.grade.curve_mid = 0.5;
                    } else if c_resp.dragged() || c_resp.clicked() {
                        if let Some(pos) = c_resp.interact_pointer_pos() {
                            let ny = 1.0 - ((pos.y - cr.top()) / cr.height().max(1.0)).clamp(0.0, 1.0);
                            self.grade.curve_mid = (0.5 + (ny - 0.5) * 1.4).clamp(0.15, 0.85);
                        }
                    }

                    let shift = (self.grade.curve_mid - 0.5) * 0.6;
                    let mut curve_pts = Vec::with_capacity(33);
                    for i in 0..=32 {
                        let x_norm = i as f32 / 32.0;
                        let y_norm = (x_norm + 4.0 * x_norm * (1.0 - x_norm) * shift).clamp(0.0, 1.0);
                        curve_pts.push(pos2(cr.left() + x_norm * cr.width(), cr.bottom() - y_norm * cr.height()));
                    }
                    fill_under(&cp, &curve_pts, cr.bottom(), white(14));
                    cp.add(Shape::line(curve_pts, Stroke::new(1.4_f32, Color32::WHITE)));
                    let mid_y = 0.5 + 4.0 * 0.5 * 0.5 * shift;
                    let mid_pt = pos2(cr.center().x, cr.bottom() - mid_y * cr.height());
                    cp.circle(mid_pt, 4.2, rgba(214, 216, 220, 255), Stroke::new(1.2_f32, Color32::WHITE));
                    cp.circle_filled(pos2(cr.left(), cr.bottom()), 3.2, Color32::WHITE);
                    cp.circle_filled(pos2(cr.right(), cr.top()), 3.2, Color32::WHITE);
                }
                divider(ui);

                // ---- DETAIL
                sec_hdr(ui, "Detail", &mut self.open_detail);
                if self.open_detail {
                    lr_slider(ui, "Texture", &mut self.grade.texture, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Clarity", &mut self.grade.clarity, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Dehaze", &mut self.grade.dehaze, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                    lr_slider(ui, "Vignette", &mut self.grade.vignette, -100.0, 100.0, 0.0, f0, &mut self.history, snap_g, snap_c, None);
                }
                divider(ui);

                // ---- EFFECTS (presets moved here from the old left strip)
                sec_hdr(ui, "Effects", &mut self.open_fx);
                if self.open_fx {
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                        for card in EFFECTS_STRIP {
                            let active = (card.is_active)(&self.grade);
                            let wch = card.name.len() as f32 * 6.2 + 26.0;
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
                ui.add_space(8.0);
            });

            // ---- 6. Photo stage ---------------------------------------------------
            let stage_rect = Rect::from_min_max(
                pos2(stage_left, bar_rect.bottom() + 22.0),
                pos2(stage_right, area.bottom() - 64.0),
            );

            let mut st_ui = ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
            st_ui.set_clip_rect(stage_rect.expand(2.0).intersect(st_ui.clip_rect()));
            let sp = st_ui.painter().clone();

            let tex_opt = if self.before_mode { self.orig_tex.as_ref() } else { self.edit_tex.as_ref() };
            if let Some(tex) = tex_opt {
                let sz = tex.size_vec2();
                let fit = (stage_rect.width() / sz.x.max(1.0)).min(stage_rect.height() / sz.y.max(1.0));
                let disp = sz * fit * self.zoom.clamp(0.25, 3.0);
                let img_r = Rect::from_center_size(stage_rect.center(), disp);

                let stage_hover = ui.interact(stage_rect, egui::Id::new("stage_hover"), Sense::hover());
                if stage_hover.hovered() {
                    let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y != 0.0 {
                        self.zoom = (self.zoom * (1.0 + scroll_y * 0.0015)).clamp(0.25, 3.0);
                    }
                }

                // soft drop shadow
                for k in 1..=5 {
                    sp.rect_filled(img_r.expand(k as f32 * 3.0), 14.0 + k as f32 * 3.0, rgba(0, 0, 0, 10));
                }
                egui::Image::new((tex.id(), disp))
                    .corner_radius(14.0)
                    .paint_at(&st_ui, img_r);
                sp.rect_stroke(img_r, 14.0, Stroke::new(1.0_f32, white(26)), StrokeKind::Inside);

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

                    sp.rect_filled(img_r, 14.0, rgba(0, 0, 0, 120));
                    sp.image(
                        tex.id(),
                        crop_box,
                        Rect::from_min_max(pos2(self.crop.min_x, self.crop.min_y), pos2(self.crop.max_x, self.crop.max_y)),
                        Color32::WHITE,
                    );
                    sp.rect_stroke(crop_box, 0.0, Stroke::new(1.5_f32, Color32::WHITE), StrokeKind::Inside);

                    for k in 1..3 {
                        let f = k as f32 / 3.0;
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
                let drop_r = Rect::from_center_size(stage_rect.center(), vec2(360.0, 120.0));
                paint.rect_filled(drop_r, 14.0, rgba(48, 50, 54, 170));
                paint.rect_stroke(drop_r, 14.0, Stroke::new(1.0_f32, white(32)), StrokeKind::Inside);
                paint.text(drop_r.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, "Drop photos here or press + below", semibold(13.5), white(215));
                paint.text(drop_r.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, "PNG · JPG · WEBP · BMP", sans(10.5), white(120));
            }

            // ---- 7. Auto-hiding filmstrip with + import button ---------------------
            let n = self.filmstrip.len();
            let strip_h = 70.0;
            let plus_sz = 44.0;
            let cell_pitch = 70.0;
            let max_w = (stage_w * 0.92).clamp(280.0, 720.0);
            let content_w = n as f32 * cell_pitch;
            let strip_w = (content_w + 10.0 + 8.0 + 8.0 + 14.0 + plus_sz + 12.0).clamp(300.0, max_w);
            let strip_final = Rect::from_min_size(
                pos2(stage_left + (stage_w - strip_w) * 0.5, area.bottom() - 22.0 - strip_h),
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
                    Rect::from_center_size(pos2(stage_left + stage_w * 0.5, area.bottom() - 12.0), vec2(48.0, 4.0)),
                    2.0,
                    white(80).gamma_multiply(a),
                );
            }

            if t > 0.01 {
                let slide = (1.0 - t) * (strip_h + 40.0);
                let sr = strip_final.translate(vec2(0.0, slide));
                let interactive = t > 0.7;

                paint.rect_filled(sr, 14.0, rgba(48, 50, 54, 228).gamma_multiply(t));
                paint.rect_stroke(sr, 14.0, Stroke::new(1.0_f32, white(40).gamma_multiply(t)), StrokeKind::Inside);

                // + button (right side)
                let plus_r = Rect::from_center_size(pos2(sr.right() - 12.0 - plus_sz * 0.5, sr.top() + 30.0), vec2(plus_sz, plus_sz - 2.0));
                let divider_x = plus_r.left() - 8.0;
                paint.line_segment(
                    [pos2(divider_x, sr.top() + 14.0), pos2(divider_x, sr.bottom() - 14.0)],
                    Stroke::new(1.0_f32, white(30).gamma_multiply(t)),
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
                paint.rect_stroke(plus_r, 10.0, Stroke::new(1.0_f32, white(34).gamma_multiply(t)), StrokeKind::Inside);
                {
                    let c = plus_r.center();
                    let s = Stroke::new(1.8_f32, white(230).gamma_multiply(t));
                    paint.line_segment([c - vec2(7.0, 0.0), c + vec2(7.0, 0.0)], s);
                    paint.line_segment([c - vec2(0.0, 7.0), c + vec2(0.0, 7.0)], s);
                }

                // thumbnails (manually scrolled, clipped to the inner area)
                let inner = Rect::from_min_max(pos2(sr.left() + 10.0, sr.top()), pos2(divider_x - 8.0, sr.bottom()));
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
                        pos2(inner.center().x, sr.top() + 30.0),
                        Align2::CENTER_CENTER,
                        "Drop photos or press +",
                        sans(11.5),
                        white(150).gamma_multiply(t),
                    );
                }

                let mut clicked: Option<usize> = None;
                for i in 0..n {
                    let x = inner.left() + i as f32 * cell_pitch - self.strip_scroll;
                    let cell = Rect::from_min_size(pos2(x, sr.top() + 9.0), vec2(62.0, 42.0));
                    if cell.right() < inner.left() || cell.left() > inner.right() {
                        continue;
                    }
                    let is_sel = self.active_idx == Some(i);
                    if interactive {
                        let r = ui.interact(cell.intersect(inner), egui::Id::new(("film", i)), Sense::click());
                        if r.hovered() { ctx.set_cursor_icon(CursorIcon::PointingHand); }
                        if r.clicked() { clicked = Some(i); }
                    }
                    let tex_id = self.filmstrip[i].thumb.id();
                    let stars = self.filmstrip[i].stars;
                    egui::Image::new((tex_id, cell.size()))
                        .corner_radius(6.0)
                        .tint(Color32::WHITE.gamma_multiply((if is_sel { 1.0 } else { 0.78 }) * t))
                        .paint_at(&st, cell);
                    if is_sel {
                        tp.rect_stroke(
                            cell.expand(2.0),
                            8.0,
                            Stroke::new(1.6_f32, Color32::WHITE.gamma_multiply(t)),
                            StrokeKind::Outside,
                        );
                        for s in 0..5 {
                            let c = pos2(cell.center().x + (s as f32 - 2.0) * 8.0, sr.top() + 60.0);
                            let col = if (s as u8) < stars { white(235) } else { white(70) };
                            star(&tp, c, 3.4, col.gamma_multiply(t));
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

            // ---- 8. Sync per-photo state + push grade to the worker ------------------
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
            .with_inner_size([1240.0, 780.0])
            .with_min_inner_size([920.0, 600.0])
            .with_decorations(false)
            .with_transparent(true),
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            let glass = blur(cc);
            Ok(Box::new(EditorApp::new(glass)))
        }),
    )
}
