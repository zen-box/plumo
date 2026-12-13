//! Local theme drafts for the Explore panel. No filesystem activity during render.
mod store;

use super::*;
use crate::plugins::rgba_to_hsla;
use plumo_core::theme::Appearance;
use store::{Source, Values};

#[derive(Default)]
pub(super) struct ThemeEditor {
    choices: Option<Vec<Source>>,
    draft: Option<Draft>,
}

struct Draft {
    source: Source,
    name: Entity<InputState>,
    appearance: Appearance,
    colors: [Entity<InputState>; 6],
    _subscriptions: Vec<Subscription>,
}

impl Draft {
    fn new(source: Source, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let mut subscriptions = Vec::new();
        let mut input = |value: String| {
            let field = cx.new(|cx| InputState::new(window, cx).default_value(value));
            subscriptions.push(cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
            field
        };
        Self {
            name: input(source.values.name.clone()),
            appearance: source.values.appearance,
            colors: source.values.colors.clone().map(input),
            source,
            _subscriptions: subscriptions,
        }
    }

    fn values(&self, cx: &App) -> Values {
        Values {
            name: self.name.read(cx).value().trim().to_owned(),
            appearance: self.appearance,
            colors: std::array::from_fn(|i| self.colors[i].read(cx).value().trim().to_owned()),
        }
    }
}

impl Workspace {
    fn theme_edit_allowed(&self) -> bool {
        !self.locked_screen
            && self.local_unlock_key.is_none()
            && self.app_state.local_security_mode == LocalSecurityMode::Plaintext
    }

    fn pick_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.theme_edit_allowed() || self.storage_busy(window, cx) {
            return;
        }
        match store::list(&self.vault.root) {
            Ok(choices) => self.theme_editor.choices = Some(choices),
            Err(_) => {
                self.theme_editor.choices = None;
                window.push_notification(Notification::error(self.locale.t(
                    "无法安全读取主题，请检查 .plumo/themes 中的链接、文件大小及颜色格式。",
                    "Cannot read themes safely. Check links, file sizes and colors in .plumo/themes.",
                )), cx);
            }
        }
        cx.notify();
    }

    fn save_theme_draft(
        &mut self,
        field: EntityId,
        copy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.theme_edit_allowed() || self.storage_busy(window, cx) {
            return;
        }
        let Some(draft) = &self.theme_editor.draft else {
            return;
        };
        if draft.name.entity_id() != field {
            return;
        }
        let values = draft.values(cx);
        match store::save(&self.vault.root, &draft.source, &values, copy) {
            Ok(source) => {
                let id = source.id.clone();
                self.theme_editor.draft = Some(Draft::new(source, window, cx));
                self.select_theme(id, window, cx);
                window.push_notification(
                    Notification::success(
                        self.locale.t("已保存并应用主题", "Theme saved and applied"),
                    ),
                    cx,
                );
            }
            Err(error) => {
                window.push_notification(
                    Notification::error(format!("{} · {error}", self.locale.t(
                "保存或校验失败。若原文件已更改，请另存为副本或重新载入。",
                "Save or verification failed. If the file changed, save a copy or reload.",
            ))),
                    cx,
                )
            }
        }
        cx.notify();
    }

