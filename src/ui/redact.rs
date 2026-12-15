//! AllinOne · Trình chỉnh sửa ảnh chờ gửi: **che thông tin nhạy cảm** + **chú thích**.
//!
//! Mở từ nút "Sửa" trên ảnh chờ gửi, hoặc tự mở sau khi chụp màn hình. Công cụ:
//! - **Làm mờ**: kéo khoanh vùng → pixel hoá khối lớn (chữ không còn đọc được).
//! - **Tô màu**: kéo khoanh vùng → phủ kín bằng màu đang chọn (mặc định đen — an toàn nhất).
//! - **Mũi tên**: kéo từ đuôi tới mũi, 3 độ dày.
//! - **Văn bản**: gõ chữ vào ô trên thanh công cụ rồi bấm vào ảnh để đặt; 3 cỡ, có viền tương phản.
//! - Bảng 7 màu dùng chung cho Tô màu / Mũi tên / Văn bản. Hoàn tác, Xoá hết.
//!
//! Áp dụng: ảnh mới được mã hoá lại (bỏ toàn bộ EXIF/GPS) vào thư mục tạm và **thay thế** ảnh
//! chờ gửi; ảnh gốc trên máy không bị sửa. Xem trước dùng bản thu nhỏ (≤ 1600 px); dựng ảnh
//! đầy đủ khi Áp dụng chạy nền (`spawn_bg` + `spawn_blocking`) để không chặn luồng UI.

use std::sync::{Arc, OnceLock};

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use gpui::prelude::*;
use gpui::{
    AnyElement, AsyncApp, Context, Entity, FontWeight, ImageSource, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, RenderImage, SharedString, Window, div, img, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputState};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage, imageops::FilterType};
use unicode_normalization::UnicodeNormalization;

use crate::app::{AppStore, media_cache, spawn_bg};
use crate::i18n::t;
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hex, hexa, palette};

/// Cạnh dài tối đa của ảnh xem trước.
const PREVIEW_MAX: u32 = 1600;
/// Kéo ngắn hơn ngưỡng này (px màn hình) coi như click nhầm.
const MIN_DRAG_PX: f32 = 5.0;
const TOOLBAR_H: f32 = 104.0;
const FOOTER_H: f32 = 64.0;

static FONT_BYTES: &[u8] = include_bytes!("../../assets/fonts/BeVietnamPro-Bold.ttf");

fn font() -> Option<&'static FontRef<'static>> {
    static F: OnceLock<Option<FontRef<'static>>> = OnceLock::new();
    F.get_or_init(|| FontRef::try_from_slice(FONT_BYTES).ok()).as_ref()
}

/// Bảng màu công cụ.
pub const COLORS: [(u32, &str, &str); 7] = [
    (0xe5383b, "Đỏ", "Red"),
    (0xff7a1a, "Cam", "Orange"),
    (0xffd23f, "Vàng", "Yellow"),
    (0x22b35e, "Xanh lá", "Green"),
    (0x2f6bff, "Xanh dương", "Blue"),
    (0x111111, "Đen", "Black"),
    (0xffffff, "Trắng", "White"),
];

fn rgb(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pixelate,
    Fill,
    Arrow,
    Text,
}

/// Một nét chỉnh sửa, toạ độ/kích thước theo pixel ảnh gốc.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Pixelate { x: u32, y: u32, w: u32, h: u32 },
    Fill { x: u32, y: u32, w: u32, h: u32, color: [u8; 3] },
    Arrow { x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [u8; 3] },
    Text { x: f32, y: f32, text: String, size: f32, color: [u8; 3] },
}

impl Shape {
    fn scaled(&self, s: f32) -> Shape {
        let su = |v: u32| (v as f32 * s).floor() as u32;
        let sl = |v: u32| ((v as f32 * s).ceil() as u32).max(1);
        match self {
            Shape::Pixelate { x, y, w, h } => Shape::Pixelate { x: su(*x), y: su(*y), w: sl(*w), h: sl(*h) },
            Shape::Fill { x, y, w, h, color } => {
                Shape::Fill { x: su(*x), y: su(*y), w: sl(*w), h: sl(*h), color: *color }
            }
            Shape::Arrow { x0, y0, x1, y1, width, color } => Shape::Arrow {
                x0: x0 * s,
                y0: y0 * s,
                x1: x1 * s,
                y1: y1 * s,
                width: (width * s).max(1.0),
                color: *color,
            },
            Shape::Text { x, y, text, size, color } => Shape::Text {
                x: x * s,
                y: y * s,
                text: text.clone(),
                size: (size * s).max(4.0),
                color: *color,
            },
        }
    }
}

