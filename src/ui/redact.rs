//! AllinOne · Che thông tin nhạy cảm trước khi gửi ảnh.
//!
//! Mở từ nút "Che" trên ảnh chờ gửi. Người dùng kéo chuột để khoanh vùng (họ tên, mã BN,
//! số thẻ BHYT…), chọn **Làm mờ** (pixel hoá khối lớn) hoặc **Tô đen**, rồi Áp dụng:
//! ảnh mới được mã hoá lại (bỏ toàn bộ metadata/EXIF) vào thư mục tạm và **thay thế** ảnh
//! chờ gửi. Ảnh gốc trên máy không bị sửa.
//!
//! Hiệu năng: xem trước dùng bản thu nhỏ (≤ 1600 px); áp dụng lên ảnh gốc độ phân giải đầy
//! đủ chạy nền (`spawn_bg` + `spawn_blocking`) để không chặn luồng UI.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, AsyncApp, Context, Entity, FontWeight, ImageSource, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, RenderImage, SharedString, Window, div, img, px,
};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage, imageops::FilterType};

use crate::app::{AppStore, media_cache, spawn_bg};
use crate::i18n::t;
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hex, hexa, palette};

/// Cạnh dài tối đa của ảnh xem trước.
const PREVIEW_MAX: u32 = 1600;
/// Vùng nhỏ hơn ngưỡng này (px màn hình) coi như click nhầm.
const MIN_DRAG_PX: f32 = 5.0;
const TOOLBAR_H: f32 = 60.0;
const FOOTER_H: f32 = 68.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedactMode {
    Pixelate,
    Black,
}

/// Vùng che theo toạ độ pixel của ảnh gốc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RedactRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub mode: RedactMode,
}

impl RedactRect {
    fn scaled(&self, s: f32) -> RedactRect {
        RedactRect {
            x: (self.x as f32 * s).floor() as u32,
            y: (self.y as f32 * s).floor() as u32,
            w: ((self.w as f32 * s).ceil() as u32).max(1),
            h: ((self.h as f32 * s).ceil() as u32).max(1),
            mode: self.mode,
        }
    }
}

/// Kích thước khối pixel hoá: ≥ nửa cạnh ngắn của vùng (chữ trong vùng không còn đọc được).
pub fn pixel_block(r: &RedactRect) -> u32 {
    (r.w.min(r.h) / 2).clamp(6, 96)
}

/// Áp một vùng che lên ảnh (tại chỗ). Vùng vượt biên được cắt gọn.
pub fn apply_rect(img: &mut RgbaImage, r: &RedactRect) {
    let (iw, ih) = img.dimensions();
    if r.x >= iw || r.y >= ih {
        return;
    }
    let x1 = (r.x + r.w).min(iw);
    let y1 = (r.y + r.h).min(ih);
    match r.mode {
        RedactMode::Black => {
            for y in r.y..y1 {
                for x in r.x..x1 {
                    img.put_pixel(x, y, image::Rgba([17, 17, 17, 255]));
                }
            }
        }
        RedactMode::Pixelate => {
            let b = pixel_block(r);
            let mut by = r.y;
            while by < y1 {
                let bh = b.min(y1 - by);
                let mut bx = r.x;
                while bx < x1 {
                    let bw = b.min(x1 - bx);
                    let (mut sr, mut sg, mut sb, mut n) = (0u64, 0u64, 0u64, 0u64);
                    for y in by..by + bh {
                        for x in bx..bx + bw {
                            let p = img.get_pixel(x, y).0;
                            sr += u64::from(p[0]);
                            sg += u64::from(p[1]);
                            sb += u64::from(p[2]);
                            n += 1;
                        }
                    }
                    let n = n.max(1);
                    let c = image::Rgba([(sr / n) as u8, (sg / n) as u8, (sb / n) as u8, 255]);
                    for y in by..by + bh {
                        for x in bx..bx + bw {
                            img.put_pixel(x, y, c);
                        }
                    }
                    bx += bw;
                }
                by += bh;
            }
        }
    }
}

