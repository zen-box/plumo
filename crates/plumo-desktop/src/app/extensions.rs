//! Settings sub-pages: the theme editor, offline picks, explicit session-scoped
//! browsing of GitHub packages, and the host capability grants.
use super::*;
use crate::settings::SettingsTab;
use gpui::{ObjectFit, RenderImage, img};
use gpui_kit::component::{Disableable, Selectable};
use registry::Entry;
use std::sync::Arc;

const PLUGINS: &str = "https://github.com/zen-box/plumo_plugins";
const THEMES: &str = "https://github.com/zen-box/plumo_themes";

/// A page inside the Appearance, Plugins or AI settings tab.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsPage {
    /// The tab's own settings.
    #[default]
    Main,
    /// Appearance: theme editor.
    Editor,
    /// Plugins: offline first-party picks.
    Picks,
    /// Appearance or Plugins: a GitHub registry.
    Online,
    /// AI: speech and local model grants.
    Local,
}
use SettingsPage as Page;

impl SettingsPage {
    fn pages(tab: SettingsTab, l: Locale) -> Vec<(Self, &'static str)> {
        match tab {
            SettingsTab::Appearance => vec![
                (Page::Main, l.t("主题与字体", "Themes & fonts")),
                (Page::Editor, l.t("主题编辑器", "Theme editor")),
                (Page::Online, l.t("在线主题", "Online themes")),
            ],
            SettingsTab::Plugins => vec![
                (Page::Main, l.t("已安装", "Installed")),
                (Page::Picks, l.t("离线精选", "Offline picks")),
                (Page::Online, l.t("在线插件", "Online plugins")),
            ],
            SettingsTab::Ai => vec![
                (Page::Main, l.t("写作助手", "Writing assistant")),
                (Page::Local, l.t("语音与本机模型", "Voice & local models")),
            ],
            _ => Vec::new(),
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum RegistrySource {
    #[default]
    Official,
    Custom,
}

enum Preview {
    Loading,
    Ready(Arc<RenderImage>),
    Failed(String),
}

#[derive(Default)]
pub(super) struct Extensions {
    page: Page,
    /// The kind currently selected in Online settings.
    themes: bool,
    source: RegistrySource,
    custom_open: bool,
    input: Option<Entity<InputState>>,
    request: Option<Arc<()>>,
    pub(super) installing: bool,
    entries: Vec<Entry>,
    preview_request: Option<Arc<()>>,
    preview: Option<(usize, Preview)>,
    confirm: Option<usize>,
    message: Option<Result<String, String>>,
    installed: HashSet<(bool, String)>,
}
impl Extensions {
    fn start(&mut self, installing: bool) -> std::sync::Weak<()> {
        self.confirm = None;
        self.installing = installing;
        self.message = None;
        let token = Arc::new(());
        let weak = Arc::downgrade(&token);
        self.request = Some(token);
        weak
    }
    fn stop(&mut self) {
        self.request = None;
        self.installing = false;
        self.confirm = None;
    }
}

impl Workspace {
    /// Opens Settings on `tab`, at one of its pages. Every way into Settings
    /// goes through here so each tab starts from a known state.
    pub(crate) fn open_settings_page(
        &mut self,
        tab: SettingsTab,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.mode.is_some() {
            self.close_palette(cx);
        }
        self.protection.open = false;
        self.select_settings_tab(tab, window, cx);
        self.select_settings_page(page, cx);
        self.settings.open = true;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn select_settings_tab(
        &mut self,
        tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.tab = tab;
        self.settings.recording_action = None;
        self.extensions.page = Page::Main;
        self.extensions.confirm = None;
        self.extensions.custom_open = false;
        if tab == SettingsTab::Sync {
            self.load_attachment_rules(window, cx);
        }
        cx.notify();
    }

    fn select_settings_page(&mut self, page: Page, cx: &mut Context<Self>) {
        let tab = self.settings.tab;
        if self.locked_screen
            || !Page::pages(tab, self.locale)
                .iter()
                .any(|(p, _)| *p == page)
        {
            return;
        }
        let state = &mut self.extensions;
        state.page = page;
        state.confirm = None;
        if page == Page::Online {
            let themes = tab == SettingsTab::Appearance;
            if state.themes != themes {
                if !state.installing {
                    state.stop();
                }
                state.themes = themes;
                state.source = RegistrySource::Official;
                state.entries.clear();
                state.preview = None;
                state.message = None;
            }
        } else {
            state.custom_open = false;
        }
        cx.notify();
    }

    /// The body of a settings tab, with its page switcher when it has pages.
    pub(crate) fn render_settings_pages(
        &self,
        tab: SettingsTab,
        cx: &mut Context<Self>,
        main: impl FnOnce(&Self, &mut Context<Self>) -> AnyElement,
    ) -> AnyElement {
        let pages = Page::pages(tab, self.locale);
        if pages.is_empty() {
            return main(self, cx);
        }
        let current = self.extensions.page;
        let page = if pages.iter().any(|(p, _)| *p == current) {
            current
        } else {
            Page::Main
        };
        let mut nav = h_flex().gap_1().flex_wrap();
        for (i, (item, label)) in pages.into_iter().enumerate() {
            nav = nav.child(
                Button::new(("settings-page", i))
                    .small()
                    .ghost()
                    .label(label)
                    .selected(item == page)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_settings_page(item, cx)
                    })),
            );
        }
        let official_link = match (tab, page) {
            (SettingsTab::Plugins, Page::Main | Page::Picks) => {
                Some(self.locale.t("发现官方插件", "Discover official plugins"))
            }
            (SettingsTab::Appearance, Page::Main) => {
                Some(self.locale.t("发现官方主题", "Discover official themes"))
            }
            _ => None,
        };
        let content = match page {
            Page::Main => main(self, cx),
            Page::Editor => self.render_theme_editor(cx),
            Page::Picks => self.render_catalog(cx),
            Page::Online => self.render_github(cx),
            Page::Local => self.render_capabilities(cx),
        };
        v_flex()
            .gap_4()
            .w_full()
            .child(nav)
            .when_some(official_link, |body, label| {
                body.child(
                    h_flex().child(
                        Button::new("settings-discover-official")
                            .outline()
                            .small()
                            .label(label)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.select_settings_page(Page::Online, cx)
                            })),
                    ),
                )
            })
            .child(content)
            .into_any_element()
    }

    fn browse_extensions(
        &mut self,
        source: RegistrySource,
        url: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.extensions;
        if self.locked_screen || state.request.is_some() {
            return;
        }
        state.source = source;
        state.entries.clear();
        state.preview = None;
        let themes = state.themes;
        let ticket = state.start(false);
        let root = self.vault.root.clone();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { registry::browse(&url) })
                .await;
            this.update(cx, |this, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let l = this.locale;
                let state = &mut this.extensions;
                state.stop();
                if this.locked_screen || this.vault.root != root {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(entries) if entries.is_empty() => {
                        state.message = Some(Ok(
                            l.t("仓库暂无收录。", "No packages in this registry.").into(),
                        ));
                    }
                    Ok(entries) => {
                        state.entries = entries
                            .into_iter()
                            .filter(|entry| entry.theme == themes)
                            .collect();
                        if state.entries.is_empty() {
                            let message = if themes {
                                l.t("此仓库没有主题。", "No themes in this registry.")
                            } else {
                                l.t("此仓库没有插件。", "No plugins in this registry.")
                            };
                            state.message = Some(Ok(message.into()));
                        }
                    }
                    Err(e)
                        if source == RegistrySource::Official
                            && (e == "GitHub HTTP 404" || e == "GitHub HTTP 409") =>
                    {
                        let message = if themes {
                            l.t(
                                "官方主题仓库尚未发布或分支不可用。",
                                "The official themes registry has no release or available branch yet.",
                            )
                        } else {
                            l.t(
                                "官方插件仓库尚未发布或分支不可用。可先看看「离线精选」。",
                                "The official plugins registry has no release or available branch yet. Try Offline picks.",
                            )
                        };
                        state.message = Some(Ok(message.into()));
                    }
                    Err(e) => {
                        state.message = Some(Err(format!(
                            "{} {e}",
                            l.t("无法读取仓库。", "Could not load the registry.")
                        )));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show_extension_preview(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.extensions;
        if self.locked_screen || state.preview_request.is_some() {
            return;
        }
        let Some(entry) = state
            .entries
            .get(index)
            .filter(|entry| entry.preview_format().is_some())
        else {
            return;
        };
        let entry = entry.clone();
        let pending = Arc::new(());
        let ticket = Arc::downgrade(&pending);
        state.preview_request = Some(pending);
        state.preview = Some((index, Preview::Loading));
        let root = self.vault.root.clone();
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let preview = cx
                .background_executor()
                .spawn(async move { registry::load_preview(&entry) })
                .await;
            this.update(cx, |this, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let state = &mut this.extensions;
                state.preview_request = None;
                let still_selected = state.preview.take().is_some();
                if still_selected && !this.locked_screen && this.vault.root == root {
                    let preview = match preview {
                        Ok(image) => Preview::Ready(image),
                        Err(error) => Preview::Failed(error),
                    };
                    state.preview = Some((index, preview));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn extension_allowed(&self, entry: &Entry) -> bool {
        self.catalog_allowed()
            && if entry.theme {
                self.app_state.theme_id != entry.id
            } else {
                !self.app_state.enabled_plugins.contains_key(&entry.id)
            }
    }

    fn install_extension(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        if self.extensions.confirm != Some(index)
            || self.extensions.request.is_some()
            || self.storage_busy(w, cx)
        {
            return;
        }
        let Some(entry) = self.extensions.entries.get(index).cloned() else {
            return;
        };
        if !self.extension_allowed(&entry) {
            return;
        }
        let root = self.vault.root.clone();
        let ticket = self.extensions.start(true);
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let package = entry.clone();
            let result = cx
                .background_executor()
                .spawn(async move { registry::download(&package) })
                .await;
            this.update_in(cx, |this, w, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                this.extensions.stop();
                if this.locked_screen || this.vault.root != root {
                    cx.notify();
                    return;
                }
                let l = this.locale;
                let result = if !this.extension_allowed(&entry) || this.storage_busy(w, cx) {
                    Err(l
                        .t(
                            "笔记库忙或权限已变化，请稍后重试。",
                            "Vault busy or permissions changed. Retry later.",
                        )
                        .into())
                } else {
                    let result = result.and_then(|pkg| pkg.publish(&root)).map(|()| {
                        this.extensions.installed.insert((entry.theme, entry.id));
                        let message = if entry.theme {
                            l.t(
                                "已安装，尚未应用。请在「主题与字体」中选择。",
                                "Installed. Choose it under Themes & fonts.",
                            )
                        } else {
                            l.t(
                                "已安装，尚未启用。请在「已安装」中审核权限后启用。",
                                "Installed. Review permissions under Installed to enable it.",
                            )
                        };
                        message.into()
                    });
                    this.resume_pending_edits(w, cx);
                    result
                };
                if this.extensions.themes == entry.theme {
                    this.extensions.message = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_github(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.extensions;
        let l = self.locale;
        let muted = cx.theme().muted_foreground;
        let (url, title) = if state.themes {
            (THEMES, l.t("官方主题", "Official themes"))
        } else {
            (PLUGINS, l.t("官方插件", "Official plugins"))
        };
        let (host, repo) = url.split_at("https://github.com/".len());
        let (owner, repo) = repo.split_at("zen-box/".len());
        let blocked = state.request.is_some();
        let mut official = v_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{} zen-box", l.t("维护者", "Maintained by"))),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .text_xs()
                    .text_color(muted)
                    .child(host)
                    .child(owner)
                    .child(repo),
            )
            .child(div().text_xs().text_color(muted).child(l.t(
                "点击浏览可从 GitHub 加载目录。",
                "Click Browse to load the catalog from GitHub.",
            )))
            .child(
                h_flex().flex_wrap().child(
                    Button::new("registry-source")
                        .small()
                        .primary()
                        .disabled(blocked)
                        .label(l.t("浏览", "Browse"))
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            this.browse_extensions(RegistrySource::Official, url.into(), w, cx);
                        })),
                ),
            );
        let mut custom = v_flex().w_full().min_w_0().gap_2().child(
            h_flex().flex_wrap().child(
                Button::new("registry-custom-toggle")
                    .small()
                    .ghost()
                    .label(if state.custom_open {
                        l.t("隐藏自定义网址", "Hide custom URL")
                    } else {
                        l.t("打开自定义 GitHub 仓库", "Open a custom GitHub registry")
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                        let state = &mut this.extensions;
                        state.custom_open = !state.custom_open;
                        if state.custom_open && state.input.is_none() {
                            state.input = Some(cx.new(|cx| {
                                InputState::new(w, cx).placeholder("https://github.com/owner/repo")
                            }));
                        }
                        cx.notify();
                    })),
            ),
        );
        if let Some(input) = state.input.as_ref().filter(|_| state.custom_open) {
            custom = custom
                .child(div().text_xs().text_color(muted).child(l.t(
                    "输入公开 GitHub 仓库或单个扩展目录的网址。",
                    "Enter a public GitHub repository or package directory URL.",
                )))
                .child(div().w_full().min_w_0().child(Input::new(input).small()))
                .child(
                    h_flex().flex_wrap().child(
                        Button::new("registry-browse")
                            .small()
                            .disabled(blocked)
                            .label(l.t("浏览", "Browse"))
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                if let Some(input) = &this.extensions.input {
                                    let url = input.read(cx).value().trim().to_owned();
                                    this.browse_extensions(RegistrySource::Custom, url, w, cx);
                                }
                            })),
                    ),
                );
        }
        let mut results = v_flex().gap_2().w_full().min_w_0();
        if state.request.is_some() {
            let status = if state.installing {
                l.t("正在下载并校验…", "Downloading and checking…")
            } else {
                l.t("正在读取仓库…", "Loading registry…")
            };
            results = results.child(
                h_flex().gap_2().flex_wrap().child(status).child(
                    Button::new("cancel-registry")
                        .small()
                        .label(l.t("取消", "Cancel"))
                        .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                            let installing = this.extensions.installing;
                            this.extensions.stop();
                            if installing
                                && !this.locked_screen
                                && !this.settings.sync_busy
                                && !this.backup_busy()
                            {
                                this.resume_pending_edits(w, cx);
                            }
                            cx.notify();
                        })),
                ),
            );
        } else if let Some(message) = &state.message {
            let (text, color) = match message {
                Ok(text) => (text, muted),
                Err(text) => (text, cx.theme().warning),
            };
            results = results.child(div().text_color(color).child(text.clone()));
        }
        for (i, entry) in state.entries.iter().enumerate() {
            let badge = if entry.official {
                l.t("官方", "Official")
            } else {
                l.t("第三方", "Third party")
            };
            let kind = if entry.theme {
                l.t("主题", "Theme")
            } else {
                l.t("插件", "Plugin")
            };
            let permissions = if entry.permissions.is_empty() {
                l.t("无", "None")
            } else {
                entry.permissions.as_str()
            };
            let mut links = h_flex().gap_2().flex_wrap();
            let inline = entry.preview_format().is_some();
            for (n, (label, url)) in [
                (l.t("提交者主页", "Profile"), entry.github.clone()),
                (l.t("说明", "README"), entry.readme()),
                (
                    if inline {
                        l.t("在 GitHub 查看预览", "Preview on GitHub")
                    } else {
                        l.t("在 GitHub 查看 SVG 预览", "SVG preview on GitHub")
                    },
                    entry.preview_url(),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                links = links.child(
                    Button::new(("registry-link", 3 * i + n))
                        .small()
                        .ghost()
                        .icon(Lucide::ArrowUpRight)
                        .label(label)
                        .on_click(move |_: &ClickEvent, _, cx| cx.open_url(&url)),
                );
            }
            let mut card = v_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                    "{badge} · {kind}    {}   v{}",
                    entry.name, entry.version
                )))
                .child(entry.description.clone())
                .child(div().text_xs().text_color(muted).child(format!(
                    "{} {}   ·   {} {}",
                    l.t("提交者", "By"),
                    entry.author,
                    l.t("权限", "Permissions"),
                    permissions
                )))
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(entry.source.clone()),
                );
            if inline {
                let preview = state.preview.as_ref().filter(|(index, _)| *index == i);
                let show = match preview.map(|(_, preview)| preview) {
                    Some(Preview::Loading) => {
                        card =
                            card.child(div().text_xs().text_color(muted).child(
                                l.t("正在从 GitHub 加载预览…", "Loading preview from GitHub…"),
                            ));
                        None
                    }
                    Some(Preview::Ready(image)) => {
                        card = card.child(
                            img(image.clone())
                                .w_full()
                                .h(px(180.))
                                .object_fit(ObjectFit::Contain),
                        );
                        Some((l.t("隐藏预览", "Hide preview"), true))
                    }
                    Some(Preview::Failed(error)) => {
                        card = card.child(div().text_xs().text_color(cx.theme().warning).child(
                            format!(
                                "{} {error}",
                                l.t("无法加载预览。", "Could not load preview.")
                            ),
                        ));
                        Some((l.t("重试预览", "Retry preview"), false))
                    }
                    None => Some((l.t("加载预览", "Load preview"), false)),
                };
                if let Some((label, hide)) = show {
                    links = links.child(
                        Button::new(("registry-preview", i))
                            .small()
                            .label(label)
                            .disabled(state.preview_request.is_some())
                            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                if hide {
                                    this.extensions.preview = None;
                                    cx.notify();
                                } else {
                                    this.show_extension_preview(i, w, cx);
                                }
                            })),
                    );
                }
            }
            if state.installed.contains(&(entry.theme, entry.id.clone())) {
                links = links.child(l.t("本次已安装", "Installed this session"));
            } else if !self.extension_allowed(entry) {
                if self.catalog_allowed() {
                    links = links.child(l.t(
                        "该 ID 已启用，请先停用。",
                        "ID already enabled. Disable it first.",
                    ));
                }
            } else if state.request.is_none() {
                let confirm = state.confirm == Some(i);
                if confirm {
                    card = card.child(l.t(
                        "安装到当前库？不会自动启用、授权或覆盖已有文件。",
                        "Install in this vault? No activation, grants or overwrites.",
                    ));
                    links = links.child(
                        Button::new(("registry-no", i))
                            .small()
                            .label(l.t("取消", "Cancel"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.extensions.confirm = None;
                                cx.notify();
                            })),
                    );
                }
                links = links.child(
                    Button::new(("registry-install", i))
                        .small()
                        .primary()
                        .label(if confirm {
                            l.t("确认安装", "Confirm install")
                        } else {
                            l.t("安装…", "Install…")
                        })
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            if confirm {
                                this.install_extension(i, w, cx);
                            } else {
                                this.extensions.confirm = Some(i);
                                cx.notify();
                            }
                        })),
                );
            }
            results = results.child(card.child(links));
        }
        if state.request.is_some() || state.message.is_some() || !state.entries.is_empty() {
            match state.source {
                RegistrySource::Official => official = official.child(results),
                RegistrySource::Custom => custom = custom.child(results),
            }
        }
        let mut body = v_flex().gap_3().w_full().min_w_0();
        if !self.catalog_allowed() {
            body = body.child(l.t(
                "解锁笔记库后可安装扩展。",
                "Unlock the vault to install extensions.",
            ));
        }
        body.child(official).child(custom).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_results_cannot_publish() {
        let mut state = Extensions::default();
        let old = state.start(false);
        let active = state.start(true);
        assert_eq!(old.strong_count(), 0);
        state.stop();
        assert!(!state.installing);
        assert_eq!(active.strong_count(), 0);
        let task = state.start(true);
        drop(state);
        assert_eq!(task.strong_count(), 0);
    }
}
