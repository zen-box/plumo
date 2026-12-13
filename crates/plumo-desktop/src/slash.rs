//! `/` slash-command menu state, filtering, keyboard navigation and popup rendering.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, Window, anchored, deferred, div, point, px,
};
use gpui_kit::component::{ActiveTheme, h_flex, input::Position, v_flex};

use crate::{app::Workspace, i18n::Locale};

/// One entry in the `/` slash-command menu.
pub(crate) struct SlashItem {
    pub(crate) title_zh: &'static str,
    pub(crate) title_en: &'static str,
    pub(crate) desc_zh: &'static str,
    pub(crate) desc_en: &'static str,
    pub(crate) keywords: &'static str,
    pub(crate) snippet: &'static str,
}

impl SlashItem {
    pub(crate) fn title(&self, locale: Locale) -> &'static str {
        locale.t(self.title_zh, self.title_en)
    }
    pub(crate) fn desc(&self, locale: Locale) -> &'static str {
        locale.t(self.desc_zh, self.desc_en)
    }
}

pub(crate) const SLASH_ITEMS: &[SlashItem] = &[
    SlashItem {
        title_zh: "一级标题",
        title_en: "Heading 1",
        desc_zh: "大标题 #",
        desc_en: "Large heading #",
        keywords: "h1 bt biaoti title heading",
        snippet: "# ",
    },
    SlashItem {
        title_zh: "二级标题",
        title_en: "Heading 2",
        desc_zh: "中标题 ##",
        desc_en: "Medium heading ##",
        keywords: "h2 bt biaoti title heading",
        snippet: "## ",
    },
    SlashItem {
        title_zh: "三级标题",
        title_en: "Heading 3",
        desc_zh: "小标题 ###",
        desc_en: "Small heading ###",
        keywords: "h3 bt biaoti title heading",
        snippet: "### ",
    },
    SlashItem {
        title_zh: "任务列表",
        title_en: "Task List",
        desc_zh: "可勾选待办 - [ ]",
        desc_en: "Checklist - [ ]",
        keywords: "todo task rw renwu check",
        snippet: "- [ ] ",
    },
    SlashItem {
        title_zh: "无序列表",
        title_en: "Bullet List",
        desc_zh: "项目符号 -",
        desc_en: "Bulleted list -",
        keywords: "ul list bullet lb liebiao",
        snippet: "- ",
    },
    SlashItem {
        title_zh: "有序列表",
        title_en: "Numbered List",
        desc_zh: "编号列表 1.",
        desc_en: "Ordered list 1.",
        keywords: "ol num number lb liebiao",
        snippet: "1. ",
    },
    SlashItem {
        title_zh: "表格",
        title_en: "Table",
        desc_zh: "3 列 Markdown 表格",
        desc_en: "3-column table",
        keywords: "table bg biaoge",
        snippet: "| 列 1 | 列 2 | 列 3 |\n| --- | --- | --- |\n|  |  |  |\n",
    },
    SlashItem {
        title_zh: "代码块",
        title_en: "Code Block",
        desc_zh: "多行代码围栏",
        desc_en: "Fenced code block",
        keywords: "code dm daima fence",
        snippet: "```\n\n```\n",
    },
    SlashItem {
        title_zh: "数学公式",
        title_en: "Math Block",
        desc_zh: "块级公式 $$",
        desc_en: "Display math $$",
        keywords: "math latex gs gongshi formula",
        snippet: "$$\nE = mc^2\n$$\n",
    },
    SlashItem {
        title_zh: "Mermaid 图表",
        title_en: "Mermaid Diagram",
        desc_zh: "流程图 ```mermaid",
        desc_en: "Flowchart diagram",
        keywords: "mermaid chart flow diagram lct liuchengtu",
        snippet: "```mermaid\nflowchart LR\n  A[开始] --> B[处理] --> C[完成]\n```\n",
    },
    SlashItem {
        title_zh: "提示块",
        title_en: "Tip Callout",
        desc_zh: "绿色提示 > [!TIP]",
        desc_en: "Green callout > [!TIP]",
        keywords: "tip callout ts tishi",
        snippet: "> [!TIP]\n> ",
    },
    SlashItem {
        title_zh: "备注块",
        title_en: "Note Callout",
        desc_zh: "蓝色备注 > [!NOTE]",
        desc_en: "Blue callout > [!NOTE]",
        keywords: "note callout bz beizhu",
        snippet: "> [!NOTE]\n> ",
    },
    SlashItem {
        title_zh: "警告块",
        title_en: "Warning Callout",
        desc_zh: "橙色警告 > [!WARNING]",
        desc_en: "Amber callout > [!WARNING]",
        keywords: "warn warning callout jg jinggao",
        snippet: "> [!WARNING]\n> ",
    },
    SlashItem {
        title_zh: "引用",
        title_en: "Quote",
        desc_zh: "块级引用 >",
        desc_en: "Blockquote >",
        keywords: "quote yy yinyong",
        snippet: "> ",
    },
    SlashItem {
        title_zh: "分割线",
        title_en: "Divider",
        desc_zh: "水平分隔线 ---",
        desc_en: "Horizontal rule ---",
        keywords: "hr divider fgx fengexian",
        snippet: "---\n",
    },
];

/// Active `/` slash-command popup state.
#[derive(Debug, Clone)]
pub(crate) struct SlashMenuState {
    pub(crate) doc_ix: usize,
    pub(crate) trigger_offset: usize,
    pub(crate) cursor_offset: usize,
    pub(crate) query: String,
    pub(crate) selected: usize,
}

