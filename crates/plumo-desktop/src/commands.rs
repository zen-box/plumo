//! Editor formatting & block-insertion actions, context menu, and bubble toolbar.

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Window, actions, anchored, deferred, div, point, px, rgb,
};
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Copy, Cut, Paste, SelectAll},
    menu::{DropdownMenu, PopupMenuItem},
    native_menu::NativeMenu,
    v_flex,
};

use crate::{
    app::{OpenAiSummary, OpenCollab, OpenHistory, Workspace},
    i18n::Locale,
    state::ViewMode,
};

actions!(
    plumo_edit,
    [
        FormatBold,
        FormatItalic,
        FormatStrike,
        FormatInlineCode,
        FormatLink,
        FormatHighlight,
        InsertHeading1,
        InsertHeading2,
        InsertHeading3,
        InsertTaskList,
        InsertBulletList,
        InsertNumberedList,
        InsertTable,
        InsertImage,
        InsertAudio,
        InsertVideo,
        InsertFile,
        RecordAudio,
        RecoverAudio,
        ReadAloud,
        Transcribe,
        InsertCodeBlock,
        InsertMathBlock,
        InsertMermaidBlock,
        InsertQuote,
        InsertCalloutTip,
        InsertCalloutNote,
        InsertCalloutWarning,
        InsertDivider
    ]
);

/// Markdown-oriented right-click menu replacing the default IDE menu.
pub(crate) fn editor_context_menu(locale: Locale, (tts, stt): (bool, bool)) -> NativeMenu {
    let t = |zh, en| locale.t(zh, en);
    let format_menu = NativeMenu::new()
        .menu(t("加粗", "Bold"), Box::new(FormatBold))
        .menu(t("斜体", "Italic"), Box::new(FormatItalic))
        .menu(t("删除线", "Strikethrough"), Box::new(FormatStrike))
        .menu(t("行内代码", "Inline Code"), Box::new(FormatInlineCode))
        .menu(t("高亮", "Highlight"), Box::new(FormatHighlight))
        .separator()
        .menu(t("插入链接", "Insert Link"), Box::new(FormatLink));

    let insert_menu = NativeMenu::new()
        .menu(t("图片…", "Image…"), Box::new(InsertImage))
        .menu(t("音频…", "Audio…"), Box::new(InsertAudio))
        .menu(t("视频…", "Video…"), Box::new(InsertVideo))
        .menu(t("文件附件…", "Attachment…"), Box::new(InsertFile))
        .menu(t("开始录音", "Start recording"), Box::new(RecordAudio))
        .menu(
            t("恢复上次录音", "Recover last recording"),
            Box::new(RecoverAudio),
        )
        .separator()
        .menu(t("一级标题 (#)", "Heading 1 (#)"), Box::new(InsertHeading1))
        .menu(
            t("二级标题 (##)", "Heading 2 (##)"),
            Box::new(InsertHeading2),
        )
        .menu(
            t("三级标题 (###)", "Heading 3 (###)"),
            Box::new(InsertHeading3),
        )
        .separator()
        .menu(t("任务列表", "Task List"), Box::new(InsertTaskList))
        .menu(t("无序列表", "Bullet List"), Box::new(InsertBulletList))
        .menu(t("有序列表", "Numbered List"), Box::new(InsertNumberedList))
        .separator()
        .menu(t("表格", "Table"), Box::new(InsertTable))
        .menu(t("代码块", "Code Block"), Box::new(InsertCodeBlock))
        .menu(
            t("数学公式 ($$)", "Math Block ($$)"),
            Box::new(InsertMathBlock),
        )
        .menu(
            t("Mermaid 图表", "Mermaid Diagram"),
            Box::new(InsertMermaidBlock),
        )
        .menu(t("引用", "Blockquote"), Box::new(InsertQuote))
        .menu(t("分割线", "Divider"), Box::new(InsertDivider))
        .separator()
        .menu(t("提示块 (TIP)", "Tip Callout"), Box::new(InsertCalloutTip))
        .menu(
            t("备注块 (NOTE)", "Note Callout"),
            Box::new(InsertCalloutNote),
        )
        .menu(
            t("警告块 (WARNING)", "Warning Callout"),
            Box::new(InsertCalloutWarning),
        );

    let mut tools = NativeMenu::new();
    if tts {
        tools = tools.menu(
            t("朗读选区或全文", "Read selection or note"),
            Box::new(ReadAloud),
        );
    }
    if stt {
        tools = tools.menu(t("转写音频…", "Transcribe audio…"), Box::new(Transcribe));
    }
    if tts || stt {
        tools = tools.separator();
    }
    let tools = tools
        .menu(
            t("AI 摘要与待办…", "AI summary & tasks…"),
            Box::new(OpenAiSummary),
        )
        .menu(
            t("本机协作草稿…", "Local collab draft…"),
            Box::new(OpenCollab),
        )
        .separator()
        .menu(
            t("版本历史与备份…", "History & backups…"),
            Box::new(OpenHistory),
        );

    NativeMenu::new()
        .submenu(t("格式", "Format"), format_menu)
        .submenu(t("插入", "Insert"), insert_menu)
        .submenu(t("工具", "Tools"), tools)
        .separator()
        .menu(t("剪切", "Cut"), Box::new(Cut))
        .menu(t("复制", "Copy"), Box::new(Copy))
        .menu(t("粘贴", "Paste"), Box::new(Paste))
        .separator()
        .menu(t("全选", "Select All"), Box::new(SelectAll))
}