/// Kích thước khối pixel hoá: ≥ nửa cạnh ngắn của vùng (chữ trong vùng không còn đọc được).
pub fn pixel_block(w: u32, h: u32) -> u32 {
    (w.min(h) / 2).clamp(6, 96)
}

fn blend(img: &mut RgbaImage, x: i64, y: i64, c: [u8; 3], a: f32) {
    let (iw, ih) = img.dimensions();
    if x < 0 || y < 0 || x >= iw as i64 || y >= ih as i64 || a <= 0.0 {
        return;
    }
    let a = a.min(1.0);
    let p = img.get_pixel_mut(x as u32, y as u32);
    for i in 0..3 {
        p.0[i] = (f32::from(p.0[i]) * (1.0 - a) + f32::from(c[i]) * a).round() as u8;
    }
    p.0[3] = 255;
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, c: [u8; 3]) {
    let (iw, ih) = img.dimensions();
    for yy in y..(y.saturating_add(h)).min(ih) {
        for xx in x..(x.saturating_add(w)).min(iw) {
            img.put_pixel(xx, yy, image::Rgba([c[0], c[1], c[2], 255]));
        }
    }
}

fn pixelate_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32) {
    let (iw, ih) = img.dimensions();
    if x >= iw || y >= ih {
        return;
    }
    let x1 = x.saturating_add(w).min(iw);
    let y1 = y.saturating_add(h).min(ih);
    let b = pixel_block(w, h);
    let mut by = y;
    while by < y1 {
        let bh = b.min(y1 - by);
        let mut bx = x;
        while bx < x1 {
            let bw = b.min(x1 - bx);
            let (mut sr, mut sg, mut sb, mut n) = (0u64, 0u64, 0u64, 0u64);
            for yy in by..by + bh {
                for xx in bx..bx + bw {
                    let p = img.get_pixel(xx, yy).0;
                    sr += u64::from(p[0]);
                    sg += u64::from(p[1]);
                    sb += u64::from(p[2]);
                    n += 1;
                }
            }
            let n = n.max(1);
            let c = [(sr / n) as u8, (sg / n) as u8, (sb / n) as u8];
            fill_rect(img, bx, by, bw, bh, c);
            bx += bw;
        }
        by += bh;
    }
}

/// Chấm tròn đặc (khử răng cưa đơn giản ở viền).
fn disc(img: &mut RgbaImage, cx: f32, cy: f32, r: f32, c: [u8; 3]) {
    let r = r.max(0.5);
    let (x0, x1) = ((cx - r - 1.0).floor() as i64, (cx + r + 1.0).ceil() as i64);
    let (y0, y1) = ((cy - r - 1.0).floor() as i64, (cy + r + 1.0).ceil() as i64);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let a = (r + 0.5 - d).clamp(0.0, 1.0);
            if a > 0.0 {
                blend(img, x, y, c, a);
            }
        }
    }
}

fn thick_line(img: &mut RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: [u8; 3]) {
    let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
    let steps = (len / 0.75).ceil().max(1.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        disc(img, x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, w / 2.0, c);
    }
}

fn fill_triangle(img: &mut RgbaImage, p: [(f32, f32); 3], c: [u8; 3]) {
    let minx = p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor() as i64;
    let maxx = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil() as i64;
    let miny = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor() as i64;
    let maxy = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as i64;
    let edge = |a: (f32, f32), b: (f32, f32), q: (f32, f32)| {
        (b.0 - a.0) * (q.1 - a.1) - (b.1 - a.1) * (q.0 - a.0)
    };
    let area = edge(p[0], p[1], p[2]);
    if area.abs() < f32::EPSILON {
        return;
    }
    for y in miny..=maxy {
        for x in minx..=maxx {
            let q = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = edge(p[1], p[2], q) / area;
            let w1 = edge(p[2], p[0], q) / area;
            let w2 = edge(p[0], p[1], q) / area;
            if w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0 {
                blend(img, x, y, c, 1.0);
            }
        }
    }
}

/// Mũi tên: thân dày `w`, đầu tam giác đặc ở (x1, y1).
pub fn draw_arrow(img: &mut RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, c: [u8; 3]) {
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let head = (w * 4.0).max(12.0).min(len * 0.6);
    let half = head * 0.6;
    let (bx, by) = (x1 - ux * head, y1 - uy * head);
    thick_line(img, x0, y0, bx + ux, by + uy, w, c);
    fill_triangle(
        img,
        [(x1, y1), (bx - uy * half, by + ux * half), (bx + uy * half, by - ux * half)],
        c,
    );
}

fn luminance(c: [u8; 3]) -> f32 {
    0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2])
}

