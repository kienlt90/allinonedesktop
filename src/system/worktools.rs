//! AllinOne · Công cụ công việc (chạy hoàn toàn trên máy, không gọi thêm API Zalo):
//!
//! 1. **Từ khóa khẩn** — tin nhắn đến chứa từ khóa (vd "lỗi", "gấp", "treo máy") được báo
//!    nổi bật kể cả khi hội thoại đang tắt thông báo. Cụm loại trừ (vd "xin lỗi") được gỡ
//!    khỏi nội dung trước khi so khớp để tránh báo nhầm.
//! 2. **Cảnh báo chờ trả lời** — trong các nhóm được theo dõi (tên nhóm chứa "BV", "TTYT"…),
//!    nếu tin của người khác chưa được **mình** trả lời quá N phút thì nhắc một lần.
//!
//! Phần logic thuần (`urgent_match`, `FollowupTracker`) không phụ thuộc UI/hệ thống để test được.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use unicode_normalization::UnicodeNormalization;

use super::window_state::{self, ShellSettings};

/// Chuẩn hoá để so khớp tiếng Việt: NFC (gõ Unikey/Telex/macOS/điện thoại có thể ra NFD —
/// "ấ" = "a" + dấu mũ + dấu sắc rời) + chữ thường + gộp khoảng trắng.
pub fn norm(s: &str) -> String {
    let nfc: String = s.nfc().collect::<String>().to_lowercase();
    nfc.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// 1. Từ khóa khẩn
// ---------------------------------------------------------------------------

/// Trả về từ khóa khẩn đầu tiên khớp trong `text` (không phân biệt hoa thường, giữ dấu).
/// Các cụm trong `excludes` bị gỡ khỏi nội dung trước khi so khớp.
pub fn urgent_match(keywords: &[String], excludes: &[String], text: &str) -> Option<String> {
    if keywords.is_empty() || text.trim().is_empty() {
        return None;
    }
    let mut hay = norm(text);
    for ex in excludes {
        let ex = norm(ex);
        if !ex.is_empty() {
            hay = hay.replace(&ex, " ");
        }
    }
    keywords
        .iter()
        .map(|k| k.trim())
        .filter(|k| !k.is_empty())
        .find(|k| hay.contains(&norm(k)))
        .map(|k| k.to_string())
}

/// Tiện ích cho call-site: đọc settings hiện tại và so khớp.
pub fn urgent_keyword_for(text: &str) -> Option<String> {
    let cfg = window_state::settings();
    if !cfg.urgent_enabled {
        return None;
    }
    urgent_match(&cfg.urgent_keywords, &cfg.urgent_excludes, text)
}

// ---------------------------------------------------------------------------
// 2. Cảnh báo chờ trả lời
// ---------------------------------------------------------------------------

/// Tin nhắn cũ hơn ngưỡng này (vd lúc đồng bộ lại sau khi mở máy) không bắt đầu đếm giờ.
const MAX_BACKLOG_MS: i64 = 2 * 60 * 60 * 1000;
/// Chu kỳ quét của luồng nền.
const TICK_SECS: u64 = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub thread_id: String,
    pub thread_name: String,
    pub sender: String,
    pub preview: String,
    /// Thời điểm tin **đầu tiên** chưa được trả lời (ms).
    pub since_ms: i64,
    pub reminded: bool,
}

/// Nhóm có được theo dõi không: là nhóm, và tên chứa một cụm trong danh sách (rỗng = mọi nhóm).
pub fn is_watched(patterns: &[String], thread_name: &str, is_group: bool) -> bool {
    if !is_group {
        return false;
    }
    let pats: Vec<String> = patterns
        .iter()
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    if pats.is_empty() {
        return true;
    }
    let name = norm(thread_name);
    !name.is_empty() && pats.iter().any(|p| name.contains(&norm(p)))
}

#[derive(Default)]
pub struct FollowupTracker {
    pending: HashMap<String, Pending>,
}

impl FollowupTracker {
    /// Ghi nhận một tin nhắn (của mình hoặc người khác) trong hội thoại.
    #[allow(clippy::too_many_arguments)]
    pub fn on_message(
        &mut self,
        cfg: &ShellSettings,
        thread_id: &str,
        thread_name: &str,
        is_group: bool,
        mine: bool,
        sender: &str,
        preview: &str,
        ts_ms: i64,
        now_ms: i64,
    ) {
        if mine {
            // Mình đã trả lời → hết chờ.
            self.pending.remove(thread_id);
            return;
        }
        if !cfg.followup_enabled || !is_watched(&cfg.followup_name_patterns, thread_name, is_group)
        {
            return;
        }
        let ts = if ts_ms > 0 { ts_ms } else { now_ms };
        if now_ms.saturating_sub(ts) > MAX_BACKLOG_MS {
            return;
        }
        // Giữ mốc tin đầu tiên chưa trả lời; chỉ cập nhật tên/preview cho mới.
        let e = self.pending.entry(thread_id.to_string()).or_insert_with(|| Pending {
            thread_id: thread_id.to_string(),
            thread_name: thread_name.to_string(),
            sender: sender.to_string(),
            preview: preview.to_string(),
            since_ms: ts,
            reminded: false,
        });
        if !thread_name.trim().is_empty() {
            e.thread_name = thread_name.to_string();
        }
        if e.since_ms > ts {
            e.since_ms = ts;
        }
    }

