//! AllinOne · **Thư mục chat**: gom hội thoại theo đơn vị (Bệnh viện, TTYT, Phòng khám, Nội bộ…)
//! thành các chip lọc trên đầu danh sách hội thoại.
//!
//! - Hội thoại tự vào thư mục khi **tên chứa một cụm** (không phân biệt hoa thường/dấu).
//! - Chuột phải hội thoại → "Thêm vào thư mục…" để thêm/bỏ tay (bỏ ra một hội thoại khớp cụm
//!   sẽ được ghi vào danh sách loại trừ).
//! - Lưu trong `shell-settings.json` trên máy, không đồng bộ lên Zalo.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, FontWeight, SharedString, Subscription, Window, div, px};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};

use crate::app::AppStore;
use crate::i18n::{Lang, t};
use crate::system::window_state::{self, ChatFolder};
use crate::system::worktools;
use crate::ui::common::modal_backdrop;
use crate::ui::icons::{IconKind, icon};
use crate::ui::theme::{Palette, hexa, palette};

/// Lưu danh sách thư mục vào cài đặt.
pub fn save_folders(store: &Entity<AppStore>, folders: Vec<ChatFolder>, cx: &mut App) {
    let v = serde_json::to_value(&folders).unwrap_or_else(|_| serde_json::json!([]));
    crate::ui::settings::apply_shell_patch(store, serde_json::json!({ "chat_folders": v }), None, cx);
    store.update(cx, |s, cx| {
        if s.chat_folder.is_some_and(|i| i >= s.shell_settings.chat_folders.len()) {
            s.chat_folder = None;
        }
        cx.notify();
    });
}

pub struct FolderModalView {
    store: Entity<AppStore>,
    new_input: Entity<InputState>,
    kw_input: Entity<InputState>,
    sel: usize,
    _subs: Vec<Subscription>,
}