/// Vẽ chữ (font Be Vietnam Pro Bold) tại góc trên-trái (x, y), kèm viền tương phản để đọc rõ
/// trên mọi nền.
pub fn draw_text(img: &mut RgbaImage, x: f32, y: f32, text: &str, size: f32, c: [u8; 3]) {
    let Some(f) = font() else { return };
    let text: String = text.nfc().collect();
    let scale = PxScale::from(size.max(4.0));
    let sf = f.as_scaled(scale);
    let halo: [u8; 3] = if luminance(c) > 150.0 { [17, 17, 17] } else { [255, 255, 255] };
    let hr = (size / 14.0).clamp(1.0, 4.0);
    let mut cov_main: Vec<(i64, i64, f32)> = Vec::new();
    let mut line_y = y + sf.ascent();
    for line in text.lines() {
        let mut caret = point(x, line_y);
        let mut last = None;
        for ch in line.chars() {
            let gid = sf.glyph_id(ch);
            if let Some(l) = last {
                caret.x += sf.kern(l, gid);
            }
            let g = gid.with_scale_and_position(scale, caret);
            caret.x += sf.h_advance(gid);
            last = Some(gid);
            if let Some(og) = f.outline_glyph(g) {
                let b = og.px_bounds();
                og.draw(|gx, gy, cov| {
                    cov_main.push((b.min.x as i64 + gx as i64, b.min.y as i64 + gy as i64, cov));
                });
            }
        }
        line_y += sf.height() + sf.line_gap();
    }
    // Viền: rải độ phủ ra các điểm lân cận theo bán kính hr.
    let r = hr.ceil() as i64;
    for &(px_, py_, cov) in &cov_main {
        if cov < 0.05 {
            continue;
        }
        for oy in -r..=r {
            for ox in -r..=r {
                if (ox * ox + oy * oy) as f32 <= hr * hr + 0.5 {
                    blend(img, px_ + ox, py_ + oy, halo, cov * 0.85);
                }
            }
        }
    }
    for &(px_, py_, cov) in &cov_main {
        blend(img, px_, py_, c, cov);
    }
}

pub fn apply_shape(img: &mut RgbaImage, s: &Shape) {
    match s {
        Shape::Pixelate { x, y, w, h } => pixelate_rect(img, *x, *y, *w, *h),
        Shape::Fill { x, y, w, h, color } => fill_rect(img, *x, *y, *w, *h, *color),
        Shape::Arrow { x0, y0, x1, y1, width, color } => {
            draw_arrow(img, *x0, *y0, *x1, *y1, *width, *color)
        }
        Shape::Text { x, y, text, size, color } => draw_text(img, *x, *y, text, *size, *color),
    }
}

pub fn apply_all(base: &RgbaImage, shapes: &[Shape]) -> RgbaImage {
    let mut out = base.clone();
    for s in shapes {
        apply_shape(&mut out, s);
    }
    out
}

/// Đọc ảnh, xoay đúng chiều theo EXIF (ảnh chụp điện thoại) rồi chuyển RGBA.
fn load_oriented(path: &str) -> Result<RgbaImage, String> {
    let reader = ImageReader::open(path)
        .map_err(|e| e.to_string())?
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut dec = reader.into_decoder().map_err(|e| e.to_string())?;
    let orient = dec.orientation().ok();
    let mut img = DynamicImage::from_decoder(dec).map_err(|e| e.to_string())?;
    if let Some(o) = orient {
        img.apply_orientation(o);
    }
    Ok(img.to_rgba8())
}

/// Ghi ảnh đã sửa vào thư mục tạm, trả về đường dẫn mới. JPEG giữ JPEG (q92), còn lại PNG.
fn save_edited(orig_path: &str, img: &RgbaImage) -> Result<String, String> {
    let p = std::path::Path::new(orig_path);
    let stem: String = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("anh")
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_jpeg = matches!(ext.as_str(), "jpg" | "jpeg");
    let dir = std::env::temp_dir().join("allinone-redact");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stem = stem.split("-da-sua-").next().unwrap_or("anh").to_string();
    let name = format!(
        "{}-da-sua-{ts}.{}",
        if stem.is_empty() { "anh" } else { &stem },
        if is_jpeg { "jpg" } else { "png" }
    );
    let out = dir.join(name);
    if is_jpeg {
        let rgb_img = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
        let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        let mut w = std::io::BufWriter::new(file);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, 92)
            .encode_image(&rgb_img)
            .map_err(|e| e.to_string())?;
    } else {
        img.save_with_format(&out, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
    }
    Ok(out.to_string_lossy().to_string())
}

struct Loaded {
    original: Arc<RgbaImage>,
    pv_base: RgbaImage,
    pv_scale: f32,
}

