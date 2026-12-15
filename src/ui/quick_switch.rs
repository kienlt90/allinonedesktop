//! AllinOne · **Ctrl+K** — bảng chuyển nhanh hội thoại và lệnh.
//!
//! Gõ vài ký tự tên (không cần dấu, gõ chữ cái đầu cũng được: "bmp" → "BV Mỹ Phước"),
//! ↑/↓ chọn, **Enter** mở ở khung chính, **Ctrl+Enter** mở ở khung bên phải (chia đôi).
//! Để trống: hiện hội thoại chưa đọc / gần đây. Có thêm vài lệnh nhanh (Kho file, Thống kê…).

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, SharedString, Subscription, Window, div, px,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};

use crate::api;
use crate::app::{AppStore, chat_actions};
use crate::i18n::{Lang, t};
use crate::system::worktools;
use crate::ui::common::render_avatar;
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hex, hexa, palette};

const MAX_RESULTS: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cmd {
    FileHub,
    Stats,
    Screenshot,
    Folders,
    Settings,
    CloseSplit,
}

impl Cmd {
    fn all() -> [Cmd; 6] {
        [
            Cmd::FileHub,
            Cmd::Stats,
            Cmd::Screenshot,
            Cmd::Folders,
            Cmd::Settings,
            Cmd::CloseSplit,
        ]
    }

    fn label(self, lang: Lang) -> &'static str {
        match self {
            Cmd::FileHub => t(lang, "Kho file theo đơn vị", "File hub"),
            Cmd::Stats => t(lang, "Thống kê cá nhân", "Personal statistics"),
            Cmd::Screenshot => t(lang, "Chụp màn hình gửi vào chat đang mở", "Screenshot to current chat"),
            Cmd::Folders => t(lang, "Quản lý thư mục chat", "Manage chat folders"),
            Cmd::Settings => t(lang, "Cài đặt", "Settings"),
            Cmd::CloseSplit => t(lang, "Đóng khung chia đôi", "Close split view"),
        }
    }

    fn icon(self) -> IconKind {
        match self {
            Cmd::FileHub => IconKind::Folder,
            Cmd::Stats => IconKind::PieChart,
            Cmd::Screenshot => IconKind::Camera,
            Cmd::Folders => IconKind::Tag,
            Cmd::Settings => IconKind::Settings,
            Cmd::CloseSplit => IconKind::Close,
        }
    }
}

#[derive(Clone, Debug)]
enum Item {
    Thread(api::Thread),
    Command(Cmd),
}

pub struct QuickSwitchView {
    store: Entity<AppStore>,
    input: Entity<InputState>,
    sel: usize,
    items: Vec<Item>,
    _subs: Vec<Subscription>,
}

