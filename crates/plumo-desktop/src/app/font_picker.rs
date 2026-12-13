use super::*;
use gpui_kit::component::{Selectable, WindowExt, notification::Notification};
use std::{collections::HashSet, ops::Range};

const PAGE_SIZE: usize = 36;
const RECENT_LIMIT: usize = 5;

#[derive(Clone)]
struct Selection {
    editor: EntityId,
    revision: u64,
    range: Range<usize>,
}

struct FontGroup {
    label: &'static str,
    families: Vec<String>,
}

pub(super) struct FontPicker {
    input: Entity<InputState>,
    previous_focus: Option<FocusHandle>,
    groups: Vec<FontGroup>,
    selection: Option<Selection>,
    limit: usize,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

fn matches_query(family: &str, query: &str) -> bool {
    let family = family.to_lowercase();
    query.split_whitespace().all(|word| family.contains(word))
}

fn inline_font_prefix(family: &str) -> Option<String> {
    // The existing styled-span parser expects a single CSS declaration in an HTML attribute.
    (!family.is_empty()
        && !family
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '"' | '\'' | ';' | '<' | '>' | '&' | '\\')))
    .then(|| format!("<span style=\"font-family:'{family}'\">"))
}

impl Workspace {
    pub(crate) fn font_picker_open(&self) -> bool {
        self.font_picker.is_some()
    }

