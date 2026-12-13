//! Typora-style block-level Live Preview (WYSIWYG):
//! Inactive blocks render as rich formatted Markdown; clicking any block
//! reveals its raw Markdown editor in-place while surrounding blocks stay rendered.

use std::{ops::Range, path::Path};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, SharedString, SharedUri,
    Subscription, Window, div, px,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Editor, EditorState, Escape, InputEvent},
    notification::Notification,
    scroll::ScrollableElement,
    text::TextView,
    v_flex,
};
use plumo_core::blocks::split_blocks;

use crate::{
    app::Workspace, commands::editor_context_menu, editor::TOC_GUTTER, media::resolve_image,
};

pub(crate) struct LiveEditState {
    pub(crate) doc_ix: usize,
    pub(crate) block_ix: usize,
    pub(crate) range: Range<usize>,
    pub(crate) editor: Entity<EditorState>,
    _subscription: Subscription,
}

impl Workspace {
    pub(crate) fn live_activate_block(
        &mut self,
        doc_ix: usize,
        block_ix: usize,
        range: Range<usize>,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ph = self.locale.t(
            "输入 Markdown 内容（Esc 结束编辑）…",
            "Type Markdown (Esc to finish)…",
        );
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("markdown")
                .line_number(false)
                .soft_wrap(true)
                .placeholder(ph)
                .default_value(source)
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    this.live_sync_active_block(window, cx);
                }
            },
        );
        editor.update(cx, |ed, cx| ed.focus(window, cx));
        self.live_edit = Some(LiveEditState {
            doc_ix,
            block_ix,
            range,
            editor,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(crate) fn live_deactivate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_edit.take().is_some() {
            self.focus_handle.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn live_append_block(
        &mut self,
        doc_ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if doc_ix >= self.docs.len() {
            return;
        }
        let mut text = self.docs[doc_ix].editor.read(cx).value().to_string();
        if !text.is_empty() {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            if !text.ends_with("\n\n") {
                text.push('\n');
            }
        }
        let new_start = text.len();
        self.replace_text(doc_ix, &text, window, cx);
        let blocks = split_blocks(&text);
        let block_ix = blocks.len();
        self.live_activate_block(
            doc_ix,
            block_ix,
            new_start..new_start,
            String::new(),
            window,
            cx,
        );
    }

    fn live_sync_active_block(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.live_edit.as_mut() else {
            return;
        };
        let doc_ix = live.doc_ix;
        if doc_ix >= self.docs.len() {
            self.live_edit = None;
            return;
        }
        let new_block = live.editor.read(cx).value().to_string();
        let old_range = live.range.clone();
        let mut full = self.docs[doc_ix].editor.read(cx).value().to_string();
        if old_range.start <= old_range.end
            && old_range.end <= full.len()
            && full.is_char_boundary(old_range.start)
            && full.is_char_boundary(old_range.end)
        {
            full.replace_range(old_range.clone(), &new_block);
            live.range = old_range.start..(old_range.start + new_block.len());
            self.replace_text(doc_ix, &full, window, cx);
        }
    }

    pub(crate) fn render_live(
        &self,
        ix: usize,
        allow_toc: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let doc = &self.docs[ix];
        let full_text = doc.editor.read(cx).value().to_string();
        let blocks = split_blocks(&full_text);
        let dir = doc
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.vault.root.clone());
        let weak = cx.weak_entity();
        let locale = self.locale;
        let speech = self.speech_menu();
        let theme = cx.theme();
        let (hover_bg, accent, secondary, muted) = (
            theme.list_hover,
            theme.info,
            theme.secondary,
            theme.muted_foreground,
        );

        let active_live = self.live_edit.as_ref().filter(|l| l.doc_ix == ix);
        let toc = (allow_toc && self.show_toc && !doc.headings.is_empty())
            .then(|| self.render_toc(ix, cx));

        let mut rendered_blocks: Vec<AnyElement> = Vec::with_capacity(blocks.len() + 1);

        for (block_ix, block) in blocks.iter().enumerate() {
            let is_editing = active_live.is_some_and(|l| l.block_ix == block_ix);
            if is_editing {
                let live = active_live.unwrap();
                let line_count = live
                    .editor
                    .read(cx)
                    .value()
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count()
                    + 1;
                let h = ((line_count as f32) * 24.0 + 22.0).clamp(46.0, 440.0);
                let el = div()
                    .id(("live-edit-block", block_ix))
                    .w_full()
                    .my_1()
                    .pl_3()
                    .pr_2()
                    .py_1p5()
                    .rounded_md()
                    .border_l_2()
                    .border_color(accent)
                    .bg(secondary.opacity(0.32))
                    .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                    .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.live_deactivate(window, cx);
                        cx.stop_propagation();
                    }))
                    .child(
                        div().w_full().h(px(h)).child(
                            Editor::new(&live.editor)
                                .bordered(false)
                                .appearance(false)
                                .context_menu(move |_, _, _| editor_context_menu(locale, speech))
                                .h_full(),
                        ),
                    )
                    .into_any_element();
                rendered_blocks.push(el);
            } else {
                let range = block.range.clone();
                let src = block.source.clone();
                let dir_c = dir.clone();
                let weak_c = weak.clone();
                let block_id =
                    SharedString::from(format!("live-blk-{ix}-{block_ix}-{}", src.len()));
                let view = TextView::markdown(block_id, src.clone())
                    .selectable(false)
                    .scrollable(false)
                    .markdown_extensions(self.md_ext.clone())
                    .code_block_actions(move |code, _window: &mut Window, cx: &mut App| {
                        let lang = code.lang().unwrap_or_else(|| "text".into());
                        let raw = code.code().to_string();
                        let muted = cx.theme().muted_foreground;
                        let copy_label = locale.t("复制", "Copy");
                        let copied_msg = locale.t("已复制代码", "Code copied");
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(div().text_xs().text_color(muted).child(lang))
                            .child(
                                Button::new(SharedString::from(format!("live-copy-{}", raw.len())))
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::Copy)
                                    .label(copy_label)
                                    .on_click(move |_: &ClickEvent, window, cx| {
                                        cx.stop_propagation();
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            raw.clone(),
                                        ));
                                        window
                                            .push_notification(Notification::info(copied_msg), cx);
                                    }),
                            )
                    })
                    .image_source({
                        let dir = dir_c.clone();
                        move |uri: &SharedUri| resolve_image(&dir, uri)
                    })
                    .on_link_click(move |url: &SharedString, _: &ClickEvent, window, cx| {
                        let (w, d, u) = (weak_c.clone(), dir_c.clone(), url.to_string());
                        window.defer(cx, move |window, cx| {
                            w.update(cx, |this, cx| this.open_link(&u, &d, window, cx))
                                .ok();
                        });
                    });

                let empty_block = src.trim().is_empty();
                let el = div()
                    .id(("live-view-block", block_ix))
                    .w_full()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_text()
                    .hover(move |s| s.bg(hover_bg.opacity(0.45)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        this.live_activate_block(
                            ix,
                            block_ix,
                            range.clone(),
                            src.clone(),
                            window,
                            cx,
                        );
                    }))
                    .when(empty_block, |b| {
                        b.child(
                            div()
                                .text_sm()
                                .text_color(muted)
                                .child(locale.t("点击开始写作…", "Click to start writing…")),
                        )
                    })
                    .when(!empty_block, |b| b.child(view))
                    .into_any_element();
                rendered_blocks.push(el);
            }
        }

        // If user appended a brand-new block beyond `blocks.len()`
        if let Some(live) = active_live
            && live.block_ix >= blocks.len()
        {
            let el = div()
                .id("live-edit-appended")
                .w_full()
                .my_1()
                .pl_3()
                .pr_2()
                .py_1p5()
                .rounded_md()
                .border_l_2()
                .border_color(accent)
                .bg(secondary.opacity(0.32))
                .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    this.live_deactivate(window, cx);
                    cx.stop_propagation();
                }))
                .child(
                    div().w_full().h(px(72.)).child(
                        Editor::new(&live.editor)
                            .bordered(false)
                            .appearance(false)
                            .context_menu(move |_, _, _| editor_context_menu(locale, speech))
                            .h_full(),
                    ),
                )
                .into_any_element();
            rendered_blocks.push(el);
        }

        div()
            .id("live-pane")
            .relative()
            .size_full()
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.live_deactivate(window, cx);
            }))
            .child(
                div()
                    .id("live-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&doc.scroll)
                    .when(toc.is_some(), |pane| pane.pr(px(TOC_GUTTER)))
                    .child(
                        h_flex().w_full().justify_center().child(
                            v_flex()
                                .w_full()
                                .max_w(px(760.))
                                .px_8()
                                .py_6()
                                .gap_1()
                                .children(rendered_blocks)
                                .child(
                                    div()
                                        .id("live-add-block")
                                        .mt_3()
                                        .px_2()
                                        .py_3()
                                        .rounded_md()
                                        .cursor_text()
                                        .text_xs()
                                        .text_color(muted.opacity(0.7))
                                        .hover(move |s| s.bg(hover_bg.opacity(0.35)))
                                        .on_click(cx.listener(
                                            move |this, _: &ClickEvent, window, cx| {
                                                cx.stop_propagation();
                                                this.live_append_block(ix, window, cx);
                                            },
                                        ))
                                        .child(locale.t(
                                            "+ 点击此处继续写新段落…",
                                            "+ Click here to add a new block…",
                                        )),
                                ),
                        ),
                    ),
            )
            .vertical_scrollbar(&doc.scroll)
            .children(toc)
            .into_any_element()
    }
}