pub struct RedactView {
    store: Entity<AppStore>,
    loaded_for: Option<String>,
    loaded: Option<Loaded>,
    preview: Option<Arc<RenderImage>>,
    shapes: Vec<Shape>,
    tool: Tool,
    color: usize,
    /// 0 = mảnh, 1 = vừa, 2 = dày (mũi tên) / nhỏ-vừa-lớn (chữ).
    weight: usize,
    /// Toạ độ trong khung ảnh hiển thị: (x0, y0, x, y).
    drag: Option<(f32, f32, f32, f32)>,
    /// (left, top, scale) của khung ảnh trong cửa sổ — tính ở mỗi lần render.
    layout: (f32, f32, f32),
    text_input: Option<Entity<InputState>>,
    loading: bool,
    saving: bool,
    error: Option<String>,
    hint: Option<&'static str>,
    gen: u64,
}

impl RedactView {
    pub fn new(store: Entity<AppStore>, _cx: &mut Context<Self>) -> Self {
        Self {
            store,
            loaded_for: None,
            loaded: None,
            preview: None,
            shapes: Vec::new(),
            tool: Tool::Pixelate,
            color: 0,
            weight: 1,
            drag: None,
            layout: (0.0, 0.0, 1.0),
            text_input: None,
            loading: false,
            saving: false,
            error: None,
            hint: None,
            gen: 0,
        }
    }

    fn reset(&mut self) {
        self.loaded_for = None;
        self.loaded = None;
        self.preview = None;
        self.shapes.clear();
        self.drag = None;
        self.loading = false;
        self.saving = false;
        self.error = None;
        self.hint = None;
    }

    fn cur_rgb(&self) -> [u8; 3] {
        rgb(COLORS[self.color.min(COLORS.len() - 1)].0)
    }

