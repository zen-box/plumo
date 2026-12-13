//! Title bar, icon rail, and note list / folder tree sidebar for [`Workspace`].
mod library;
pub(crate) use library::LibraryView;
use library::Scope;
const PAGE: usize = 120;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use gpui::prelude::*;
use gpui::{Anchor, AnyElement, ClickEvent, Context, FontWeight, SharedString, Window, div, px};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Icon, Selectable, Sizable, TitleBar, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::Input,
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    notification::Notification,
    scroll::ScrollableElement,
    v_flex,
};
use plumo_core::vault;

use crate::app::{SidebarPrompt, Workspace};
use crate::i18n::Locale;
use crate::palette::PaletteMode;

fn recent_vault_label(path: &Path, recent: &[PathBuf]) -> String {
    let Some(name) = path.file_name() else {
        return path.display().to_string();
    };
    let name = name.to_string_lossy();
    let duplicate = recent.iter().any(|other| {
        other.as_path() != path
            && other
                .file_name()
                .is_some_and(|other_name| other_name.to_string_lossy() == name)
    });
    if duplicate && let Some(parent) = path.parent() {
        format!("{name} · {}", parent.display())
    } else {
        name.into_owned()
    }
}

impl Workspace {
    pub(crate) fn render_title_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        TitleBar::new()
            .child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(Icon::new(Lucide::NotebookPen).small())
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Plumo"))
                    .child(div().text_color(muted).child(self.vault.name())),
            )
            .into_any_element()
    }

    pub(crate) fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (bg, border) = (theme.sidebar, theme.sidebar_border);
        let l = self.locale;
        // Shortcut hints follow the user's custom keybindings.
        let tip = |label: &str, action: &str| self.app_state.shortcut_hint(label, action);
        let sidebar_icon = if self.sidebar_visible {
            Lucide::PanelLeftClose
        } else {
            Lucide::PanelLeft
        };
        let weak = cx.weak_entity();
        let recent = self.app_state.recent_vaults.clone();
        let current = self.vault.root.clone();

        v_flex()
            .w(px(44.))
            .h_full()
            .flex_none()
            .items_center()
            .py_2()
            .gap_1()
            .bg(bg)
            .border_r_1()
            .border_color(border)
            .child(
                Button::new("rail-sidebar")
                    .ghost()
                    .icon(sidebar_icon)
                    .tooltip(tip(l.t("侧栏", "Sidebar"), "toggle_sidebar"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_sidebar(cx))),
            )
            .child(
                Button::new("rail-search")
                    .ghost()
                    .icon(Lucide::TextSearch)
                    .tooltip(tip(l.t("全文搜索", "Full-Text Search"), "fulltext_search"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_palette_mode(PaletteMode::Search, window, cx)
                    })),
            )
            .child(
                Button::new("rail-explore")
                    .ghost()
                    .icon(Lucide::Network)
                    .tooltip(l.t(
                        "探索：图谱 · 表格 · 看板 · 日历 · 画廊",
                        "Explore: graph, table, board, calendar, gallery",
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_explorer(window, cx)
                    })),
            )
            .child(
                Button::new("rail-history")
                    .ghost()
                    .icon(Lucide::RotateCcwClock)
                    .tooltip(l.t("版本历史与备份", "History & backups"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_protection(window, cx)
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("rail-vault")
                    .ghost()
                    .icon(Lucide::FolderOpen)
                    .tooltip(tip(
                        l.t("笔记库：打开或切换", "Vaults: open or switch"),
                        "open_folder",
                    ))
                    .dropdown_menu_with_anchor(
                        Anchor::BottomLeft,
                        move |mut menu: PopupMenu, window, cx| {
                            let weak_open = weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new(l.t("打开文件夹", "Open Folder"))
                                    .icon(Lucide::FolderOpen)
                                    .on_click(move |_, window, cx| {
                                        weak_open
                                            .update(cx, |this, cx| this.open_folder(window, cx))
                                            .ok();
                                    }),
                            );
                            let here = current.clone();
                            menu = menu.item(
                                PopupMenuItem::new(
                                    l.t("在文件管理器中显示", "Reveal in file manager"),
                                )
                                .icon(Lucide::ExternalLink)
                                .on_click(move |_, _, cx| cx.reveal_path(&here)),
                            );
                            if !recent.is_empty() {
                                menu = menu
                                    .separator()
                                    .item(PopupMenuItem::label(l.t("最近打开", "Recently opened")));
                                for vault_path in &recent {
                                    let label = recent_vault_label(vault_path, &recent);
                                    let is_current = vault_path == &current;
                                    let available = vault_path.is_dir();
                                    let path = vault_path.clone();
                                    let weak_v = weak.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(label)
                                            .icon(Lucide::Folder)
                                            .checked(is_current)
                                            .disabled(!is_current && !available)
                                            .on_click(move |_, window, cx| {
                                                if !is_current && path.is_dir() {
                                                    weak_v
                                                        .update(cx, |this, cx| {
                                                            this.switch_vault(
                                                                path.clone(),
                                                                window,
                                                                cx,
                                                            )
                                                        })
                                                        .ok();
                                                }
                                            }),
                                    );
                                }
                                let removable: Vec<_> = recent
                                    .iter()
                                    .filter(|path| path.as_path() != current.as_path())
                                    .map(|path| (recent_vault_label(path, &recent), path.clone()))
                                    .collect();
                                if !removable.is_empty() {
                                    let weak = weak.clone();
                                    menu = menu.separator().submenu(
                                        l.t(
                                            "从最近打开的笔记库中移除",
                                            "Remove from Recent Vaults",
                                        ),
                                        window,
                                        cx,
                                        move |menu, _, _| {
                                            removable.iter().fold(menu, |menu, (label, path)| {
                                                let weak = weak.clone();
                                                let path = path.clone();
                                                menu.item(
                                                    PopupMenuItem::new(label.clone()).on_click(
                                                        move |_, window, cx| {
                                                            weak.update(cx, |this, cx| {
                                                                this.forget_recent_vault(
                                                                    &path, window, cx,
                                                                )
                                                            })
                                                            .ok();
                                                        },
                                                    ),
                                                )
                                            })
                                        },
                                    );
                                }
                            }
                            menu
                        },
                    ),
            )
            .child(
                Button::new("rail-settings")
                    .ghost()
                    .icon(Lucide::Settings)
                    .tooltip(tip(l.t("设置", "Settings"), "open_settings"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_settings(window, cx)
                    })),
            )
            .into_any_element()
    }

    fn forget_recent_vault(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if path == self.vault.root.as_path() {
            return;
        }
        if let Err(error) = self.app_state.forget_recent_vault(path) {
            let label = self
                .locale
                .t("无法更新最近打开的笔记库", "Could not update recent vaults");
            window.push_notification(Notification::error(format!("{label} · {error}")), cx);
        }
        cx.notify();
    }

    pub(crate) fn search_from_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.filter.read(cx).value();
        self.library_search(query.trim(), window, cx);
    }

    pub(crate) fn confirm_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&ix) = self.sidebar_note_indices(1).first() {
            self.open_note(self.vault.notes[ix].path.clone(), window, cx);
        } else if !self.filter.read(cx).value().trim().is_empty() {
            self.search_from_filter(window, cx);
        }
    }

    pub(crate) fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (bg, panel_bg, border, fg, muted) = (
            theme.sidebar,
            theme.background,
            theme.sidebar_border,
            theme.sidebar_foreground,
            theme.muted_foreground,
        );
        let searching = !self.filter.read(cx).value().trim().is_empty();
        let scope = self.scope();
        let mut items = if self.sidebar_tree_mode && !searching && scope == Scope::All {
            self.render_tree_items(cx)
        } else {
            self.render_flat_cards(searching, cx)
        };
        if items.len() > PAGE + self.library_view.extra {
            items.pop();
            items.push(
                Button::new("notes-more")
                    .ghost()
                    .small()
                    .label(self.locale.t("加载更多", "Load more"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.library_view.extra += PAGE;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }

        let root_dir = self.vault.root.clone();
        let tree_icon = if self.sidebar_tree_mode {
            Lucide::List
        } else {
            Lucide::FolderTree
        };
        let tree_tip = if self.sidebar_tree_mode {
            self.locale.t("切换为列表视图", "Show as list")
        } else {
            self.locale.t("切换为目录树视图", "Show as folder tree")
        };

        v_flex()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_2()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(muted).child(format!(
                        "{} {}",
                        self.vault.notes.len(),
                        self.locale.t("篇笔记", "notes")
                    )))
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("sidebar-tree-toggle")
                                    .ghost()
                                    .xsmall()
                                    .icon(tree_icon)
                                    .tooltip(tree_tip)
                                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        this.toggle_scope(Scope::All, cx);
                                        this.toggle_sidebar_tree_mode(cx)
                                    })),
                            )
                            .child(
                                Button::new("sidebar-new-folder")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::FolderPlus)
                                    .tooltip(self.locale.t("新建文件夹", "New folder"))
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.begin_new_folder(root_dir.clone(), window, cx)
                                        },
                                    )),
                            )
                            .child(
                                Button::new("sidebar-new")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::Plus)
                                    .tooltip(self.app_state.shortcut_hint(
                                        self.locale.t("新建笔记", "New Note"),
                                        "new_note",
                                    ))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.new_note(window, cx)
                                    })),
                            ),
                    ),
            )
            .child(
                div().px_3().pb_2().child(
                    Input::new(&self.filter)
                        .small()
                        .prefix(Icon::new(Lucide::Search).small().text_color(muted))
                        .cleanable(true),
                ),
            )
            .child(
                h_flex()
                    .px_3()
                    .pb_2()
                    .justify_between()
                    .child(
                        Button::new("favorites")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Star)
                            .selected(scope == Scope::Favorites)
                            .tooltip(self.locale.t("收藏", "Favorites"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.toggle_scope(Scope::Favorites, cx)
                            })),
                    )
                    .child(
                        Button::new("recent")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Clock)
                            .selected(scope == Scope::Recent)
                            .tooltip(self.locale.t("最近打开", "Recently opened"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.toggle_scope(Scope::Recent, cx)
                            })),
                    )
                    .child(
                        Button::new("tags")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Tag)
                            .tooltip(self.locale.t("标签", "Tags"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.library_search("tags:", window, cx)
                            })),
                    )
                    .child(
                        Button::new("backlinks")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Link)
                            .tooltip(
                                self.locale
                                    .t("当前笔记的反向链接", "Backlinks to this note"),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.library_search("links:", window, cx)
                            })),
                    )
                    .child(
                        Button::new("templates")
                            .ghost()
                            .xsmall()
                            .icon(Lucide::NotebookPen)
                            .tooltip(self.locale.t("从模板新建", "New from template"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.template_picker(window, cx)
                            })),
                    ),
            )
            .when(self.library_view.failed, |s| {
                s.child(
                    div().px_3().text_xs().text_color(muted).child(
                        self.locale
                            .t("收藏和最近记录未保存", "Library changes not saved"),
                    ),
                )
            })
            .when_some(self.sidebar_prompt.as_ref(), |sidebar, prompt| {
                let title = match prompt {
                    SidebarPrompt::RenameNote { original_name, .. } => {
                        format!("{} 「{original_name}」", self.locale.t("重命名", "Rename"))
                    }
                    SidebarPrompt::NewFolder { parent_label, .. } => {
                        format!(
                            "{} · {parent_label}",
                            self.locale.t("新建文件夹", "New folder")
                        )
                    }
                };
                sidebar.child(
                    v_flex()
                        .mx_3()
                        .mb_2()
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .border_1()
                        .border_color(border)
                        .bg(panel_bg)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(muted)
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    Button::new("prompt-cancel")
                                        .ghost()
                                        .xsmall()
                                        .icon(Lucide::X)
                                        .tooltip(self.locale.t("取消", "Cancel"))
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.cancel_sidebar_prompt(window, cx)
                                            },
                                        )),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .child(div().flex_1().child(Input::new(&self.prompt_input).small()))
                                .child(
                                    Button::new("prompt-ok")
                                        .primary()
                                        .small()
                                        .label(self.locale.t("确定", "OK"))
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.confirm_sidebar_prompt(window, cx)
                                            },
                                        )),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .id("note-list-pane")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .id("note-list")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.list_scroll)
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .when(items.is_empty(), |list| {
                                list.child(
                                    v_flex()
                                        .items_start()
                                        .p_4()
                                        .gap_2()
                                        .child(div().text_sm().text_color(muted).child(
                                            self.locale.t("没有匹配的笔记", "No matching notes"),
                                        ))
                                        .child(
                                            Button::new("sidebar-fulltext-search")
                                                .ghost()
                                                .small()
                                                .icon(Lucide::TextSearch)
                                                .label(
                                                    self.locale.t("全文搜索", "Full-Text Search"),
                                                )
                                                .tooltip(self.app_state.shortcut_hint(
                                                    self.locale.t("全文搜索", "Full-Text Search"),
                                                    "fulltext_search",
                                                ))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.search_from_filter(window, cx)
                                                    },
                                                )),
                                        ),
                                )
                            })
                            .children(items),
                    )
                    .vertical_scrollbar(&self.list_scroll),
            )
            .into_any_element()
    }

    fn sidebar_note_indices(&self, limit: usize) -> Vec<usize> {
        match self.scope() {
            Scope::All => self.filtered.iter().copied().take(limit).collect(),
            Scope::Favorites => self
                .filtered
                .iter()
                .copied()
                .filter(|&ix| self.favorite(&self.vault.notes[ix].rel))
                .take(limit)
                .collect(),
            Scope::Recent => {
                let order: BTreeMap<_, _> = self
                    .library_view
                    .marks
                    .recent
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (s, i))
                    .collect();
                let mut notes: Vec<_> = self
                    .filtered
                    .iter()
                    .copied()
                    .filter_map(|ix| order.get(&self.vault.notes[ix].rel).map(|&i| (i, ix)))
                    .collect();
                notes.sort_unstable();
                notes.into_iter().take(limit).map(|(_, ix)| ix).collect()
            }
        }
    }

    fn render_flat_cards(&self, searching: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, active_bg, hover_bg) =
            (theme.muted_foreground, theme.list_active, theme.list_hover);
        let active_path = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| &doc.path);
        let weak = cx.weak_entity();
        self.sidebar_note_indices(PAGE + self.library_view.extra + 1)
            .into_iter()
            .map(|ix| {
                let note = &self.vault.notes[ix];
                let favorite = self.favorite(&note.rel);
                let is_active = active_path == Some(&note.path);
                let path = note.path.clone();
                let menu_path = path.clone();
                let weak_menu = weak.clone();
                let l = self.locale;

                v_flex()
                    .id(("note", ix))
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .cursor_pointer()
                    .when(is_active, |card| card.bg(active_bg))
                    .when(!is_active, |card| card.hover(|style| style.bg(hover_bg)))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(if favorite {
                                format!("★ {}", note.title)
                            } else {
                                note.title.clone()
                            }),
                    )
                    .when(searching, |card| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .truncate()
                                .child(note.rel.clone()),
                        )
                    })
                    .when(!note.excerpt.is_empty(), |card| {
                        card.child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .line_clamp(2)
                                .child(note.excerpt.clone()),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted.opacity(0.75))
                            .child(vault::relative_time(note.modified)),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_note(path.clone(), window, cx)
                    }))
                    .context_menu(move |menu: PopupMenu, _window, _cx| {
                        note_context_menu(menu, l, menu_path.clone(), weak_menu.clone(), favorite)
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn render_tree_items(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, active_bg, hover_bg) =
            (theme.muted_foreground, theme.list_active, theme.list_hover);
        let active_path = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.path.clone());
        let weak = cx.weak_entity();

        // Build directory -> (child_dirs, note_indices) map.
        let mut child_dirs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut dir_notes: BTreeMap<&str, Vec<usize>> = BTreeMap::new();

        for folder in &self.vault.folders {
            let parent = parent_rel(folder);
            child_dirs.entry(parent).or_default().push(folder);
        }
        for &ix in &self.filtered {
            let note = &self.vault.notes[ix];
            let parent = parent_rel(&note.rel);
            dir_notes.entry(parent).or_default().push(ix);
        }

        let mut out = Vec::new();
        self.push_tree_level(
            "",
            0,
            &child_dirs,
            &dir_notes,
            active_path.as_deref(),
            muted,
            active_bg,
            hover_bg,
            &weak,
            cx,
            &mut out,
        );
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn push_tree_level(
        &self,
        dir_rel: &str,
        depth: usize,
        child_dirs: &BTreeMap<&str, Vec<&str>>,
        dir_notes: &BTreeMap<&str, Vec<usize>>,
        active_path: Option<&std::path::Path>,
        muted: gpui::Hsla,
        active_bg: gpui::Hsla,
        hover_bg: gpui::Hsla,
        weak: &gpui::WeakEntity<Self>,
        cx: &mut Context<Self>,
        out: &mut Vec<AnyElement>,
    ) {
        if let Some(subdirs) = child_dirs.get(dir_rel) {
            for &sub in subdirs {
                if out.len() > PAGE + self.library_view.extra {
                    return;
                }
                let collapsed = self.collapsed_dirs.contains(sub);
                let name = sub.rsplit('/').next().unwrap_or(sub).to_string();
                let indent = 8. + (depth as f32) * 14.;
                let toggle_key = sub.to_owned();
                let abs_dir = self.vault.root.join(sub);
                let weak_menu = weak.clone();
                let l = self.locale;

                let row = h_flex()
                    .id(SharedString::from(format!("dir-{sub}")))
                    .gap_1()
                    .py_1()
                    .pr_2()
                    .pl(px(indent))
                    .rounded_md()
                    .cursor_pointer()
                    .items_center()
                    .hover(|s| s.bg(hover_bg))
                    .child(
                        Icon::new(if collapsed {
                            Lucide::ChevronRight
                        } else {
                            Lucide::ChevronDown
                        })
                        .xsmall()
                        .text_color(muted),
                    )
                    .child(
                        Icon::new(if collapsed {
                            Lucide::Folder
                        } else {
                            Lucide::FolderOpen
                        })
                        .small()
                        .text_color(muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(name),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_folder_collapsed(toggle_key.clone(), cx)
                    }))
                    .context_menu(move |menu: PopupMenu, _window, _cx| {
                        folder_context_menu(menu, l, abs_dir.clone(), weak_menu.clone())
                    })
                    .into_any_element();
                out.push(row);

                if !collapsed {
                    self.push_tree_level(
                        sub,
                        depth + 1,
                        child_dirs,
                        dir_notes,
                        active_path,
                        muted,
                        active_bg,
                        hover_bg,
                        weak,
                        cx,
                        out,
                    );
                }
            }
        }

        if let Some(notes) = dir_notes.get(dir_rel) {
            for &ix in notes {
                if out.len() > PAGE + self.library_view.extra {
                    return;
                }
                let note = &self.vault.notes[ix];
                let favorite = self.favorite(&note.rel);
                let is_active = active_path == Some(note.path.as_path());
                let path = note.path.clone();
                let menu_path = path.clone();
                let weak_menu = weak.clone();
                let l = self.locale;
                let indent = 12. + (depth as f32) * 14.;

                let row = h_flex()
                    .id(("tree-note", ix))
                    .gap_2()
                    .py_1()
                    .pr_2()
                    .pl(px(indent))
                    .rounded_md()
                    .cursor_pointer()
                    .items_center()
                    .when(is_active, |r| r.bg(active_bg))
                    .when(!is_active, |r| r.hover(|s| s.bg(hover_bg)))
                    .child(
                        Icon::new(if favorite {
                            Lucide::Star
                        } else {
                            Lucide::FileText
                        })
                        .xsmall()
                        .text_color(muted),
                    )
                    .child(div().text_sm().truncate().child(note.title.clone()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.open_note(path.clone(), window, cx)
                    }))
                    .context_menu(move |menu: PopupMenu, _window, _cx| {
                        note_context_menu(menu, l, menu_path.clone(), weak_menu.clone(), favorite)
                    })
                    .into_any_element();
                out.push(row);
            }
        }
    }
}