    /// Lấy các hội thoại đã quá hạn và đánh dấu đã nhắc (mỗi lượt chờ chỉ nhắc 1 lần).
    pub fn take_overdue(&mut self, cfg: &ShellSettings, now_ms: i64) -> Vec<Pending> {
        if !cfg.followup_enabled {
            return Vec::new();
        }
        let limit = i64::from(cfg.followup_minutes.max(1)) * 60_000;
        let mut out = Vec::new();
        for p in self.pending.values_mut() {
            if !p.reminded && now_ms.saturating_sub(p.since_ms) >= limit {
                p.reminded = true;
                out.push(p.clone());
            }
        }
        out.sort_by_key(|p| p.since_ms);
        out
    }

    /// Bỏ các mục rất cũ (đã nhắc từ lâu) cho gọn bộ nhớ.
    pub fn prune(&mut self, now_ms: i64) {
        self.pending
            .retain(|_, p| now_ms.saturating_sub(p.since_ms) < 24 * 60 * 60 * 1000);
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }
}

/// Giờ hành chính: Thứ 2–Thứ 6, 7:00–18:00 theo giờ máy. Không đọc được giờ địa phương → coi là trong giờ.
pub fn in_office_hours() -> bool {
    let Ok(now) = time::OffsetDateTime::now_local() else {
        return true;
    };
    let wd = now.weekday();
    let weekend = matches!(wd, time::Weekday::Saturday | time::Weekday::Sunday);
    let h = now.hour();
    !weekend && (7..18).contains(&h)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

static TRACKER: OnceLock<Mutex<FollowupTracker>> = OnceLock::new();
static TICKER: OnceLock<()> = OnceLock::new();

fn tracker() -> &'static Mutex<FollowupTracker> {
    TRACKER.get_or_init(|| Mutex::new(FollowupTracker::default()))
}

/// Gọi từ event pump cho **mọi** tin nhắn realtime (kể cả tin của mình).
pub fn followup_on_message(
    thread_id: &str,
    thread_name: &str,
    is_group: bool,
    mine: bool,
    sender: &str,
    preview: &str,
    ts_ms: i64,
) {
    ensure_ticker();
    let cfg = window_state::settings();
    if let Ok(mut t) = tracker().lock() {
        t.on_message(
            &cfg,
            thread_id,
            thread_name,
            is_group,
            mine,
            sender,
            preview,
            ts_ms,
            now_ms(),
        );
    }
}

fn ensure_ticker() {
    TICKER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("allinone-followup".into())
            .spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(TICK_SECS));
                tick();
            });
    });
}