impl QuickSwitchView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lang = store.read(cx).lang();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Gõ tên hội thoại (không cần dấu, vd: bmp = BV Mỹ Phước)…",
                "Type a chat name…",
            ))
        });
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    this.sel = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { secondary, .. } => {
                    this.activate(this.sel, *secondary, window, cx);
                }
                _ => {}
            },
        )];
        Self {
            store,
            input,
            sel: 0,
            items: Vec::new(),
            _subs: subs,
        }
    }

    /// Mở bảng: xoá ô tìm, đưa con trỏ vào ô.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sel = 0;
        self.input.update(cx, |st, cx| {
            st.set_value("", window, cx);
            st.focus(window, cx);
        });
        self.store.update(cx, |s, cx| {
            s.quick_switch_open = true;
            cx.notify();
        });
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.quick_switch_open = false;
            cx.notify();
        });
    }

    fn move_sel(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let n = self.items.len() as i32;
        self.sel = (((self.sel as i32 + delta) % n + n) % n) as usize;
        cx.notify();
    }

    fn activate(&mut self, idx: usize, to_split: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(idx).cloned() else {
            return;
        };
        self.close(cx);
        let store = self.store.clone();
        match item {
            Item::Thread(th) => {
                if to_split {
                    chat_actions::open_split(store, th.id, cx);
                } else {
                    store.update(cx, |s, _| s.rail_tab = 0);
                    chat_actions::select_thread(store, th.id, cx);
                }
            }
            Item::Command(c) => match c {
                Cmd::FileHub | Cmd::Stats => store.update(cx, |s, cx| {
                    s.work_hub_tab = Some(if c == Cmd::FileHub { 0 } else { 1 });
                    cx.notify();
                }),
                Cmd::Screenshot => chat_actions::capture_screenshot(store, window, cx),
                Cmd::Folders => store.update(cx, |s, cx| {
                    s.folder_modal = Some(None);
                    cx.notify();
                }),
                Cmd::Settings => store.update(cx, |s, cx| {
                    s.settings_open = true;
                    cx.notify();
                }),
                Cmd::CloseSplit => chat_actions::close_split(store, cx),
            },
        }
    }

    fn compute_items(&self, q: &str, cx: &Context<Self>) -> Vec<Item> {
        let s = self.store.read(cx);
        let lang = s.lang();
        let qf = worktools::fold_vi(q);
        let mut scored: Vec<(u32, &api::Thread)> = s
            .threads
            .iter()
            .filter(|th| !th.hidden && !th.name.trim().is_empty())
            .filter_map(|th| worktools::quick_match_score_folded(&qf, &th.name).map(|sc| (sc, th)))
            .collect();
        if q.trim().is_empty() {
            // Trống: chưa đọc trước, rồi gần đây nhất.
            scored.sort_by(|a, b| {
                (b.1.unread > 0 && !b.1.muted)
                    .cmp(&(a.1.unread > 0 && !a.1.muted))
                    .then(b.1.last_ts.cmp(&a.1.last_ts))
            });
        } else {
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then((b.1.unread > 0).cmp(&(a.1.unread > 0)))
                    .then(b.1.last_ts.cmp(&a.1.last_ts))
            });
        }
        let mut items: Vec<Item> = Vec::new();
        if !q.trim().is_empty() {
            let has_split = s.split.is_some();
            for c in Cmd::all() {
                if c == Cmd::CloseSplit && !has_split {
                    continue;
                }
                if worktools::quick_match_score(q, c.label(lang)).is_some_and(|sc| sc >= 400) {
                    items.push(Item::Command(c));
                }
            }
        }
        let room = MAX_RESULTS.saturating_sub(items.len());
        let threads: Vec<Item> = scored
            .into_iter()
            .take(room)
            .map(|(_, th)| Item::Thread(th.clone()))
            .collect();
        // Hội thoại khớp trước, lệnh sau.
        let mut out = threads;
        out.extend(items);
        out
    }

    fn render_item(
        &self,
        idx: usize,
        item: &Item,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = idx == self.sel;
        let row = div()
            .id(gpui::ElementId::Name(SharedString::from(format!("qs-item-{idx}"))))
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(12.0))
            .py(px(7.0))
            .rounded(px(10.0))
            .bg(if selected { pal.accent_soft } else { gpui::transparent_black() })
            .cursor_pointer()
            .hover(move |s| if selected { s } else { s.bg(pal.surface2) })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                let split = ev.modifiers().control || ev.modifiers().platform;
                this.activate(idx, split, window, cx);
            }));
        match item {
            Item::Thread(th) => {
                let av = render_avatar(&self.store, &th.avatar, &th.name, 30.0, false, pal, cx);
                let sub = if th.last.trim().is_empty() {
                    if th.group {
                        t(lang, "Nhóm", "Group").to_string()
                    } else {
                        String::new()
                    }
                } else {
                    let p: String = th.last.chars().take(70).collect();
                    if th.group && !th.last_sender.is_empty() && !th.last_mine {
                        format!("{}: {p}", th.last_sender)
                    } else {
                        p
                    }
                };
                let tid = th.id.clone();
                let mut right = div().flex().items_center().gap(px(6.0)).flex_shrink_0();
                if th.unread > 0 {
                    right = right.child(
                        div()
                            .px(px(6.0))
                            .rounded(px(8.0))
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(0xffffff))
                            .bg(if th.muted { pal.muted } else { pal.badge })
                            .child(if th.unread > 99 { "99+".to_string() } else { th.unread.to_string() }),
                    );
                }
                right = right.child(
                    div()
                        .id(gpui::ElementId::Name(SharedString::from(format!("qs-split-{idx}"))))
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .text_size(px(11.0))
                        .text_color(pal.muted)
                        .border_1()
                        .border_color(pal.border)
                        .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close(cx);
                            chat_actions::open_split(this.store.clone(), tid.clone(), cx);
                        }))
                        .child(t(lang, "Mở bên phải", "Open right")),
                );
                row.child(av)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(if th.unread > 0 { FontWeight::BOLD } else { FontWeight::MEDIUM })
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(th.name.clone()),
                            )
                            .when(!sub.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(sub),
                                )
                            }),
                    )
                    .child(right)
                    .into_any_element()
            }
            Item::Command(c) => row
                .child(
                    div()
                        .size(px(30.0))
                        .rounded(px(8.0))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(c.icon(), 15.0, pal.accent_fg)),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .child(c.label(lang)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(pal.muted)
                        .child(t(lang, "Lệnh", "Command")),
                )
                .into_any_element(),
        }
    }
}