impl SlashMenuState {
    pub(crate) fn filtered_indices(&self) -> Vec<usize> {
        let q = self.query.trim().to_lowercase();
        SLASH_ITEMS
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                q.is_empty()
                    || item.title_zh.contains(&q)
                    || item.title_en.to_lowercase().contains(&q)
                    || item.desc_zh.to_lowercase().contains(&q)
                    || item.desc_en.to_lowercase().contains(&q)
                    || item.keywords.contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

impl Workspace {
    pub(crate) fn update_slash_menu(&mut self, ix: usize, text: &str, sel: Range<usize>) {
        if !sel.is_empty() || sel.start > text.len() || !text.is_char_boundary(sel.start) {
            self.slash_menu = None;
            return;
        }
        let cursor = sel.start;
        let line_start = text[..cursor].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let before = &text[line_start..cursor];
        let trimmed = before.trim_start_matches([' ', '\t']);
        let leading = before.len() - trimmed.len();
        let rest = trimmed
            .strip_prefix('/')
            .or_else(|| trimmed.strip_prefix('、'));
        let Some(query) = rest else {
            self.slash_menu = None;
            return;
        };
        if query.chars().count() > 16 || query.chars().any(char::is_whitespace) {
            self.slash_menu = None;
            return;
        }
        let prev_selected = self
            .slash_menu
            .as_ref()
            .filter(|m| m.doc_ix == ix && m.query == query)
            .map(|m| m.selected)
            .unwrap_or(0);
        let state = SlashMenuState {
            doc_ix: ix,
            trigger_offset: line_start + leading,
            cursor_offset: cursor,
            query: query.to_string(),
            selected: prev_selected,
        };
        let count = state.filtered_indices().len();
        if count == 0 {
            self.slash_menu = None;
        } else {
            self.slash_menu = Some(SlashMenuState {
                selected: state.selected.min(count - 1),
                ..state
            });
        }
    }

    pub(crate) fn slash_move(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.slash_menu.as_mut() else {
            return false;
        };
        let len = menu.filtered_indices().len();
        if len == 0 {
            return false;
        }
        let next = (menu.selected as isize + delta).rem_euclid(len as isize) as usize;
        menu.selected = next;
        cx.notify();
        true
    }

    pub(crate) fn slash_apply_index(
        &mut self,
        item_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.slash_menu.take() else {
            return;
        };
        let Some(item) = SLASH_ITEMS.get(item_idx) else {
            return;
        };
        let ix = menu.doc_ix;
        if ix >= self.docs.len() {
            return;
        }
        let editor = self.docs[ix].editor.clone();
        let mut text = editor.read(cx).value().to_string();
        if menu.trigger_offset <= menu.cursor_offset
            && menu.cursor_offset <= text.len()
            && text.is_char_boundary(menu.trigger_offset)
            && text.is_char_boundary(menu.cursor_offset)
        {
            text.replace_range(menu.trigger_offset..menu.cursor_offset, item.snippet);
            let new_pos = menu.trigger_offset + item.snippet.len();
            self.replace_text(ix, &text, window, cx);
            let line = text[..new_pos].bytes().filter(|&b| b == b'\n').count();
            let col_start = text[..new_pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let col = text[col_start..new_pos].encode_utf16().count();
            editor.update(cx, |editor, cx| {
                editor.set_cursor_position(Position::new(line as u32, col as u32), window, cx);
                editor.focus(window, cx);
            });
        }
        self.slash_menu = None;
        cx.notify();
    }

    pub(crate) fn slash_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.slash_menu.as_ref() else {
            return false;
        };
        let indices = menu.filtered_indices();
        let Some(&item_idx) = indices.get(menu.selected) else {
            self.slash_menu = None;
            return false;
        };
        self.slash_apply_index(item_idx, window, cx);
        true
    }

    pub(crate) fn slash_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.slash_menu.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Floating `/` slash-command menu anchored near the caret.
    pub(crate) fn render_slash_menu(
        &self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.slash_menu.as_ref()?;
        let indices = menu.filtered_indices();
        if indices.is_empty() {
            return None;
        }
        let ed = self.docs[ix].editor.read(cx);
        let (caret, line_h) = ed.cursor_layout()?;
        let pos = point(caret.origin.x, caret.origin.y + line_h + px(6.));
        let locale = self.locale;

        let theme = cx.theme();
        let (popover, border, fg, muted, active_bg, hover_bg) = (
            theme.popover,
            theme.border,
            theme.foreground,
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
        );

        let rows: Vec<AnyElement> = indices
            .iter()
            .enumerate()
            .map(|(row_i, &item_idx)| {
                let item = &SLASH_ITEMS[item_idx];
                let is_selected = row_i == menu.selected;
                h_flex()
                    .id(("slash-item", item_idx))
                    .px_2p5()
                    .py_1p5()
                    .gap_3()
                    .rounded_md()
                    .cursor_pointer()
                    .items_center()
                    .justify_between()
                    .when(is_selected, |r| r.bg(active_bg))
                    .when(!is_selected, |r| r.hover(|s| s.bg(hover_bg)))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(item.title(locale)),
                    )
                    .child(div().text_xs().text_color(muted).child(item.desc(locale)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.slash_apply_index(item_idx, window, cx)
                    }))
                    .into_any_element()
            })
            .collect();

        let header = locale.t("插入块（↑↓ 选择，Enter 确认）", "Insert block (↑↓ / Enter)");
        let card = v_flex()
            .id("slash-menu")
            .w(px(248.))
            .max_h(px(300.))
            .overflow_y_scroll()
            .p_1p5()
            .gap_0p5()
            .bg(popover)
            .border_1()
            .border_color(border)
            .rounded_lg()
            .shadow_md()
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(muted)
                    .child(header),
            )
            .children(rows);

        Some(
            deferred(anchored().position(pos).snap_to_window().child(card))
                .with_priority(1)
                .into_any_element(),
        )
    }
}
