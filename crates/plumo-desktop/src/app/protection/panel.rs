use super::*;
use crate::settings::SettingsTab;
use plumo_core::sync::{AttachmentPolicy, set_default_attachment_policy};
use std::sync::Arc;

/// History & backups panel. Attachment rules live here too, but are shown in
/// Settings → Sync because they only affect what gets synced.
#[derive(Default)]
pub(crate) struct Panel {
    pub(crate) open: bool,
    tab: usize,
    page: usize,
    entries: Vec<(PathBuf, String, String)>,
    more: bool,
    policy: AttachmentPolicy,
    policy_error: Option<String>,
    rules_loaded: bool,
    usage: UsageState,
    backup_busy: bool,
}

#[derive(Default)]
enum UsageState {
    #[default]
    Missing,
    Scanning {
        request: Arc<()>,
        invalidated: bool,
    },
    Ready(Result<Usage, String>),
}

/// Record prefixes of the panel's list tabs, in tab order. The last tab is Backups.
const RECORDS: [&str; 3] = ["history-", "deleted-", "draft-"];

#[derive(Serialize, Deserialize)]
struct Plan {
    root: PathBuf,
    target: PathBuf,
    last: u64,
}
fn config(name: &str) -> Result<PathBuf, String> {
    let base = crate::state::config_home().ok_or("没有配置目录")?;
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    Ok(base.join(name))
}
fn plan_file(root: &Path) -> Result<PathBuf, String> {
    config(&format!(
        "backup-{:016x}.json",
        id_for(&root.to_string_lossy())
    ))
}
fn plan(root: &Path) -> Option<Plan> {
    let p: Plan = serde_json::from_slice(&fs::read(plan_file(root).ok()?).ok()?).ok()?;
    (p.root == root).then_some(p)
}
fn now() -> u64 {
    (stamp() / 1_000_000_000) as u64
}
fn relative_note(this: &Workspace) -> Option<String> {
    let d = this.docs.get(this.active?)?;
    Some(
        d.path
            .strip_prefix(&this.vault.root)
            .ok()?
            .to_str()?
            .replace('\\', "/"),
    )
}
fn default_policy() -> Result<AttachmentPolicy, String> {
    match fs::read(config("attachments-v1.json")?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AttachmentPolicy::default()),
        Err(e) => Err(e.to_string()),
    }
}

