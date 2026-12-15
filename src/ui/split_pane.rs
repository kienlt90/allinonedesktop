//! AllinOne · **Chia đôi màn hình**: hội thoại thứ hai ở khung bên phải để theo dõi và trả lời
//! nhanh mà không phải rời hội thoại chính (vd vừa hỗ trợ BV A, vừa theo dõi nhóm kỹ thuật).
//!
//! Khung phụ hiển thị gọn: người gửi, giờ, nội dung chữ (ảnh/tệp hiện nhãn, tệp có nút Mở).
//! Ô nhập gửi tin chữ; muốn dùng đủ chức năng (ảnh, trích dẫn, cảm xúc…) bấm "Đổi chỗ" hoặc
//! "Mở ở khung chính".

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, ScrollHandle, SharedString, Subscription, Window,
    div, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};

use crate::api;
use crate::app::{AppStore, chat_actions};
use crate::i18n::t;
use crate::ui::common::{fmt_day_sep, fmt_time, render_avatar};
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hexa, palette};

pub const SPLIT_WIDTH: f32 = 380.0;

pub struct SplitPaneView {
    store: Entity<AppStore>,
    input: Entity<InputState>,
    scroll: ScrollHandle,
    last_count: usize,
    last_tid: String,
    _subs: Vec<Subscription>,
}

impl SplitPaneView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lang = store.read(cx).lang();
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Trả lời nhanh… (Enter để gửi)",
                "Quick reply… (Enter to send)",
            ))
        });
        let mut subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.send(window, cx);
                }
            },
        )];
        subs.push(cx.observe(&store, |_, _, cx| cx.notify()));
        Self {
            store,
            input,
            scroll: ScrollHandle::new(),
            last_count: 0,
            last_tid: String::new(),
            _subs: subs,
        }
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.store.read(cx).split.as_ref().is_some_and(|p| p.sending) {
            return;
        }
        self.input.update(cx, |st, cx| st.set_value("", window, cx));
        chat_actions::split_send_text(self.store.clone(), text, cx);
    }

    fn render_msg(
        &self,
        idx: usize,
        m: &api::Message,
        prev: Option<&api::Message>,
        is_group: bool,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.store.read(cx).lang();
        let plain = m.attachment.is_none()
            && m.sticker.is_none()
            && m.kind != "chat.undo"
            && !m.text.trim().is_empty();
        let body = if plain {
            m.text.clone()
        } else {
            api::preview_text(m)
        };
        let same_sender = prev.is_some_and(|p| {
            p.sender_uid == m.sender_uid && p.mine == m.mine && m.ts - p.ts < 5 * 60_000
        });
        let new_day = prev.is_none_or(|p| fmt_day_sep(p.ts, lang) != fmt_day_sep(m.ts, lang));

        let mut col = div().w_full().flex().flex_col();
        if new_day {
            col = col.child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .py(px(6.0))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .text_size(px(11.0))
                            .text_color(pal.muted)
                            .child(fmt_day_sep(m.ts, lang)),
                    ),
            );
        }
        if !m.mine && is_group && (!same_sender || new_day) {
            col = col.child(
                div()
                    .pl(px(4.0))
                    .pt(px(4.0))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_fg)
                    .child(if m.sender.trim().is_empty() {
                        // Không tra DB trên luồng giao diện: hiện uid rút gọn khi thiếu tên.
                        format!("#{}", m.sender_uid.chars().rev().take(4).collect::<String>().chars().rev().collect::<String>())
                    } else {
                        m.sender.clone()
                    }),
            );
        }

        let file = m
            .attachment
            .as_ref()
            .filter(|a| a.kind == "file" && !a.href.trim().is_empty())
            .map(|a| (a.href.clone(), a.title.clone()));
        let mut bubble = div()
            .max_w(px(SPLIT_WIDTH - 60.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(10.0))
            .bg(if m.mine { pal.mine } else { pal.surface })
            .border_1()
            .border_color(if m.mine { pal.mine_border } else { pal.border })
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(if plain { pal.text } else { pal.text2 })
                    .child(body),
            );
        let mut meta = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(10.5))
            .text_color(pal.muted)
            .child(fmt_time(m.ts));
        if m.pending {
            meta = meta.child(t(lang, "đang gửi…", "sending…"));
        }
        if m.failed {
            meta = meta.child(t(lang, "gửi lỗi", "failed"));
        }
        if let Some((href, title)) = file {
            let st = self.store.clone();
            meta = meta.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("split-open-{idx}"))))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft))
                    .on_click(move |_, _, cx| {
                        chat_actions::open_or_download_file(
                            st.clone(),
                            href.clone(),
                            title.clone(),
                            String::new(),
                            true,
                            cx,
                        );
                    })
                    .child(t(lang, "Mở tệp", "Open")),
            );
        }
        bubble = bubble.child(meta);

        col.child(
            div()
                .w_full()
                .flex()
                .when(m.mine, |d| d.justify_end())
                .pt(px(if same_sender && !new_day { 2.0 } else { 6.0 }))
                .child(bubble),
        )
        .into_any_element()
    }
}