    pub(super) fn render_theme_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale;
        let muted = cx.theme().muted_foreground;
        let warning = cx.theme().warning;
        if !self.theme_edit_allowed() || self.backup_busy() || self.settings.sync_busy {
            return div().text_xs().text_color(warning).child(l.t(
                "主题编辑仅适用于已解锁的明文库。请等待备份、恢复或同步结束。",
                "Theme editing requires an unlocked plaintext vault with no backup, restore or sync in progress.",
            )).into_any_element();
        }
        let mut body = v_flex().w_full().gap_2().text_xs();
        let Some(draft) = &self.theme_editor.draft else {
            body = body.child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(l.t("选择起始主题", "Choose a starting theme"))
                    .child(
                        Button::new("theme-scan")
                            .outline()
                            .small()
                            .icon(Lucide::RefreshCw)
                            .label(l.t("载入库主题", "Load vault themes"))
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, w, cx| this.pick_theme(w, cx)),
                            ),
                    ),
            );
            let presets = store::presets();
            let choices = self.theme_editor.choices.as_ref().unwrap_or(&presets);
            if self.theme_editor.choices.is_some() && choices.len() == presets.len() {
                body = body.child(
                    div()
                        .text_color(muted)
                        .child(l.t("未找到自定义主题", "No custom themes found")),
                );
            }
            for (i, source) in choices.iter().enumerate() {
                let file = source
                    .filename()
                    .unwrap_or(l.t("内置 · 仅副本", "Built-in · Copy only"));
                let label = format!("{}  ·  {}", source.values.name, file);
                let root = self.vault.root.clone();
                let source = source.clone();
                body = body.child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Button::new(("theme-edit", i))
                                .outline()
                                .small()
                                .label(l.t("编辑", "Edit"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                    if this.vault.root != root
                                        || !this.theme_edit_allowed()
                                        || this.storage_busy(w, cx)
                                    {
                                        return;
                                    }
                                    this.theme_editor.draft =
                                        Some(Draft::new(source.clone(), w, cx));
                                    this.theme_editor.choices = None;
                                    cx.notify();
                                })),
                        )
                        .children(source_swatch(choices, i))
                        .child(div().flex_1().min_w_0().child(label)),
                );
            }
            return body.into_any_element();
        };
        let values = draft.values(cx);
        let field = draft.name.entity_id();
        let target = draft
            .source
            .filename()
            .unwrap_or(l.t("内置主题", "Built-in theme"));
        let action = if draft.source.can_replace {
            l.t("更新文件", "Update file")
        } else {
            l.t("仅可另存副本", "Copy only")
        };
        body = body.child(
            h_flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    Button::new("theme-discard")
                        .ghost()
                        .small()
                        .label(l.t("放弃编辑并返回", "Discard and go back"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            if !this.theme_edit_allowed() || this.storage_busy(w, cx) {
                                return;
                            }
                            if this
                                .theme_editor
                                .draft
                                .as_ref()
                                .is_some_and(|d| d.name.entity_id() == field)
                            {
                                this.theme_editor.draft = None;
                                this.pick_theme(w, cx);
                            }
                        })),
                )
                .child(
                    div()
                        .text_color(muted)
                        .child(format!("{action} · {target}")),
                ),
        );
        let mut header = h_flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(l.t("名称", "Name"))
            .child(
                div()
                    .flex_1()
                    .min_w(px(140.))
                    .child(Input::new(&draft.name).small()),
            );
        for (i, (mode, label)) in [
            (Appearance::Light, l.t("浅色", "Light")),
            (Appearance::Dark, l.t("深色", "Dark")),
        ]
        .into_iter()
        .enumerate()
        {
            header = header.child(
                Button::new(("theme-mode", i))
                    .small()
                    .label(label)
                    .when(mode == values.appearance, |b| b.primary())
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        if !this.theme_edit_allowed() || this.storage_busy(w, cx) {
                            return;
                        }
                        if let Some(draft) = &mut this.theme_editor.draft
                            && draft.name.entity_id() == field
                        {
                            draft.appearance = mode;
                            cx.notify();
                        }
                    })),
            );
        }
        body = body.child(header);
        let labels = [
            l.t("背景", "Background"),
            l.t("正文", "Text"),
            l.t("次要文字", "Muted"),
            l.t("边框", "Border"),
            l.t("强调", "Accent"),
            l.t("侧栏", "Sidebar"),
        ];
        let mut fields = h_flex().flex_wrap().gap_2();
        let colors: [_; 6] =
            std::array::from_fn(|i| store::parse(&values.colors[i]).map(rgba_to_hsla));
        let valid = colors.iter().all(Option::is_some);
        for (i, color) in colors.iter().enumerate() {
            let swatch = color.unwrap_or(warning);
            fields = fields.child(
                h_flex()
                    .gap_1p5()
                    .items_center()
                    .w(px(226.))
                    .child(
                        div()
                            .w(px(16.))
                            .h(px(16.))
                            .rounded_sm()
                            .bg(swatch)
                            .border_1()
                            .border_color(cx.theme().border),
                    )
                    .child(
                        div()
                            .w(px(78.))
                            .text_color(if color.is_some() { muted } else { warning })
                            .child(labels[i]),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&draft.colors[i]).small()),
                    ),
            );
        }
        body = body.child(fields).child(
            div()
                .text_color(if valid { muted } else { warning })
                .child(l.t("颜色格式 #RRGGBB 或 #RRGGBBAA", "Use #RRGGBB or #RRGGBBAA")),
        );
        if !values.valid_name() {
            body = body.child(div().text_color(warning).child(l.t(
                "名称需为 1 至 80 个可见字符",
                "Enter a name of 1–80 printable characters",
            )));
        }
        if valid {
            let [bg, fg, subtle, border, accent, sidebar] =
                colors.map(|color| color.unwrap_or(warning));
            body = body.child(
                h_flex()
                    .border_1()
                    .rounded_md()
                    .overflow_hidden()
                    .border_color(border)
                    .bg(bg)
                    .text_color(fg)
                    .child(
                        v_flex()
                            .p_3()
                            .gap_2()
                            .bg(sidebar)
                            .border_r_1()
                            .border_color(border)
                            .child(l.t("笔记库", "Vault"))
                            .child(div().text_color(accent).child(l.t("收藏", "Favorites"))),
                    )
                    .child(
                        v_flex()
                            .p_3()
                            .gap_2()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(values.name.clone()),
                            )
                            .child(
                                div()
                                    .text_color(subtle)
                                    .child(l.t("今天 · 主题预览", "Today · Theme preview")),
                            ),
                    ),
            );
        }
        if valid && values.valid_name() {
            let mut actions = h_flex().flex_wrap().gap_2();
            if draft.source.can_replace {
                actions = actions.child(
                    Button::new("theme-save")
                        .primary()
                        .small()
                        .label(l.t("保存并应用", "Save and apply"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            this.save_theme_draft(field, false, w, cx)
                        })),
                );
            }
            body = body.child(
                actions.child(
                    Button::new("theme-copy")
                        .small()
                        .when(!draft.source.can_replace, |b| b.primary())
                        .label(l.t("另存副本并应用", "Save copy and apply"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            this.save_theme_draft(field, true, w, cx)
                        })),
                ),
            );
        }
        body.into_any_element()
    }
}

fn source_swatch(choices: &[Source], index: usize) -> impl Iterator<Item = AnyElement> + '_ {
    [0, 1, 4].into_iter().filter_map(move |i| {
        let color = store::parse(&choices[index].values.colors[i])?;
        Some(
            div()
                .w(px(14.))
                .h(px(14.))
                .rounded_sm()
                .bg(rgba_to_hsla(color))
                .into_any_element(),
        )
    })
}