impl Workspace {
    pub(crate) fn format_wrap(
        &mut self,
        prefix: &str,
        suffix: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode == ViewMode::Preview {
            return;
        }
        let Some(ix) = self.active else {
            return;
        };
        let editor = self.docs[ix].editor.clone();
        editor.update(cx, |editor, cx| {
            let selected = editor.selected_value();
            if selected.is_empty() {
                editor.insert(format!("{prefix}{placeholder}{suffix}"), window, cx);
            } else {
                editor.replace(format!("{prefix}{selected}{suffix}"), window, cx);
            }
            editor.focus(window, cx);
        });
    }

    pub(crate) fn insert_snippet(
        &mut self,
        snippet: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode == ViewMode::Preview {
            return;
        }
        let Some(ix) = self.active else {
            return;
        };
        let editor = self.docs[ix].editor.clone();
        editor.update(cx, |editor, cx| {
            editor.insert(snippet.to_string(), window, cx);
            editor.focus(window, cx);
        });
    }

    /// Floating formatting pill shown above selected text in the editor.
    pub(crate) fn render_bubble_toolbar(
        &self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let ed = self.docs[ix].editor.read(cx);
        if ed.selected_range().is_empty() || self.font_picker_open() {
            return None;
        }
        let (caret, _) = ed.cursor_layout()?;
        let pos = point(
            (caret.origin.x - px(40.)).max(px(16.)),
            (caret.origin.y - px(74.)).max(px(48.)),
        );
        let locale = self.locale;
        let tip = |zh, en, action| self.app_state.shortcut_hint(locale.t(zh, en), action);
        let theme = cx.theme();
        let (popover, border) = (theme.popover, theme.border);

        let color_swatches: &[(&'static str, u32, &'static str)] = &[
            ("#e11d48", 0xe11d48, "红"),
            ("#ea580c", 0xea580c, "橙"),
            ("#16a34a", 0x16a34a, "绿"),
            ("#2563eb", 0x2563eb, "蓝"),
            ("#9333ea", 0x9333ea, "紫"),
            ("#64748b", 0x64748b, "灰"),
        ];

        let row1 = h_flex()
            .gap_0p5()
            .items_center()
            .child(
                Button::new("bubble-bold")
                    .ghost()
                    .xsmall()
                    .label("B")
                    .tooltip(tip("加粗", "Bold", "format_bold"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap("**", "**", "bold", window, cx)
                    })),
            )
            .child(
                Button::new("bubble-italic")
                    .ghost()
                    .xsmall()
                    .label("I")
                    .tooltip(tip("斜体", "Italic", "format_italic"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap("*", "*", "italic", window, cx)
                    })),
            )
            .child(
                Button::new("bubble-strike")
                    .ghost()
                    .xsmall()
                    .label("S")
                    .tooltip(locale.t("删除线", "Strikethrough"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap("~~", "~~", "strike", window, cx)
                    })),
            )
            .child(
                Button::new("bubble-code")
                    .ghost()
                    .xsmall()
                    .label("<>")
                    .tooltip(locale.t("行内代码", "Inline Code"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap("`", "`", "code", window, cx)
                    })),
            )
            .child(
                Button::new("bubble-highlight")
                    .ghost()
                    .xsmall()
                    .label(locale.t("高亮", "Mark"))
                    .tooltip(locale.t("高亮标记", "Highlight"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap("==", "==", "highlight", window, cx)
                    })),
            )
            .child(
                Button::new("bubble-link")
                    .ghost()
                    .xsmall()
                    .label(locale.t("链接", "Link"))
                    .tooltip(tip("插入链接", "Insert Link", "format_link"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap("[", "](https://)", "link", window, cx)
                    })),
            )
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(border))
            .children(
                color_swatches
                    .iter()
                    .enumerate()
                    .map(|(i, &(hex, u, _name))| {
                        div()
                            .id(("bubble-color", i))
                            .w(px(14.))
                            .h(px(14.))
                            .mx(px(2.))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(rgb(u))
                            .border_1()
                            .border_color(border)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                let prefix = format!("<span style=\"color:{hex}\">");
                                this.format_wrap(&prefix, "</span>", "文本", window, cx);
                            }))
                    }),
            )
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(border))
            .child(
                Button::new("bubble-size-lg")
                    .ghost()
                    .xsmall()
                    .label("A+")
                    .tooltip(locale.t("大号字体 (20px)", "Large (20px)"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap(
                            "<span style=\"font-size:20px\">",
                            "</span>",
                            "文本",
                            window,
                            cx,
                        )
                    })),
            )
            .child(
                Button::new("bubble-size-sm")
                    .ghost()
                    .xsmall()
                    .label("A-")
                    .tooltip(locale.t("小号字体 (13px)", "Small (13px)"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.format_wrap(
                            "<span style=\"font-size:13px\">",
                            "</span>",
                            "文本",
                            window,
                            cx,
                        )
                    })),
            );

        let ai_prompts = if self.app_state.ai_config.enabled {
            self.app_state.ai_config.prompts.clone()
        } else {
            Vec::new()
        };
        let weak = cx.weak_entity();
        let editor_id = self.docs[ix].editor.entity_id();
        let revision = self.docs[ix].revision;
        let selection = ed.selected_range();

        let pill = v_flex()
            .id("bubble-toolbar")
            .px_2()
            .py_1p5()
            .gap_1()
            .bg(popover)
            .border_1()
            .border_color(border)
            .rounded_lg()
            .shadow_md()
            .child(row1)
            .child(
                Button::new("bubble-font")
                    .ghost()
                    .xsmall()
                    .label(locale.t("字体…", "Font…"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_selection_font_picker(ix, window, cx);
                    })),
            )
            .when(!ai_prompts.is_empty(), |box_| {
                box_.child(
                    Button::new("bubble-ai")
                        .ghost()
                        .xsmall()
                        .label("AI")
                        .icon(gpui_kit::assets::IconName::ChevronDown)
                        .dropdown_menu(move |mut menu, _, _| {
                            menu = menu.scrollable(true).max_h(px(260.));
                            for preset in &ai_prompts {
                                let weak = weak.clone();
                                let preset = preset.clone();
                                let selection = selection.clone();
                                menu = menu.item(PopupMenuItem::new(preset.name.clone()).on_click(
                                    move |_, window, cx| {
                                        weak.update(cx, |this, cx| {
                                            if this
                                                .active
                                                .and_then(|i| this.docs.get(i))
                                                .is_some_and(|doc| {
                                                    doc.editor.entity_id() == editor_id
                                                        && doc.revision == revision
                                                        && doc.editor.read(cx).selected_range()
                                                            == selection
                                                })
                                            {
                                                this.run_ai_prompt_action(
                                                    preset.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })
                                        .ok();
                                    },
                                ));
                            }
                            menu
                        }),
                )
            });

        Some(
            deferred(anchored().position(pos).snap_to_window().child(pill))
                .with_priority(1)
                .into_any_element(),
        )
    }

    // Action handlers ---------------------------------------------------------

    pub(crate) fn on_format_bold(
        &mut self,
        _: &FormatBold,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t("加粗文本", "bold text");
        self.format_wrap("**", "**", ph, window, cx);
    }

    pub(crate) fn on_format_italic(
        &mut self,
        _: &FormatItalic,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t("斜体文本", "italic text");
        self.format_wrap("*", "*", ph, window, cx);
    }

    pub(crate) fn on_format_strike(
        &mut self,
        _: &FormatStrike,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t("删除线", "strikethrough");
        self.format_wrap("~~", "~~", ph, window, cx);
    }

    pub(crate) fn on_format_inline_code(
        &mut self,
        _: &FormatInlineCode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t("代码", "code");
        self.format_wrap("`", "`", ph, window, cx);
    }

    pub(crate) fn on_format_link(
        &mut self,
        _: &FormatLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t("链接文字", "link text");
        self.format_wrap("[", "](https://)", ph, window, cx);
    }

    pub(crate) fn on_format_highlight(
        &mut self,
        _: &FormatHighlight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t("高亮文本", "highlighted");
        self.format_wrap("==", "==", ph, window, cx);
    }

    pub(crate) fn on_insert_h1(
        &mut self,
        _: &InsertHeading1,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("# ", window, cx);
    }

    pub(crate) fn on_insert_h2(
        &mut self,
        _: &InsertHeading2,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("## ", window, cx);
    }

    pub(crate) fn on_insert_h3(
        &mut self,
        _: &InsertHeading3,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("### ", window, cx);
    }

    pub(crate) fn on_insert_task(
        &mut self,
        _: &InsertTaskList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("- [ ] ", window, cx);
    }

    pub(crate) fn on_insert_bullet(
        &mut self,
        _: &InsertBulletList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("- ", window, cx);
    }

    pub(crate) fn on_insert_numbered(
        &mut self,
        _: &InsertNumberedList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("1. ", window, cx);
    }

    pub(crate) fn on_insert_table(
        &mut self,
        _: &InsertTable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet(
            "| 列 1 | 列 2 | 列 3 |\n| --- | --- | --- |\n|  |  |  |\n",
            window,
            cx,
        );
    }

    pub(crate) fn on_insert_code_block(
        &mut self,
        _: &InsertCodeBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("```\n\n```\n", window, cx);
    }

    pub(crate) fn on_insert_math_block(
        &mut self,
        _: &InsertMathBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("$$\nE = mc^2\n$$\n", window, cx);
    }

    pub(crate) fn on_insert_mermaid_block(
        &mut self,
        _: &InsertMermaidBlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet(
            "```mermaid\nflowchart LR\n  A[开始] --> B[处理] --> C[完成]\n```\n",
            window,
            cx,
        );
    }

    pub(crate) fn on_insert_quote(
        &mut self,
        _: &InsertQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("> ", window, cx);
    }

    pub(crate) fn on_insert_callout_tip(
        &mut self,
        _: &InsertCalloutTip,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("> [!TIP]\n> ", window, cx);
    }

    pub(crate) fn on_insert_callout_note(
        &mut self,
        _: &InsertCalloutNote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("> [!NOTE]\n> ", window, cx);
    }

    pub(crate) fn on_insert_callout_warning(
        &mut self,
        _: &InsertCalloutWarning,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("> [!WARNING]\n> ", window, cx);
    }

    pub(crate) fn on_insert_divider(
        &mut self,
        _: &InsertDivider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_snippet("---\n", window, cx);
    }
}