pub fn apply_all(base: &RgbaImage, rects: &[RedactRect]) -> RgbaImage {
    let mut out = base.clone();
    for r in rects {
        apply_rect(&mut out, r);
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

/// Ghi ảnh đã che vào thư mục tạm, trả về đường dẫn mới. JPEG giữ JPEG (q92), còn lại PNG.
fn save_redacted(orig_path: &str, img: &RgbaImage) -> Result<String, String> {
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
    let name = format!(
        "{}-da-che-{ts}.{}",
        if stem.is_empty() { "anh" } else { &stem },
        if is_jpeg { "jpg" } else { "png" }
    );
    let out = dir.join(name);
    if is_jpeg {
        let rgb = DynamicImage::ImageRgba8(img.clone()).to_rgb8();
        let file = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        let mut w = std::io::BufWriter::new(file);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, 92)
            .encode_image(&rgb)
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
    rects: Vec<RedactRect>,
    mode: RedactMode,
    /// Toạ độ trong khung ảnh hiển thị: (x0, y0, x, y).
    drag: Option<(f32, f32, f32, f32)>,
    /// (left, top, scale) của khung ảnh trong cửa sổ — tính ở mỗi lần render.
    layout: (f32, f32, f32),
    loading: bool,
    saving: bool,
    error: Option<String>,
    gen: u64,
}

impl RedactView {
    pub fn new(store: Entity<AppStore>, _cx: &mut Context<Self>) -> Self {
        Self {
            store,
            loaded_for: None,
            loaded: None,
            preview: None,
            rects: Vec::new(),
            mode: RedactMode::Pixelate,
            drag: None,
            layout: (0.0, 0.0, 1.0),
            loading: false,
            saving: false,
            error: None,
            gen: 0,
        }
    }

    fn reset(&mut self) {
        self.loaded_for = None;
        self.loaded = None;
        self.preview = None;
        self.rects.clear();
        self.drag = None;
        self.loading = false;
        self.saving = false;
        self.error = None;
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

    /// Dựng lại ảnh xem trước (bản thu nhỏ + các vùng che đã quy đổi tỉ lệ).
    fn refresh_preview(&mut self) {
        let Some(l) = &self.loaded else { return };
        let scaled: Vec<RedactRect> = self.rects.iter().map(|r| r.scaled(l.pv_scale)).collect();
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
        if self.rects.is_empty() {
            self.close(cx);
            return;
        }
        self.saving = true;
        let original = l.original.clone();
        let rects = self.rects.clone();
        let gen = self.gen;
        let orig_path = path.clone();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                tokio::task::spawn_blocking(move || {
                    let out = apply_all(&original, &rects);
                    save_redacted(&orig_path, &out)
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
                            s.show_toast(
                                t(lang, "Đã che thông tin trên ảnh", "Sensitive areas hidden"),
                                false,
                                cx,
                            );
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
        let dw = w as f32 * scale;
        let dh = h as f32 * scale;
        ((x - left).clamp(0.0, dw), (y - top).clamp(0.0, dh))
    }

    fn finish_drag(&mut self) {
        let Some((x0, y0, x1, y1)) = self.drag.take() else {
            return;
        };
        let scale = self.layout.2.max(0.0001);
        let (lx, rx) = (x0.min(x1), x0.max(x1));
        let (ty, by) = (y0.min(y1), y0.max(y1));
        if rx - lx < MIN_DRAG_PX || by - ty < MIN_DRAG_PX {
            return;
        }
        self.rects.push(RedactRect {
            x: (lx / scale).floor() as u32,
            y: (ty / scale).floor() as u32,
            w: ((rx - lx) / scale).ceil() as u32,
            h: ((by - ty) / scale).ceil() as u32,
            mode: self.mode,
        });
        self.refresh_preview();
    }
}

fn pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if active { pal.accent } else { hexa(0xffffff, 0.18) })
        .bg(if active { pal.accent_soft } else { hexa(0xffffff, 0.06) })
        .text_size(px(12.5))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .text_color(hex(0xffffff))
        .cursor_pointer()
        .hover(|s| s.bg(hexa(0xffffff, 0.14)))
        .on_click(on_click)
        .child(label)
        .into_any_element()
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

        let vp = window.viewport_size();
        let vw = f32::from(vp.width);
        let vh = f32::from(vp.height);
        let max_w = (vw - 64.0).max(200.0);
        let max_h = (vh - TOOLBAR_H - FOOTER_H - 32.0).max(160.0);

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
                SharedString::from(format!(
                    "{} {e}",
                    t(lang, "Không mở được ảnh:", "Could not open image:")
                ))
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
                .cursor_crosshair()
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
                        let (x, y) =
                            this.local_pos(f32::from(ev.position.x), f32::from(ev.position.y));
                        this.drag = Some((x, y, x, y));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );
            for r in &self.rects {
                frame = frame.child(
                    div()
                        .absolute()
                        .left(px(r.x as f32 * scale))
                        .top(px(r.y as f32 * scale))
                        .w(px(r.w as f32 * scale))
                        .h(px(r.h as f32 * scale))
                        .border_1()
                        .border_color(hexa(0xff6a3d, 0.85)),
                );
            }
            if let Some((x0, y0, x1, y1)) = self.drag {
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
            stage = frame.into_any_element();
        }

        let n = self.rects.len();
        let busy = self.saving || self.loading;
        let mode = self.mode;
        let set_pix = cx.listener(|this, _, _, cx| {
            this.mode = RedactMode::Pixelate;
            cx.notify();
        });
        let set_black = cx.listener(|this, _, _, cx| {
            this.mode = RedactMode::Black;
            cx.notify();
        });
        let on_undo = cx.listener(|this, _, _, cx| {
            this.rects.pop();
            this.refresh_preview();
            cx.notify();
        });
        let on_clear = cx.listener(|this, _, _, cx| {
            this.rects.clear();
            this.refresh_preview();
            cx.notify();
        });
        let on_cancel = cx.listener(|this, _, _, cx| this.close(cx));
        let on_apply = cx.listener(|this, _, _, cx| {
            if !this.saving && !this.loading {
                this.apply_and_replace(cx);
            }
        });

        let toolbar = div()
            .absolute()
            .left_0()
            .right_0()
            .top_0()
            .h(px(TOOLBAR_H))
            .px(px(18.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .bg(hexa(0x0b0d14, 0.92))
            .border_b_1()
            .border_color(hexa(0xffffff, 0.08))
            .child(icon(IconKind::Shield, 18.0, hex(0xff6a3d)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hex(0xffffff))
                            .child(t(lang, "Che thông tin nhạy cảm", "Hide sensitive information")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(hexa(0xffffff, 0.62))
                            .truncate()
                            .child(t(
                                lang,
                                "Kéo chuột khoanh vùng họ tên, mã BN, số thẻ BHYT… Tô đen là an toàn nhất.",
                                "Drag over names, patient IDs, insurance numbers… Black fill is the safest.",
                            )),
                    ),
            )
            .child(pill(
                "redact-mode-pix",
                t(lang, "Làm mờ", "Pixelate"),
                mode == RedactMode::Pixelate,
                pal,
                set_pix,
            ))
            .child(pill(
                "redact-mode-black",
                t(lang, "Tô đen", "Black fill"),
                mode == RedactMode::Black,
                pal,
                set_black,
            ));

        let count_lbl = if lang.is_en() {
            format!("{n} area(s) hidden")
        } else {
            format!("Đã che {n} vùng")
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

    #[test]
    fn black_fill_covers_only_the_rect() {
        let mut img = checker(20, 20);
        apply_rect(
            &mut img,
            &RedactRect { x: 2, y: 3, w: 5, h: 4, mode: RedactMode::Black },
        );
        assert_eq!(img.get_pixel(2, 3).0, [17, 17, 17, 255]);
        assert_eq!(img.get_pixel(6, 6).0, [17, 17, 17, 255]);
        assert_ne!(img.get_pixel(7, 6).0, [17, 17, 17, 255]);
        assert_ne!(img.get_pixel(2, 7).0, [17, 17, 17, 255]);
    }

    #[test]
    fn pixelate_flattens_detail_into_uniform_blocks() {
        let mut img = checker(40, 20);
        let r = RedactRect { x: 0, y: 0, w: 40, h: 20, mode: RedactMode::Pixelate };
        assert_eq!(pixel_block(&r), 10);
        apply_rect(&mut img, &r);
        // Mỗi khối 10×10 chỉ còn một màu → chi tiết (chữ) bị xoá.
        let c = img.get_pixel(0, 0).0;
        for y in 0..10 {
            for x in 0..10 {
                assert_eq!(img.get_pixel(x, y).0, c);
            }
        }
    }

    #[test]
    fn rect_outside_or_past_edges_is_clipped() {
        let mut img = checker(10, 10);
        apply_rect(&mut img, &RedactRect { x: 8, y: 8, w: 50, h: 50, mode: RedactMode::Black });
        apply_rect(&mut img, &RedactRect { x: 20, y: 20, w: 5, h: 5, mode: RedactMode::Black });
        assert_eq!(img.get_pixel(9, 9).0, [17, 17, 17, 255]);
        assert_ne!(img.get_pixel(7, 7).0, [17, 17, 17, 255]);
    }

    #[test]
    fn scaled_rect_maps_to_preview() {
        let r = RedactRect { x: 100, y: 50, w: 200, h: 40, mode: RedactMode::Black };
        let s = r.scaled(0.5);
        assert_eq!((s.x, s.y, s.w, s.h), (50, 25, 100, 20));
    }
}