fn tick() {
    let cfg = window_state::settings();
    if !cfg.followup_enabled {
        return;
    }
    if cfg.followup_office_hours && !in_office_hours() {
        return;
    }
    let now = now_ms();
    let overdue = {
        let Ok(mut t) = tracker().lock() else { return };
        t.prune(now);
        t.take_overdue(&cfg, now)
    };
    if overdue.is_empty() {
        return;
    }
    let lang = crate::i18n::Lang::from_code(&cfg.lang);
    let mins = cfg.followup_minutes;
    if overdue.len() == 1 {
        let p = &overdue[0];
        let waited = (now.saturating_sub(p.since_ms) / 60_000).max(i64::from(mins));
        let title = if lang.is_en() {
            format!("⏳ No reply for {waited} min · {}", p.thread_name)
        } else {
            format!("⏳ Chưa trả lời {waited} phút · {}", p.thread_name)
        };
        let body = if cfg.notify_hide_preview || p.preview.trim().is_empty() {
            crate::i18n::t(lang, "Có tin nhắn đang chờ bạn phản hồi", "A message is waiting for your reply")
                .to_string()
        } else if p.sender.trim().is_empty() {
            p.preview.clone()
        } else {
            format!("{}: {}", p.sender, p.preview)
        };
        super::notification::show_custom(title, body, p.thread_id.clone());
    } else {
        let title = if lang.is_en() {
            format!("⏳ {} groups waiting for your reply", overdue.len())
        } else {
            format!("⏳ {} nhóm đang chờ bạn trả lời", overdue.len())
        };
        let names: Vec<String> = overdue.iter().take(4).map(|p| p.thread_name.clone()).collect();
        let mut body = names.join(" · ");
        if overdue.len() > 4 {
            body.push_str(&format!(" (+{})", overdue.len() - 4));
        }
        super::notification::show_custom(title, body, overdue[0].thread_id.clone());
    }
    super::sound::play_notification_sound();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn urgent_matches_keywords_case_insensitive_with_diacritics() {
        let kw = s(&["lỗi", "gấp", "không vào được", "treo máy"]);
        let ex = s(&["xin lỗi"]);
        assert_eq!(urgent_match(&kw, &ex, "HIS báo LỖI khi in phiếu"), Some("lỗi".into()));
        assert_eq!(urgent_match(&kw, &ex, "Anh hỗ trợ gấp giúp em"), Some("gấp".into()));
        assert_eq!(
            urgent_match(&kw, &ex, "Máy khoa xét nghiệm không vào được LIS"),
            Some("không vào được".into())
        );
        assert_eq!(urgent_match(&kw, &ex, "PC phòng khám bị treo máy"), Some("treo máy".into()));
    }

    #[test]
    fn urgent_ignores_excluded_phrases_and_other_diacritics() {
        let kw = s(&["lỗi", "gấp"]);
        let ex = s(&["xin lỗi"]);
        assert_eq!(urgent_match(&kw, &ex, "Xin lỗi anh, em gửi nhầm file"), None);
        // "lời" / "lối" / "gập" khác dấu → không khớp.
        assert_eq!(urgent_match(&kw, &ex, "Cảm ơn lời góp ý, lối đi bên trái, gập lại"), None);
        // Vẫn bắt khi câu có cả "xin lỗi" lẫn lỗi thật.
        assert_eq!(urgent_match(&kw, &ex, "Xin lỗi làm phiền, HIS đang lỗi"), Some("lỗi".into()));
    }

    #[test]
    fn urgent_matches_decomposed_unicode_from_other_keyboards() {
        let kw = s(&["gấp", "treo máy"]);
        // "gấp" dạng NFD: g + a + U+0302 (mũ) + U+0301 (sắc) + p
        let nfd = "Anh ơi g\u{0061}\u{0302}\u{0301}p nhé";
        assert_eq!(urgent_match(&kw, &[], nfd), Some("gấp".into()));
        assert_eq!(urgent_match(&kw, &[], "PC   TREO    MÁY rồi"), Some("treo máy".into()));
    }

    #[test]
    fn watched_groups_follow_name_patterns() {
        let pats = s(&["BV", "TTYT"]);
        assert!(is_watched(&pats, "Hỗ trợ HIS - BV Mỹ Phước", true));
        assert!(is_watched(&pats, "ttyt bàu bàng", true));
        assert!(!is_watched(&pats, "Gia đình", true));
        assert!(!is_watched(&pats, "BV Mỹ Phước", false));
        assert!(is_watched(&[], "Gia đình", true));
    }

    #[test]
    fn followup_reminds_once_and_clears_on_my_reply() {
        let mut cfg = ShellSettings::default();
        cfg.followup_minutes = 15;
        cfg.followup_name_patterns = s(&["BV"]);
        let mut t = FollowupTracker::default();
        let t0 = 1_000_000_000_000;
        t.on_message(&cfg, "g1", "BV A", true, false, "Lan", "HIS lỗi", t0, t0);
        t.on_message(&cfg, "g1", "BV A", true, false, "Hùng", "Có ai không", t0 + 60_000, t0 + 60_000);
        assert!(t.take_overdue(&cfg, t0 + 14 * 60_000).is_empty());
        let due = t.take_overdue(&cfg, t0 + 15 * 60_000);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].since_ms, t0, "đếm từ tin đầu tiên chưa trả lời");
        assert!(t.take_overdue(&cfg, t0 + 30 * 60_000).is_empty(), "chỉ nhắc 1 lần");
        t.on_message(&cfg, "g1", "BV A", true, true, "", "", t0 + 31 * 60_000, t0 + 31 * 60_000);
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn followup_skips_unwatched_and_old_backlog() {
        let mut cfg = ShellSettings::default();
        cfg.followup_name_patterns = s(&["BV"]);
        let mut t = FollowupTracker::default();
        let now = 1_000_000_000_000;
        t.on_message(&cfg, "g2", "Gia đình", true, false, "Mẹ", "Ăn cơm", now, now);
        t.on_message(&cfg, "g3", "BV B", true, false, "A", "cũ", now - 3 * 60 * 60 * 1000, now);
        assert_eq!(t.len(), 0);
        cfg.followup_enabled = false;
        t.on_message(&cfg, "g4", "BV C", true, false, "A", "x", now, now);
        assert_eq!(t.len(), 0);
    }
}