    pub(crate) fn open_default_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_font_picker(None, window, cx);
    }

    pub(crate) fn open_selection_font_picker(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.docs.get(ix).filter(|_| self.active == Some(ix)) else {
            return;
        };
        let range = doc.editor.read(cx).selected_range();
        if !range.is_empty() && matches!(self.view_mode, ViewMode::Source | ViewMode::Split) {
            self.open_font_picker(
                Some(Selection {
                    editor: doc.editor.entity_id(),
                    revision: doc.revision,
                    range,
                }),
                window,
                cx,
            );
        }
    }

    fn open_font_picker(
        &mut self,
        selection: Option<Selection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen || self.font_picker.is_some() {
            return;
        }
        let locale = self.locale;
        let system = cx.text_system().all_font_names();
        let available: HashSet<&str> = system
            .iter()
            .chain(&self.imported_fonts)
            .map(String::as_str)
            .collect();
        let mut seen = HashSet::new();
        let mut groups = Vec::new();
        for (label, families) in [
            (locale.t("最近使用", "Recent"), self.recent_fonts.clone()),
            (locale.t("已导入", "Imported"), self.imported_fonts.clone()),
            (locale.t("系统字体", "System Fonts"), system.clone()),
        ] {
            let mut families: Vec<_> = families
                .into_iter()
                .filter(|family| {
                    available.contains(family.as_str())
                        && (selection.is_none() || inline_font_prefix(family).is_some())
                        && seen.insert(family.clone())
                })
                .collect();
            if label != locale.t("最近使用", "Recent") {
                families.sort_by_cached_key(|family| family.to_lowercase());
            }
            groups.push(FontGroup { label, families });
        }
        let previous_focus = window.focused(cx);
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(locale.t("搜索字体名称…", "Search font names…"))
        });
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                let Some(picker) = &mut this.font_picker else {
                    return;
                };
                match event {
                    InputEvent::Change => {
                        picker.limit = PAGE_SIZE;
                        picker.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        let query = picker.input.read(cx).value().to_lowercase();
                        let mut matching = picker
                            .groups
                            .iter()
                            .flat_map(|group| &group.families)
                            .filter(|family| matches_query(family, &query));
                        let family = match (matching.next(), matching.next()) {
                            (Some(family), None) if !query.trim().is_empty() => {
                                Some(family.clone())
                            }
                            _ => None,
                        };
                        if let Some(family) = family {
                            this.choose_font(Some(family), window, cx);
                        }
                    }
                    _ => {}
                }
            });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.font_picker = Some(FontPicker {
            input,
            previous_focus,
            groups,
            selection,
            limit: PAGE_SIZE,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn close_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.font_picker.take() {
            if let Some(focus) = picker.previous_focus {
                focus.focus(window, cx);
            }
            cx.notify();
        }
    }

    fn choose_font(&mut self, family: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.font_picker.as_ref().filter(|_| !self.locked_screen) else {
            return;
        };
        let selection = picker.selection.clone();
        self.close_font_picker(window, cx);
        if let Some(selection) = selection {
            let editor = self.active.and_then(|ix| self.docs.get(ix)).filter(|doc| {
                doc.editor.entity_id() == selection.editor
                    && doc.revision == selection.revision
                    && doc.editor.read(cx).selected_range() == selection.range
                    && matches!(self.view_mode, ViewMode::Source | ViewMode::Split)
            });
            if editor.is_none() {
                window.push_notification(
                    Notification::warning(self.locale.t(
                        "选区已变化，请重新选择文字。",
                        "The selection changed. Select the text again.",
                    )),
                    cx,
                );
                return;
            }
            let Some(prefix) = family.as_deref().and_then(inline_font_prefix) else {
                return;
            };
            self.format_wrap(&prefix, "</span>", "", window, cx);
        } else {
            self.app_state.custom_font_family = family.clone();
            self.apply_current_theme(Some(window), cx);
            self.persist_state(Some(window), cx);
            window.refresh();
        }
        if let Some(family) = family {
            self.recent_fonts.retain(|recent| recent != &family);
            self.recent_fonts.insert(0, family);
            self.recent_fonts.truncate(RECENT_LIMIT);
        }
    }

    pub(super) fn render_font_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.font_picker.as_ref()?;
        let locale = self.locale;
        let (background, border, muted) = {
            let theme = cx.theme();
            (theme.popover, theme.border, theme.muted_foreground)
        };
        let query = picker.input.read(cx).value().to_lowercase();
        let global = picker.selection.is_none();
        let current = self.app_state.custom_font_family.as_deref();
        let mut remaining = picker.limit;
        let mut total = 0;
        let mut list = v_flex().gap_1();
        let default_label = locale.t("系统默认", "System Default");
        if global && matches_query(default_label, &query) {
            list = list.child(
                Button::new("font-reset")
                    .ghost()
                    .small()
                    .selected(current.is_none())
                    .label(default_label)
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.choose_font(None, window, cx)
                    })),
            );
            total += 1;
        }
        for group in &picker.groups {
            let families: Vec<_> = group
                .families
                .iter()
                .filter(|family| matches_query(family, &query))
                .collect();
            total += families.len();
            if families.is_empty() || remaining == 0 {
                continue;
            }
            let count = remaining.min(families.len());
            remaining -= count;
            list = list.child(
                div()
                    .px_2()
                    .pt_1()
                    .text_xs()
                    .text_color(muted)
                    .child(group.label),
            );
            for family in families.into_iter().take(count) {
                let name = SharedString::from(family.clone());
                let family = family.clone();
                let selected = global && current == Some(family.as_str());
                let row = h_flex()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(div().min_w_0().flex_1().truncate().child(name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_color(muted)
                            .font_family(name.clone())
                            .child("Aa 中文 123"),
                    )
                    .into_any_element();
                list = list.child(
                    Button::new(SharedString::from(format!("font-family:{name}")))
                        .ghost()
                        .selected(selected)
                        .w_full()
                        .child(row)
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.choose_font(Some(family.clone()), window, cx);
                        })),
                );
            }
        }
        if total == 0 {
            list = list.child(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(muted)
                    .child(locale.t("没有匹配的字体", "No matching fonts")),
            );
        } else if total > picker.limit + usize::from(global && matches_query(default_label, &query))
        {
            list = list.child(
                Button::new("fonts-more")
                    .ghost()
                    .small()
                    .label(locale.t("显示更多字体", "Show More Fonts"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(picker) = &mut this.font_picker {
                            picker.limit += PAGE_SIZE;
                            cx.notify();
                        }
                    })),
            );
        }
        Some(
            div()
                .id("font-picker-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::black().opacity(0.38))
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(460.))
                        .max_h_full()
                        .min_h_0()
                        .gap_3()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(border)
                        .bg(background)
                        .shadow_md()
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(if global {
                                            locale.t("选择默认字体", "Choose Default Font")
                                        } else {
                                            locale.t("选择选区字体", "Choose Selection Font")
                                        }),
                                )
                                .child(
                                    Button::new("font-picker-close")
                                        .ghost()
                                        .small()
                                        .icon(gpui_kit::assets::IconName::X)
                                        .tooltip(locale.t("关闭 (Esc)", "Close (Esc)"))
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.close_font_picker(window, cx)
                                            },
                                        )),
                                ),
                        )
                        .child(gpui_kit::component::input::Input::new(&picker.input))
                        .child(
                            div()
                                .id("font-picker-results")
                                .track_scroll(&picker.scroll)
                                .min_h_0()
                                .max_h(px(300.))
                                .overflow_y_scroll()
                                .child(list),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_search_matches_words_in_any_order_and_native_names() {
        assert!(matches_query("Microsoft YaHei UI", "ui yahei"));
        assert!(matches_query("霞鹜文楷", "文楷"));
        assert!(!matches_query("Microsoft YaHei UI", "yahei mono"));
    }

    #[test]
    fn inline_font_name_cannot_break_the_styled_span() {
        assert_eq!(
            inline_font_prefix("Times New Roman").as_deref(),
            Some("<span style=\"font-family:'Times New Roman'\">")
        );
        assert!(inline_font_prefix("Family\" onclick=\"x").is_none());
        assert!(inline_font_prefix("Family; color:red").is_none());
    }
}