impl FolderModalView {
    pub fn new(store: Entity<AppStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let lang = store.read(cx).lang();
        let new_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tên thư mục mới (vd: BV Bình Dương)…",
                "New folder name…",
            ))
        });
        let kw_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Thêm cụm trong tên hội thoại (vd: Mỹ Phước)…",
                "Add a name pattern…",
            ))
        });
        let subs = vec![
            cx.subscribe_in(&new_input, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.create_folder(window, cx);
                }
            }),
            cx.subscribe_in(&kw_input, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.add_keyword(window, cx);
                }
            }),
        ];
        Self {
            store,
            new_input,
            kw_input,
            sel: 0,
            _subs: subs,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.store.update(cx, |s, cx| {
            s.folder_modal = None;
            cx.notify();
        });
    }

    fn folders(&self, cx: &Context<Self>) -> Vec<ChatFolder> {
        self.store.read(cx).shell_settings.chat_folders.clone()
    }

    fn create_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name: String = self.new_input.read(cx).value().trim().chars().take(30).collect();
        if name.is_empty() {
            return;
        }
        let mut folders = self.folders(cx);
        let lang = self.store.read(cx).lang();
        if folders.iter().any(|f| f.name.to_lowercase() == name.to_lowercase()) {
            self.store.update(cx, |s, cx| {
                s.show_toast(t(lang, "Đã có thư mục cùng tên", "A folder with this name exists"), true, cx)
            });
            return;
        }
        if folders.len() >= 12 {
            self.store.update(cx, |s, cx| {
                s.show_toast(t(lang, "Tối đa 12 thư mục", "Up to 12 folders"), true, cx)
            });
            return;
        }
        let target = self.store.read(cx).folder_modal.clone().flatten();
        let mut f = ChatFolder {
            name,
            ..Default::default()
        };
        if let Some((tid, _)) = target {
            f.tids.push(tid);
        }
        folders.push(f);
        self.sel = folders.len() - 1;
        save_folders(&self.store, folders, cx);
        self.new_input.update(cx, |st, cx| st.set_value("", window, cx));
    }

    fn add_keyword(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kw = self.kw_input.read(cx).value().trim().to_string();
        if kw.is_empty() {
            return;
        }
        let mut folders = self.folders(cx);
        let Some(f) = folders.get_mut(self.sel) else {
            return;
        };
        if !f.keywords.iter().any(|k| worktools::fold_vi(k) == worktools::fold_vi(&kw)) {
            f.keywords.push(kw);
        }
        save_folders(&self.store, folders, cx);
        self.kw_input.update(cx, |st, cx| st.set_value("", window, cx));
    }

    fn count_in(&self, f: &ChatFolder, cx: &Context<Self>) -> usize {
        self.store
            .read(cx)
            .threads
            .iter()
            .filter(|th| !th.hidden && worktools::folder_contains(f, &th.id, &th.name))
            .count()
    }

    fn render_pick(
        &self,
        tid: &str,
        tname: &str,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folders = self.folders(cx);
        let mut list = div().w_full().flex().flex_col().gap(px(4.0));
        if folders.is_empty() {
            list = list.child(
                div()
                    .text_size(px(12.5))
                    .text_color(pal.muted)
                    .child(t(lang, "Chưa có thư mục nào — tạo thư mục mới bên dưới.", "No folders yet.")),
            );
        }
        for (i, f) in folders.iter().enumerate() {
            let on = worktools::folder_contains(f, tid, tname);
            let by_rule = on && !f.tids.iter().any(|x| x == tid);
            let st = self.store.clone();
            let (tid_c, name_c) = (tid.to_string(), tname.to_string());
            list = list.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("fold-pick-{i}"))))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(if on { pal.accent } else { pal.border })
                    .bg(if on { pal.accent_soft } else { pal.surface })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(move |_, _, cx| {
                        let mut folders = st.read(cx).shell_settings.chat_folders.clone();
                        if let Some(f) = folders.get_mut(i) {
                            worktools::folder_toggle(f, &tid_c, &name_c);
                        }
                        save_folders(&st, folders, cx);
                    })
                    .child(icon(
                        if on { IconKind::CheckSquare } else { IconKind::Folder },
                        15.0,
                        if on { pal.accent_fg } else { pal.muted },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .child(f.name.clone()),
                    )
                    .when(by_rule, |d| {
                        d.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.muted)
                                .child(t(lang, "tự khớp theo tên", "matched by name")),
                        )
                    }),
            );
        }
        let st_manage = self.store.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(16.0))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(pal.text2)
                    .child(format!("{} «{}»", t(lang, "Chọn thư mục cho", "Folders for"), tname)),
            )
            .child(list)
            .child(self.render_new_folder_row(lang, pal, cx))
            .child(
                div()
                    .id("fold-go-manage")
                    .text_size(px(12.5))
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        st_manage.update(cx, |s, cx| {
                            s.folder_modal = Some(None);
                            cx.notify();
                        })
                    })
                    .child(t(lang, "Quản lý thư mục & quy tắc theo tên…", "Manage folders & rules…")),
            )
            .into_any_element()
    }

    fn render_new_folder_row(&self, lang: Lang, pal: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(div().flex_1().child(Input::new(&self.new_input).small().w_full()))
            .child(
                div()
                    .id("fold-create")
                    .px(px(13.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.accent)
                    .text_color(pal.accent_ink)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent2))
                    .on_click(cx.listener(|this, _, window, cx| this.create_folder(window, cx)))
                    .child(t(lang, "Tạo thư mục", "Create")),
            )
            .into_any_element()
    }

    fn render_manage(&mut self, lang: Lang, pal: Palette, cx: &mut Context<Self>) -> AnyElement {
        let folders = self.folders(cx);
        if self.sel >= folders.len() {
            self.sel = folders.len().saturating_sub(1);
        }
        // Cột trái: danh sách thư mục
        let mut left = div()
            .w(px(220.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(10.0))
            .border_r_1()
            .border_color(pal.border);
        for (i, f) in folders.iter().enumerate() {
            let active = i == self.sel;
            let n = self.count_in(f, cx);
            left = left.child(
                div()
                    .id(gpui::ElementId::Name(SharedString::from(format!("fold-m-{i}"))))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(if active { pal.accent_soft } else { gpui::transparent_black() })
                    .cursor_pointer()
                    .hover(move |s| if active { s } else { s.bg(pal.surface2) })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sel = i;
                        cx.notify();
                    }))
                    .child(icon(IconKind::Folder, 14.0, if active { pal.accent_fg } else { pal.muted }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                            .text_color(pal.text)
                            .child(f.name.clone()),
                    )
                    .child(div().text_size(px(11.5)).text_color(pal.muted).child(n.to_string())),
            );
        }
        if folders.is_empty() {
            left = left.child(
                div()
                    .p(px(8.0))
                    .text_size(px(12.0))
                    .text_color(pal.muted)
                    .child(t(lang, "Chưa có thư mục", "No folders")),
            );
        }

        // Cột phải: chi tiết thư mục đang chọn
        let mut right = div().flex_1().min_w_0().flex().flex_col().gap(px(12.0)).p(px(16.0));
        if let Some(f) = folders.get(self.sel).cloned() {
            let sel = self.sel;
            let mut chips = div().w_full().flex().flex_wrap().gap(px(6.0));
            if f.keywords.is_empty() {
                chips = chips.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(pal.muted)
                        .child(t(lang, "Chưa có cụm — chỉ gồm hội thoại thêm tay.", "No patterns — manual chats only.")),
                );
            }
            for (k, kw) in f.keywords.iter().enumerate() {
                let st = self.store.clone();
                chips = chips.child(
                    div()
                        .pl(px(10.0))
                        .pr(px(4.0))
                        .py(px(3.0))
                        .rounded(px(14.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(12.5))
                        .text_color(pal.text)
                        .child(kw.clone())
                        .child(
                            div()
                                .id(gpui::ElementId::Name(SharedString::from(format!("fold-kw-del-{k}"))))
                                .size(px(20.0))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(hexa(0xf05d67, 0.18)))
                                .on_click(move |_, _, cx| {
                                    let mut folders = st.read(cx).shell_settings.chat_folders.clone();
                                    if let Some(f) = folders.get_mut(sel) {
                                        if k < f.keywords.len() {
                                            f.keywords.remove(k);
                                        }
                                    }
                                    save_folders(&st, folders, cx);
                                })
                                .child(icon(IconKind::Close, 11.0, pal.muted)),
                        ),
                );
            }
            let st_clear = self.store.clone();
            let st_del = self.store.clone();
            let st_up = self.store.clone();
            let manual = f.tids.len();
            let excluded = f.excluded.len();
            let n = self.count_in(&f, cx);
            right = right
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text)
                                .child(f.name.clone()),
                        )
                        .when(sel > 0, |d| {
                            d.child(
                                div()
                                    .id("fold-up")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(7.0))
                                    .text_size(px(12.0))
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface2))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut folders = st_up.read(cx).shell_settings.chat_folders.clone();
                                        if sel > 0 && sel < folders.len() {
                                            folders.swap(sel, sel - 1);
                                            this.sel = sel - 1;
                                            save_folders(&st_up, folders, cx);
                                        }
                                    }))
                                    .child(t(lang, "↑ Lên trước", "↑ Move up")),
                            )
                        })
                        .child(
                            div()
                                .id("fold-del")
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(7.0))
                                .text_size(px(12.0))
                                .text_color(pal.danger)
                                .cursor_pointer()
                                .hover(move |s| s.bg(hexa(0xf05d67, 0.14)))
                                .on_click(move |_, _, cx| {
                                    let mut folders = st_del.read(cx).shell_settings.chat_folders.clone();
                                    if sel < folders.len() {
                                        folders.remove(sel);
                                        st_del.update(cx, |s, _| s.chat_folder = None);
                                        save_folders(&st_del, folders, cx);
                                    }
                                })
                                .child(t(lang, "Xoá thư mục", "Delete")),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(pal.muted)
                        .child(format!(
                            "{n} {} · {manual} {} · {excluded} {}",
                            t(lang, "hội thoại", "chats"),
                            t(lang, "thêm tay", "manual"),
                            t(lang, "loại trừ", "excluded"),
                        )),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text2)
                        .child(t(lang, "Tự thêm hội thoại có tên chứa:", "Auto-add chats whose name contains:")),
                )
                .child(chips)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().flex_1().child(Input::new(&self.kw_input).small().w_full()))
                        .child(
                            div()
                                .id("fold-kw-add")
                                .px(px(13.0))
                                .py(px(6.0))
                                .rounded(px(8.0))
                                .bg(pal.accent)
                                .text_color(pal.accent_ink)
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.accent2))
                                .on_click(cx.listener(|this, _, window, cx| this.add_keyword(window, cx)))
                                .child(t(lang, "Thêm", "Add")),
                        ),
                )
                .when(manual > 0 || excluded > 0, |d| {
                    d.child(
                        div()
                            .id("fold-clear-manual")
                            .text_size(px(12.0))
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                let mut folders = st_clear.read(cx).shell_settings.chat_folders.clone();
                                if let Some(f) = folders.get_mut(sel) {
                                    f.tids.clear();
                                    f.excluded.clear();
                                }
                                save_folders(&st_clear, folders, cx);
                            })
                            .child(t(
                                lang,
                                "Bỏ các hội thoại thêm tay / loại trừ (chỉ giữ quy tắc theo tên)",
                                "Clear manual / excluded chats",
                            )),
                    )
                });
        }
        let st_reset = self.store.clone();
        right = right
            .child(div().h(px(1.0)).w_full().bg(pal.border))
            .child(self.render_new_folder_row(lang, pal, cx))
            .child(
                div()
                    .id("fold-reset")
                    .text_size(px(12.0))
                    .text_color(pal.muted)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(pal.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.sel = 0;
                        save_folders(&st_reset, window_state::default_chat_folders(), cx);
                    }))
                    .child(t(lang, "Khôi phục thư mục mặc định", "Restore default folders")),
            );

        div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .child(left)
            .child(div().id("fold-right-scroll").flex_1().min_w_0().overflow_y_scroll().child(right))
            .into_any_element()
    }
}

impl Render for FolderModalView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (mode, lang, pal) = {
            let s = self.store.read(cx);
            (s.folder_modal.clone(), s.lang(), palette(&s.shell_settings.theme))
        };
        let Some(mode) = mode else {
            return div().into_any_element();
        };
        let (title, body, w, h) = match mode {
            Some((tid, name)) => (
                t(lang, "Thêm vào thư mục", "Add to folder"),
                self.render_pick(&tid, &name, lang, pal, cx),
                440.0,
                None,
            ),
            None => (
                t(lang, "Thư mục chat", "Chat folders"),
                self.render_manage(lang, pal, cx),
                760.0,
                Some(520.0),
            ),
        };
        let header = div()
            .w_full()
            .flex()
            .items_center()
            .px(px(18.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .child(
                div()
                    .flex_1()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(title),
            )
            .child(
                div()
                    .id("fold-close")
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
        let mut card = div()
            .w(px(w))
            .max_w_full()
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
        if let Some(h) = h {
            card = card.h(px(h));
        }
        let view = cx.entity().downgrade();
        modal_backdrop(
            "folder-modal-backdrop",
            pal,
            move |_, cx| {
                let _ = view.update(cx, |this, cx| this.close(cx));
            },
            card,
        )
    }
}
