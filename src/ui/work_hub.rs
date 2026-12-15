//! AllinOne · "Công việc": **Kho file theo đơn vị** + **Thống kê cá nhân**.
//!
//! Mọi số liệu đọc từ cơ sở dữ liệu tin nhắn trên máy (không gọi thêm API Zalo):
//! - Kho file: toàn bộ tệp Excel/PDF/Word/XML… trong mọi hội thoại, lọc theo đơn vị (tên nhóm),
//!   loại tệp, khoảng ngày, tệp nhận/gửi; mở hoặc tải về, nhảy tới hội thoại.
//! - Thống kê: số yêu cầu theo từng đơn vị và thời gian phản hồi trung bình theo tuần/tháng.
//!   Một **yêu cầu** = tin của người khác khi đang không chờ; **phản hồi** = tin đầu tiên của
//!   mình sau đó (phản hồi > 48 giờ không tính vào trung bình).

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, AsyncApp, Context, Entity, FontWeight, SharedString, Window, div, px};

use crate::api::{self, HubFile};
use crate::app::{AppStore, chat_actions, spawn_bg};
use crate::i18n::{Lang, t};
use crate::system::worktools::{self, StatBucket};
use crate::ui::common::modal_backdrop;
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hex, hexa, palette};

const FILE_LIMIT: usize = 5000;
const STATS_DAYS: i64 = 180;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FileType {
    All,
    Excel,
    Pdf,
    Word,
    Xml,
    Other,
}

impl FileType {
    fn of_ext(ext: &str) -> FileType {
        match ext.trim_start_matches('.').to_ascii_lowercase().as_str() {
            "xls" | "xlsx" | "xlsm" | "csv" | "ods" => FileType::Excel,
            "pdf" => FileType::Pdf,
            "doc" | "docx" | "odt" | "rtf" => FileType::Word,
            "xml" => FileType::Xml,
            _ => FileType::Other,
        }
    }

    fn label(self, lang: Lang) -> &'static str {
        match self {
            FileType::All => t(lang, "Tất cả", "All"),
            FileType::Excel => "Excel",
            FileType::Pdf => "PDF",
            FileType::Word => "Word",
            FileType::Xml => "XML",
            FileType::Other => t(lang, "Khác", "Other"),
        }
    }
}

