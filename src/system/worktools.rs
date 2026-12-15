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
    window_state::with_settings(|cfg| {
        if !cfg.urgent_enabled {
            return None;
        }
        urgent_match(&cfg.urgent_keywords, &cfg.urgent_excludes, text)
    })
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

    /// Trạng thái chờ hiện tại: thread_id → (mốc bắt đầu chờ ms, đã quá hạn chưa).
    pub fn snapshot(&self, cfg: &ShellSettings, now_ms: i64) -> HashMap<String, (i64, bool)> {
        if !cfg.followup_enabled {
            return HashMap::new();
        }
        let limit = i64::from(cfg.followup_minutes.max(1)) * 60_000;
        self.pending
            .values()
            .map(|p| (p.thread_id.clone(), (p.since_ms, now_ms.saturating_sub(p.since_ms) >= limit)))
            .collect()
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

// ---------------------------------------------------------------------------
// 5. Tin @nhắc tôi trong nhóm
// ---------------------------------------------------------------------------

/// Tin có nhắc tới mình: đúng uid của mình hoặc `@All` (uid "-1").
pub fn mentions_me<'a>(uids: impl IntoIterator<Item = &'a str>, my_uid: &str) -> bool {
    let me = my_uid.trim();
    uids.into_iter().any(|u| {
        let u = u.trim();
        u == "-1" || (!me.is_empty() && u == me)
    })
}

static MENTIONS: OnceLock<Mutex<HashMap<String, (u32, i64)>>> = OnceLock::new();
/// Tăng mỗi khi trạng thái @nhắc đổi — danh sách hội thoại dùng để biết khi nào phải sắp lại.
static MENTION_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn mention_gen() -> u64 {
    MENTION_GEN.load(std::sync::atomic::Ordering::Relaxed)
}

fn mentions() -> &'static Mutex<HashMap<String, (u32, i64)>> {
    MENTIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ghi nhận 1 tin @nhắc mình trong hội thoại (đếm số lần + thời điểm mới nhất).