    fn start_load(&mut self, path: String, cx: &mut Context<Self>) {
        self.reset();
        self.loaded_for = Some(path.clone());
        self.loading = true;
        self.gen = self.gen.wrapping_add(1);
        let gen = self.gen;
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                tokio::task::spawn_blocking(move || -> Result<Loaded, String> {
                    let original = load_oriented(&path)?;
                    let (w, h) = original.dimensions();
                    let long = w.max(h).max(1);
                    let pv_scale = (PREVIEW_MAX as f32 / long as f32).min(1.0);
                    let pw = ((w as f32 * pv_scale).round() as u32).max(1);
                    let ph = ((h as f32 * pv_scale).round() as u32).max(1);
                    let pv_base = if pv_scale < 1.0 {
                        image::imageops::resize(&original, pw, ph, FilterType::Triangle)
                    } else {
                        original.clone()
                    };
                    Ok(Loaded {
                        original: Arc::new(original),
                        pv_base,
                        pv_scale,
                    })
                })
                .await
                .map_err(|e| e.to_string())?
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                if v.gen != gen {
                    return;
                }
                v.loading = false;
                match res {
                    Ok(l) => {
                        v.loaded = Some(l);
                        v.refresh_preview();
                    }
                    Err(e) => v.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Dựng lại ảnh xem trước (bản thu nhỏ + các nét đã quy đổi tỉ lệ).
    fn refresh_preview(&mut self) {
        let Some(l) = &self.loaded else { return };
        let scaled: Vec<Shape> = self.shapes.iter().map(|s| s.scaled(l.pv_scale)).collect();
        let pv = apply_all(&l.pv_base, &scaled);
        let (w, h) = pv.dimensions();
        self.preview = media_cache::render_image_from_rgba(w, h, pv.into_raw());
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.reset();
        self.store.update(cx, |s, cx| {
            s.redact_target = None;
            cx.notify();
        });
    }

    fn apply_and_replace(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(l)) = (self.loaded_for.clone(), self.loaded.as_ref()) else {
            return;
        };
        if self.shapes.is_empty() {
            self.close(cx);
            return;
        }
        self.saving = true;
        let original = l.original.clone();
        let shapes = self.shapes.clone();
        let gen = self.gen;
        let orig_path = path.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                tokio::task::spawn_blocking(move || {
                    let out = apply_all(&original, &shapes);
                    save_edited(&orig_path, &out)
                })
                .await
                .map_err(|e| e.to_string())?
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                if v.gen != gen {
                    return;
                }
                v.saving = false;
                match res {
                    Ok(new_path) => {
                        let new_name = std::path::Path::new(&new_path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("anh.png")
                            .to_string();
                        let lang = v.store.read(cx).lang();
                        v.store.update(cx, |s, cx| {
                            for a in s.pending_attachments.iter_mut() {
                                if a.path == path {
                                    a.path = new_path.clone();
                                    a.name = new_name.clone();
                                    a.preview_url = new_path.clone();
                                }
                            }
                            s.redact_target = None;
                            s.show_toast(t(lang, "Đã lưu chỉnh sửa ảnh", "Image edits saved"), false, cx);
                            cx.notify();
                        });
                        v.reset();
                    }
                    Err(e) => v.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn local_pos(&self, x: f32, y: f32) -> (f32, f32) {
        let (left, top, scale) = self.layout;
        let Some(l) = &self.loaded else {
            return (0.0, 0.0);
        };
        let (w, h) = l.original.dimensions();
        ((x - left).clamp(0.0, w as f32 * scale), (y - top).clamp(0.0, h as f32 * scale))
    }

    fn arrow_width_disp(&self) -> f32 {
        [3.0, 5.0, 8.0][self.weight.min(2)]
    }

    fn text_size_disp(&self) -> f32 {
        [16.0, 22.0, 32.0][self.weight.min(2)]
    }

    fn place_text(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        let Some(input) = self.text_input.clone() else { return };
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.hint = Some("text");
            return;
        }
        self.hint = None;
        let scale = self.layout.2.max(0.0001);
        let size = self.text_size_disp() / scale;
        self.shapes.push(Shape::Text {
            x: dx / scale,
            y: (dy / scale) - size * 0.5,
            text,
            size,
            color: self.cur_rgb(),
        });
        self.refresh_preview();
    }

    fn finish_drag(&mut self) {
        let Some((x0, y0, x1, y1)) = self.drag.take() else {
            return;
        };
        let scale = self.layout.2.max(0.0001);
        let (lx, rx) = (x0.min(x1), x0.max(x1));
        let (ty, by) = (y0.min(y1), y0.max(y1));
        let shape = match self.tool {
            Tool::Text => return,
            Tool::Arrow => {
                if ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt() < MIN_DRAG_PX * 2.0 {
                    return;
                }
                Shape::Arrow {
                    x0: x0 / scale,
                    y0: y0 / scale,
                    x1: x1 / scale,
                    y1: y1 / scale,
                    width: self.arrow_width_disp() / scale,
                    color: self.cur_rgb(),
                }
            }
            Tool::Pixelate | Tool::Fill => {
                if rx - lx < MIN_DRAG_PX || by - ty < MIN_DRAG_PX {
                    return;
                }
                let (x, y) = ((lx / scale).floor() as u32, (ty / scale).floor() as u32);
                let (w, h) = (((rx - lx) / scale).ceil() as u32, ((by - ty) / scale).ceil() as u32);
                if self.tool == Tool::Pixelate {
                    Shape::Pixelate { x, y, w, h }
                } else {
                    Shape::Fill { x, y, w, h, color: self.cur_rgb() }
                }
            }
        };
        self.shapes.push(shape);
        self.refresh_preview();
    }
}

fn pill(
    id: impl Into<SharedString>,
    label: &'static str,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .px(px(11.0))
        .py(px(5.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if active { pal.accent } else { hexa(0xffffff, 0.18) })
        .bg(if active { pal.accent_soft } else { hexa(0xffffff, 0.06) })
        .text_size(px(12.5))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .text_color(hex(0xffffff))
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.bg(hexa(0xffffff, 0.14)))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

fn to_rgba(c: [u8; 3]) -> gpui::Hsla {
    hex((u32::from(c[0]) << 16) | (u32::from(c[1]) << 8) | u32::from(c[2]))
}

impl Render for RedactView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (target, lang, pal) = {
            let s = self.store.read(cx);
            (s.redact_target.clone(), s.lang(), palette(&s.shell_settings.theme))
        };
        let Some(target) = target else {
            if self.loaded_for.is_some() {
                self.reset();
            }
            return div().into_any_element();
        };
        if self.loaded_for.as_deref() != Some(target.as_str()) && !self.saving {
            self.start_load(target.clone(), cx);
        }
        if self.text_input.is_none() {
            let ph = t(lang, "Gõ chữ rồi bấm vào ảnh để đặt…", "Type, then click the image to place…");
            self.text_input = Some(cx.new(|cx| InputState::new(window, cx).placeholder(ph)));
        }

        let vp = window.viewport_size();
        let vw = f32::from(vp.width);
        let vh = f32::from(vp.height);
        let max_w = (vw - 64.0).max(200.0);
        let max_h = (vh - TOOLBAR_H - FOOTER_H - 32.0).max(160.0);
        let cur = self.cur_rgb();

        let mut stage: AnyElement = div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(TOOLBAR_H))
            .bottom(px(FOOTER_H))
            .flex()
            .items_center()
            .justify_center()
            .text_color(hex(0xffffff))
            .text_size(px(13.0))
            .child(if let Some(e) = &self.error {
                SharedString::from(format!("{} {e}", t(lang, "Không mở được ảnh:", "Could not open image:")))
            } else {
                SharedString::from(t(lang, "Đang mở ảnh…", "Opening image…"))
            })
            .into_any_element();

        if let (Some(l), Some(pv)) = (&self.loaded, &self.preview) {
            let (w, h) = l.original.dimensions();
            let scale = (max_w / w as f32).min(max_h / h as f32).min(2.0);
            let dw = w as f32 * scale;
            let dh = h as f32 * scale;
            let left = ((vw - dw) / 2.0).floor();
            let top = (TOOLBAR_H + 16.0 + (max_h - dh) / 2.0).floor();
            self.layout = (left, top, scale);

            let mut frame = div()
                .id("redact-stage")
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(dw))
                .h(px(dh))
                .when(self.tool == Tool::Text, |d| d.cursor_text())
                .when(self.tool != Tool::Text, |d| d.cursor_crosshair())
                .child(
                    img(ImageSource::Render(pv.clone()))
                        .w(px(dw))
                        .h(px(dh))
                        .object_fit(ObjectFit::Fill),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        if this.saving {
                            return;
                        }
                        let (x, y) = this.local_pos(f32::from(ev.position.x), f32::from(ev.position.y));
                        cx.stop_propagation();
                        if this.tool == Tool::Text {
                            this.place_text(x, y, cx);
                        } else {
                            this.drag = Some((x, y, x, y));
                        }
                        cx.notify();
                    }),
                );
            if let Some((x0, y0, x1, y1)) = self.drag {
                if self.tool == Tool::Arrow {
                    // Gợi ý đuôi (chấm đặc) và đầu (vòng tròn) mũi tên khi đang kéo.
                    frame = frame.child(
                        div()
                            .absolute()
                            .left(px(x0 - 5.0))
                            .top(px(y0 - 5.0))
                            .size(px(10.0))
                            .rounded_full()
                            .bg(to_rgba(cur)),
                    );
                    frame = frame.child(
                        div()
                            .absolute()
                            .left(px(x1 - 7.0))
                            .top(px(y1 - 7.0))
                            .size(px(14.0))
                            .rounded_full()
                            .border_2()
                            .border_color(to_rgba(cur)),
                    );
                } else {
                    frame = frame.child(
                        div()
                            .absolute()
                            .left(px(x0.min(x1)))
                            .top(px(y0.min(y1)))
                            .w(px((x1 - x0).abs()))
                            .h(px((y1 - y0).abs()))
                            .border_2()
                            .border_color(hex(0xff6a3d))
                            .bg(hexa(0xff6a3d, 0.18)),
                    );
                }
            }
            stage = frame.into_any_element();
        }

        // ---- Thanh công cụ: hàng 1 = công cụ, hàng 2 = gợi ý / màu / độ dày / ô chữ ----
        let mut tools_row = div().flex().items_center().gap(px(6.0));
        for (tool, vi, en) in [
            (Tool::Pixelate, "Làm mờ", "Pixelate"),
            (Tool::Fill, "Tô màu", "Fill"),
            (Tool::Arrow, "Mũi tên", "Arrow"),
            (Tool::Text, "Văn bản", "Text"),
        ] {
            let active = self.tool == tool;
            tools_row = tools_row.child(pill(
                format!("redact-tool-{en}"),
                t(lang, vi, en),
                active,
                pal,
                cx.listener(move |this, _, _, cx| {
                    this.tool = tool;
                    this.hint = None;
                    cx.notify();
                }),
            ));
        }

        let mut colors_row = div().flex().items_center().gap(px(6.0));
        for (i, (c, vi, en)) in COLORS.iter().enumerate() {
            let active = self.color == i;
            let name: &'static str = t(lang, *vi, *en);
            colors_row = colors_row.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("redact-color-{i}"))))
                    .size(px(22.0))
                    .rounded_full()
                    .bg(hex(*c))
                    .border_2()
                    .border_color(if active { hex(0xffffff) } else { hexa(0xffffff, 0.25) })
                    .when(active, |d| d.shadow_md())
                    .cursor_pointer()
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(name).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.color = i;
                        cx.notify();
                    })),
            );
        }
        let weight_labels: [(&'static str, &'static str); 3] = if self.tool == Tool::Text {
            [("Nhỏ", "S"), ("Vừa", "M"), ("Lớn", "L")]
        } else {
            [("Mảnh", "Thin"), ("Vừa", "Med"), ("Dày", "Thick")]
        };
        let mut weight_row = div().flex().items_center().gap(px(4.0));
        for (i, (vi, en)) in weight_labels.into_iter().enumerate() {
            weight_row = weight_row.child(pill(
                format!("redact-weight-{i}"),
                t(lang, vi, en),
                self.weight == i,
                pal,
                cx.listener(move |this, _, _, cx| {
                    this.weight = i;
                    cx.notify();
                }),
            ));
        }

        let tool_hint: &'static str = match self.tool {
            Tool::Pixelate => t(
                lang,
                "Kéo chuột khoanh vùng cần làm mờ (họ tên, mã BN, số thẻ BHYT…)",
                "Drag over the area to pixelate",
            ),
            Tool::Fill => t(
                lang,
                "Kéo chuột khoanh vùng để tô kín — màu đen là an toàn nhất",
                "Drag to cover an area with solid colour",
            ),
            Tool::Arrow => t(lang, "Kéo từ đuôi tới đầu mũi tên", "Drag from tail to tip"),
            Tool::Text => {
                if self.hint == Some("text") {
                    t(
                        lang,
                        "Hãy gõ chữ vào ô bên phải trước, rồi bấm vào ảnh",
                        "Type your text first, then click the image",
                    )
                } else {
                    t(
                        lang,
                        "Gõ chữ vào ô bên phải, rồi bấm vào ảnh để đặt",
                        "Type text on the right, then click to place it",
                    )
                }
            }
        };

        let mut row2 = div().flex().items_center().gap(px(12.0)).child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(if self.hint.is_some() {
                    hex(0xffd23f)
                } else {
                    hexa(0xffffff, 0.62)
                })
                .truncate()
                .child(tool_hint),
        );
        if matches!(self.tool, Tool::Fill | Tool::Arrow | Tool::Text) {
            row2 = row2.child(colors_row);
        }
        if matches!(self.tool, Tool::Arrow | Tool::Text) {
            row2 = row2.child(weight_row);
        }
        if self.tool == Tool::Text {
            if let Some(inp) = &self.text_input {
                row2 = row2.child(div().w(px(260.0)).child(Input::new(inp).small().w_full()));
            }
        }

        let toolbar = div()
            .absolute()
            .left_0()
            .right_0()
            .top_0()
            .h(px(TOOLBAR_H))
            .px(px(18.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(10.0))
            .bg(hexa(0x0b0d14, 0.92))
            .border_b_1()
            .border_color(hexa(0xffffff, 0.08))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(IconKind::Edit, 17.0, hex(0xff6a3d)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .truncate()
                            .child(t(lang, "Chỉnh sửa ảnh trước khi gửi", "Edit image before sending")),
                    )
                    .child(tools_row),
            )
            .child(row2);

        let n = self.shapes.len();
        let busy = self.saving || self.loading;
        let on_undo = cx.listener(|this, _, _, cx| {
            this.shapes.pop();
            this.refresh_preview();
            cx.notify();
        });
        let on_clear = cx.listener(|this, _, _, cx| {
            this.shapes.clear();
            this.refresh_preview();
            cx.notify();
        });
        let on_cancel = cx.listener(|this, _, _, cx| this.close(cx));
        let on_apply = cx.listener(|this, _, _, cx| {
            if !this.saving && !this.loading {
                this.apply_and_replace(cx);
            }
        });
        let count_lbl = if lang.is_en() {
            format!("{n} edit(s)")
        } else {
            format!("{n} chỉnh sửa")
        };
        let footer = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(FOOTER_H))
            .px(px(18.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .bg(hexa(0x0b0d14, 0.92))
            .border_t_1()
            .border_color(hexa(0xffffff, 0.08))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(hexa(0xffffff, 0.72))
                    .child(count_lbl),
            )
            .child(pill("redact-undo", t(lang, "Hoàn tác", "Undo"), false, pal, on_undo))
            .child(pill("redact-clear", t(lang, "Xoá hết", "Clear"), false, pal, on_clear))
            .child(div().flex_1())
            .child(pill("redact-cancel", t(lang, "Huỷ", "Cancel"), false, pal, on_cancel))
            .child(
                div()
                    .id("redact-apply")
                    .px(px(16.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .bg(pal.accent)
                    .text_color(pal.accent_ink)
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(busy, |d| d.opacity(0.5))
                    .when(!busy, |d| d.cursor_pointer().hover(move |s| s.bg(pal.accent2)))
                    .on_click(on_apply)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(IconKind::Check, 14.0, pal.accent_ink))
                    .child(if self.saving {
                        t(lang, "Đang lưu…", "Saving…")
                    } else {
                        t(lang, "Áp dụng", "Apply")
                    }),
            );

        div()
            .id("redact-overlay")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .bg(hexa(0x05060a, 0.94))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some((x0, y0, _, _)) = this.drag {
                    let (x, y) = this.local_pos(f32::from(ev.position.x), f32::from(ev.position.y));
                    this.drag = Some((x0, y0, x, y));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _, cx| {
                    if this.drag.is_some() {
                        this.finish_drag();
                        cx.notify();
                    }
                }),
            )
            .child(stage)
            .child(toolbar)
            .child(footer)
            .into_any_element()
    }
}