fn file_ext(f: &api::MediaFile) -> String {
    if !f.ext.trim().is_empty() {
        return f.ext.trim().trim_start_matches('.').to_ascii_lowercase();
    }
    f.title
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn fmt_size(b: i64) -> String {
    let b = b.max(0) as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else if b > 0.0 {
        format!("{b:.0} B")
    } else {
        String::new()
    }
}

fn fmt_date(ts_ms: i64) -> String {
    let off = time::UtcOffset::current_local_offset()
        .unwrap_or_else(|_| time::UtcOffset::from_hms(7, 0, 0).unwrap_or(time::UtcOffset::UTC));
    time::OffsetDateTime::from_unix_timestamp(ts_ms.div_euclid(1000))
        .map(|d| {
            let d = d.to_offset(off);
            format!("{:02}/{:02}/{} {:02}:{:02}", d.day(), u8::from(d.month()), d.year(), d.hour(), d.minute())
        })
        .unwrap_or_default()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub struct WorkHubView {
    store: Entity<AppStore>,
    open_gen: u64,
    loaded_gen: u64,
    loading: bool,
    files: Vec<HubFile>,
    activity: Vec<(String, bool, i64)>,
    names: HashMap<String, (String, bool)>,
    // Bộ lọc kho file
    unit: Option<String>,
    ftype: FileType,
    days: Option<i64>,
    include_mine: bool,
    // Thống kê
    by_month: bool,
    watched_only: bool,
    /// Bộ đệm kết quả thống kê: (by_month, watched_only, số dòng, số mẫu theo dõi) → kết quả.
    stats_cache: Option<((bool, bool, usize, usize), (Vec<StatBucket>, Vec<StatBucket>))>,
}

impl WorkHubView {
    pub fn new(store: Entity<AppStore>, _cx: &mut Context<Self>) -> Self {
        Self {
            store,
            open_gen: 0,
            loaded_gen: u64::MAX,
            loading: false,
            files: Vec::new(),
            activity: Vec::new(),
            names: HashMap::new(),
            unit: None,
            ftype: FileType::All,
            days: Some(90),
            include_mine: false,
            by_month: false,
            stats_cache: None,
            watched_only: true,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.work_hub_tab = None;
            cx.notify();
        });
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.open_gen = self.open_gen.wrapping_add(1);
        let gen = self.open_gen;
        self.loaded_gen = gen;
        let known: HashMap<String, (String, bool)> = self
            .store
            .read(cx)
            .threads
            .iter()
            .map(|t| (t.id.clone(), (t.name.clone(), t.group)))
            .collect();
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let since = now_ms() - STATS_DAYS * 24 * 3600 * 1000;
            let res = spawn_bg(async move {
                let files = api::all_files(FILE_LIMIT).await;
                let activity = api::activity_rows(since).await;
                let mut names = known;
                let mut missing: Vec<String> = files.iter().map(|f| f.thread_id.clone()).collect();
                missing.extend(activity.iter().map(|a| a.0.clone()));
                missing.sort();
                missing.dedup();
                for id in missing {
                    if !names.contains_key(&id) {
                        let n = api::thread_name_from_db(&id).unwrap_or_default();
                        names.insert(id, (n, false));
                    }
                }
                (files, activity, names)
            })
            .await;
            let _ = this.update(cx, |v, cx| {
                if v.open_gen != gen {
                    return;
                }
                v.loading = false;
                if let Ok((files, activity, names)) = res {
                    v.files = files;
                    v.activity = activity;
                    v.stats_cache = None;
                    v.names = names;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn name_of(&self, tid: &str) -> String {
        self.names
            .get(tid)
            .map(|n| n.0.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| tid.to_string())
    }

    fn filtered_files(&self) -> Vec<&HubFile> {
        let cutoff = self.days.map(|d| now_ms() - d * 24 * 3600 * 1000);
        self.files
            .iter()
            .filter(|f| self.include_mine || !f.mine)
            .filter(|f| self.unit.as_deref().is_none_or(|u| u == f.thread_id))
            .filter(|f| self.ftype == FileType::All || FileType::of_ext(&file_ext(&f.file)) == self.ftype)
            .filter(|f| cutoff.is_none_or(|c| f.file.ts >= c))
            .collect()
    }
}

fn chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(gpui::ElementId::Name(id.into()))
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if active { pal.accent } else { pal.border })
        .bg(if active { pal.accent_soft } else { pal.surface })
        .text_size(px(12.0))
        .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
        .text_color(if active { pal.accent_fg } else { pal.text2 })
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.border_color(pal.border_strong))
        .on_click(on_click)
        .child(label.into())
        .into_any_element()
}

impl Render for WorkHubView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (tab, lang, pal, patterns) = {
            let s = self.store.read(cx);
            (
                s.work_hub_tab,
                s.lang(),
                palette(&s.shell_settings.theme),
                s.shell_settings.followup_name_patterns.clone(),
            )
        };
        let Some(tab) = tab else {
            self.loaded_gen = u64::MAX;
            return div().into_any_element();
        };
        if self.loaded_gen == u64::MAX && !self.loading {
            self.reload(cx);
        }

        // ---- Đầu modal ----
        let mut tabs = div().flex().items_center().gap(px(6.0));
        for (i, vi, en, ic) in [
            (0u8, "Kho file", "File hub", IconKind::Folder),
            (1u8, "Thống kê", "Statistics", IconKind::PieChart),
        ] {
            let active = tab == i;
            let st = self.store.clone();
            tabs = tabs.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("wh-tab-{i}"))))
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(9.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .bg(if active { pal.accent_soft } else { gpui::transparent_black() })
                    .text_color(if active { pal.accent_fg } else { pal.text2 })
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        st.update(cx, |s, cx| {
                            s.work_hub_tab = Some(i);
                            cx.notify();
                        });
                    })
                    .child(icon(ic, 14.0, if active { pal.accent_fg } else { pal.muted }))
                    .child(t(lang, vi, en)),
            );
        }
        let header = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(18.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(t(lang, "Công việc", "Work")),
            )
            .child(tabs)
            .child(div().flex_1())
            .child(
                div()
                    .id("wh-reload")
                    .size(px(30.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
                    .child(icon(IconKind::RotateCw, 14.0, pal.muted)),
            )
            .child(
                div()
                    .id("wh-close")
                    .size(px(30.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                    .child(icon(IconKind::Close, 14.0, pal.muted)),
            );

        let body = if self.loading && self.files.is_empty() && self.activity.is_empty() {
            div()
                .p(px(40.0))
                .text_color(pal.muted)
                .text_size(px(13.0))
                .child(t(lang, "Đang đọc dữ liệu trên máy…", "Reading local data…"))
                .into_any_element()
        } else if tab == 0 {
            self.render_files(lang, pal, cx)
        } else {
            self.render_stats(lang, pal, &patterns, cx)
        };

        let card = div()
            .w(px(980.0))
            .max_w_full()
            .h(px(640.0))
            .max_h_full()
            .rounded(px(16.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(header)
            .child(body);

        let view = cx.entity().downgrade();
        modal_backdrop(
            "work-hub-backdrop",
            pal,
            move |_, cx| {
                let _ = view.update(cx, |this, cx| this.close(cx));
            },
            card,
        )
    }
}

impl WorkHubView {
    fn render_files(&mut self, lang: Lang, pal: Palette, cx: &mut Context<Self>) -> AnyElement {
        // Danh sách đơn vị có tệp, sắp theo số tệp.
        let mut per_unit: HashMap<&str, usize> = HashMap::new();
        for f in self.files.iter().filter(|f| self.include_mine || !f.mine) {
            *per_unit.entry(f.thread_id.as_str()).or_default() += 1;
        }
        let mut units: Vec<(String, String, usize)> = per_unit
            .into_iter()
            .map(|(id, n)| (id.to_string(), self.name_of(id), n))
            .collect();
        units.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));

        let mut unit_list = div()
            .id("wh-units")
            .w(px(250.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(pal.border)
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(2.0));
        let total: usize = units.iter().map(|u| u.2).sum();
        let all_active = self.unit.is_none();
        unit_list = unit_list.child(
            div()
                .id("wh-unit-all")
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .flex()
                .justify_between()
                .bg(if all_active { pal.accent_soft } else { gpui::transparent_black() })
                .text_color(if all_active { pal.accent_fg } else { pal.text })
                .text_size(px(12.5))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.unit = None;
                    cx.notify();
                }))
                .child(t(lang, "Tất cả đơn vị", "All chats"))
                .child(total.to_string()),
        );
        for (idx, (id, name, n)) in units.into_iter().enumerate().take(300) {
            let active = self.unit.as_deref() == Some(id.as_str());
            let id2 = id.clone();
            unit_list = unit_list.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("wh-unit-{idx}"))))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .flex()
                    .gap(px(6.0))
                    .bg(if active { pal.accent_soft } else { gpui::transparent_black() })
                    .text_color(if active { pal.accent_fg } else { pal.text })
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.unit = Some(id2.clone());
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(div().text_color(pal.muted).child(n.to_string())),
            );
        }

        // Bộ lọc
        let mut type_row = div().flex().flex_wrap().items_center().gap(px(6.0));
        for ft in [FileType::All, FileType::Excel, FileType::Pdf, FileType::Word, FileType::Xml, FileType::Other] {
            type_row = type_row.child(chip(
                format!("wh-ft-{ft:?}"),
                ft.label(lang),
                self.ftype == ft,
                pal,
                cx.listener(move |this, _, _, cx| {
                    this.ftype = ft;
                    cx.notify();
                }),
            ));
        }
        let mut date_row = div().flex().flex_wrap().items_center().gap(px(6.0));
        for (d, vi, en) in [
            (Some(7i64), "7 ngày", "7 days"),
            (Some(30), "30 ngày", "30 days"),
            (Some(90), "90 ngày", "90 days"),
            (Some(365), "1 năm", "1 year"),
            (None, "Tất cả", "All time"),
        ] {
            date_row = date_row.child(chip(
                format!("wh-days-{}", d.unwrap_or(0)),
                t(lang, vi, en),
                self.days == d,
                pal,
                cx.listener(move |this, _, _, cx| {
                    this.days = d;
                    cx.notify();
                }),
            ));
        }
        let include_mine = self.include_mine;
        date_row = date_row.child(div().w(px(10.0))).child(chip(
            "wh-mine",
            t(lang, "Gồm cả tệp mình gửi", "Include files I sent"),
            include_mine,
            pal,
            cx.listener(|this, _, _, cx| {
                this.include_mine = !this.include_mine;
                cx.notify();
            }),
        ));

        let files = self.filtered_files();
        let count = files.len();
        let mut list = div()
            .id("wh-files")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        if files.is_empty() {
            list = list.child(
                div()
                    .p(px(30.0))
                    .text_color(pal.muted)
                    .text_size(px(13.0))
                    .child(t(
                        lang,
                        "Không có tệp phù hợp bộ lọc. Lưu ý: chỉ có tệp của các hội thoại đã đồng bộ về máy này.",
                        "No files match. Only chats synced to this computer are included.",
                    )),
            );
        }
        for (i, f) in files.into_iter().enumerate().take(500) {
            let ext = file_ext(&f.file);
            let ft = FileType::of_ext(&ext);
            let badge_col = match ft {
                FileType::Excel => 0x1d7a45,
                FileType::Pdf => 0xd93025,
                FileType::Word => 0x2b5fd9,
                FileType::Xml => 0x8a4dd6,
                _ => 0x6b7280,
            };
            let store_open = self.store.clone();
            let (href, title, local) = (f.file.href.clone(), f.file.title.clone(), f.file.local_path.clone());
            let store_dl = self.store.clone();
            let (href2, title2, local2) = (href.clone(), title.clone(), local.clone());
            let store_go = self.store.clone();
            let tid = f.thread_id.clone();
            let view_go = cx.entity().downgrade();
            list = list.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("wh-f-{i}"))))
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .hover(move |s| s.bg(pal.surface2))
                    .child(
                        div()
                            .w(px(42.0))
                            .flex_shrink_0()
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(hexa(badge_col, 1.0))
                            .text_color(hex(0xffffff))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::BOLD)
                            .flex()
                            .justify_center()
                            .child(if ext.is_empty() { "FILE".to_string() } else { ext.to_uppercase() }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(f.file.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(format!(
                                        "{} · {} · {}{}",
                                        self.name_of(&f.thread_id),
                                        fmt_date(f.file.ts),
                                        fmt_size(f.file.size),
                                        if f.mine { t(lang, " · mình gửi", " · sent by me") } else { "" }
                                    )),
                            ),
                    )
                    .child(chip(
                        format!("wh-open-{i}"),
                        if local.is_empty() { t(lang, "Tải & mở", "Download & open") } else { t(lang, "Mở", "Open") },
                        false,
                        pal,
                        move |_, _, cx| {
                            chat_actions::open_or_download_file(
                                store_open.clone(),
                                href.clone(),
                                title.clone(),
                                local.clone(),
                                true,
                                cx,
                            );
                        },
                    ))
                    .child(chip(
                        format!("wh-save-{i}"),
                        t(lang, "Lưu…", "Save…"),
                        false,
                        pal,
                        move |_, _, cx| {
                            chat_actions::open_or_download_file(
                                store_dl.clone(),
                                href2.clone(),
                                title2.clone(),
                                local2.clone(),
                                false,
                                cx,
                            );
                        },
                    ))
                    .child(chip(
                        format!("wh-go-{i}"),
                        t(lang, "Tới chat", "Go to chat"),
                        false,
                        pal,
                        move |_, _, cx| {
                            chat_actions::select_thread(store_go.clone(), tid.clone(), cx);
                            let _ = view_go.update(cx, |this, cx| this.close(cx));
                        },
                    )),
            );
        }

        let right = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .child(type_row)
                    .child(date_row)
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(pal.muted)
                            .child(if lang.is_en() {
                                format!("{count} file(s){}", if count > 500 { " · showing 500 newest" } else { "" })
                            } else {
                                format!("{count} tệp{}", if count > 500 { " · hiện 500 tệp mới nhất" } else { "" })
                            }),
                    ),
            )
            .child(list);

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(unit_list)
            .child(right)
            .into_any_element()
    }

    fn render_stats(
        &mut self,
        lang: Lang,
        pal: Palette,
        patterns: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let names = &self.names;
        let watched_only = self.watched_only;
        // Chế độ "chỉ nhóm theo dõi": dùng cùng danh sách cụm tên của Cảnh báo chờ trả lời.
        let include = |tid: &str| {
            if !watched_only {
                return true;
            }
            let name = names.get(tid).map(|n| n.0.as_str()).unwrap_or("");
            worktools::is_watched(patterns, name, true)
        };
        let key = (self.by_month, watched_only, self.activity.len(), patterns.len());
        let (threads, periods) = match self.stats_cache.as_ref().filter(|(k, _)| *k == key) {
            Some((_, v)) => v.clone(),
            None => {
                let v = worktools::compute_stats(&self.activity, include, self.by_month);
                self.stats_cache = Some((key, v.clone()));
                v
            }
        };
        let tot = threads.iter().fold(StatBucket::default(), |mut acc, b| {
            acc.requests += b.requests;
            acc.answered += b.answered;
            acc.timed += b.timed;
            acc.total_resp_ms += b.total_resp_ms;
            acc
        });

        let mut ctrl = div().flex().flex_wrap().items_center().gap(px(6.0));
        ctrl = ctrl
            .child(chip("wh-st-week", t(lang, "Theo tuần", "Weekly"), !self.by_month, pal, cx.listener(|this, _, _, cx| {
                this.by_month = false;
                cx.notify();
            })))
            .child(chip("wh-st-month", t(lang, "Theo tháng", "Monthly"), self.by_month, pal, cx.listener(|this, _, _, cx| {
                this.by_month = true;
                cx.notify();
            })))
            .child(div().w(px(12.0)))
            .child(chip(
                "wh-st-watched",
                t(lang, "Chỉ nhóm theo dõi (BV, TTYT…)", "Watched groups only"),
                self.watched_only,
                pal,
                cx.listener(|this, _, _, cx| {
                    this.watched_only = true;
                    cx.notify();
                }),
            ))
            .child(chip("wh-st-all", t(lang, "Mọi hội thoại", "All chats"), !self.watched_only, pal, cx.listener(|this, _, _, cx| {
                this.watched_only = false;
                cx.notify();
            })));

        let kpi = |label: &'static str, value: String| {
            div()
                .flex_1()
                .p(px(12.0))
                .rounded(px(12.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().text_size(px(11.5)).text_color(pal.muted).child(label))
                .child(div().text_size(px(22.0)).font_weight(FontWeight::BOLD).text_color(pal.text).child(value))
        };
        let rate = if tot.requests > 0 {
            format!("{}%", (tot.answered * 100) / tot.requests)
        } else {
            "–".into()
        };
        let kpis = div()
            .flex()
            .gap(px(10.0))
            .child(kpi(t(lang, "Yêu cầu (180 ngày)", "Requests (180 days)"), tot.requests.to_string()))
            .child(kpi(t(lang, "Đã phản hồi", "Answered"), rate))
            .child(kpi(
                t(lang, "Phản hồi trung bình", "Average response"),
                tot.avg_resp_ms().map(worktools::fmt_duration_vi).unwrap_or_else(|| "–".into()),
            ))
            .child(kpi(t(lang, "Số đơn vị", "Chats"), threads.len().to_string()));

        // Biểu đồ cột theo kỳ (12 kỳ gần nhất): chiều cao = số yêu cầu, nhãn = TB phản hồi.
        let recent: Vec<&StatBucket> = periods.iter().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
        let max_req = recent.iter().map(|b| b.requests).max().unwrap_or(1).max(1);
        let mut bars = div().flex().items_end().gap(px(8.0)).h(px(150.0)).px(px(4.0));
        for b in &recent {
            let h = 18.0 + 100.0 * (b.requests as f32 / max_req as f32);
            bars = bars.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(3.0))
                    .child(div().text_size(px(10.5)).text_color(pal.text2).child(b.requests.to_string()))
                    .child(div().w_full().h(px(h)).rounded(px(5.0)).bg(pal.accent))
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(pal.muted)
                            .whitespace_nowrap()
                            .child(b.key.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(pal.text2)
                            .whitespace_nowrap()
                            .child(b.avg_resp_ms().map(worktools::fmt_duration_vi).unwrap_or_else(|| "–".into())),
                    ),
            );
        }
        if recent.is_empty() {
            bars = bars.child(
                div()
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .child(t(lang, "Chưa có dữ liệu trong 180 ngày qua.", "No data in the last 180 days.")),
            );
        }

        let mut table = div().flex().flex_col();
        table = table.child(
            div()
                .flex()
                .px(px(10.0))
                .py(px(6.0))
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .border_b_1()
                .border_color(pal.border)
                .child(div().flex_1().child(t(lang, "Đơn vị", "Chat")))
                .child(div().w(px(90.0)).flex().justify_end().child(t(lang, "Yêu cầu", "Requests")))
                .child(div().w(px(90.0)).flex().justify_end().child(t(lang, "Đã trả lời", "Answered")))
                .child(div().w(px(130.0)).flex().justify_end().child(t(lang, "TB phản hồi", "Avg response"))),
        );
        for b in threads.iter().take(200) {
            table = table.child(
                div()
                    .flex()
                    .px(px(10.0))
                    .py(px(6.0))
                    .text_size(px(12.5))
                    .text_color(pal.text)
                    .border_b_1()
                    .border_color(pal.border)
                    .child(div().flex_1().min_w_0().truncate().child(self.name_of(&b.key)))
                    .child(div().w(px(90.0)).flex().justify_end().child(b.requests.to_string()))
                    .child(div().w(px(90.0)).flex().justify_end().child(b.answered.to_string()))
                    .child(
                        div()
                            .w(px(130.0))
                            .flex()
                            .justify_end()
                            .child(b.avg_resp_ms().map(worktools::fmt_duration_vi).unwrap_or_else(|| "–".into())),
                    ),
            );
        }

        div()
            .id("wh-stats")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(ctrl)
            .child(kpis)
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .child(if self.by_month {
                        t(lang, "Số yêu cầu và thời gian phản hồi TB theo tháng", "Requests and average response by month")
                    } else {
                        t(lang, "Số yêu cầu và thời gian phản hồi TB theo tuần", "Requests and average response by week")
                    }),
            )
            .child(bars)
            .child(table)
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(pal.faint)
                    .child(t(
                        lang,
                        "Cách tính: 1 yêu cầu = tin của người khác khi bạn không có tin đang chờ trả lời (các tin liên tiếp gộp làm 1); phản hồi = tin đầu tiên của bạn sau đó. Phản hồi sau hơn 48 giờ không tính vào thời gian trung bình. Chỉ tính dữ liệu đã đồng bộ về máy này.",
                        "1 request = a message from others while nothing is pending (consecutive messages merge); response = your next message. Responses after 48h are excluded from averages. Only data synced to this computer.",
                    )),
            )
            .into_any_element()
    }
}

pub fn render_work_hub(view: &Entity<WorkHubView>) -> AnyElement {
    view.clone().into_any_element()
}
