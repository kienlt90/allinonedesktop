//! AllinOne · Chụp màn hình bằng công cụ có sẵn của hệ điều hành (không thêm dependency nặng):
//!
//! - **Windows 10/11**: mở lớp cắt màn hình của Windows (`ms-screenclip:`, giống Win+Shift+S),
//!   chờ clipboard đổi (GetClipboardSequenceNumber) rồi đọc ảnh bằng `read_clipboard_media`.
//! - **macOS**: `screencapture -i -x <file>` — kéo chọn vùng, Space để chụp 1 cửa sổ, Esc để huỷ.
//! - Hệ điều hành khác: báo chưa hỗ trợ.
//!
//! Hàm `capture_interactive` **chặn** tới khi người dùng chụp xong/huỷ → luôn gọi trong
//! `tokio::task::spawn_blocking`.

/// Kết quả chụp: `Ok(Some(path))` ảnh PNG đã lưu, `Ok(None)` người dùng huỷ/hết giờ.
pub fn capture_interactive() -> Result<Option<String>, String> {
    imp::capture()
}

#[cfg(any(target_os = "macos", test))]
fn shot_path() -> Result<std::path::PathBuf, String> {
    let dir = std::env::temp_dir().join("allinone-shot");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Ok(dir.join(format!("chup-man-hinh-{ts}.png")))
}

#[cfg(target_os = "macos")]
mod imp {
    pub fn capture() -> Result<Option<String>, String> {
        let path = super::shot_path()?;
        let status = std::process::Command::new("/usr/sbin/screencapture")
            .arg("-i")
            .arg("-x")
            .arg(&path)
            .status()
            .map_err(|e| format!("Không chạy được screencapture: {e}"))?;
        let ok = path.metadata().map(|m| m.len() > 0).unwrap_or(false);
        if ok {
            Ok(Some(path.to_string_lossy().to_string()))
        } else if status.success() {
            Ok(None)
        } else {
            Err("macOS chưa cho phép ghi màn hình: vào Cài đặt hệ thống → Quyền riêng tư & Bảo mật → Ghi màn hình → bật AllinOne".into())
        }
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;

    /// Thời gian tối đa chờ người dùng cắt màn hình.
    const WAIT: Duration = Duration::from_secs(120);

    pub fn capture() -> Result<Option<String>, String> {
        let seq0 = unsafe { GetClipboardSequenceNumber() };
        std::process::Command::new("explorer.exe")
            .arg("ms-screenclip:")
            .spawn()
            .map_err(|e| format!("Không mở được công cụ cắt màn hình của Windows: {e}"))?;
        let start = Instant::now();
        while start.elapsed() < WAIT {
            std::thread::sleep(Duration::from_millis(250));
            let seq = unsafe { GetClipboardSequenceNumber() };
            if seq == seq0 {
                continue;
            }
            // Clipboard vừa đổi: đợi Windows ghi xong dữ liệu ảnh rồi đọc.
            for _ in 0..8 {
                std::thread::sleep(Duration::from_millis(250));
                if let Some(paths) = crate::app::read_clipboard_media() {
                    if let Some(img) = paths.into_iter().find(|p| is_image_path(p)) {
                        return Ok(Some(img));
                    }
                }
            }
            return Ok(None);
        }
        Ok(None)
    }

    fn is_image_path(p: &str) -> bool {
        let l = p.to_ascii_lowercase();
        [".png", ".jpg", ".jpeg", ".bmp", ".webp"]
            .iter()
            .any(|e| l.ends_with(e))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    pub fn capture() -> Result<Option<String>, String> {
        Err("Chụp màn hình hiện chỉ hỗ trợ Windows và macOS".into())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn shot_path_is_png_in_temp() {
        let p = super::shot_path().unwrap();
        assert!(p.to_string_lossy().ends_with(".png"));
        assert!(p.starts_with(std::env::temp_dir()));
    }
}