impl Render for SplitPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (split, lang, pal, thread) = {
            let s = self.store.read(cx);
            let split = s.split.clone();
            let thread = split
                .as_ref()
                .and_then(|p| s.threads.iter().find(|th| th.id == p.tid).cloned());
            (split, s.lang(), palette(&s.shell_settings.theme), thread)
        };
        let Some(split) = split else {
            self.last_tid.clear();
            self.last_count = 0;
            return div().into_any_element();
        };
        if split.tid != self.last_tid || split.msgs.len() != self.last_count {
            self.last_tid = split.tid.clone();
            self.last_count = split.msgs.len();
            self.scroll.scroll_to_bottom();
        }
        let (name, avatar, is_group) = match thread.as_ref() {
            Some(th) => (th.name.clone(), th.avatar.clone(), th.group),
            None => (split.tid.clone(), String::new(), false),
        };

        let head_btn = |id: &'static str, ic: IconKind, tip_vi: &'static str| {
            div()
                .id(id)
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(7.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(11.5))
                .text_color(pal.text2)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2).text_color(pal.text))
                .child(icon(ic, 13.0, pal.muted))
                .child(tip_vi)
        };
        let st_swap = self.store.clone();
        let st_main = self.store.clone();
        let st_close = self.store.clone();
        let tid_main = split.tid.clone();
        let header = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(pal.border)
            .child(render_avatar(&self.store, &avatar, &name, 28.0, false, pal, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.muted)
                            .child(t(lang, "Khung bên phải", "Side pane")),
                    ),
            )
            .child(
                head_btn("split-swap", IconKind::RotateCw, t(lang, "Đổi chỗ", "Swap"))
                    .on_click(move |_, _, cx| chat_actions::swap_split(st_swap.clone(), cx)),
            )
            .child(
                head_btn("split-main", IconKind::Maximize, t(lang, "Mở chính", "Open main"))
                    .on_click(move |_, _, cx| {
                        chat_actions::close_split(st_main.clone(), cx);
                        chat_actions::select_thread(st_main.clone(), tid_main.clone(), cx);
                    }),
            )
            .child(
                div()
                    .id("split-close")
                    .size(px(28.0))
                    .rounded(px(7.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hexa(0xf05d67, 0.16)))
                    .on_click(move |_, _, cx| chat_actions::close_split(st_close.clone(), cx))
                    .child(icon(IconKind::Close, 13.0, pal.muted)),
            );

        let mut list = div()
            .id("split-msgs")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(10.0))
            .pb(px(8.0))
            .flex()
            .flex_col();
        if split.loading && split.msgs.is_empty() {
            list = list.child(
                div()
                    .p(px(16.0))
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .child(t(lang, "Đang tải tin nhắn…", "Loading messages…")),
            );
        } else if !split.error.is_empty() && split.msgs.is_empty() {
            list = list.child(
                div()
                    .p(px(16.0))
                    .text_size(px(12.5))
                    .text_color(pal.danger)
                    .child(split.error.clone()),
            );
        }
        // Khung phụ chỉ vẽ 80 tin gần nhất (vẽ lại theo mọi thay đổi của app → giữ nhẹ).
        let start = split.msgs.len().saturating_sub(80);
        let msgs: Vec<&api::Message> = split.msgs[start..].iter().filter(|m| !m.hidden).collect();
        for (i, m) in msgs.iter().enumerate() {
            let prev = if i > 0 { Some(msgs[i - 1]) } else { None };
            list = list.child(self.render_msg(i, m, prev, is_group, pal, cx));
        }

        let st_send = cx.listener(|this, _, window, cx| this.send(window, cx));
        let composer = div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .p(px(8.0))
            .border_t_1()
            .border_color(pal.border)
            .child(div().flex_1().child(Input::new(&self.input).small().w_full()))
            .child(
                div()
                    .id("split-send")
                    .size(px(30.0))
                    .rounded(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if split.sending { pal.surface2 } else { pal.accent })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent2))
                    .on_click(st_send)
                    .child(icon(IconKind::Send, 14.0, pal.accent_ink)),
            );

        div()
            .id("split-pane")
            .w(px(SPLIT_WIDTH))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(pal.chat_bg)
            .border_l_1()
            .border_color(pal.border)
            .child(header)
            .child(list)
            .child(composer)
            .into_any_element()
    }
}