impl Workspace {
    /// Opens History & backups on version history.
    pub(crate) fn open_protection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen {
            return;
        }
        self.close_overlays(cx);
        self.protection.open = true;
        self.focus_handle.focus(window, cx);
        self.show_section(0, cx);
    }

    /// Enter Settings → Sync. Policy is reread from disk on each entry.
    pub(crate) fn load_attachment_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen {
            return;
        }
        self.reload_attachment_policy();
        self.ensure_protection_usage(window, cx);
        cx.notify();
    }

    fn reload_attachment_policy(&mut self) {
        let pane = &mut self.protection;
        pane.rules_loaded = true;
        match AttachmentPolicy::load(&self.vault.root) {
            Ok(p) => {
                pane.policy = p;
                pane.policy_error = None;
            }
            Err(e) => pane.policy_error = Some(e),
        }
    }

    fn attachment_rules_visible(&self) -> bool {
        self.settings.open && self.settings.tab == SettingsTab::Sync
    }

    fn protection_usage_visible(&self) -> bool {
        self.attachment_rules_visible()
            || (self.protection.open && self.protection.tab == RECORDS.len())
    }

    /// A known change to the vault's files makes the cached totals obsolete.
    pub(crate) fn invalidate_protection_usage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &mut self.protection.usage {
            UsageState::Scanning { invalidated, .. } => *invalidated = true,
            _ => self.protection.usage = UsageState::Missing,
        }
        if self.protection_usage_visible() {
            self.ensure_protection_usage(window, cx);
            cx.notify();
        }
    }

    fn ensure_protection_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || !matches!(self.protection.usage, UsageState::Missing) {
            return;
        }
        let request = Arc::new(());
        self.protection.usage = UsageState::Scanning {
            request: request.clone(),
            invalidated: false,
        };
        let root = self.vault.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let folder = root.clone();
            let info = cx
                .background_executor()
                .spawn(async move { usage(&folder) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let UsageState::Scanning {
                    request: current,
                    invalidated,
                } = &this.protection.usage
                else {
                    return;
                };
                // A reopened vault can have the same root with a new Panel.
                if this.vault.root != root || !Arc::ptr_eq(current, &request) {
                    return;
                }
                if *invalidated {
                    this.protection.usage = UsageState::Missing;
                    if this.protection_usage_visible() {
                        this.ensure_protection_usage(window, cx);
                    }
                } else {
                    this.protection.usage = UsageState::Ready(info);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_usage(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let l = self.locale;
        let (text, busy) = match &self.protection.usage {
            UsageState::Missing => (String::new(), false),
            UsageState::Scanning { .. } => (
                l.t("正在统计文件用量…", "Counting file usage…").into(),
                true,
            ),
            UsageState::Ready(Ok(u)) => (
                format!(
                    "{} {} · {:.1} MiB · {} {:.1} MiB",
                    u.files,
                    l.t("个文件", "files"),
                    u.bytes as f64 / 1048576.,
                    l.t("视频", "Video"),
                    u.videos as f64 / 1048576.
                ),
                false,
            ),
            UsageState::Ready(Err(err)) => (err.clone(), false),
        };
        h_flex()
            .gap_2()
            .flex_wrap()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .when(!busy, |row| {
                row.child(
                    Button::new(id)
                        .ghost()
                        .small()
                        .label(if matches!(self.protection.usage, UsageState::Missing) {
                            l.t("统计用量", "Load usage")
                        } else {
                            l.t("刷新用量", "Refresh usage")
                        })
                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            if !matches!(this.protection.usage, UsageState::Scanning { .. }) {
                                this.protection.usage = UsageState::Missing;
                                this.ensure_protection_usage(window, cx);
                                cx.notify();
                            }
                        })),
                )
            })
            .into_any_element()
    }

    fn show_section(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.protection.tab = tab.min(RECORDS.len());
        self.protection.page = 0;
        self.protection.entries.clear();
        self.refresh_records();
        cx.notify();
    }
    fn refresh_records(&mut self) {
        let pane = &mut self.protection;
        pane.entries.clear();
        let Some(&kind) = RECORDS.get(pane.tab) else {
            pane.more = false;
            return;
        };
        let mut records: Vec<_> = fs::read_dir(self.vault.root.join(".plumo/recovery-v1"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                e.file_type().is_ok_and(|t| t.is_file())
                    && e.file_name().to_string_lossy().starts_with(kind)
                    && e.path().extension().is_some_and(|s| s == "rec")
            })
            .map(|e| {
                (
                    e.metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH),
                    e.path(),
                )
            })
            .collect();
        records.sort_unstable_by(|a, b| b.cmp(a));
        pane.more = records.len() > (pane.page + 1) * 12;
        for (time, path) in records.into_iter().skip(pane.page * 12).take(12) {
            let minutes = time.elapsed().unwrap_or_default().as_secs() / 60;
            let (name, excerpt) = match snapshot(&path, self.local_unlock_key.as_ref()) {
                Ok(s) => (
                    format!("{} · {} min", s.relative, minutes),
                    s.text
                        .lines()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or_default()
                        .chars()
                        .take(96)
                        .collect(),
                ),
                Err(e) => (self.locale.t("记录不可读", "Unavailable").to_string(), e),
            };
            pane.entries.push((path, name, excerpt));
        }
    }
    fn restore_record(&mut self, file: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || self.storage_busy(window, cx) {
            return;
        }
        let result = write_key(
            self.app_state.local_security_mode,
            self.local_unlock_key.as_ref(),
        )
        .and_then(|key| recover(&self.vault.root, file, key));
        match result {
            Err(e) => window.push_notification(Notification::error(e), cx),
            Ok(copy) => {
                self.protection.open = false;
                self.vault.rescan_with_key(self.local_unlock_key.as_ref());
                self.invalidate_protection_usage(window, cx);
                self.refilter(cx);
                self.open_note(copy, window, cx);
                self.sync_pending_push = true;
                self.schedule_debounced_sync(window, cx);
            }
        }
    }
    fn update_policy(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            window.push_notification(
                Notification::warning(
                    self.locale
                        .t("请等待同步操作完成", "Wait for sync to finish"),
                ),
                cx,
            );
            return;
        }
        let mut p = match AttachmentPolicy::load(&self.vault.root) {
            Ok(policy) => policy,
            Err(e) => {
                window.push_notification(Notification::error(e), cx);
                return;
            }
        };
        let result = (|| -> Result<(), String> {
            match idx {
                0 => p.images = !p.images,
                1 => p.videos = !p.videos,
                2 => p.audio = !p.audio,
                3 => p.documents = !p.documents,
                4 => p.archives = !p.archives,
                5 => p.other = !p.other,
                6..=9 => p.max_bytes = [0, 10, 50, 200][idx - 6] * 1048576,
                10..=13 => {
                    let rel = relative_note(self).ok_or("请选择库内笔记")?;
                    if idx == 10 {
                        p.notes.remove(&rel);
                    } else {
                        p.notes
                            .insert(rel, ["text", "all", "local"][idx - 11].into());
                    }
                }
                14 => {
                    let mut global = p.clone();
                    global.notes.clear();
                    global.local_files.clear();
                    let bytes = serde_json::to_vec_pretty(&global).map_err(|e| e.to_string())?;
                    replace(&config("attachments-v1.json")?, &bytes, || Ok(()))?;
                    set_default_attachment_policy(global);
                    window.push_notification(
                        Notification::info(
                            self.locale.t("已设为全局默认", "Global defaults updated"),
                        ),
                        cx,
                    );
                    return Ok(());
                }
                15 => {
                    let mut global = default_policy()?;
                    global.notes = p.notes;
                    global.local_files = p.local_files;
                    p = global;
                }
                _ => return Ok(()),
            }
            p.save(&self.vault.root)?;
            self.sync_pending_push = true;
            self.schedule_debounced_sync(window, cx);
            self.protection.policy = p;
            Ok(())
        })();
        if let Err(e) = result {
            window.push_notification(Notification::error(e), cx);
        }
        cx.notify();
    }
    pub(in crate::app) fn launch_backup_timer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match default_policy() {
            Ok(p) => set_default_attachment_policy(p),
            Err(e) => {
                set_default_attachment_policy(AttachmentPolicy {
                    images: false,
                    videos: false,
                    audio: false,
                    documents: false,
                    archives: false,
                    other: false,
                    ..Default::default()
                });
                window.push_notification(Notification::error(e), cx);
            }
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                if this
                    .update_in(cx, |this, window, cx| {
                        if !this.locked_screen
                            && !this.protection.backup_busy
                            && !this.settings.sync_busy
                            && let Some(p) = plan(&this.vault.root)
                            && now().saturating_sub(p.last) >= 86400
                        {
                            this.run_backup(p.target, true, window, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(3600))
                    .await;
            }
        })
        .detach();
    }
    fn choose_backup(&mut self, daily: bool, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.vault.root.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                self.locale
                    .t("选择独立备份目录", "Choose a backup folder")
                    .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = selection.await
                && let Some(target) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| {
                    if this.vault.root == root {
                        this.run_backup(target, daily, window, cx)
                    }
                })
                .ok();
            }
        })
        .detach();
    }
    pub(crate) fn backup_busy(&self) -> bool {
        self.protection.backup_busy
    }
    fn restore_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.vault.root.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.locale.t("选择备份", "Choose backup").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = selection.await
                && let Some(target) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| {
                    if this.vault.root == root {
                        this.copy_backup(target, false, true, window, cx)
                    }
                })
                .ok();
            }
        })
        .detach();
    }
    fn run_backup(
        &mut self,
        target: PathBuf,
        daily: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.copy_backup(target, daily, false, window, cx);
    }
    fn copy_backup(
        &mut self,
        target: PathBuf,
        daily: bool,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen || self.protection.backup_busy || self.settings.sync_busy {
            return;
        }
        let key = match write_key(
            self.app_state.local_security_mode,
            self.local_unlock_key.as_ref(),
        ) {
            Ok(key) => key.copied(),
            Err(e) => {
                window.push_notification(Notification::error(e), cx);
                return;
            }
        };
        let errors = self.save_all(cx);
        if !errors.is_empty() {
            window.push_notification(Notification::error(errors.join("；")), cx);
            return;
        }
        let root = self.vault.root.clone();
        self.protection.backup_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let src = root.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if restore {
                        if target
                            .canonicalize()
                            .map_err(|e| e.to_string())?
                            .starts_with(src.canonicalize().map_err(|e| e.to_string())?)
                        {
                            return Err("请选择库外的备份目录".into());
                        }
                        return storage::restore(&target, key.as_ref());
                    }
                    let copy = backup(&src, &target, key.as_ref())?;
                    if daily {
                        let file = plan_file(&src)?;
                        let data = serde_json::to_vec(&Plan {
                            root: src,
                            target,
                            last: now(),
                        })
                        .map_err(|e| e.to_string())?;
                        replace(&file, &data, || Ok(()))?;
                    }
                    Ok::<_, String>(copy)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.vault.root == root {
                    this.protection.backup_busy = false;
                    this.resume_pending_edits(window, cx);
                }
                match result {
                    Ok(path) => window.push_notification(
                        Notification::info(format!(
                            "{}: {}",
                            if restore {
                                this.locale.t("恢复完成", "Restore complete")
                            } else {
                                this.locale.t("备份完成", "Backup complete")
                            },
                            path.display()
                        )),
                        cx,
                    ),
                    Err(e) => window.push_notification(Notification::error(e), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
    /// Attachment sync rules, shown as a card in Settings → Sync.
    pub(crate) fn render_attachment_rules(&self, cx: &mut Context<Self>) -> AnyElement {
        let pane = &self.protection;
        let l = self.locale;
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let mut body = v_flex()
            .gap_2()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(border)
            .text_sm()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(l.t("附件同步规则", "Attachment sync rules")),
            );
        if self.locked_screen {
            return body.into_any_element();
        }
        if !pane.rules_loaded {
            return body
                .child(
                    Button::new("attachment-rules-load")
                        .small()
                        .label(l.t("载入规则", "Load rules"))
                        .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                            this.load_attachment_rules(w, cx)
                        })),
                )
                .into_any_element();
        }
        if let Some(e) = &pane.policy_error {
            return body.child(e.clone()).into_any_element();
        }
        let usage = self.render_usage("attachment-usage", cx);
        let p = &pane.policy;
        let choice = |i: usize, label: String, active: bool| {
            Button::new(("attachment-rule", i))
                .small()
                .label(label)
                .when(active, |b| b.primary())
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, w, cx| this.update_policy(i, w, cx)),
                )
        };
        let mut types = h_flex().gap_2().flex_wrap();
        if !p.local_files.is_empty() {
            body = body.child(l.t(
                "仅本地附件 · 点击恢复跟随规则",
                "Local files · Click to resume normal rules",
            ));
            for (i, path) in p.local_files.iter().enumerate() {
                let rel = path.clone();
                body = body.child(
                    Button::new(("resume-file", i))
                        .small()
                        .label(rel.clone())
                        .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                            if this.locked_screen || this.storage_busy(w, cx) {
                                return;
                            }
                            let result =
                                AttachmentPolicy::load(&this.vault.root).and_then(|mut p| {
                                    p.local_files.remove(&rel);
                                    p.save(&this.vault.root)?;
                                    this.protection.policy = p;
                                    Ok(())
                                });
                            if let Err(e) = result {
                                w.push_notification(Notification::error(e), cx);
                            } else {
                                this.sync_pending_push = true;
                                this.schedule_debounced_sync(w, cx);
                            }
                            cx.notify();
                        })),
                );
            }
        }
        for (i, (label, enabled)) in [
            (l.t("图片", "Images"), p.images),
            (l.t("视频", "Video"), p.videos),
            (l.t("音频", "Audio"), p.audio),
            (l.t("文档", "Documents"), p.documents),
            (l.t("压缩包", "Archives"), p.archives),
            (l.t("其他", "Other"), p.other),
        ]
        .into_iter()
        .enumerate()
        {
            types = types.child(choice(i, label.into(), enabled).icon(if enabled {
                Lucide::Check
            } else {
                Lucide::Minus
            }));
        }
        let mut sizes = h_flex().gap_2().flex_wrap();
        for (i, mb) in [0u64, 10, 50, 200].into_iter().enumerate() {
            sizes = sizes.child(choice(
                6 + i,
                if mb == 0 {
                    l.t("不限", "Unlimited").into()
                } else {
                    format!("{mb} MiB")
                },
                p.max_bytes == mb * 1048576,
            ));
        }
        body = body
            .child(usage)
            .child(l.t("当前库 · 同步类型", "Vault · Included types"))
            .child(types)
            .child(l.t("单个附件上限", "Per-file limit"))
            .child(sizes)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(choice(
                        14,
                        l.t("设为全局默认", "Set as global default").into(),
                        false,
                    ))
                    .child(choice(
                        15,
                        l.t("采用全局默认", "Apply global defaults").into(),
                        false,
                    )),
            );
        if let Some(rel) = relative_note(self) {
            let code = p.notes.get(&rel).map(String::as_str).unwrap_or("");
            let mut options = h_flex().gap_2().flex_wrap();
            for (i, (v, text)) in [
                ("", l.t("跟随笔记库", "Inherit")),
                ("text", l.t("仅正文", "Text only")),
                ("all", l.t("含全部附件", "All attachments")),
                ("local", l.t("仅本地", "Local only")),
            ]
            .into_iter()
            .enumerate()
            {
                options = options.child(choice(10 + i, text.into(), v == code));
            }
            body = body
                .child(div().border_t_1().border_color(border).pt_2().child(rel))
                .child(options);
        }
        body = body.child(div().text_xs().text_color(muted).child(l.t(
            "规则仅限本设备，已上传的文件不会被移除。",
            "Rules apply to this device. Existing remote copies are retained.",
        )));
        body.into_any_element()
    }

    pub(in crate::app) fn render_protection(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pane = &self.protection;
        if !pane.open || self.locked_screen {
            return None;
        }
        let l = self.locale;
        let (bg, fg, muted, border) = (
            cx.theme().background,
            cx.theme().foreground,
            cx.theme().muted_foreground,
            cx.theme().border,
        );
        let mut tabs = h_flex().gap_1().items_center().flex_wrap();
        for (i, text) in [
            l.t("版本历史", "History"),
            l.t("最近删除", "Trash"),
            l.t("草稿", "Drafts"),
            l.t("备份", "Backups"),
        ]
        .into_iter()
        .enumerate()
        {
            tabs = tabs.child(
                Button::new(("protect-section", i))
                    .small()
                    .label(text)
                    .when(pane.tab == i, |b| b.primary())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.show_section(i, cx);
                        if i == RECORDS.len() {
                            this.ensure_protection_usage(window, cx);
                        }
                    })),
            );
        }
        let mut body = v_flex()
            .id("protect-content")
            .flex_1()
            .min_h_0()
            .gap_3()
            .overflow_y_scroll()
            .text_sm();
        if pane.tab == RECORDS.len() {
            body=body.child(self.render_usage("backup-usage", cx)).child(if self.app_state.local_security_mode == LocalSecurityMode::Plaintext {
                l.t("明文备份 · 笔记及附件", "Plaintext backup · Notes and attachments")
            } else {
                l.t("加密备份 · 恢复需要原本地密钥，换密钥前请先恢复旧备份。", "Encrypted backup · Restore requires the original local key. Restore old backups before changing keys.")
            });
            if pane.backup_busy {
                body = body.child(l.t("备份中…", "Backing up…"));
            } else {
                body = body.child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new("backup-now")
                                .primary()
                                .label(l.t("立即备份", "Back up now"))
                                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                    this.choose_backup(false, w, cx)
                                })),
                        )
                        .child(
                            Button::new("backup-restore")
                                .label(l.t("恢复到新目录", "Restore to new folder"))
                                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                    this.restore_backup(w, cx)
                                })),
                        )
                        .child(
                            Button::new("backup-auto")
                                .label(l.t("设置每日备份", "Schedule daily backup"))
                                .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                    this.choose_backup(true, w, cx)
                                })),
                        ),
                );
                if let Some(p) = plan(&self.vault.root) {
                    body = body.child(p.target.display().to_string()).child(
                        Button::new("backup-stop")
                            .label(l.t("停止每日备份", "Stop daily backup"))
                            .on_click(cx.listener(|this, _: &ClickEvent, w, cx| {
                                if let Err(e) = plan_file(&this.vault.root).and_then(|path| {
                                    fs::remove_file(path).map_err(|e| e.to_string())
                                }) {
                                    w.push_notification(Notification::error(e), cx);
                                }
                                cx.notify();
                            })),
                    );
                }
            }
        } else {
            if pane.entries.is_empty() {
                body = body.child(l.t("暂无记录", "No records"));
            }
            for (idx, (path, name, sample)) in pane.entries.iter().enumerate() {
                let file = path.clone();
                body = body.child(
                    h_flex()
                        .gap_2()
                        .flex_shrink_0()
                        .items_center()
                        .border_b_1()
                        .border_color(border)
                        .pb_2()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(name.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(muted)
                                        .child(sample.clone()),
                                ),
                        )
                        .child(
                            Button::new(("record-copy", idx))
                                .small()
                                .label(l.t("恢复为副本", "Restore copy"))
                                .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                                    this.restore_record(&file, w, cx)
                                })),
                        ),
                );
            }
            let mut nav = h_flex().gap_2();
            if pane.page > 0 {
                nav = nav.child(
                    Button::new("records-prev")
                        .small()
                        .label(l.t("上一页", "Previous"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.protection.page = this.protection.page.saturating_sub(1);
                            this.refresh_records();
                            cx.notify();
                        })),
                );
            }
            if pane.more {
                nav = nav.child(
                    Button::new("records-next")
                        .small()
                        .label(l.t("下一页", "Next"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.protection.page += 1;
                            this.refresh_records();
                            cx.notify();
                        })),
                );
            }
            body = body.child(nav);
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::black().opacity(0.4))
                .id("protection-overlay")
                .occlude()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.protection.open = false;
                    cx.notify();
                }))
                .child(
                    v_flex()
                        .size_full()
                        .max_w(px(690.))
                        .max_h(px(520.))
                        .p_4()
                        .gap_3()
                        .rounded_lg()
                        .bg(bg)
                        .text_color(fg)
                        .border_1()
                        .border_color(border)
                        .id("protection-card")
                        .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(tabs)
                                .child(
                                    Button::new("close-protection")
                                        .ghost()
                                        .icon(Lucide::X)
                                        .tooltip(l.t("关闭", "Close"))
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.protection.open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(body),
                )
                .into_any_element(),
        )
    }
}