pub fn render_redact(view: &Entity<RedactView>) -> AnyElement {
    view.clone().into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| {
            if (x + y) % 2 == 0 {
                image::Rgba([255, 255, 255, 255])
            } else {
                image::Rgba([0, 0, 0, 255])
            }
        })
    }

    fn white(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_pixel(w, h, image::Rgba([255, 255, 255, 255]))
    }

    #[test]
    fn fill_covers_only_the_rect_with_chosen_colour() {
        let mut img = checker(20, 20);
        apply_shape(&mut img, &Shape::Fill { x: 2, y: 3, w: 5, h: 4, color: [229, 56, 59] });
        assert_eq!(img.get_pixel(2, 3).0, [229, 56, 59, 255]);
        assert_eq!(img.get_pixel(6, 6).0, [229, 56, 59, 255]);
        assert_ne!(img.get_pixel(7, 6).0, [229, 56, 59, 255]);
    }

    #[test]
    fn pixelate_flattens_detail_into_uniform_blocks() {
        let mut img = checker(40, 20);
        assert_eq!(pixel_block(40, 20), 10);
        apply_shape(&mut img, &Shape::Pixelate { x: 0, y: 0, w: 40, h: 20 });
        let c = img.get_pixel(0, 0).0;
        for y in 0..10 {
            for x in 0..10 {
                assert_eq!(img.get_pixel(x, y).0, c);
            }
        }
    }

    #[test]
    fn shapes_past_edges_are_clipped_without_panic() {
        let mut img = checker(10, 10);
        apply_shape(&mut img, &Shape::Fill { x: 8, y: 8, w: 50, h: 50, color: [0, 0, 0] });
        apply_shape(&mut img, &Shape::Pixelate { x: 20, y: 20, w: 5, h: 5 });
        apply_shape(
            &mut img,
            &Shape::Arrow { x0: -20.0, y0: -20.0, x1: 50.0, y1: 50.0, width: 4.0, color: [255, 0, 0] },
        );
        apply_shape(
            &mut img,
            &Shape::Text { x: 8.0, y: 8.0, text: "Tràn biên".into(), size: 20.0, color: [0, 0, 255] },
        );
    }

    #[test]
    fn arrow_paints_shaft_and_head_in_colour() {
        let mut img = white(100, 40);
        let red = [229, 56, 59];
        draw_arrow(&mut img, 5.0, 20.0, 95.0, 20.0, 4.0, red);
        assert_eq!(img.get_pixel(30, 20).0, [229, 56, 59, 255], "thân");
        assert_eq!(img.get_pixel(90, 20).0, [229, 56, 59, 255], "gần mũi");
        // Đầu mũi tên (dài 16 px, đáy rộng ±9,6 px tại x=79) rộng hơn thân (±2 px):
        // điểm lệch 5 px ở x=82 nằm trong cánh mũi tên.
        assert_eq!(img.get_pixel(82, 25).0, [229, 56, 59, 255], "cánh mũi tên");
        assert_eq!(img.get_pixel(30, 30).0, [255, 255, 255, 255], "ngoài thân");
    }

    #[test]
    fn vietnamese_text_renders_ink_with_halo() {
        let mut img = white(240, 60);
        draw_text(&mut img, 4.0, 4.0, "Lỗi HIS – đã xử lý", 28.0, [47, 107, 255]);
        let blueish = img.pixels().filter(|p| p.0[2] > 200 && p.0[0] < 120).count();
        assert!(blueish > 50, "chữ phải có nét màu xanh, đếm được {blueish}");
    }

    #[test]
    fn scaled_shapes_map_to_preview() {
        let s = Shape::Fill { x: 100, y: 50, w: 200, h: 40, color: [0, 0, 0] }.scaled(0.5);
        assert_eq!(s, Shape::Fill { x: 50, y: 25, w: 100, h: 20, color: [0, 0, 0] });
        let a = Shape::Arrow { x0: 10.0, y0: 10.0, x1: 30.0, y1: 10.0, width: 6.0, color: [1, 2, 3] }
            .scaled(0.5);
        assert_eq!(
            a,
            Shape::Arrow { x0: 5.0, y0: 5.0, x1: 15.0, y1: 5.0, width: 3.0, color: [1, 2, 3] }
        );
    }
}