pub fn mention_on(thread_id: &str, ts_ms: i64) {
    if let Ok(mut m) = mentions().lock() {
        let e = m.entry(thread_id.to_string()).or_insert((0, 0));
        e.0 = e.0.saturating_add(1);
        e.1 = e.1.max(ts_ms);
        MENTION_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Xoá trạng thái @nhắc khi mở hội thoại hoặc mình đã nhắn vào đó.
pub fn mention_clear(thread_id: &str) {
    if let Ok(mut m) = mentions().lock() {
        if m.remove(thread_id).is_some() {
            MENTION_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Tra nhanh 1 hội thoại (dùng khi vẽ từng dòng danh sách — không clone cả bảng).
pub fn mention_for(thread_id: &str) -> Option<(u32, i64)> {
    mentions().lock().ok().and_then(|m| m.get(thread_id).copied())
}

/// thread_id → (số lần được @nhắc chưa xem, ts mới nhất).
pub fn mention_snapshot() -> HashMap<String, (u32, i64)> {
    mentions().lock().map(|m| m.clone()).unwrap_or_default()
}

/// Đưa các mục có @nhắc lên đầu (mới nhất trước), giữ nguyên thứ tự các mục còn lại.
pub fn lift_mentioned<T>(items: Vec<T>, id_of: impl Fn(&T) -> Option<&str>, ment: &HashMap<String, (u32, i64)>) -> Vec<T> {
    if ment.is_empty() {
        return items;
    }
    let (mut hit, rest): (Vec<T>, Vec<T>) = items
        .into_iter()
        .partition(|it| id_of(it).is_some_and(|id| ment.contains_key(id)));
    hit.sort_by_key(|it| std::cmp::Reverse(id_of(it).and_then(|id| ment.get(id)).map(|m| m.1).unwrap_or(0)));
    hit.extend(rest);
    hit
}

// ---------------------------------------------------------------------------
// 6. Thư mục chat + Ctrl+K chuyển nhanh
// ---------------------------------------------------------------------------

/// Chuẩn hoá để so khớp không dấu: NFC, chữ thường, bỏ dấu tiếng Việt, gộp khoảng trắng.
pub fn fold_vi(s: &str) -> String {
    let folded: String = norm(s)
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => 'e',
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => 'u',
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
            'đ' => 'd',
            other => other,
        })
        .collect();
    folded
}

/// Hội thoại `tid` (tên `name`) có thuộc thư mục không: thêm tay, hoặc tên khớp cụm và không bị loại.
pub fn folder_contains(f: &window_state::ChatFolder, tid: &str, name: &str) -> bool {
    if f.excluded.iter().any(|x| x == tid) {
        return false;
    }
    if f.tids.iter().any(|x| x == tid) {
        return true;
    }
    if f.keywords.is_empty() {
        return false;
    }
    // Đảm bảo tên + cụm đã có trong bộ đệm, rồi so trực tiếp trên bộ đệm (không cấp phát chuỗi).
    FOLD_CACHE.with(|c| {
        {
            let mut m = c.borrow_mut();
            if m.len() > 20_000 {
                m.clear();
            }
            for s in std::iter::once(name).chain(f.keywords.iter().map(|k| k.as_str())) {
                if !m.contains_key(s) {
                    m.insert(s.to_string(), fold_vi(s));
                }
            }
        }
        let m = c.borrow();
        let n = m.get(name).map(|s| s.as_str()).unwrap_or("");
        !n.is_empty()
            && f.keywords.iter().any(|k| {
                let k = m.get(k.as_str()).map(|s| s.as_str()).unwrap_or("");
                !k.is_empty() && n.contains(k)
            })
    })
}

/// Bật/tắt hội thoại trong thư mục (giữ quy tắc theo tên: bỏ ra = thêm vào danh sách loại trừ).
pub fn folder_toggle(f: &mut window_state::ChatFolder, tid: &str, name: &str) {
    if folder_contains(f, tid, name) {
        f.tids.retain(|x| x != tid);
        if folder_contains(f, tid, name) && !f.excluded.iter().any(|x| x == tid) {
            f.excluded.push(tid.to_string());
        }
    } else {
        f.excluded.retain(|x| x != tid);
        if !folder_contains(f, tid, name) {
            f.tids.push(tid.to_string());
        }
    }
}

/// Điểm khớp cho Ctrl+K (cao hơn = tốt hơn, `None` = không khớp). Ưu tiên khớp đầu tên,
/// đầu một từ, chữ cái đầu các từ ("bmp" → "BV Mỹ Phước"), rồi các ký tự theo thứ tự.
pub fn quick_match_score(query: &str, name: &str) -> Option<u32> {
    quick_match_score_folded(&fold_vi(query), name)
}

/// Như `quick_match_score` nhưng truy vấn đã `fold_vi` sẵn (gõ Ctrl+K: fold 1 lần cho cả danh sách)
/// và tên lấy từ bộ đệm.
pub fn quick_match_score_folded(q: &str, name: &str) -> Option<u32> {
    let q = q.to_string();
    if q.is_empty() {
        return Some(1);
    }
    let n = fold_vi_cached(name);
    if n.is_empty() {
        return None;
    }
    if n == q {
        return Some(1000);
    }
    if n.starts_with(&q) {
        return Some(800);
    }
    if n.contains(&format!(" {q}")) {
        return Some(600);
    }
    if n.contains(&q) {
        return Some(400);
    }
    let q_compact: String = q.chars().filter(|c| !c.is_whitespace()).collect();
    let initials: String = n.split(' ').filter_map(|w| w.chars().next()).collect();
    if q_compact.chars().count() >= 2 && initials.contains(&q_compact) {
        return Some(300);
    }
    // Các ký tự xuất hiện theo đúng thứ tự (vd "bvmp" → "BV Mỹ Phước").
    let mut it = n.chars();
    if q_compact.chars().all(|qc| it.any(|nc| nc == qc)) && q_compact.chars().count() >= 3 {
        return Some(100);
    }
    None
}

/// AllinOne · Cho danh sách hội thoại: nhóm nào đang chờ mình trả lời, đã quá hạn chưa.
/// Hiển thị không phụ thuộc giờ hành chính (giờ hành chính chỉ áp cho thông báo).
pub fn pending_snapshot() -> HashMap<String, (i64, bool)> {
    let cfg = window_state::settings();
    tracker()
        .lock()
        .map(|t| t.snapshot(&cfg, now_ms()))
        .unwrap_or_default()
}

thread_local! {
    /// Bản chụp "chờ trả lời" dùng chung cho cả khung hình vẽ danh sách, làm mới tối đa 1 lần/giây
    /// (trước đây mỗi dòng tự khoá + clone cài đặt → giật khi cuộn / nhấp nháy).
    static PENDING_CACHE: std::cell::RefCell<(i64, HashMap<String, (i64, bool)>)> =
        std::cell::RefCell::new((0, HashMap::new()));
    static FOLD_CACHE: std::cell::RefCell<HashMap<String, String>> =
        std::cell::RefCell::new(HashMap::new());
}

fn with_pending_cache<R>(f: impl FnOnce(&HashMap<String, (i64, bool)>) -> R) -> R {
    PENDING_CACHE.with(|c| {
        let now = now_ms();
        let mut c = c.borrow_mut();
        if now - c.0 > 1000 || now < c.0 {
            c.1 = pending_snapshot();
            c.0 = now;
        }
        f(&c.1)
    })
}

/// (bắt đầu chờ, đã quá hạn) của 1 hội thoại — bản đệm 1 giây.
pub fn pending_for(thread_id: &str) -> Option<(i64, bool)> {
    with_pending_cache(|m| m.get(thread_id).copied())
}

/// Có nhóm nào quá hạn chờ trả lời không (để bật nhịp nhấp nháy).
pub fn any_overdue() -> bool {
    with_pending_cache(|m| m.values().any(|v| v.1))
}

/// Nhịp nhấp nháy đỏ (đổi pha mỗi 700 ms) — vẽ lại theo đồng hồ thay vì hoạt ảnh 60 khung/giây.
pub fn blink_on() -> bool {
    (now_ms() / 700) % 2 == 0
}

/// `fold_vi` có đệm (tên hội thoại/cụm từ lặp lại mỗi lần vẽ danh sách).
pub fn fold_vi_cached(s: &str) -> String {
    FOLD_CACHE.with(|c| {
        if let Some(v) = c.borrow().get(s) {
            return v.clone();
        }
        let v = fold_vi(s);
        let mut m = c.borrow_mut();
        if m.len() > 20_000 {
            m.clear();
        }
        m.insert(s.to_string(), v.clone());
        v
    })
}

pub fn pending_count() -> usize {
    tracker().lock().map(|t| t.len()).unwrap_or(0)
}

/// "18 phút" / "2 giờ 05" tính từ `since_ms` tới hiện tại (dùng cho nhãn chờ trên danh sách).
pub fn waited_label(since_ms: i64) -> String {
    let m = (now_ms().saturating_sub(since_ms) / 60_000).max(0);
    if m < 60 {
        format!("{m}'")
    } else {
        format!("{}h{:02}", m / 60, m % 60)
    }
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

// ---------------------------------------------------------------------------
// 3. Mẫu trả lời nhanh (gõ `/` trong ô soạn tin)
// ---------------------------------------------------------------------------

/// Đoạn `/query` ở cuối bản nháp: `/` đứng đầu hoặc sau khoảng trắng, query ≤ 30 ký tự, không
/// xuống dòng, không bắt đầu bằng `-` (mã biểu cảm Zalo `/-heart`) và không chứa `/` (đường dẫn).
pub fn trailing_template_query(draft: &str) -> Option<(usize, &str)> {
    let slash = draft.rfind('/')?;
    if slash > 0 {
        let prev = draft[..slash].chars().last()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let q = &draft[slash + 1..];
    if q.contains('\n') || q.starts_with('-') || q.chars().count() > 30 {
        return None;
    }
    Some((slash, q))
}

/// Chỉ số các mẫu khớp truy vấn (rỗng = tất cả), giữ thứ tự cài đặt.
pub fn match_templates(templates: &[String], q: &str) -> Vec<usize> {
    let nq = norm(q);
    templates
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.trim().is_empty() && (nq.is_empty() || norm(t).contains(&nq)))
        .map(|(i, _)| i)
        .collect()
}

/// Giá trị điền vào biến của mẫu.
#[derive(Clone, Debug, Default)]
pub struct TemplateVars {
    /// Tên hội thoại (nhóm bệnh viện / người nhận).
    pub don_vi: String,
    /// Người gửi tin gần nhất (không phải mình) trong hội thoại.
    pub nguoi_gui: String,
    /// dd/mm/yyyy
    pub ngay: String,
    /// HH:MM
    pub gio: String,
    /// sáng / trưa / chiều / tối
    pub buoi: String,
}

impl TemplateVars {
    pub fn now(don_vi: &str, nguoi_gui: &str) -> Self {
        let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| {
            time::OffsetDateTime::now_utc()
                .to_offset(time::UtcOffset::from_hms(7, 0, 0).unwrap_or(time::UtcOffset::UTC))
        });
        let h = now.hour();
        let buoi = match h {
            5..=10 => "sáng",
            11..=12 => "trưa",
            13..=17 => "chiều",
            _ => "tối",
        };
        Self {
            don_vi: don_vi.trim().to_string(),
            nguoi_gui: nguoi_gui.trim().to_string(),
            ngay: format!("{:02}/{:02}/{}", now.day(), u8::from(now.month()), now.year()),
            gio: format!("{:02}:{:02}", h, now.minute()),
            buoi: buoi.to_string(),
        }
    }
}

/// Thay các biến `{đơn vị}`, `{người gửi}`, `{ngày}`, `{giờ}`, `{buổi}` (không phân biệt hoa
/// thường; nhận cả dạng không dấu `{don vi}`, `{ngay}`…). Biến lạ giữ nguyên.
pub fn expand_template(tpl: &str, v: &TemplateVars) -> String {
    let mut out = String::with_capacity(tpl.len() + 32);
    let mut rest = tpl;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let key = norm(&after[..close]);
        let val = match key.as_str() {
            "đơn vị" | "don vi" | "donvi" | "bệnh viện" | "benh vien" => Some(&v.don_vi),
            "người gửi" | "nguoi gui" | "tên" | "ten" => Some(&v.nguoi_gui),
            "ngày" | "ngay" => Some(&v.ngay),
            "giờ" | "gio" => Some(&v.gio),
            "buổi" | "buoi" => Some(&v.buoi),
            _ => None,
        };
        match val {
            Some(x) if !x.is_empty() => out.push_str(x),
            Some(_) => {}
            None => out.push_str(&rest[open..open + 1 + close + 1]),
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// 4. Thống kê cá nhân: số yêu cầu & thời gian phản hồi
// ---------------------------------------------------------------------------

/// Phản hồi chậm hơn ngưỡng này vẫn tính "đã trả lời" nhưng không đưa vào thời gian trung bình
/// (tránh một yêu cầu bỏ quên qua cuối tuần làm méo số liệu).
pub const STATS_MAX_RESP_MS: i64 = 48 * 60 * 60 * 1000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatBucket {
    pub key: String,
    pub requests: u32,
    pub answered: u32,
    /// Số phản hồi được tính vào trung bình (≤ 48 giờ).
    pub timed: u32,
    pub total_resp_ms: i64,
}

impl StatBucket {
    pub fn avg_resp_ms(&self) -> Option<i64> {
        (self.timed > 0).then(|| self.total_resp_ms / i64::from(self.timed))
    }
}

fn local_offset() -> time::UtcOffset {
    time::UtcOffset::current_local_offset()
        .unwrap_or_else(|_| time::UtcOffset::from_hms(7, 0, 0).unwrap_or(time::UtcOffset::UTC))
}

/// Khoá kỳ: tuần ISO `2026-W50` hoặc tháng `2026-12`.
pub fn period_key(ts_ms: i64, by_month: bool, off: time::UtcOffset) -> String {
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ts_ms.div_euclid(1000)) else {
        return String::from("?");
    };
    let d = dt.to_offset(off).date();
    if by_month {
        format!("{}-{:02}", d.year(), u8::from(d.month()))
    } else {
        let (y, w, _) = d.to_iso_week_date();
        format!("{y}-W{w:02}")
    }
}

/// Tính thống kê từ các dòng (thread_id, là tin của mình, ts) đã sắp theo hội thoại rồi thời gian.
///
/// Một **yêu cầu** bắt đầu từ tin của người khác khi đang không chờ; các tin tiếp theo của họ gộp
/// vào cùng yêu cầu. Tin đầu tiên của mình sau đó là **phản hồi** (thời gian = chênh lệch).
/// Trả về (theo hội thoại, theo kỳ) — kỳ sắp tăng dần, hội thoại sắp giảm dần theo số yêu cầu.
pub fn compute_stats(
    rows: &[(String, bool, i64)],
    include: impl Fn(&str) -> bool,
    by_month: bool,
) -> (Vec<StatBucket>, Vec<StatBucket>) {
    compute_stats_with_offset(rows, include, by_month, local_offset())
}

pub fn compute_stats_with_offset(
    rows: &[(String, bool, i64)],
    include: impl Fn(&str) -> bool,
    by_month: bool,
    off: time::UtcOffset,
) -> (Vec<StatBucket>, Vec<StatBucket>) {
    let mut threads: HashMap<String, StatBucket> = HashMap::new();
    let mut periods: HashMap<String, StatBucket> = HashMap::new();
    let mut cur_tid: Option<&str> = None;
    let mut pending: Option<i64> = None;
    for (tid, mine, ts) in rows {
        if cur_tid != Some(tid.as_str()) {
            cur_tid = Some(tid.as_str());
            pending = None;
        }
        if !include(tid) {
            continue;
        }
        if !*mine {
            if pending.is_none() {
                pending = Some(*ts);
                let pk = period_key(*ts, by_month, off);
                threads.entry(tid.clone()).or_insert_with(|| StatBucket { key: tid.clone(), ..Default::default() }).requests += 1;
                periods.entry(pk.clone()).or_insert_with(|| StatBucket { key: pk, ..Default::default() }).requests += 1;
            }
        } else if let Some(start) = pending.take() {
            let resp = ts.saturating_sub(start).max(0);
            let pk = period_key(start, by_month, off);
            for b in [
                threads.entry(tid.clone()).or_insert_with(|| StatBucket { key: tid.clone(), ..Default::default() }),
                periods.entry(pk.clone()).or_insert_with(|| StatBucket { key: pk.clone(), ..Default::default() }),
            ] {
                b.answered += 1;
                if resp <= STATS_MAX_RESP_MS {
                    b.timed += 1;
                    b.total_resp_ms += resp;
                }
            }
        }
    }
    let mut t: Vec<StatBucket> = threads.into_values().collect();
    t.sort_by(|a, b| b.requests.cmp(&a.requests).then_with(|| a.key.cmp(&b.key)));
    let mut p: Vec<StatBucket> = periods.into_values().collect();
    p.sort_by(|a, b| a.key.cmp(&b.key));
    (t, p)
}

/// "12 phút", "1 giờ 05", "2 ngày 3 giờ"
pub fn fmt_duration_vi(ms: i64) -> String {
    let m = (ms / 60_000).max(0);
    if m < 1 {
        return "< 1 phút".into();
    }
    if m < 60 {
        return format!("{m} phút");
    }
    let h = m / 60;
    if h < 24 {
        return format!("{h} giờ {:02}", m % 60);
    }
    format!("{} ngày {} giờ", h / 24, h % 24)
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
        let snap = t.snapshot(&cfg, t0 + 30 * 60_000);
        assert_eq!(snap.get("g1"), Some(&(t0, true)), "vẫn hiện đỏ trên danh sách tới khi mình trả lời");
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

    #[test]
    fn template_trigger_detects_slash_but_not_urls_or_emoticons() {
        assert_eq!(trailing_template_query("/"), Some((0, "")));
        // Vị trí tính theo byte UTF-8 ("ạ" = 3 byte) để cắt chuỗi `draft[..slash]` an toàn.
        assert_eq!(trailing_template_query("Dạ /xử lý"), Some((5, "xử lý")));
        assert_eq!(trailing_template_query("https://a.vn/b"), None);
        assert_eq!(trailing_template_query("/-heart"), None);
        assert_eq!(trailing_template_query("1/2"), None);
    }

    #[test]
    fn templates_filter_and_expand_variables() {
        let tpls = s(&["Dạ em đã nhận yêu cầu của {đơn vị}", "Xong lúc {giờ} ngày {Ngay}", ""]);
        assert_eq!(match_templates(&tpls, ""), vec![0, 1]);
        assert_eq!(match_templates(&tpls, "NHẬN"), vec![0]);
        let v = TemplateVars {
            don_vi: "BV Mỹ Phước".into(),
            nguoi_gui: "Lan".into(),
            ngay: "14/12/2026".into(),
            gio: "09:05".into(),
            buoi: "sáng".into(),
        };
        assert_eq!(expand_template(&tpls[0], &v), "Dạ em đã nhận yêu cầu của BV Mỹ Phước");
        assert_eq!(expand_template(&tpls[1], &v), "Xong lúc 09:05 ngày 14/12/2026");
        assert_eq!(expand_template("Chào {tên}, {lạ} {", &v), "Chào Lan, {lạ} {");
    }

    #[test]
    fn folders_match_by_keyword_manual_and_exclusion() {
        let mut f = window_state::ChatFolder {
            name: "BV".into(),
            keywords: vec!["Bệnh viện".into(), "BV".into()],
            ..Default::default()
        };
        assert!(folder_contains(&f, "g1", "Hỗ trợ HIS - Benh vien My Phuoc"));
        assert!(folder_contains(&f, "g2", "bv sài gòn bình dương"));
        assert!(!folder_contains(&f, "g3", "TTYT Thuận An"));
        folder_toggle(&mut f, "g3", "TTYT Thuận An");
        assert!(folder_contains(&f, "g3", "TTYT Thuận An"));
        folder_toggle(&mut f, "g2", "bv sài gòn bình dương");
        assert!(!folder_contains(&f, "g2", "bv sài gòn bình dương"));
        assert_eq!(f.excluded, vec!["g2".to_string()]);
        folder_toggle(&mut f, "g2", "bv sài gòn bình dương");
        assert!(folder_contains(&f, "g2", "bv sài gòn bình dương"));
        assert!(f.excluded.is_empty() && !f.tids.contains(&"g2".to_string()));
    }

    #[test]
    fn quick_match_prefers_prefix_word_initials() {
        let s = |q: &str, n: &str| quick_match_score(q, n);
        assert_eq!(s("bv", "BV Mỹ Phước"), Some(800));
        assert_eq!(s("my phuoc", "BV Mỹ Phước"), Some(600));
        assert_eq!(s("phuoc", "BVĐK Mỹ Phước"), Some(600));
        assert_eq!(s("ỹ ph", "BV Mỹ Phước"), Some(400));
        assert_eq!(s("bmp", "BV Mỹ Phước"), Some(300));
        assert_eq!(s("bvmp", "BV Mỹ Phước"), Some(100));
        assert_eq!(s("ttyta", "TTYT Thuận An"), Some(100));
        assert_eq!(s("xyz", "BV Mỹ Phước"), None);
        assert_eq!(s("", "Bất kỳ"), Some(1));
    }

    #[test]
    fn mentions_detect_me_or_all_and_lift_to_top() {
        assert!(mentions_me(["123", "456"], "456"));
        assert!(mentions_me(["-1"], "456"));
        assert!(!mentions_me(["123"], "456"));
        assert!(!mentions_me(["123"], ""));
        let mut ment = HashMap::new();
        ment.insert("g3".to_string(), (1u32, 50i64));
        ment.insert("g5".to_string(), (2u32, 90i64));
        let items = vec!["g1", "g2", "g3", "g4", "g5"];
        let out = lift_mentioned(items, |s| Some(*s), &ment);
        assert_eq!(out, vec!["g5", "g3", "g1", "g2", "g4"]);
    }

    #[test]
    fn stats_count_requests_and_response_times() {
        let off = time::UtcOffset::from_hms(7, 0, 0).unwrap();
        let base = 1_765_700_000_000i64; // giữa tháng 12/2025
        let min = 60_000;
        let rows = vec![
            ("g1".to_string(), false, base),
            ("g1".to_string(), false, base + min),          // gộp vào cùng yêu cầu
            ("g1".to_string(), true, base + 10 * min),       // phản hồi 10 phút
            ("g1".to_string(), false, base + 60 * min),      // yêu cầu 2
            ("g1".to_string(), true, base + 80 * min),       // phản hồi 20 phút
            ("g2".to_string(), false, base),                 // chưa trả lời
            ("fam".to_string(), false, base),                // bị loại
            ("fam".to_string(), true, base + min),
        ];
        let (t, p) = compute_stats_with_offset(&rows, |id| id != "fam", true, off);
        assert_eq!(t[0].key, "g1");
        assert_eq!((t[0].requests, t[0].answered), (2, 2));
        assert_eq!(t[0].avg_resp_ms(), Some(15 * min));
        assert_eq!((t[1].key.as_str(), t[1].requests, t[1].answered), ("g2", 1, 0));
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].requests, p[0].answered), (3, 2));
        assert_eq!(fmt_duration_vi(15 * min), "15 phút");
        assert_eq!(fmt_duration_vi(65 * min), "1 giờ 05");
    }
}