fn parent_rel(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn note_context_menu(
    menu: PopupMenu,
    l: Locale,
    path: PathBuf,
    weak: gpui::WeakEntity<Workspace>,
    favorite: bool,
) -> PopupMenu {
    let mark = path.clone();
    let w_mark = weak.clone();
    let template = path.clone();
    let w_template = weak.clone();
    let p_rename = path.clone();
    let w_rename = weak.clone();
    let p_reveal = path.clone();
    let p_trash = path;
    let w_trash = weak;
    menu.item(
        PopupMenuItem::new(if favorite {
            l.t("取消收藏", "Remove from favorites")
        } else {
            l.t("收藏笔记", "Add to favorites")
        })
        .icon(Lucide::Star)
        .on_click(move |_, window, cx| {
            w_mark
                .update(cx, |this, cx| this.toggle_favorite(&mark, window, cx))
                .ok();
        }),
    )
    .item(
        PopupMenuItem::new(l.t("以此为模板新建", "New from this template"))
            .icon(Lucide::NotebookPen)
            .on_click(move |_, window, cx| {
                w_template
                    .update(cx, |this, cx| this.new_from_template(&template, window, cx))
                    .ok();
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(l.t("重命名", "Rename"))
            .icon(Lucide::Pencil)
            .on_click(move |_, window, cx| {
                let p = p_rename.clone();
                w_rename
                    .update(cx, |this, cx| this.begin_rename_note(p, window, cx))
                    .ok();
            }),
    )
    .item(
        PopupMenuItem::new(l.t("在文件管理器中显示", "Reveal in file manager"))
            .icon(Lucide::ExternalLink)
            .on_click(move |_, _window, cx| {
                cx.reveal_path(&p_reveal);
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(l.t("移入回收站", "Move to trash"))
            .icon(Lucide::Trash)
            .danger()
            .on_click(move |_, window, cx| {
                let p = p_trash.clone();
                w_trash
                    .update(cx, |this, cx| this.trash_note(p, window, cx))
                    .ok();
            }),
    )
}

fn folder_context_menu(
    menu: PopupMenu,
    l: Locale,
    dir: PathBuf,
    weak: gpui::WeakEntity<Workspace>,
) -> PopupMenu {
    let d_note = dir.clone();
    let w_note = weak.clone();
    let d_sub = dir.clone();
    let w_sub = weak;
    let d_reveal = dir;
    menu.item(
        PopupMenuItem::new(l.t("在此新建笔记", "New note here"))
            .icon(Lucide::FilePlus)
            .on_click(move |_, window, cx| {
                let d = d_note.clone();
                w_note
                    .update(cx, |this, cx| this.new_note_in(d, window, cx))
                    .ok();
            }),
    )
    .item(
        PopupMenuItem::new(l.t("新建子文件夹", "New subfolder"))
            .icon(Lucide::FolderPlus)
            .on_click(move |_, window, cx| {
                let d = d_sub.clone();
                w_sub
                    .update(cx, |this, cx| this.begin_new_folder(d, window, cx))
                    .ok();
            }),
    )
    .separator()
    .item(
        PopupMenuItem::new(l.t("在文件管理器中显示", "Reveal in file manager"))
            .icon(Lucide::ExternalLink)
            .on_click(move |_, _window, cx| {
                cx.reveal_path(&d_reveal);
            }),
    )
}
