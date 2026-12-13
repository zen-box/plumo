//! Full-text search and command palette modals.
mod search;

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FontWeight, KeyDownEvent, ScrollEvent,
    SharedString, Window, div, px,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState, Position},
    notification::Notification,
    v_flex,
};
use plumo_core::local_vault::{LocalSecurityMode, read_note_with_key};

use crate::{
    app::{SettingsPage as Page, Workspace},
    settings::SettingsTab as Tab,
    state::ViewMode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteMode {
    Search,
    Commands,
}

#[derive(Debug, Clone)]
pub(crate) struct SearchHit {
    pub(crate) path: PathBuf,
    pub(crate) title: String,
    pub(crate) line: usize,
    pub(crate) snippet: String,
}

#[derive(Debug, Clone, Copy)]
enum Hint {
    None,
    /// Literal text shown as-is, e.g. a query prefix.
    Text(&'static str),
    /// A customizable keybinding id, shown with the user's current keys.
    Key(&'static str),
}

#[derive(Debug, Clone, Copy)]
struct PaletteCmd {
    id: &'static str,
    zh: &'static str,
    en: &'static str,
    aliases: &'static str,
    hint: Hint,
}

const fn cmd(
    id: &'static str,
    zh: &'static str,
    en: &'static str,
    aliases: &'static str,
    hint: Hint,
) -> PaletteCmd {
    PaletteCmd {
        id,
        zh,
        en,
        aliases,
        hint,
    }
}

/// Every palette entry. Overlays and settings pages are reachable from here,
/// so keep this list in step with the rail, the settings tabs and menus.
const COMMANDS: &[PaletteCmd] = &[
    cmd(
        "new_note",
        "新建笔记",
        "New Note",
        "xinjianbiji xinjian xjbj xj nn",
        Hint::Key("new_note"),
    ),
    cmd(
        "focus_filter",
        "筛选笔记",
        "Filter Notes",
        "shaixuanbiji shaixuan sxbj sx fn",
        Hint::Key("focus_filter"),
    ),
    cmd(
        "search",
        "全文搜索笔记内容",
        "Full-Text Search",
        "quanwen sousuo quanwensousuo qw qwss ss fts",
        Hint::Key("fulltext_search"),
    ),
    cmd(
        "tags",
        "浏览标签",
        "Browse tags",
        "liulanbiaoqian biaoqian llbq bq bt",
        Hint::Text("tags:"),
    ),
    cmd(
        "links",
        "反向链接",
        "Backlinks",
        "fanxianglianjie fanlian fxlj fl bl",
        Hint::Text("links:"),
    ),
    cmd(
        "template_daily",
        "模板：日记",
        "Template: Journal",
        "muban riji mb rj tj",
        Hint::None,
    ),
    cmd(
        "template_meeting",
        "模板：会议记录",
        "Template: Meeting",
        "muban huiyijilu mb hyjl tm",
        Hint::None,
    ),
    cmd(
        "template_project",
        "模板：项目计划",
        "Template: Project",
        "muban xiangmujihua mb xmjh tp",
        Hint::None,
    ),
    cmd(
        "open_explorer",
        "探索：图谱 · 表格 · 看板 · 日历 · 画廊",
        "Explore: graph, table, board, calendar, gallery",
        "tansuo tupu biaoge kanban rili hualang ts oe",
        Hint::None,
    ),
    cmd(
        "open_history",
        "版本历史与备份",
        "History & backups",
        "banbenlishi beifen bbls ls bf hb",
        Hint::None,
    ),
    cmd(
        "ai_summary",
        "AI 摘要与待办（本机模型）",
        "AI summary & tasks (local model)",
        "zhaiyao daiban zy db ast",
        Hint::None,
    ),
    cmd(
        "collab",
        "本机协作草稿",
        "Local collab draft",
        "xiezuocaogao xiezuo xzcg xz lcd",
        Hint::None,
    ),
    cmd(
        "sync_now",
        "立即同步",
        "Sync Now",
        "lijitongbu tongbu ljtb tb sn",
        Hint::None,
    ),
    cmd(
        "open_settings",
        "打开设置",
        "Open Settings",
        "dakaishezhi shezhi dksz sz os",
        Hint::Key("open_settings"),
    ),
    cmd(
        "open_themes",
        "外观与主题",
        "Appearance & Themes",
        "waiguan zhuti wg zt at",
        Hint::None,
    ),
    cmd(
        "edit_theme",
        "编辑主题",
        "Edit Theme",
        "bianjizhuti bjzt et",
        Hint::None,
    ),
    cmd("open_plugins", "插件", "Plugins", "chajian cj", Hint::None),
    cmd(
        "official_plugins",
        "官方插件",
        "Official plugins",
        "guanfang chajian gfcj",
        Hint::None,
    ),
    cmd(
        "official_themes",
        "官方主题",
        "Official themes",
        "guanfang zhuti gfzt",
        Hint::None,
    ),
    cmd(
        "open_ai_settings",
        "AI 与语音设置",
        "AI & Voice Settings",
        "yuyinshezhi yuyin yysz yy avs",
        Hint::None,
    ),
    cmd(
        "sync_settings",
        "同步与加密设置",
        "Sync & Encryption Settings",
        "tongbushezhi jiami tbsz jm ses",
        Hint::None,
    ),
    cmd(
        "mode_live",
        "切换到「所见」模式",
        "Switch to Live Mode",
        "suojianmoshi suojian sjms sj slm",
        Hint::None,
    ),
    cmd(
        "mode_source",
        "切换到「源码」模式",
        "Switch to Source Mode",
        "yuanmamoshi yuanma ymms ym ssm",
        Hint::None,
    ),
    cmd(
        "mode_split",
        "切换到「分屏」模式",
        "Switch to Split Mode",
        "fenpingmoshi fenping fpms fp sspm",
        Hint::None,
    ),
    cmd(
        "mode_preview",
        "切换到「预览」模式",
        "Switch to Preview Mode",
        "yulanmoshi yulan ylms yl spm",
        Hint::None,
    ),
    cmd(
        "toggle_focus",
        "专注模式",
        "Focus Mode",
        "zhuanzhumoshi zhuanzhu zzms zz fm",
        Hint::Key("toggle_focus"),
    ),
    cmd(
        "toggle_theme",
        "切换深色 / 浅色主题",
        "Toggle Dark / Light Theme",
        "qiehuanzhuti shense qianse qhzt ssqs tt",
        Hint::Key("toggle_theme"),
    ),
    cmd(
        "toggle_lang",
        "切换界面语言",
        "Toggle Language",
        "qiehuanyuyan yuyan qhyy tl",
        Hint::None,
    ),
    cmd(
        "toggle_sidebar",
        "显示 / 隐藏侧栏",
        "Toggle Sidebar",
        "xianshicelan yincangcelan celan cl tsb",
        Hint::Key("toggle_sidebar"),
    ),
    cmd(
        "open_folder",
        "打开或切换笔记库",
        "Open or Switch Vault",
        "dakaibijiku qiehuanbijiku bijiku dkbjk qhbjk bjk osv ov",
        Hint::Key("open_folder"),
    ),
];

pub(crate) struct PaletteState {
    pub(crate) mode: Option<PaletteMode>,
    pub(crate) input: Entity<InputState>,
    pub(crate) selected: usize,
    pub(crate) hits: Vec<SearchHit>,
}

impl PaletteState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        Self {
            mode: None,
            input,
            selected: 0,
            hits: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct DynamicCmd {
    id: String,
    label: String,
    hint: String,
}

impl Workspace {
    pub(crate) fn open_palette_mode(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlays(cx);
        self.library_view.search = None;
        self.palette.mode = Some(mode);
        self.palette.selected = 0;
        self.palette.hits.clear();
        let placeholder = match mode {
            PaletteMode::Commands => self.locale.t("搜索命令…", "Search commands…"),
            PaletteMode::Search => self.locale.t("搜索笔记内容…", "Search note contents…"),
        };
        self.palette.input.update(cx, |inp, cx| {
            inp.set_placeholder(placeholder, window, cx);
            inp.set_value("", window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn close_palette(&mut self, cx: &mut Context<Self>) {
        self.palette.mode = None;
        self.palette.hits.clear();
        self.library_view.search = None;
        cx.notify();
    }

    pub(crate) fn on_palette_input_event(
        &mut self,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = self.palette.mode else {
            return;
        };
        match event {
            InputEvent::Change => {
                self.palette.selected = 0;
                if mode == PaletteMode::Search {
                    self.recompute_fulltext_hits(window, cx);
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                self.confirm_palette_selection(window, cx);
            }
            _ => {}
        }
    }

    pub(crate) fn template_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_palette_mode(PaletteMode::Commands, window, cx);
        self.palette
            .input
            .update(cx, |input, cx| input.set_value("template_", window, cx));
    }

    pub(crate) fn new_from_template(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen || self.vault.index_of(path).is_none() {
            return;
        }
        let text = match self.docs.iter().find(|doc| doc.path == path) {
            Some(doc) => Ok(doc.editor.read(cx).value().to_string()),
            None => read_note_with_key(path, self.local_unlock_key.as_ref()),
        };
        match text {
            Ok(text) => self.create_template_note(&text, window, cx),
            Err(error) => {
                window.push_notification(Notification::error(error), cx);
            }
        }
    }

    fn create_template_note(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen
            || self.storage_busy(window, cx)
            || (self.app_state.local_security_mode != LocalSecurityMode::Plaintext
                && self.local_unlock_key.is_none())
        {
            return;
        }
        let path = match self.vault.create_note() {
            Ok(path) => path,
            Err(error) => {
                window.push_notification(Notification::error(error.to_string()), cx);
                return;
            }
        };
        self.refilter(cx);
        if self.docs.iter().any(|doc| doc.path == path) {
            window.push_notification(
                Notification::error(
                    self.locale
                        .t("文件名与已打开的笔记冲突", "A tab already uses this name"),
                ),
                cx,
            );
            return;
        }
        self.open_note(path.clone(), window, cx);
        if let Some(ix) = self
            .active
            .filter(|&i| self.docs[i].path == path && self.docs[i].saved_text.is_empty())
        {
            if self.view_mode == ViewMode::Preview {
                self.set_view_mode(ViewMode::Source, window, cx);
            }
            self.replace_text(ix, text, window, cx);
        }
    }

    fn filtered_commands(&self, cx: &App) -> Vec<DynamicCmd> {
        let q = self.palette.input.read(cx).value().trim().to_lowercase();
        let alias_query: String = q
            .chars()
            .filter(|&c| !c.is_whitespace() && !matches!(c, '-' | '_'))
            .collect();
        let locale = self.locale;
        let mut out: Vec<DynamicCmd> = COMMANDS
            .iter()
            .filter(|c| {
                q.is_empty()
                    || c.zh.to_lowercase().contains(&q)
                    || c.en.to_lowercase().contains(&q)
                    || locale.t(c.zh, c.en).to_lowercase().contains(&q)
                    || c.id.contains(&q)
                    || (!alias_query.is_empty()
                        && c.aliases
                            .split_whitespace()
                            .any(|alias| alias.starts_with(alias_query.as_str())))
            })
            .map(|c| DynamicCmd {
                id: c.id.to_string(),
                label: locale.t(c.zh, c.en).to_string(),
                hint: match c.hint {
                    Hint::None => String::new(),
                    Hint::Text(text) => text.to_string(),
                    Hint::Key(action) => self.app_state.shortcut(action),
                },
            })
            .collect();
        if self.app_state.ai_config.enabled {
            for p in &self.app_state.ai_config.prompts {
                let label = format!("✨ AI: {}", p.name);
                if q.is_empty()
                    || label.to_lowercase().contains(&q)
                    || p.instruction.to_lowercase().contains(&q)
                    || "ai".contains(&q)
                {
                    out.push(DynamicCmd {
                        id: format!("ai:{}", p.id),
                        label,
                        hint: if p.append {
                            locale.t("追加", "Append").to_string()
                        } else {
                            locale.t("替换", "Replace").to_string()
                        },
                    });
                }
            }
        }
        out
    }

    pub(crate) fn handle_palette_keydown(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mode) = self.palette.mode else {
            return false;
        };
        let count = match mode {
            PaletteMode::Search => self.palette.hits.len(),
            PaletteMode::Commands => self.filtered_commands(cx).len(),
        };
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close_palette(cx);
                self.focus_handle.focus(window, cx);
                true
            }
            "down" if count > 0 => {
                self.palette.selected = (self.palette.selected + 1) % count;
                cx.notify();
                true
            }
            "up" if count > 0 => {
                self.palette.selected = (self.palette.selected + count - 1) % count;
                cx.notify();
                true
            }
            "enter" => {
                self.confirm_palette_selection(window, cx);
                true
            }
            _ => false,
        }
    }

    fn confirm_palette_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.palette.mode else {
            return;
        };
        match mode {
            PaletteMode::Search => {
                if let Some(hit) = self.palette.hits.get(self.palette.selected).cloned() {
                    self.jump_to_search_hit(hit, window, cx);
                }
            }
            PaletteMode::Commands => {
                let cmds = self.filtered_commands(cx);
                if let Some(cmd) = cmds.get(self.palette.selected) {
                    self.execute_palette_cmd(&cmd.id, window, cx);
                }
            }
        }
    }

    fn jump_to_search_hit(&mut self, hit: SearchHit, window: &mut Window, cx: &mut Context<Self>) {
        if hit.path.as_os_str().is_empty() {
            self.library_search(
                &format!("tag:{}", hit.title.trim_start_matches('#')),
                window,
                cx,
            );
            return;
        }
        if self.locked_screen || self.vault.index_of(&hit.path).is_none() {
            return;
        }
        self.close_palette(cx);
        self.open_note(hit.path.clone(), window, cx);
        if !self.active.is_some_and(|ix| self.docs[ix].path == hit.path) {
            return;
        }
        if matches!(self.view_mode, ViewMode::Preview | ViewMode::Live) {
            self.set_view_mode(ViewMode::Source, window, cx);
        }
        if let Some(ix) = self.active {
            let editor = self.docs[ix].editor.clone();
            editor.update(cx, |ed, cx| {
                ed.set_cursor_position(Position::new(hit.line as u32, 0), window, cx);
                ed.focus(window, cx);
            });
            self.sync_split_scroll(ix, cx);
        }
    }

    fn execute_palette_cmd(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.close_palette(cx);
        self.focus_handle.focus(window, cx);
        if let Some(pid) = id.strip_prefix("ai:") {
            if let Some(preset) = self
                .app_state
                .ai_config
                .prompts
                .iter()
                .find(|p| p.id == pid)
                .cloned()
            {
                self.run_ai_prompt_action(preset, window, cx);
            }
            return;
        }
        match id {
            "new_note" => self.new_note(window, cx),
            "focus_filter" => self.focus_filter(window, cx),
            "tags" => self.library_search("tags:", window, cx),
            "links" => self.library_search("links:", window, cx),
            "template_daily" => self.create_template_note(
                self.locale.t(
                    "# 日记\n\n## 今天的目标\n- [ ] \n\n## 回顾\n",
                    "# Journal\n\n## Today's goals\n- [ ] \n\n## Reflection\n",
                ),
                window,
                cx,
            ),
            "template_meeting" => self.create_template_note(
                self.locale.t(
                    "# 会议记录\n\n参与人：\n\n## 议题\n\n## 决定\n\n## 行动项\n- [ ] ",
                    "# Meeting\n\nAttendees: \n\n## Agenda\n\n## Decisions\n\n## Actions\n- [ ] ",
                ),
                window,
                cx,
            ),
            "template_project" => self.create_template_note(
                self.locale.t(
                    "# 项目计划\n\n## 目标\n\n## 里程碑\n- [ ] \n\n## 风险\n",
                    "# Project\n\n## Goals\n\n## Milestones\n- [ ] \n\n## Risks\n",
                ),
                window,
                cx,
            ),
            "search" => self.open_palette_mode(PaletteMode::Search, window, cx),
            "sync_now" => self.run_sync_background(false, window, cx),
            "open_settings" => self.open_settings(window, cx),
            "open_explorer" => self.open_explorer(window, cx),
            "open_history" => self.open_protection(window, cx),
            "ai_summary" => self.open_note_tool(false, window, cx),
            "collab" => self.open_note_tool(true, window, cx),
            "open_themes" => self.open_settings_page(Tab::Appearance, Page::Main, window, cx),
            "edit_theme" => self.open_settings_page(Tab::Appearance, Page::Editor, window, cx),
            "open_plugins" => self.open_settings_page(Tab::Plugins, Page::Main, window, cx),
            "official_plugins" => self.open_settings_page(Tab::Plugins, Page::Online, window, cx),
            "official_themes" => self.open_settings_page(Tab::Appearance, Page::Online, window, cx),
            "open_ai_settings" => self.open_settings_page(Tab::Ai, Page::Main, window, cx),
            "sync_settings" => self.open_settings_page(Tab::Sync, Page::Main, window, cx),
            "toggle_focus" => self.toggle_focus_mode(cx),
            "mode_live" => self.set_view_mode(ViewMode::Live, window, cx),
            "mode_source" => self.set_view_mode(ViewMode::Source, window, cx),
            "mode_split" => self.set_view_mode(ViewMode::Split, window, cx),
            "mode_preview" => self.set_view_mode(ViewMode::Preview, window, cx),
            "toggle_theme" => self.toggle_theme(window, cx),
            "toggle_lang" => self.toggle_locale(window, cx),
            "toggle_sidebar" => self.toggle_sidebar(cx),
            "open_folder" => self.open_folder(window, cx),
            _ => {}
        }
    }

    pub(crate) fn render_palette_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mode = self.palette.mode?;
        let locale = self.locale;
        let theme = cx.theme();
        let (bg, border, fg, muted, active_bg, hover_bg) = (
            theme.background,
            theme.border,
            theme.foreground,
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
        );
        let (title, action) = match mode {
            PaletteMode::Search => (locale.t("全文搜索", "Full-Text Search"), "fulltext_search"),
            PaletteMode::Commands => (locale.t("命令面板", "Command Palette"), "command_palette"),
        };
        let shortcut = self.app_state.shortcut(action);

        let list_body: AnyElement = match mode {
            PaletteMode::Search => {
                if self.palette.hits.is_empty() {
                    let q = self.palette.input.read(cx).value();
                    div()
                        .p_4()
                        .text_xs()
                        .text_color(muted)
                        .child(if self.library_view.search.is_some() {
                            locale.t("正在搜索…", "Searching…")
                        } else if q.trim().is_empty() {
                            locale.t(
                                "关键词、title:标题、path:目录、tag:标签、links:",
                                "Keywords, title:name, path:folder, tag:name, links:",
                            )
                        } else {
                            locale.t("未找到匹配内容", "No matches found")
                        })
                        .into_any_element()
                } else {
                    v_flex()
                        .gap_1()
                        .children(self.palette.hits.iter().enumerate().map(|(i, hit)| {
                            let is_sel = i == self.palette.selected;
                            let hit_click = hit.clone();
                            v_flex()
                                .id(("ft-hit", i))
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .cursor_pointer()
                                .when(is_sel, |r| r.bg(active_bg))
                                .when(!is_sel, |r| r.hover(move |s| s.bg(hover_bg)))
                                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    this.jump_to_search_hit(hit_click.clone(), window, cx)
                                }))
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg)
                                                .child(hit.title.clone()),
                                        )
                                        .child(div().text_xs().text_color(muted).child(
                                            if hit.path.as_os_str().is_empty() {
                                                hit.line.to_string()
                                            } else {
                                                format!("L{}", hit.line + 1)
                                            },
                                        )),
                                )
                                .child(div().text_xs().text_color(muted).child(hit.snippet.clone()))
                        }))
                        .into_any_element()
                }
            }
            PaletteMode::Commands => {
                let cmds = self.filtered_commands(cx);
                v_flex()
                    .gap_1()
                    .children(cmds.into_iter().enumerate().map(|(i, cmd)| {
                        let is_sel = i == self.palette.selected;
                        let cid = cmd.id.clone();
                        h_flex()
                            .id(SharedString::from(format!("cmd-item-{}", cmd.id)))
                            .px_3()
                            .py_2()
                            .justify_between()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .when(is_sel, |r| r.bg(active_bg))
                            .when(!is_sel, |r| r.hover(move |s| s.bg(hover_bg)))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.execute_palette_cmd(&cid, window, cx)
                            }))
                            .child(div().text_sm().text_color(fg).child(cmd.label))
                            .when(!cmd.hint.is_empty(), |r| {
                                r.child(div().text_xs().text_color(muted).child(cmd.hint))
                            })
                    }))
                    .into_any_element()
            }
        };

        Some(
            div()
                .id("palette-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .pt(px(80.))
                .bg(gpui::black().opacity(0.35))
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.close_palette(cx)))
                .child(
                    v_flex()
                        .id("palette-box")
                        .w(px(580.))
                        .max_h(px(440.))
                        .rounded_xl()
                        .overflow_hidden()
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .shadow_lg()
                        .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                        .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .px_4()
                                .py_2p5()
                                .justify_between()
                                .items_center()
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(Icon::new(Lucide::Search).small().text_color(muted))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(fg)
                                                .child(title),
                                        )
                                        .child(div().text_xs().text_color(muted).child(shortcut)),
                                )
                                .child(
                                    Button::new("palette-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(Lucide::X)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.close_palette(cx)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .p_3()
                                .border_b_1()
                                .border_color(border)
                                .child(Input::new(&self.palette.input).small()),
                        )
                        .child(
                            div()
                                .id("palette-scroll")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_2()
                                .child(list_body),
                        ),
                )
                .into_any_element(),
        )
    }
}