impl Render for QuickSwitchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (open, lang, pal) = {
            let s = self.store.read(cx);
            (s.quick_switch_open, s.lang(), palette(&s.shell_settings.theme))
        };
        if !open {
            return div().into_any_element();
        }
        let q = self.input.read(cx).value().to_string();
        self.items = self.compute_items(&q, cx);
        if self.sel >= self.items.len() {
            self.sel = 0;
        }

        let mut list = div()
            .id("qs-list")
            .w_full()
            .max_h(px(440.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(6.0));
        if self.items.is_empty() {
            list = list.child(
                div()
                    .p(px(16.0))
                    .text_size(px(13.0))
                    .text_color(pal.muted)
                    .child(t(lang, "Không tìm thấy hội thoại phù hợp", "No matching chats")),
            );
        } else if q.trim().is_empty() {
            list = list.child(
                div()
                    .px(px(10.0))
                    .pt(px(4.0))
                    .pb(px(2.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.muted)
                    .child(t(lang, "Chưa đọc & gần đây", "Unread & recent")),
            );
        }
        let items = self.items.clone();
        for (i, it) in items.iter().enumerate() {
            list = list.child(self.render_item(i, it, lang, pal, cx));
        }

        let hint = div()
            .w_full()
            .px(px(14.0))
            .py(px(8.0))
            .border_t_1()
            .border_color(pal.border)
            .text_size(px(11.5))
            .text_color(pal.muted)
            .child(t(
                lang,
                "↑↓ chọn · Enter mở · Ctrl+Enter mở ở khung bên phải · Esc đóng",
                "↑↓ select · Enter open · Ctrl+Enter open on the right · Esc close",
            ));

        let card = div()
            .id("qs-card")
            .occlude()
            .w(px(600.0))
            .max_w_full()
            .rounded(px(14.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_sel(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_sel(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                this.close(cx);
                cx.stop_propagation();
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.border)
                    .child(icon(IconKind::Search, 16.0, pal.muted))
                    .child(div().flex_1().child(Input::new(&self.input).appearance(false).w_full()))
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(pal.surface2)
                            .text_size(px(10.5))
                            .text_color(pal.muted)
                            .child("Ctrl K"),
                    ),
            )
            .child(list)
            .child(hint);

        div()
            .id("qs-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .bg(hexa(0x000000, if pal.is_dark { 0.45 } else { 0.25 }))
            .flex()
            .flex_col()
            .items_center()
            .pt(px(72.0))
            .px(px(16.0))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(card)
            .into_any_element()
    }
}
