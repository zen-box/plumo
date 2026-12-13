//! Settings modal, the single home for configuration: General, Appearance
//! (themes, theme editor, online themes), Shortcuts, Sync & E2EE (incl.
//! attachment rules), Plugins (installed, offline picks, online), AI & Voice
//! (writing assistant, speech and local model grants), and About.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, FontWeight, KeyBinding,
    KeyDownEvent, PathPromptOptions, ScrollEvent, SharedString, Subscription, Window, div, px,
};
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    notification::Notification,
    v_flex,
};
use plumo_core::{
    ai::{AiConfig, AiPromptPreset, ai_complete, ai_test_connection, default_ai_prompts},
    crypto::DeviceKeypair,
    local_vault::{
        LocalSecurityMode, derive_local_password_key, encrypt_local_bytes, generate_local_key,
        generate_local_salt,
    },
    pairing::{GuestPoll, HostPoll, PairingGuest, PairingHost, join_pairing},
    plugin::{plugins_dir, scan_plugins, write_sample_plugin},
    sync::{
        Keyring, RegisteredDevice, SyncBackendConfig, format_recovery_kit, gc_remote_vault,
        init_encrypted_vault, is_mass_delete_error, is_vault_mismatch_error,
        list_registered_devices, regenerate_recovery_key, revoke_device_and_rotate_key,
        set_passphrase, test_backend_connection, unlock_with_passphrase, unlock_with_recovery_key,
    },
    theme::{Appearance, load_vault_themes, write_sample_theme},
};

use crate::{
    app::{
        self, CloseTab, FocusFilter, NewNote, OpenFolder, OpenPalette, OpenSearch, OpenSettings,
        Save, SettingsPage, ToggleFocus, TogglePreview, ToggleSidebar, ToggleTheme, Workspace,
    },
    commands::{FormatBold, FormatItalic, FormatLink},
    i18n::Locale,
    state::{AppState, ViewMode, default_keybindings},
    trash::move_to_trash,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsTab {
    #[default]
    General,
    Appearance,
    Shortcuts,
    Sync,
    Plugins,
    Ai,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackendKindChoice {
    None,
    LocalFolder,
    WebDav,
    S3,
    GitHub,
}

impl BackendKindChoice {
    fn from_config(cfg: &SyncBackendConfig) -> Self {
        match cfg {
            SyncBackendConfig::None => Self::None,
            SyncBackendConfig::LocalFolder { .. } => Self::LocalFolder,
            SyncBackendConfig::WebDav { .. } => Self::WebDav,
            SyncBackendConfig::S3 { .. } => Self::S3,
            SyncBackendConfig::GitHub { .. } => Self::GitHub,
        }
    }
}

#[derive(Default)]
pub(crate) struct SyncIndicator {
    pub(crate) running: bool,
    error: Option<String>,
    last_success: Option<std::time::SystemTime>,
}

impl SyncIndicator {
    pub(crate) fn has_error(&self) -> bool {
        !self.running && self.error.is_some()
    }

    fn failed(&mut self, error: &str) {
        self.running = false;
        self.error = Some(error.to_owned());
    }

    fn succeeded(&mut self) {
        self.running = false;
        self.error = None;
        self.last_success = Some(std::time::SystemTime::now());
    }

    pub(crate) fn status(&self, locale: Locale, pending: bool) -> (&'static str, String) {
        let label = if self.running {
            locale.t("同步中", "Syncing")
        } else if self.error.is_some() {
            locale.t("同步失败", "Sync failed")
        } else if pending {
            locale.t("待同步", "Pending")
        } else if self.last_success.is_some() {
            locale.t("已同步", "Synced")
        } else {
            locale.t("尚未同步", "Not synced yet")
        };
        let mut detail = label.to_owned();
        if !self.running
            && let Some(error) = &self.error
        {
            detail.push_str(": ");
            detail.push_str(error);
        }
        if let Some(time) = self.last_success
            && let Ok(elapsed) = time.duration_since(std::time::UNIX_EPOCH)
        {
            let seconds = elapsed.as_secs() % 86400;
            detail.push_str(&format!(
                "\n{}: {:02}:{:02}:{:02} UTC",
                locale.t("上次同步成功", "Last successful sync"),
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ));
        }
        (label, detail)
    }
}

#[test]
fn sync_indicator_tracks_real_attempts() {
    let mut state = SyncIndicator::default();
    assert_eq!(state.status(Locale::En, false).0, "Not synced yet");
    state.failed("offline");
    assert_eq!(state.status(Locale::En, true).0, "Sync failed");
    assert!(state.last_success.is_none());
    state.running = true;
    assert_eq!(state.status(Locale::En, true).0, "Syncing");
    state.succeeded();
    assert_eq!(state.status(Locale::En, true).0, "Pending");
    assert_eq!(state.status(Locale::En, false).0, "Synced");
    state.failed("offline");
    let (label, tip) = state.status(Locale::En, false);
    assert_eq!(label, "Sync failed");
    assert!(tip.contains("offline") && tip.contains("Last successful sync"));
}

mod sync_job;
use sync_job::{SyncJob, checked_backend};

enum PairSession {
    Host(Box<PairingHost>, Option<String>),
    Guest(PairingGuest),
}

enum PairAction {
    Start,
    Join,
    Refresh,
    Approve,
    Cancel,
}

const AI_SERVICE_PRESETS: [(&str, &str, &str); 4] = [
    ("DeepSeek", "https://api.deepseek.com/v1", "deepseek-chat"),
    (
        "SiliconFlow",
        "https://api.siliconflow.cn/v1",
        "Qwen/Qwen2.5-7B-Instruct",
    ),
    ("OpenAI", "https://api.openai.com/v1", "gpt-4o-mini"),
    ("Ollama", "http://localhost:11434/v1", "qwen2.5"),
];

fn ai_key_url(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

fn new_ai_key_input(
    key: String,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Entity<InputState> {
    cx.new(|cx| {
        let mut input = InputState::new(window, cx).default_value(key);
        input.set_masked(true, window, cx);
        input
    })
}

struct AiPromptDraft {
    id: Option<String>,
    name: Entity<InputState>,
    instruction: Entity<EditorState>,
    append: bool,
}

pub(crate) struct SettingsState {
    pub(crate) open: bool,
    pub(crate) tab: SettingsTab,
    /// Action ID currently listening for a new keystroke.
    pub(crate) recording_action: Option<String>,
    pub(crate) shortcut_filter: Entity<InputState>,
    /// Selected backend type in the Sync tab.
    pub(crate) backend_kind: BackendKindChoice,
    /// Newly generated 52-char Recovery Key shown after vault E2EE init.
    pub(crate) recovery_display: Option<String>,
    pairing: Option<(String, PairSession)>,
    confirm_sync: Option<(String, std::path::PathBuf, bool)>,
    pub(crate) remote_devices: Vec<RegisteredDevice>,
    pub(crate) sync_busy: bool,
    pub(crate) last_sync_msg: Option<String>,
    pub(crate) sync_indicator: SyncIndicator,
    // Sync form inputs
    pub(crate) local_path: Entity<InputState>,
    pub(crate) webdav_url: Entity<InputState>,
    pub(crate) webdav_user: Entity<InputState>,
    pub(crate) webdav_pass: Entity<InputState>,
    pub(crate) s3_endpoint: Entity<InputState>,
    pub(crate) s3_region: Entity<InputState>,
    pub(crate) s3_bucket: Entity<InputState>,
    pub(crate) s3_prefix: Entity<InputState>,
    pub(crate) s3_ak: Entity<InputState>,
    pub(crate) s3_sk: Entity<InputState>,
    pub(crate) gh_owner: Entity<InputState>,
    pub(crate) gh_repo: Entity<InputState>,
    pub(crate) gh_branch: Entity<InputState>,
    pub(crate) gh_token: Entity<InputState>,
    pub(crate) recovery_input: Entity<InputState>,
    pub(crate) pairing_input: Entity<InputState>,
    pub(crate) passphrase_input: Entity<InputState>,
    pub(crate) local_sec_pw_input: Entity<InputState>,
    // AI Assistant form inputs
    pub(crate) ai_request: Option<Arc<()>>,
    pub(crate) ai_status_msg: Option<String>,
    pub(crate) ai_base_url: Entity<InputState>,
    pub(crate) ai_api_key: Entity<InputState>,
    pub(crate) ai_model: Entity<InputState>,
    ai_key_url: String,
    ai_other_keys: HashMap<String, String>,
    ai_manual_service: Option<(String, String)>,
    ai_prompt_draft: Option<AiPromptDraft>,
    _ai_url_subscription: Subscription,
}

impl SettingsState {
    pub(crate) fn new(
        app_state: &AppState,
        vault_root: &Path,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let mk =
            |ph: &'static str, init: String, window: &mut Window, cx: &mut Context<Workspace>| {
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(ph)
                        .default_value(init)
                })
            };
        let mk_secret =
            |ph: &'static str, init: String, window: &mut Window, cx: &mut Context<Workspace>| {
                cx.new(|cx| {
                    let mut s = InputState::new(window, cx)
                        .placeholder(ph)
                        .default_value(init);
                    s.set_masked(true, window, cx);
                    s
                })
            };
        let default_sync_dir = vault_root
            .parent()
            .unwrap_or(vault_root)
            .join(format!(
                "{}-sync",
                vault_root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "plumo".into())
            ))
            .display()
            .to_string();
        let (
            mut lp,
            mut wurl,
            mut wuser,
            mut wpass,
            mut s3ep,
            mut s3reg,
            mut s3bkt,
            mut s3pfx,
            mut s3ak,
            mut s3sk,
            mut gho,
            mut ghr,
            mut ghb,
            mut ght,
        ) = (
            default_sync_dir,
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            "auto".to_string(),
            String::new(),
            "plumo-vault".to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            "main".to_string(),
            String::new(),
        );
        match &app_state.sync_backend {
            SyncBackendConfig::None => {}
            SyncBackendConfig::LocalFolder { path } => lp = path.display().to_string(),
            SyncBackendConfig::WebDav {
                url,
                username,
                password,
            } => {
                wurl = url.clone();
                wuser = username.clone();
                wpass = password.clone();
            }
            SyncBackendConfig::S3 {
                endpoint,
                region,
                bucket,
                prefix,
                access_key,
                secret_key,
            } => {
                s3ep = endpoint.clone();
                s3reg = region.clone();
                s3bkt = bucket.clone();
                s3pfx = prefix.clone();
                s3ak = access_key.clone();
                s3sk = secret_key.clone();
            }
            SyncBackendConfig::GitHub {
                owner,
                repo,
                branch,
                token,
            } => {
                gho = owner.clone();
                ghr = repo.clone();
                ghb = branch.clone();
                ght = token.clone();
            }
        }
        let ai_base_url = mk(
            "https://api.deepseek.com/v1",
            app_state.ai_config.base_url.clone(),
            window,
            cx,
        );
        let ai_url_subscription = cx.subscribe_in(
            &ai_base_url,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.update_ai_key_url(window, cx);
                    cx.notify();
                }
            },
        );
        Self {
            open: false,
            tab: SettingsTab::General,
            recording_action: None,
            shortcut_filter: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(app_state.locale.t("搜索快捷键…", "Search shortcuts…"))
            }),
            backend_kind: BackendKindChoice::from_config(&app_state.sync_backend),
            recovery_display: None,
            pairing: None,
            confirm_sync: None,
            remote_devices: Vec::new(),
            sync_busy: false,
            last_sync_msg: None,
            sync_indicator: SyncIndicator::default(),
            local_path: mk("如 D:\\OneDrive\\plumo-sync", lp, window, cx),
            webdav_url: mk("https://dav.jianguoyun.com/dav/plumo", wurl, window, cx),
            webdav_user: mk("账号邮箱", wuser, window, cx),
            webdav_pass: mk_secret("应用密码", wpass, window, cx),
            s3_endpoint: mk(
                "https://<account>.r2.cloudflarestorage.com",
                s3ep,
                window,
                cx,
            ),
            s3_region: mk("auto / us-east-1", s3reg, window, cx),
            s3_bucket: mk("Bucket 名称", s3bkt, window, cx),
            s3_prefix: mk("前缀（可选，如 plumo-vault）", s3pfx, window, cx),
            s3_ak: mk_secret("Access Key ID", s3ak, window, cx),
            s3_sk: mk_secret("Secret Access Key", s3sk, window, cx),
            gh_owner: mk("GitHub 用户名或组织", gho, window, cx),
            gh_repo: mk("私有仓库名（如 my-plumo-vault）", ghr, window, cx),
            gh_branch: mk("分支（默认 main）", ghb, window, cx),
            gh_token: mk_secret("Fine-Grained PAT (contents: write)", ght, window, cx),
            recovery_input: mk("输入 52 位恢复密钥解锁云端库…", String::new(), window, cx),
            pairing_input: mk(
                "输入 6 位配对码或 plumo://pair 链接…",
                String::new(),
                window,
                cx,
            ),
            passphrase_input: mk_secret(
                "设置或输入主密码（至少 8 个字符）",
                String::new(),
                window,
                cx,
            ),
            local_sec_pw_input: mk_secret(
                "输入本地启动解锁密码（至少 6 位）",
                String::new(),
                window,
                cx,
            ),
            ai_request: None,
            ai_status_msg: None,
            ai_base_url,
            ai_api_key: new_ai_key_input(app_state.ai_config.api_key.clone(), window, cx),
            ai_model: mk(
                "deepseek-chat / gpt-4o-mini / qwen2.5",
                app_state.ai_config.model.clone(),
                window,
                cx,
            ),
            ai_key_url: ai_key_url(&app_state.ai_config.base_url).to_owned(),
            ai_other_keys: HashMap::new(),
            ai_manual_service: None,
            ai_prompt_draft: None,
            _ai_url_subscription: ai_url_subscription,
        }
    }

    pub(crate) fn current_backend_config(&self, cx: &App) -> SyncBackendConfig {
        match self.backend_kind {
            BackendKindChoice::None => SyncBackendConfig::None,
            BackendKindChoice::LocalFolder => SyncBackendConfig::LocalFolder {
                path: PathBuf::from(self.local_path.read(cx).value().trim()),
            },
            BackendKindChoice::WebDav => SyncBackendConfig::WebDav {
                url: self.webdav_url.read(cx).value().trim().to_string(),
                username: self.webdav_user.read(cx).value().trim().to_string(),
                password: self.webdav_pass.read(cx).value().trim().to_string(),
            },
            BackendKindChoice::S3 => SyncBackendConfig::S3 {
                endpoint: self.s3_endpoint.read(cx).value().trim().to_string(),
                region: self.s3_region.read(cx).value().trim().to_string(),
                bucket: self.s3_bucket.read(cx).value().trim().to_string(),
                prefix: self.s3_prefix.read(cx).value().trim().to_string(),
                access_key: self.s3_ak.read(cx).value().trim().to_string(),
                secret_key: self.s3_sk.read(cx).value().trim().to_string(),
            },
            BackendKindChoice::GitHub => SyncBackendConfig::GitHub {
                owner: self.gh_owner.read(cx).value().trim().to_string(),
                repo: self.gh_repo.read(cx).value().trim().to_string(),
                branch: self.gh_branch.read(cx).value().trim().to_string(),
                token: self.gh_token.read(cx).value().trim().to_string(),
            },
        }
    }
}

struct BoundShortcuts(Vec<(String, &'static str)>);
impl gpui::Global for BoundShortcuts {}

/// Applies all active keybindings from `AppState` to GPUI.
pub(crate) fn apply_keybindings(state: &AppState, cx: &mut App) {
    let ctx = Some(app::CONTEXT);
    let mut bindings = Vec::new();
    let mut current = Vec::new();
    if let Some(previous) = cx.try_global::<BoundShortcuts>() {
        for (key, action) in &previous.0 {
            let context = gpui::KeyBindingContextPredicate::parse(app::CONTEXT)
                .ok()
                .map(std::rc::Rc::new);
            if let Ok(binding) = KeyBinding::load(
                key,
                Box::new(gpui::Unbind((*action).into())),
                context,
                false,
                None,
                cx,
            ) {
                bindings.push(binding);
            }
        }
    }
    for (id, _, _, _) in default_keybindings() {
        let ks = state.keystroke_for(id);
        if ks.is_empty() {
            continue;
        }
        let leaked: &'static str = Box::leak(ks.into_boxed_str());
        let b = match id {
            "save" => KeyBinding::new(leaked, Save, ctx),
            "new_note" => KeyBinding::new(leaked, NewNote, ctx),
            "open_folder" => KeyBinding::new(leaked, OpenFolder, ctx),
            "focus_filter" => KeyBinding::new(leaked, FocusFilter, ctx),
            "close_tab" => KeyBinding::new(leaked, CloseTab, ctx),
            "toggle_preview" => KeyBinding::new(leaked, TogglePreview, ctx),
            "toggle_sidebar" => KeyBinding::new(leaked, ToggleSidebar, ctx),
            "toggle_theme" => KeyBinding::new(leaked, ToggleTheme, ctx),
            "toggle_focus" => KeyBinding::new(leaked, ToggleFocus, ctx),
            "open_settings" => KeyBinding::new(leaked, OpenSettings, ctx),
            "fulltext_search" => KeyBinding::new(leaked, OpenSearch, ctx),
            "command_palette" => KeyBinding::new(leaked, OpenPalette, ctx),
            "format_bold" => KeyBinding::new(leaked, FormatBold, ctx),
            "format_italic" => KeyBinding::new(leaked, FormatItalic, ctx),
            "format_link" => KeyBinding::new(leaked, FormatLink, ctx),
            _ => continue,
        };
        current.push((leaked.to_owned(), b.action().name()));
        bindings.push(b);
    }
    cx.bind_keys(bindings);
    cx.set_global(BoundShortcuts(current));
}

/// Formats a GPUI `KeyDownEvent` into a keystroke string like `"ctrl-shift-k"`.
fn format_keystroke(event: &KeyDownEvent) -> Option<String> {
    let key = event.keystroke.key.as_str();
    if matches!(
        key,
        "control" | "shift" | "alt" | "platform" | "meta" | "command" | ""
    ) {
        return None;
    }
    let m = event.keystroke.modifiers;
    let function_key = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    if !m.control && !m.platform && !m.alt && !function_key {
        return None;
    }
    let mut parts = Vec::new();
    if m.control {
        parts.push("ctrl");
    }
    if m.platform {
        parts.push("cmd");
    }
    if m.alt {
        parts.push("alt");
    }
    if m.shift {
        parts.push("shift");
    }
    parts.push(key);
    Some(parts.join("-"))
}

impl Workspace {
    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = self.settings.tab;
        self.open_settings_page(tab, SettingsPage::Main, window, cx);
    }

    pub(crate) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings.open = false;
        self.discard_speech_settings();
        self.settings.recording_action = None;
        if !self.settings.sync_busy {
            let cfg = self.settings.current_backend_config(cx);
            self.update_sync_backend(cfg);
        }
        self.sync_ai_form_to_state(cx);
        self.persist_state(None, cx);
        cx.notify();
    }

    pub(crate) fn sync_ai_form_to_state(&mut self, cx: &App) -> AiConfig {
        let base_url = self.settings.ai_base_url.read(cx).value().trim().to_owned();
        let key_url = ai_key_url(&base_url);
        self.app_state.ai_config.api_key = if key_url == self.settings.ai_key_url.as_str() {
            self.settings.ai_api_key.read(cx).value().trim().to_owned()
        } else {
            // If a URL change is awaiting its input event, keep credentials scoped to the URL.
            self.settings
                .ai_other_keys
                .get(key_url)
                .cloned()
                .unwrap_or_default()
        };
        self.app_state.ai_config.base_url = base_url;
        self.app_state.ai_config.model = self.settings.ai_model.read(cx).value().trim().to_owned();
        self.app_state.ai_config.clone()
    }

    fn update_ai_key_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = ai_key_url(&self.settings.ai_base_url.read(cx).value()).to_owned();
        if self.settings.ai_key_url == url {
            return;
        }

        let old_url = std::mem::replace(&mut self.settings.ai_key_url, url.clone());
        let old_key = self.settings.ai_api_key.read(cx).value().trim().to_owned();
        if !old_key.is_empty() {
            self.settings.ai_other_keys.insert(old_url, old_key);
        }
        let key = self.settings.ai_other_keys.remove(&url).unwrap_or_default();
        // A new masked input keeps the previous URL's key out of this input's undo history.
        self.settings.ai_api_key = new_ai_key_input(key, window, cx);
        self.settings.ai_status_msg = None;
    }

    fn set_ai_service(
        &mut self,
        url: &str,
        model: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.ai_base_url.update(cx, |input, cx| {
            input.set_value(url.to_owned(), window, cx);
        });
        self.update_ai_key_url(window, cx);
        self.settings.ai_model.update(cx, |input, cx| {
            input.set_value(model.to_owned(), window, cx);
        });
        self.settings.ai_status_msg = None;
        self.sync_ai_form_to_state(cx);
        self.persist_state(Some(window), cx);
        cx.notify();
    }

    fn fill_ai_service(
        &mut self,
        url: &str,
        model: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_url = self.settings.ai_base_url.read(cx).value().trim().to_owned();
        let current_model = self.settings.ai_model.read(cx).value().trim().to_owned();
        let matches_preset = AI_SERVICE_PRESETS
            .iter()
            .any(|(_, preset_url, preset_model)| {
                *preset_url == ai_key_url(&current_url) && *preset_model == current_model.as_str()
            });
        if !matches_preset && (!current_url.is_empty() || !current_model.is_empty()) {
            self.settings.ai_manual_service = Some((current_url, current_model));
        }
        self.set_ai_service(url, model, window, cx);
    }

    fn open_ai_prompt_draft(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.ai_prompt_draft.is_some() {
            return;
        }
        let (name, instruction, append) = if let Some(id) = id {
            let Some(preset) = self
                .app_state
                .ai_config
                .prompts
                .iter()
                .find(|preset| preset.id == id)
            else {
                return;
            };
            (
                preset.name.clone(),
                preset.instruction.clone(),
                preset.append,
            )
        } else {
            (String::new(), String::new(), false)
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let instruction = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .soft_wrap(true)
                .default_value(instruction)
        });
        name.update(cx, |input, cx| input.focus(window, cx));
        self.settings.ai_prompt_draft = Some(AiPromptDraft {
            id: id.map(str::to_owned),
            name,
            instruction,
            append,
        });
        cx.notify();
    }

    fn save_ai_prompt_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = &self.settings.ai_prompt_draft else {
            return;
        };
        let name = draft.name.read(cx).value().trim().to_owned();
        let instruction = draft.instruction.read(cx).value().to_string();
        if name.is_empty() || instruction.trim().is_empty() {
            window.push_notification(
                Notification::warning(self.locale.t(
                    "请填写预设名称和指令",
                    "Enter both a preset name and an instruction",
                )),
                cx,
            );
            return;
        }

        let mut prompts = self.app_state.ai_config.prompts.clone();
        if let Some(id) = &draft.id {
            let Some(preset) = prompts.iter_mut().find(|preset| &preset.id == id) else {
                return;
            };
            preset.name = name;
            preset.instruction = instruction;
            preset.append = draft.append;
        } else {
            prompts.push(AiPromptPreset {
                id: format!("custom-{:032x}", rand::random::<u128>()),
                name,
                instruction,
                append: draft.append,
                is_builtin: false,
            });
        }
        if self.store_ai_prompts(prompts, window, cx) {
            self.settings.ai_prompt_draft = None;
        }
    }

    fn store_ai_prompts(
        &mut self,
        prompts: Vec<AiPromptPreset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let previous = std::mem::replace(&mut self.app_state.ai_config.prompts, prompts);
        if let Err(error) = self.app_state.try_save() {
            self.app_state.ai_config.prompts = previous;
            let message = self
                .locale
                .t("无法保存写作预设", "Could not save writing presets");
            window.push_notification(Notification::error(format!("{message}: {error}")), cx);
            return false;
        }
        cx.notify();
        true
    }

    fn test_ai_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.locked_screen || self.settings.ai_request.is_some() {
            return;
        }
        let cfg = self.sync_ai_form_to_state(cx);
        self.persist_state(None, cx);
        let request = Arc::new(());
        let ticket = Arc::downgrade(&request);
        self.settings.ai_request = Some(request);
        self.settings.ai_status_msg = Some(
            self.locale
                .t("正在测试 AI 接口…", "Testing AI endpoint…")
                .into(),
        );
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let url = cfg.base_url.clone();
            let model = cfg.model.clone();
            let res = cx
                .background_executor()
                .spawn(async move { ai_test_connection(&cfg) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.locked_screen || ticket.strong_count() == 0 {
                    return;
                }
                this.settings.ai_request = None;
                if ai_key_url(&this.settings.ai_base_url.read(cx).value()) != ai_key_url(&url)
                    || this.settings.ai_model.read(cx).value().trim() != model.as_str()
                {
                    this.settings.ai_status_msg = None;
                    cx.notify();
                    return;
                }
                match res {
                    Ok(ms) => {
                        let msg = this
                            .locale
                            .t("AI 连接成功（耗时 {ms} ms）", "AI connected ({ms} ms)")
                            .replace("{ms}", &ms.to_string());
                        this.settings.ai_status_msg = Some(msg.clone());
                        window.push_notification(Notification::info(msg), cx);
                    }
                    Err(err) => {
                        this.settings.ai_status_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn run_ai_prompt_action(
        &mut self,
        preset: AiPromptPreset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked_screen || !self.app_state.ai_config.enabled {
            return;
        }
        if self.settings.ai_request.is_some() {
            window.push_notification(
                Notification::warning(
                    self.locale
                        .t("AI 正在处理上一条请求，请稍候…", "AI is busy…"),
                ),
                cx,
            );
            return;
        }
        let Some(ix) = self.active else {
            return;
        };
        if self.view_mode == ViewMode::Preview {
            self.set_view_mode(ViewMode::Source, window, cx);
        }
        let doc = &self.docs[ix];
        let editor = doc.editor.read(cx);
        let id = doc.editor.entity_id();
        let path = doc.path.clone();
        let revision = doc.revision;
        let selection = editor.selected_range();
        let selected = editor.selected_value();
        let use_selection = !selected.trim().is_empty();
        let input_text = if use_selection {
            selected.to_string()
        } else {
            editor.value().to_string()
        };
        if input_text.trim().is_empty() {
            window.push_notification(
                Notification::warning(
                    self.locale
                        .t("当前没有可供 AI 处理的内容", "No text to process"),
                ),
                cx,
            );
            return;
        }

        let cfg = self.app_state.ai_config.clone();
        let locale = self.locale;
        let scope = if use_selection {
            locale.t("所选文字", "Selected text")
        } else {
            locale.t("整篇笔记", "Entire note")
        };
        let detail = format!(
            "{}\n{}\n\n{}",
            scope,
            cfg.base_url,
            locale.t(
                "将发送上述内容和预设提示词。返回结果会应用到原编辑位置。",
                "Plumo will send this text and the preset prompt, then apply the reply to the original edit location.",
            ),
        );
        let consent = window.prompt(
            gpui::PromptLevel::Warning,
            locale.t("发送至自定义 AI 服务？", "Send to custom AI service?"),
            Some(&detail),
            &[
                gpui::PromptButton::ok(locale.t("发送", "Send")),
                gpui::PromptButton::cancel(locale.t("取消", "Cancel")),
            ],
            cx,
        );
        let target_matches = move |this: &Self, cx: &App| {
            this.active
                .and_then(|i| this.docs.get(i))
                .is_some_and(|doc| {
                    doc.editor.entity_id() == id
                        && doc.path == path
                        && doc.revision == revision
                        && (!use_selection || doc.editor.read(cx).selected_range() == selection)
                })
        };
        let request = Arc::new(());
        let ticket = Arc::downgrade(&request);
        self.settings.ai_request = Some(request);
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let accepted = consent.await == Ok(0);
            let ready = this
                .update_in(cx, |this, window, cx| {
                    if this.locked_screen || ticket.strong_count() == 0 {
                        return false;
                    }
                    if !accepted || !this.app_state.ai_config.enabled || !target_matches(this, cx) {
                        this.settings.ai_request = None;
                        cx.notify();
                        return false;
                    }
                    window.push_notification(
                        Notification::info(locale.t("AI 正在处理…", "AI is working…")),
                        cx,
                    );
                    true
                })
                .unwrap_or(false);
            if !ready {
                return;
            }
            let worker_ticket = ticket.clone();
            let instruction = preset.instruction;
            let append = preset.append;
            let res = cx
                .background_executor()
                .spawn(async move {
                    (worker_ticket.strong_count() != 0)
                        .then(|| ai_complete(&cfg, &instruction, &input_text))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if this.locked_screen || ticket.strong_count() == 0 {
                    return;
                }
                this.settings.ai_request = None;
                cx.notify();
                if !this.app_state.ai_config.enabled {
                    return;
                }
                match res {
                    Some(Ok(output)) => {
                        if !target_matches(this, cx) {
                            window.push_notification(Notification::warning(locale.t(
                                "原笔记或选区已变化。AI 结果已丢弃。",
                                "The original note or selection changed. The AI reply was discarded.",
                            )), cx);
                            return;
                        }
                        let Some(ix) = this.active else { return };
                        this.docs[ix].editor.update(cx, |ed, cx| {
                            if use_selection {
                                let replacement = if append {
                                    format!("{}\n\n{output}", ed.selected_value())
                                } else {
                                    output
                                };
                                ed.replace(replacement, window, cx);
                            } else if append {
                                let next = format!("{}\n\n{output}", ed.value());
                                ed.set_value(&next, window, cx);
                            } else {
                                ed.set_value(&output, window, cx);
                            }
                            ed.focus(window, cx);
                        });
                        window.push_notification(
                            Notification::info(locale.t(
                                "AI 处理完成（可按 Ctrl+Z 撤销）",
                                "AI finished. Press Ctrl+Z to undo.",
                            )),
                            cx,
                        );
                    }
                    Some(Err(err)) => {
                        window.push_notification(Notification::error(err), cx);
                    }
                    None => {}
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn handle_settings_keydown(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.settings.open {
            return false;
        }
        if let Some(action_id) = self.settings.recording_action.clone() {
            if event.keystroke.key == "escape" {
                self.settings.recording_action = None;
                cx.notify();
                return true;
            }
            if let Some(ks) = format_keystroke(event) {
                // Check conflict with another action
                let conflict = default_keybindings().into_iter().find(|(id, _, _, _)| {
                    *id != action_id && self.app_state.keystroke_for(id) == ks
                });
                if let Some((_, _, zh, en)) = conflict {
                    let msg = self
                        .locale
                        .t(
                            "快捷键 {key} 与「{action}」冲突",
                            "Shortcut {key} conflicts with {action}",
                        )
                        .replace("{key}", &ks)
                        .replace("{action}", self.locale.t(zh, en));
                    window.push_notification(Notification::warning(msg), cx);
                } else {
                    self.app_state.keybindings.insert(action_id, ks);
                    self.settings.recording_action = None;
                    apply_keybindings(&self.app_state, cx);
                    self.persist_state(Some(window), cx);
                }
                cx.notify();
                return true;
            }
            return true;
        }
        if event.keystroke.key == "escape" {
            self.close_settings(cx);
            self.focus_handle.focus(window, cx);
            return true;
        }
        false
    }

    pub(crate) fn reset_sync_indicator(&mut self) {
        self.settings.sync_indicator = SyncIndicator::default();
        self.settings.last_sync_msg = None;
        self.settings.confirm_sync = None;
    }

    fn update_sync_backend(&mut self, cfg: SyncBackendConfig) {
        if self.app_state.sync_backend.location_id() != cfg.location_id() {
            self.reset_sync_indicator();
        }
        self.app_state.sync_backend = cfg;
    }

    fn save_sync_backend(&mut self, cx: &mut Context<Self>) -> SyncBackendConfig {
        let cfg = self.settings.current_backend_config(cx);
        self.update_sync_backend(cfg.clone());
        self.persist_state(None, cx);
        cfg
    }

    fn ensure_device(&mut self) -> DeviceKeypair {
        if let Some(dev) = self.app_state.sync_device.clone() {
            return dev;
        }
        let id = format!(
            "dev-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(1)
        );
        let dev = DeviceKeypair::generate(id);
        self.app_state.sync_device = Some(dev.clone());
        self.app_state.save();
        dev
    }

    pub(crate) fn sync_job(&mut self) -> Result<SyncJob, String> {
        let device = self.ensure_device();
        SyncJob::new(
            &self.app_state,
            self.vault.root.clone(),
            self.local_unlock_key,
            device,
        )
    }

    fn load_local_vk(&self) -> Option<Keyring> {
        self.app_state.keyring_for(&self.app_state.sync_backend)
    }

    fn attach_keys(&mut self, keys: Keyring, vault_id: String, location: String) {
        self.app_state
            .attach_vault(keys, vault_id, location, &self.vault.root);
        self.settings.remote_devices.clear();
        self.settings.pairing = None;
        self.settings.confirm_sync = None;
        self.settings.recovery_display = None;
    }

    pub(crate) fn validate_backend(&self, cfg: &SyncBackendConfig) -> Result<(), String> {
        let l = self.locale;
        match cfg {
            SyncBackendConfig::None => Err(l
                .t("请先选择一个同步后端", "Please select a sync backend first")
                .into()),
            SyncBackendConfig::LocalFolder { path } => {
                if path.as_os_str().is_empty() {
                    return Err(l
                        .t(
                            "请先填写同步目标文件夹路径",
                            "Please enter a target folder path",
                        )
                        .into());
                }
                let norm = |p: &Path| {
                    std::fs::canonicalize(p)
                        .or_else(|_| std::path::absolute(p))
                        .unwrap_or_else(|_| p.to_path_buf())
                };
                let target = norm(path);
                let vault = norm(&self.vault.root);
                if target == vault || target.starts_with(&vault) || vault.starts_with(&target) {
                    return Err(l
                        .t(
                            "同步目标文件夹不能与当前笔记库相同或嵌套！请选择独立的外部目录（如 notes-sync 或 OneDrive 目录）",
                            "Sync folder cannot be the same as or nested inside the current vault. Pick a separate folder.",
                        )
                        .into());
                }
                Ok(())
            }
            SyncBackendConfig::WebDav { url, .. } => {
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    return Err(l
                        .t(
                            "请填写有效的 WebDAV URL（以 http:// 或 https:// 开头）",
                            "Enter a valid WebDAV URL (http:// or https://)",
                        )
                        .into());
                }
                Ok(())
            }
            SyncBackendConfig::S3 {
                endpoint,
                bucket,
                access_key,
                secret_key,
                ..
            } => {
                if !endpoint.starts_with("http://") && !endpoint.starts_with("https://") {
                    return Err(l
                        .t(
                            "请填写有效的 S3 / R2 Endpoint（以 https:// 开头）",
                            "Enter a valid S3 / R2 Endpoint (starting with https://)",
                        )
                        .into());
                }
                if bucket.is_empty() || access_key.is_empty() || secret_key.is_empty() {
                    return Err(l
                        .t(
                            "请完整填写 Bucket、Access Key 和 Secret Key",
                            "Please fill in Bucket, Access Key, and Secret Key",
                        )
                        .into());
                }
                Ok(())
            }
            SyncBackendConfig::GitHub {
                owner, repo, token, ..
            } => {
                if owner.is_empty() || repo.is_empty() || token.is_empty() {
                    return Err(l
                        .t(
                            "请完整填写 GitHub Owner、仓库名和 PAT Token",
                            "Please fill in GitHub Owner, Repo, and PAT Token",
                        )
                        .into());
                }
                Ok(())
            }
        }
    }

    fn test_connection_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        if let Err(msg) = self.validate_backend(&cfg) {
            self.settings.last_sync_msg = Some(msg.clone());
            window.push_notification(Notification::warning(msg), cx);
            cx.notify();
            return;
        }
        self.settings.sync_busy = true;
        self.settings.last_sync_msg = Some(
            self.locale
                .t("正在测试存储后端读写连接…", "Testing storage connection…")
                .into(),
        );
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = cfg.build()?;
                    test_backend_connection(backend.as_ref())
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok(ms) => {
                        let msg = this
                            .locale
                            .t(
                                "连接成功（读写删除验证耗时 {ms} ms）",
                                "Connection OK (put/get/delete verified in {ms} ms)",
                            )
                            .replace("{ms}", &ms.to_string());
                        this.settings.last_sync_msg = Some(msg.clone());
                        window.push_notification(Notification::info(msg), cx);
                    }
                    Err(err) => {
                        this.settings.last_sync_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn init_e2ee_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        if let Err(msg) = self.validate_backend(&cfg) {
            self.settings.last_sync_msg = Some(msg.clone());
            window.push_notification(Notification::warning(msg), cx);
            cx.notify();
            return;
        }
        let dev = self.ensure_device();
        let location = cfg.location_id();
        self.settings.sync_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = cfg.build()?;
                    init_encrypted_vault(backend.as_ref(), &dev, std::env::consts::OS)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok((vk, rec, vault_id)) => {
                        this.attach_keys(vk, vault_id, location);
                        this.settings.recovery_display = Some(rec.to_formatted_string());
                        this.settings.last_sync_msg = Some(
                            this.locale
                                .t(
                                    "E2EE 加密库初始化成功，请妥善保存恢复密钥！",
                                    "E2EE vault initialized. Save your Recovery Key!",
                                )
                                .into(),
                        );
                        this.persist_state(Some(window), cx);
                        window.push_notification(
                            Notification::info(
                                this.locale.t("E2EE 初始化成功", "E2EE Initialized"),
                            ),
                            cx,
                        );
                    }
                    Err(err) => {
                        this.settings.last_sync_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn unlock_e2ee_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        if let Err(msg) = self.validate_backend(&cfg) {
            self.settings.last_sync_msg = Some(msg.clone());
            window.push_notification(Notification::warning(msg), cx);
            cx.notify();
            return;
        }
        let rec_str = self.settings.recovery_input.read(cx).value().to_string();
        if rec_str.trim().is_empty() {
            window.push_notification(
                Notification::warning(
                    self.locale
                        .t("请先输入 52 位恢复密钥", "Enter 52-char Recovery Key"),
                ),
                cx,
            );
            return;
        }
        let dev = self.ensure_device();
        let location = cfg.location_id();
        self.settings.sync_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = cfg.build()?;
                    unlock_with_recovery_key(backend.as_ref(), &rec_str, &dev, std::env::consts::OS)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok((vk, id)) => {
                        this.attach_keys(vk, id, location);
                        this.settings
                            .recovery_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.settings.last_sync_msg = Some(
                            this.locale
                                .t(
                                    "恢复密钥解锁成功，可点击「立即同步」拉取笔记",
                                    "Unlocked! Click Sync Now to pull notes.",
                                )
                                .into(),
                        );
                        this.persist_state(Some(window), cx);
                        window.push_notification(
                            Notification::info(
                                this.locale.t("E2EE 密钥已恢复", "Vault Key Unlocked"),
                            ),
                            cx,
                        );
                    }
                    Err(err) => {
                        this.settings.last_sync_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn run_sync_background(
        &mut self,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_sync(silent, false, window, cx);
    }

    fn start_sync(
        &mut self,
        silent: bool,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if silent && self.settings.open {
            return;
        }
        if self.settings.sync_busy || self.backup_busy() {
            return;
        }
        let cfg = if self.settings.open {
            self.save_sync_backend(cx)
        } else {
            self.app_state.sync_backend.clone()
        };
        if let Err(msg) = self.validate_backend(&cfg) {
            self.settings.sync_indicator.failed(&msg);
            self.settings.last_sync_msg = Some(msg.clone());
            if !silent {
                window.push_notification(Notification::warning(msg), cx);
            }
            cx.notify();
            return;
        }
        let scope = (
            cfg.location_id(),
            self.vault.root.clone(),
            self.app_state.sync_e2ee_enabled,
        );
        let approved = confirmed && self.settings.confirm_sync.as_ref() == Some(&scope);
        self.settings.confirm_sync = None;
        let previous = self.settings.last_sync_msg.as_deref().unwrap_or_default();
        let allow_delete = approved && is_mass_delete_error(previous);
        let rebind = approved && is_vault_mismatch_error(previous);
        let errors = self.save_all(cx);
        if !errors.is_empty() {
            let msg = errors.join("; ");
            self.settings.sync_indicator.failed(&msg);
            self.settings.last_sync_msg = Some(msg.clone());
            window.push_notification(Notification::error(msg), cx);
            cx.notify();
            return;
        }
        if rebind {
            self.app_state.sync_state.rebind(&self.vault.root);
        }
        let mut job = match self.sync_job() {
            Ok(job) => job,
            Err(err) => {
                self.settings.sync_indicator.failed(&err);
                self.settings.last_sync_msg = Some(err.clone());
                if !silent {
                    window.push_notification(Notification::warning(err), cx);
                }
                cx.notify();
                return;
            }
        };
        let pending = std::mem::take(&mut self.sync_pending_push);
        self.settings.sync_busy = true;
        self.settings.sync_indicator.running = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let (res, job) = cx
                .background_executor()
                .spawn(async move {
                    let result = job.run(allow_delete);
                    (result, job)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                job.commit(&mut this.app_state);
                this.persist_state(Some(window), cx);
                match res {
                    Ok(rep) => {
                        this.settings.sync_indicator.succeeded();
                        if rep.downloaded > 0 || rep.conflicts > 0 || rep.deleted > 0 {
                            this.sync_from_disk(window, cx);
                            this.invalidate_protection_usage(window, cx);
                        }
                        let mut msg = format!(
                            "{}: ↑{}  ↓{}  {} {}  {} {}  {} {}",
                            this.locale.t("同步完成", "Sync done"),
                            rep.uploaded,
                            rep.downloaded,
                            this.locale.t("冲突", "Conflicts"),
                            rep.conflicts,
                            this.locale.t("删除", "Deleted"),
                            rep.deleted,
                            this.locale.t("跳过", "Skipped"),
                            rep.skipped
                        );
                        if let Some(warning) = rep.warnings.first() {
                            msg.push_str(&format!(" · {warning}"));
                        }
                        this.settings.last_sync_msg = Some(msg.clone());
                        if !silent || rep.downloaded > 0 || rep.conflicts > 0 {
                            window.push_notification(Notification::info(msg), cx);
                        }
                    }
                    Err(err) => {
                        this.settings.sync_indicator.failed(&err);
                        this.sync_pending_push |= pending;
                        if is_mass_delete_error(&err) || is_vault_mismatch_error(&err) {
                            this.settings.confirm_sync = Some(scope);
                        }
                        this.settings.last_sync_msg = Some(err.clone());
                        if !silent {
                            window.push_notification(Notification::error(err), cx);
                        }
                    }
                }
                this.resume_pending_edits(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run_sync_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.run_sync_background(false, window, cx);
    }

    fn set_passphrase_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        if let Err(msg) = self.validate_backend(&cfg) {
            window.push_notification(Notification::warning(msg), cx);
            return;
        }
        let Some(vk) = self.load_local_vk() else {
            return;
        };
        let pw = self.settings.passphrase_input.read(cx).value().to_string();
        if pw.chars().count() < 8 {
            window.push_notification(
                Notification::warning(
                    self.locale
                        .t("主密码至少需要 8 个字符", "Use at least 8 characters"),
                ),
                cx,
            );
            return;
        }
        let dev = self.ensure_device();
        let id = self.app_state.sync_key_vault.clone();
        self.settings.sync_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = checked_backend(&cfg, &id, Some(vk.current_generation()))?;
                    set_passphrase(backend.as_ref(), &vk, &dev, &pw)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok(()) => {
                        this.settings
                            .passphrase_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        let msg = this
                            .locale
                            .t(
                                "主密码已保存至云端，与 52 位恢复密钥互为双保险！",
                                "Passphrase saved as dual backup!",
                            )
                            .to_string();
                        this.settings.last_sync_msg = Some(msg.clone());
                        window.push_notification(Notification::info(msg), cx);
                    }
                    Err(err) => {
                        this.settings.last_sync_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn unlock_passphrase_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        if let Err(msg) = self.validate_backend(&cfg) {
            window.push_notification(Notification::warning(msg), cx);
            return;
        }
        let pw = self.settings.passphrase_input.read(cx).value().to_string();
        if pw.is_empty() {
            window.push_notification(
                Notification::warning(self.locale.t("请先输入主密码", "Enter passphrase")),
                cx,
            );
            return;
        }
        let dev = self.ensure_device();
        let location = cfg.location_id();
        self.settings.sync_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = cfg.build()?;
                    unlock_with_passphrase(backend.as_ref(), &pw, &dev, std::env::consts::OS)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok((vk, id)) => {
                        this.attach_keys(vk, id, location);
                        this.settings
                            .passphrase_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.persist_state(Some(window), cx);
                        window.push_notification(
                            Notification::info(
                                this.locale
                                    .t("主密码解锁成功！", "Unlocked with passphrase!"),
                            ),
                            cx,
                        );
                    }
                    Err(err) => {
                        this.settings.last_sync_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn regenerate_recovery_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        let Some(vk) = self.load_local_vk() else {
            return;
        };
        let dev = self.ensure_device();
        let id = self.app_state.sync_key_vault.clone();
        self.settings.sync_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = checked_backend(&cfg, &id, Some(vk.current_generation()))?;
                    regenerate_recovery_key(backend.as_ref(), &vk, &dev)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok(rec) => {
                        this.settings.recovery_display = Some(rec.to_formatted_string());
                        window.push_notification(
                            Notification::info(this.locale.t(
                                "已重新生成新的 52 位恢复密钥并更新至云端，请立即备份！",
                                "New Recovery Key generated & uploaded. Back it up now!",
                            )),
                            cx,
                        );
                    }
                    Err(err) => {
                        window.push_notification(Notification::error(err), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn export_recovery_kit_action(&self, rec: &str, window: &mut Window, cx: &mut Context<Self>) {
        let dir = dirs::desktop_dir()
            .or_else(dirs::document_dir)
            .unwrap_or_else(|| self.vault.root.clone());
        let file = dir.join("Plumo-Recovery-Kit.txt");
        let content = format_recovery_kit(
            rec,
            &self.app_state.sync_key_vault,
            match self.settings.backend_kind {
                BackendKindChoice::LocalFolder => "Local Folder",
                BackendKindChoice::WebDav => "WebDAV",
                BackendKindChoice::S3 => "S3 / R2",
                BackendKindChoice::GitHub => "GitHub Private Repo",
                BackendKindChoice::None => "None",
            },
        );
        match std::fs::write(&file, content) {
            Ok(()) => {
                cx.reveal_path(&file);
                window.push_notification(
                    Notification::info(format!(
                        "{}: {}",
                        self.locale.t("已导出应急恢复包", "Exported Recovery Kit"),
                        file.display()
                    )),
                    cx,
                );
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("导出失败: {err}")), cx);
            }
        }
    }

    fn switch_local_security_mode(
        &mut self,
        mode: LocalSecurityMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.sync_busy || self.backup_busy() || self.locked_screen {
            return;
        }
        let errors = self.save_all(cx);
        if !errors.is_empty() {
            window.push_notification(Notification::error(errors.join("；")), cx);
            return;
        }
        let mut next = self.app_state.clone();
        next.local_security_mode = mode;
        let key = match mode {
            LocalSecurityMode::Plaintext => None,
            LocalSecurityMode::AutoEncrypted => {
                let key = next
                    .local_enc_key_b64
                    .as_deref()
                    .and_then(|s| B64.decode(s).ok())
                    .and_then(|b| b.try_into().ok())
                    .unwrap_or_else(generate_local_key);
                next.local_enc_key_b64 = Some(B64.encode(key));
                Some(key)
            }
            LocalSecurityMode::PasswordLocked => {
                let pw = self
                    .settings
                    .local_sec_pw_input
                    .read(cx)
                    .value()
                    .to_string();
                if pw.chars().count() < 6 {
                    window.push_notification(
                        Notification::warning(self.locale.t(
                            "请先在下方输入至少 6 位本地启动解锁密码",
                            "Enter a local unlock password (at least 6 chars) first",
                        )),
                        cx,
                    );
                    return;
                }
                let salt = generate_local_salt();
                let key = match derive_local_password_key(&pw, &salt) {
                    Ok(k) => k,
                    Err(err) => {
                        window.push_notification(Notification::error(err), cx);
                        return;
                    }
                };
                next.local_pw_salt_b64 = Some(B64.encode(salt));
                next.local_pw_verifier_b64 =
                    Some(B64.encode(encrypt_local_bytes(&key, b"plumo-local-ok")));
                Some(key)
            }
        };
        if let Err(err) = self.convert_local_storage(next, key) {
            window.push_notification(Notification::error(err), cx);
            return;
        }
        self.settings
            .local_sec_pw_input
            .update(cx, |i, cx| i.set_value("", window, cx));
        window.push_notification(
            Notification::info(self.locale.t("本地存储设置已更新", "Local storage updated")),
            cx,
        );
        self.vault.rescan_with_key(self.local_unlock_key.as_ref());
        self.refilter(cx);
        cx.notify();
    }

    fn import_font_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.locale
                    .t(
                        "选择要导入的字体文件 (.ttf / .otf)",
                        "Select font file (.ttf / .otf)",
                    )
                    .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(src) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| match crate::fonts::import_font_file(
                    &this.vault.root,
                    &src,
                    cx,
                ) {
                    Ok(family) => {
                        if !this.imported_fonts.contains(&family) {
                            this.imported_fonts.push(family.clone());
                        }
                        this.app_state.custom_font_family = Some(family.clone());
                        this.apply_current_theme(Some(window), cx);
                        this.persist_state(Some(window), cx);
                        window.push_notification(
                            Notification::info(format!(
                                "{}: {family}",
                                this.locale.t("已导入并应用字体", "Imported & applied font")
                            )),
                            cx,
                        );
                        window.refresh();
                    }
                    Err(err) => {
                        window.push_notification(Notification::error(err), cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn refresh_devices_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        let Some(vk) = self.load_local_vk() else {
            return;
        };
        let id = self.app_state.sync_key_vault.clone();
        self.settings.sync_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = checked_backend(&cfg, &id, Some(vk.current_generation()))?;
                    list_registered_devices(backend.as_ref(), &vk)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok(list) => this.settings.remote_devices = list,
                    Err(err) => window.push_notification(Notification::error(err), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn revoke_device_action(
        &mut self,
        target_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        let id = self.app_state.sync_key_vault.clone();
        let Some(mut vk) = self.load_local_vk() else {
            return;
        };
        let my_dev = self.ensure_device();
        self.settings.sync_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let backend = checked_backend(&cfg, &id, Some(vk.current_generation()))?;
                    let new_rec = revoke_device_and_rotate_key(
                        backend.as_ref(),
                        &mut vk,
                        &my_dev,
                        &target_id,
                    )?;
                    let devs = list_registered_devices(backend.as_ref(), &vk).unwrap_or_default();
                    Ok::<_, String>((vk, new_rec, devs))
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                match res {
                    Ok((new_vk, new_rec, devs)) => {
                        this.app_state.sync_keyring = new_vk.to_b64_map();
                        this.settings.recovery_display = Some(new_rec.to_formatted_string());
                        this.settings.remote_devices = devs;
                        this.persist_state(Some(window), cx);
                        window.push_notification(
                            Notification::info(this.locale.t(
                                "已踢出设备并轮换新密钥，请备份新生成的恢复密钥！",
                                "Device revoked & VaultKey rotated! Back up the new Recovery Key.",
                            )),
                            cx,
                        );
                    }
                    Err(err) => window.push_notification(Notification::error(err), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run_gc_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        let id = self.app_state.sync_key_vault.clone();
        let mut state = self.app_state.sync_state.clone();
        let dev = self.ensure_device();
        let Some(mut vk) = self.load_local_vk() else {
            return;
        };
        self.settings.sync_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (res, vk, state) = cx
                .background_executor()
                .spawn(async move {
                    let res = checked_backend(&cfg, &id, None).and_then(|backend| {
                        gc_remote_vault(backend.as_ref(), &mut vk, &dev, &mut state)
                    });
                    (res, vk, state)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                this.app_state.sync_keyring = vk.to_b64_map();
                this.app_state.sync_state = state;
                this.persist_state(Some(window), cx);
                match res {
                    Ok(rep) => {
                        let kb = rep.freed_bytes / 1024;
                        let msg = format!(
                            "{}：清理 {} 个旧包、{} 个旧分片，释放 {} KB",
                            this.locale.t("云端清理完成", "Cloud GC done"),
                            rep.deleted_packs,
                            rep.deleted_blobs,
                            kb
                        );
                        this.settings.last_sync_msg = Some(msg.clone());
                        window.push_notification(Notification::info(msg), cx);
                    }
                    Err(err) => window.push_notification(Notification::error(err), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn browse_sync_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                self.locale
                    .t("选择同步目标文件夹", "Choose Sync Target Folder")
                    .into(),
            ),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(dir) = paths.pop()
            {
                this.update_in(cx, |this, window, cx| {
                    let s = dir.display().to_string();
                    this.settings
                        .local_path
                        .update(cx, |i, cx| i.set_value(&s, window, cx));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn pair_action(&mut self, action: PairAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.sync_busy {
            return;
        }
        let cfg = self.save_sync_backend(cx);
        if let Err(err) = self.validate_backend(&cfg) {
            window.push_notification(Notification::warning(err), cx);
            return;
        }
        let location = cfg.location_id();
        let session = self
            .settings
            .pairing
            .take()
            .and_then(|(loc, s)| (loc == location).then_some(s));
        let input = self.settings.pairing_input.read(cx).value().to_string();
        let dev = self.ensure_device();
        let id = self.app_state.sync_key_vault.clone();
        let keys = self.load_local_vk();
        self.settings.sync_busy = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result =
                cx.background_executor()
                    .spawn(async move {
                        pair_step(action, session, &cfg, &id, keys.as_ref(), &dev, &input)
                    })
                    .await;
            this.update_in(cx, |this, window, cx| {
                this.settings.sync_busy = false;
                let msg = match result {
                    Ok(PairResult::Pending(session)) => {
                        this.settings.pairing = Some((location, session));
                        this.locale.t("配对进行中", "Pairing in progress")
                    }
                    Ok(PairResult::Joined(keys, id)) => {
                        this.attach_keys(keys, id, location);
                        this.settings
                            .pairing_input
                            .update(cx, |i, cx| i.set_value("", window, cx));
                        this.persist_state(Some(window), cx);
                        this.locale
                            .t("已配对，可立即同步", "Paired. Ready to sync.")
                    }
                    Ok(PairResult::Approved) => this.locale.t("已批准设备加入", "Device approved"),
                    Ok(PairResult::Cancelled) => this.locale.t("已取消配对", "Pairing cancelled"),
                    Err(err) => {
                        this.settings.last_sync_msg = Some(err.clone());
                        window.push_notification(Notification::error(err), cx);
                        cx.notify();
                        return;
                    }
                };
                this.settings.last_sync_msg = Some(msg.into());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn render_settings_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.settings.open {
            return None;
        }
        let locale = self.locale;
        let theme = cx.theme();
        let (bg, sidebar_bg, border, fg, muted, active_bg, hover_bg) = (
            theme.background,
            theme.sidebar,
            theme.border,
            theme.foreground,
            theme.muted_foreground,
            theme.list_active,
            theme.list_hover,
        );

        let nav_item =
            |tab: SettingsTab, icon: Lucide, label: &'static str, cx: &mut Context<Self>| {
                let active = self.settings.tab == tab;
                h_flex()
                    .id(("settings-tab", tab as usize))
                    .px_3()
                    .py_2()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .items_center()
                    .when(active, |r| r.bg(active_bg))
                    .when(!active, |r| r.hover(move |s| s.bg(hover_bg)))
                    .child(
                        Icon::new(icon)
                            .small()
                            .text_color(if active { fg } else { muted }),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(fg)
                            .child(label),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.select_settings_tab(tab, window, cx);
                    }))
            };

        let tab = self.settings.tab;
        let body = self.render_settings_pages(tab, cx, move |this, cx| match tab {
            SettingsTab::General => this.render_settings_general(cx),
            SettingsTab::Appearance => this.render_settings_appearance(cx),
            SettingsTab::Shortcuts => this.render_settings_shortcuts(cx),
            SettingsTab::Sync => this.render_settings_sync(cx),
            SettingsTab::Plugins => this.render_settings_plugins(cx),
            SettingsTab::Ai => this.render_settings_ai(cx),
            SettingsTab::About => this.render_settings_about(cx),
        });

        Some(
            div()
                .id("settings-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.45))
                .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_settings(cx);
                }))
                .child(
                    h_flex()
                        .id("settings-modal")
                        .w(gpui::relative(0.96))
                        .h(gpui::relative(0.94))
                        .max_w(px(840.))
                        .max_h(px(620.))
                        .rounded_xl()
                        .overflow_hidden()
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .shadow_lg()
                        .on_scroll(|_: &ScrollEvent, _, cx| cx.stop_propagation())
                        .on_click(|_: &ClickEvent, _, cx| cx.stop_propagation())
                        // Left nav
                        .child(
                            v_flex()
                                .id("settings-nav")
                                .w(px(168.))
                                .flex_none()
                                .overflow_y_scroll()
                                .h_full()
                                .p_2()
                                .gap_1()
                                .bg(sidebar_bg)
                                .border_r_1()
                                .border_color(border)
                                .child(
                                    div()
                                        .px_3()
                                        .pb_2()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .child(locale.t("设置", "Settings")),
                                )
                                .child(nav_item(
                                    SettingsTab::General,
                                    Lucide::Settings,
                                    locale.t("通用", "General"),
                                    cx,
                                ))
                                .child(nav_item(
                                    SettingsTab::Appearance,
                                    Lucide::Palette,
                                    locale.t("外观", "Appearance"),
                                    cx,
                                ))
                                .child(nav_item(
                                    SettingsTab::Shortcuts,
                                    Lucide::Keyboard,
                                    locale.t("快捷键", "Shortcuts"),
                                    cx,
                                ))
                                .child(nav_item(
                                    SettingsTab::Sync,
                                    Lucide::Shield,
                                    locale.t("同步与加密", "Sync & E2EE"),
                                    cx,
                                ))
                                .child(nav_item(
                                    SettingsTab::Plugins,
                                    Lucide::Puzzle,
                                    locale.t("插件", "Plugins"),
                                    cx,
                                ))
                                .child(nav_item(
                                    SettingsTab::Ai,
                                    Lucide::Sparkles,
                                    locale.t("AI 与语音", "AI & Voice"),
                                    cx,
                                ))
                                .child(nav_item(
                                    SettingsTab::About,
                                    Lucide::Info,
                                    locale.t("关于", "About"),
                                    cx,
                                )),
                        )
                        // Right content
                        .child(
                            v_flex()
                                .flex_1()
                                .h_full()
                                .min_w_0()
                                .child(
                                    h_flex()
                                        .flex_none()
                                        .px_5()
                                        .py_3()
                                        .justify_between()
                                        .items_center()
                                        .border_b_1()
                                        .border_color(border)
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(match self.settings.tab {
                                                    SettingsTab::General => {
                                                        locale.t("通用设置", "General")
                                                    }
                                                    SettingsTab::Appearance => locale
                                                        .t("外观与主题", "Appearance & Themes"),
                                                    SettingsTab::Shortcuts => {
                                                        locale.t("自定义快捷键", "Shortcuts")
                                                    }
                                                    SettingsTab::Sync => locale
                                                        .t("端到端加密与同步 (E2EE)", "E2EE Sync"),
                                                    SettingsTab::Plugins => {
                                                        locale.t("插件", "Plugins")
                                                    }
                                                    SettingsTab::Ai => {
                                                        locale.t("AI 与语音", "AI & Voice")
                                                    }
                                                    SettingsTab::About => {
                                                        locale.t("关于 Plumo", "About Plumo")
                                                    }
                                                }),
                                        )
                                        .child(
                                            Button::new("settings-close")
                                                .ghost()
                                                .xsmall()
                                                .icon(Lucide::X)
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, _, cx| {
                                                        this.close_settings(cx)
                                                    },
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("settings-scroll", self.settings.tab as usize))
                                        .min_w_0()
                                        .overflow_x_scroll()
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .p_3()
                                        .child(body),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_settings_general(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let muted = cx.theme().muted_foreground;
        let vault_path = self.vault.root.clone();
        let workspace = cx.weak_entity();
        v_flex()
            .gap_5()
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(locale.t("界面语言", "Language")),
                    )
                    .child(
                        Button::new("settings-language")
                            .outline()
                            .small()
                            .label(locale.native_name())
                            .icon(Lucide::ChevronDown)
                            .dropdown_menu(move |mut menu, _, _| {
                                menu = menu.scrollable(true).max_h(px(300.));
                                for language in Locale::ALL {
                                    let workspace = workspace.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(language.native_name())
                                            .checked(locale == language)
                                            .on_click(move |_, window, cx| {
                                                workspace
                                                    .update(cx, |this, cx| {
                                                        this.set_locale(language, window, cx);
                                                    })
                                                    .ok();
                                            }),
                                    );
                                }
                                menu
                            }),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        v_flex()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(locale.t("默认视图模式", "Default View Mode")),
                            )
                            .child(
                                div().text_xs().text_color(muted).child(
                                    locale.t("下次启动时保持该模式", "Remembered on restart"),
                                ),
                            ),
                    )
                    .child(
                        h_flex().flex_wrap().gap_1().children(
                            [
                                (ViewMode::Live, locale.t("所见", "Live")),
                                (ViewMode::Source, locale.t("源码", "Source")),
                                (ViewMode::Split, locale.t("分屏", "Split")),
                                (ViewMode::Preview, locale.t("预览", "Preview")),
                            ]
                            .into_iter()
                            .map(|(mode, lbl)| {
                                Button::new(("set-mode", mode as usize))
                                    .ghost()
                                    .xsmall()
                                    .label(lbl)
                                    .selected(self.view_mode == mode)
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            this.set_view_mode(mode, window, cx)
                                        },
                                    ))
                            }),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(locale.t("当前笔记库", "Current Vault")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(vault_path.display().to_string()),
                    )
                    .child(div().text_xs().text_color(muted).child(format!(
                        "{} · {}",
                        locale.t("切换笔记库", "Switch Vault Folder"),
                        self.app_state.shortcut("open_folder")
                    )))
                    .child(
                        h_flex().child(
                            Button::new("set-reveal-vault")
                                .ghost()
                                .small()
                                .icon(Lucide::ExternalLink)
                                .label(locale.t("打开目录", "Reveal"))
                                .on_click(move |_: &ClickEvent, _, cx| {
                                    cx.reveal_path(&vault_path);
                                }),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_settings_appearance(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let theme = cx.theme();
        let (border, muted, accent, bg_card) = (
            theme.border,
            theme.muted_foreground,
            theme.info,
            theme.secondary.opacity(0.35),
        );
        let themes = load_vault_themes(&self.vault.root);
        let current_id = self.app_state.theme_id.clone();
        let font_size = self.app_state.editor_font_size;
        let themes_dir = self.vault.root.join(".plumo").join("themes");
        let fonts_dir = crate::fonts::fonts_dir(&self.vault.root);
        let imported_count = crate::fonts::list_imported_font_files(&self.vault.root).len();
        let cur_font = self.app_state.custom_font_family.clone();

        v_flex()
            .gap_4()
            // Font size & custom font import card
            .child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(bg_card)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                v_flex()
                                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t("界面与正文字号", "Font Size")))
                                    .child(div().text_xs().text_color(muted).child(locale.t("支持 12px – 24px 实时缩放", "12px – 24px live scaling"))),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Button::new("font-dec")
                                            .outline()
                                            .xsmall()
                                            .label("A-")
                                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                                this.set_font_size(font_size - 1.0, window, cx);
                                            })),
                                    )
                                    .child(div().text_sm().child(format!("{} px", font_size.round() as i32)))
                                    .child(
                                        Button::new("font-inc")
                                            .outline()
                                            .xsmall()
                                            .label("A+")
                                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                                this.set_font_size(font_size + 1.0, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .justify_between()
                            .items_center()
                            .flex_wrap()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(100.))
                                    .min_w_0()
                                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t("默认字体", "Default Font")))
                                    .when(imported_count > 0, |col| {
                                        col.child(div().text_xs().text_color(muted).child(format!(
                                            "{} {imported_count}", locale.t("已导入", "Imported")
                                        )))
                                    }),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_1p5()
                                    .flex_wrap()
                                    .child(
                                        Button::new("font-pick-default")
                                            .outline()
                                            .xsmall()
                                            .tooltip(cur_font.clone().unwrap_or_else(|| locale.t("系统默认", "System Default").into()))
                                            .child(div().max_w(px(180.)).truncate().child(cur_font.unwrap_or_else(|| locale.t("系统默认", "System Default").into())))
                                            .icon(Lucide::ChevronDown)
                                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                this.open_default_font_picker(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("font-import")
                                            .outline()
                                            .xsmall()
                                            .icon(Lucide::Plus)
                                            .label(locale.t("导入字体", "Import Font"))
                                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                this.import_font_action(window, cx)
                                            })),
                                    )
                                    .child(
                                        Button::new("font-open-dir")
                                            .ghost()
                                            .xsmall()
                                            .icon(Lucide::FolderOpen)
                                            .tooltip(locale.t("打开字体目录", "Open fonts folder"))
                                            .on_click(move |_: &ClickEvent, _, cx| {
                                                let _ = std::fs::create_dir_all(&fonts_dir);
                                                cx.reveal_path(&fonts_dir);
                                            }),
                                    ),
                            ),
                    )
            )
            // Theme header & actions
            .child(
                h_flex()
                    .gap_3()
                    .justify_between()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t("声明式 JSON 主题", "Declarative JSON Themes")))
                            .child(div().text_xs().text_color(muted).child(locale.t(
                                "将自定义 .json 放入 .plumo/themes/ 即可自动加载并跨端同步",
                                "Drop custom .json files into .plumo/themes/ to sync across devices",
                            )))
                            .child(div().text_xs().text_color(muted).child(format!("{} · {}",
                                locale.t("切换深色 / 浅色主题", "Toggle Dark / Light Theme"), self.app_state.shortcut("toggle_theme")
                            ))),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1p5()
                            .child(
                                Button::new("theme-create-sample")
                                    .outline()
                                    .xsmall()
                                    .icon(Lucide::Plus)
                                    .label(locale.t("创建示例（抹茶）", "Sample (Matcha)"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        match write_sample_theme(&this.vault.root) {
                                            Ok(_) => {
                                                this.select_theme("matcha".into(), window, cx);
                                                window.push_notification(
                                                    Notification::info(this.locale.t(
                                                        "已创建并应用示例主题 .plumo/themes/matcha.json",
                                                        "Created & applied .plumo/themes/matcha.json",
                                                    )),
                                                    cx,
                                                );
                                            }
                                            Err(err) => {
                                                window.push_notification(
                                                    Notification::error(format!("{err}")),
                                                    cx,
                                                );
                                            }
                                        }
                                    })),
                            )
                            .child(
                                Button::new("theme-open-dir")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::FolderOpen)
                                    .label(locale.t("主题目录", "Folder"))
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let _ = std::fs::create_dir_all(&themes_dir);
                                        cx.reveal_path(&themes_dir);
                                    }),
                            )
                            .child(
                                Button::new("theme-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::RefreshCw)
                                    .tooltip(locale.t("重新扫描主题目录", "Rescan themes folder"))
                                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.notify())),
                            ),
                    ),
            )
            // Theme cards
            .child(
                v_flex()
                    .gap_2()
                    .children(themes.into_iter().map(|t| {
                        let selected = t.id == current_id;
                        let tid = t.id.clone();
                        let file_path = t.file_path.clone();
                        let del_id = t.id.clone();
                        let sw_bg = crate::plugins::rgba_to_hsla(t.background);
                        let sw_side = crate::plugins::rgba_to_hsla(t.sidebar);
                        let sw_acc = crate::plugins::rgba_to_hsla(t.accent);
                        let sw_fg = crate::plugins::rgba_to_hsla(t.foreground);
                        let kind_label = match (t.is_builtin, t.appearance) {
                            (true, Appearance::Light) => locale.t("内置 · 浅色", "Built-in · Light"),
                            (true, Appearance::Dark) => locale.t("内置 · 深色", "Built-in · Dark"),
                            (false, Appearance::Light) => locale.t("自定义 JSON · 浅色", "Custom JSON · Light"),
                            (false, Appearance::Dark) => locale.t("自定义 JSON · 深色", "Custom JSON · Dark"),
                        };
                        h_flex()
                            .id(SharedString::from(format!("theme-card-{}", t.id)))
                            .px_3()
                            .py_2p5()
                            .justify_between()
                            .items_center()
                            .rounded_lg()
                            .cursor_pointer()
                            .border_1()
                            .border_color(if selected { accent } else { border })
                            .bg(if selected { accent.opacity(0.08) } else { bg_card })
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.select_theme(tid.clone(), window, cx);
                            }))
                            .child(
                                h_flex()
                                    .gap_3()
                                    .items_center()
                                    // Swatch preview
                                    .child(
                                        h_flex()
                                            .gap(px(2.))
                                            .p(px(2.))
                                            .rounded_md()
                                            .border_1()
                                            .border_color(border)
                                            .bg(sw_bg)
                                            .child(div().w(px(12.)).h(px(18.)).rounded_sm().bg(sw_side))
                                            .child(div().w(px(12.)).h(px(18.)).rounded_sm().bg(sw_acc))
                                            .child(div().w(px(12.)).h(px(18.)).rounded_sm().bg(sw_fg)),
                                    )
                                    .child(
                                        v_flex()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(t.name),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(format!("{kind_label}  ·  {}", t.author)),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(if selected { accent } else { muted })
                                            .child(if selected {
                                                locale.t("使用中", "Active")
                                            } else {
                                                locale.t("点击应用", "Apply")
                                            }),
                                    )
                                    .when_some(file_path, |r, path| {
                                        r.child(
                                            Button::new(SharedString::from(format!("theme-del-{del_id}")))
                                                .ghost()
                                                .xsmall()
                                                .icon(Lucide::Trash)
                                                .tooltip(locale.t("删除自定义主题（移入回收站）", "Delete custom theme"))
                                                .on_click(cx.listener(
                                                    move |this, _: &ClickEvent, window, cx| {
                                                        cx.stop_propagation();
                                                        match move_to_trash(&path) {
                                                            Ok(()) => {
                                                                if this.app_state.theme_id == del_id {
                                                                    this.select_theme(
                                                                        "plumo-light".into(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                }
                                                                window.push_notification(
                                                                    Notification::info(this.locale.t(
                                                                        "主题已移入回收站",
                                                                        "Theme moved to Trash",
                                                                    )),
                                                                    cx,
                                                                );
                                                                cx.notify();
                                                            }
                                                            Err(err) => {
                                                                window.push_notification(
                                                                    Notification::error(format!("{err}")),
                                                                    cx,
                                                                );
                                                            }
                                                        }
                                                    },
                                                )),
                                        )
                                    }),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_settings_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let theme = cx.theme();
        let (border, muted, accent) = (theme.border, theme.muted_foreground, theme.info);
        let query = self
            .settings
            .shortcut_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();

        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child(locale.t(
                        "点击右侧按键录制快捷键，按 Esc 取消。支持功能键或带 Ctrl、Cmd、Alt 的组合。",
                        "Click a key chip to record a new shortcut (Esc to cancel)",
                    )))
                    .child(
                        Button::new("reset-shortcuts")
                            .outline()
                            .xsmall()
                            .label(locale.t("恢复默认", "Reset Defaults"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.app_state.keybindings.clear();
                                this.settings.recording_action = None;
                                apply_keybindings(&this.app_state, cx);
                                this.persist_state(Some(window), cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(Input::new(&self.settings.shortcut_filter).small().cleanable(true))
            .children(default_keybindings().into_iter().filter(|(id, _, zh, en)| {
                query.is_empty() || id.contains(&query) || zh.contains(&query)
                    || en.to_lowercase().contains(&query)
                    || locale.t(zh, en).to_lowercase().contains(&query)
                    || self.app_state.shortcut(id).to_lowercase().contains(&query)
            }).map(|(id, _, zh, en)| {
                let is_rec = self.settings.recording_action.as_deref() == Some(id);
                let cur = self.app_state.shortcut(id);
                let id_str = id.to_string();
                h_flex()
                    .px_3()
                    .py_2()
                    .justify_between()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(if is_rec { accent } else { border })
                    .child(div().text_sm().child(locale.t(zh, en)))
                    .child(
                        Button::new(SharedString::from(format!("kb-{id}")))
                            .outline()
                            .xsmall()
                            .label(if is_rec {
                                locale.t("请按下新快捷键…", "Press new keys…").to_string()
                            } else {
                                cur
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.settings.recording_action = Some(id_str.clone());
                                cx.notify();
                            })),
                    )
            }))
            .into_any_element()
    }

    fn render_settings_sync(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let theme = cx.theme();
        let (border, muted, bg_card, success) = (
            theme.border,
            theme.muted_foreground,
            theme.secondary.opacity(0.35),
            theme.success,
        );
        let selected = self.settings.current_backend_config(cx);
        let has_vk = self.app_state.keyring_for(&selected).is_some();
        let pair = self
            .settings
            .pairing
            .as_ref()
            .filter(|(loc, _)| *loc == selected.location_id())
            .map(|(_, s)| s);
        let kind = self.settings.backend_kind;

        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(label))
                .child(Input::new(input).small())
        };
        let secret_field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(label))
                .child(Input::new(input).small().mask_toggle())
        };

        let backend_form: AnyElement = match kind {
            BackendKindChoice::None => div()
                .text_xs()
                .text_color(muted)
                .child(locale.t(
                    "选择一种存储后端即可开启全链路 E2EE 端到端加密同步（云端仅存密文）。",
                    "Pick a storage backend to enable zero-knowledge E2EE sync.",
                ))
                .into_any_element(),
            BackendKindChoice::LocalFolder => v_flex()
                .gap_2()
                .child(div().text_xs().text_color(muted).child(format!(
                    "{}: {}",
                    locale.t("当前笔记库目录", "Current vault folder"),
                    self.vault.root.display()
                )))
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().text_color(muted).child(locale.t(
                            "同步目标文件夹（已预填默认同步目录，可改为 OneDrive / iCloud / Syncthing 路径）",
                            "Sync target folder (pre-filled default; can point to OneDrive / iCloud / Syncthing)",
                        )))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&self.settings.local_path).small()))
                                .child(
                                    Button::new("browse-sync-dir")
                                        .outline()
                                        .small()
                                        .icon(Lucide::FolderOpen)
                                        .label(locale.t("选择", "Browse"))
                                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                            this.browse_sync_folder(window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
            BackendKindChoice::WebDav => v_flex()
                .gap_2()
                .child(field("WebDAV URL", &self.settings.webdav_url))
                .child(field(locale.t("用户名", "Username"), &self.settings.webdav_user))
                .child(secret_field(locale.t("应用密码", "App Password"), &self.settings.webdav_pass))
                .into_any_element(),
            BackendKindChoice::S3 => v_flex()
                .gap_2()
                .child(field("Endpoint (R2 / S3 / OSS / MinIO)", &self.settings.s3_endpoint))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(field("Bucket", &self.settings.s3_bucket)))
                        .child(div().w(px(120.)).child(field("Region", &self.settings.s3_region))),
                )
                .child(field("Prefix", &self.settings.s3_prefix))
                .child(secret_field("Access Key ID", &self.settings.s3_ak))
                .child(secret_field("Secret Access Key", &self.settings.s3_sk))
                .into_any_element(),
            BackendKindChoice::GitHub => v_flex()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(field("Owner", &self.settings.gh_owner)))
                        .child(div().flex_1().child(field("Private Repo", &self.settings.gh_repo)))
                        .child(div().w(px(90.)).child(field("Branch", &self.settings.gh_branch))),
                )
                .child(secret_field("Fine-Grained PAT", &self.settings.gh_token))
                .into_any_element(),
        };

        v_flex()
            .gap_4()
            // Backend kind selector
            .child(
                v_flex()
                    .gap_2()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t("同步后端", "Storage Backend")))
                    .child(h_flex().gap_1().flex_wrap().children([
                        (BackendKindChoice::None, locale.t("未启用", "Off")),
                        (BackendKindChoice::LocalFolder, locale.t("本地文件夹", "Folder")),
                        (BackendKindChoice::WebDav, "WebDAV"),
                        (BackendKindChoice::S3, "S3 / R2"),
                        (BackendKindChoice::GitHub, locale.t("GitHub 私有库", "Private GitHub repo")),
                    ].into_iter().map(|(k, lbl)| {
                        Button::new(("bk-kind", k as usize))
                            .ghost()
                            .xsmall()
                            .label(lbl)
                            .selected(kind == k)
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.settings.backend_kind = k;
                                cx.notify();
                            }))
                    }))),
            )
            // Form card
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(bg_card)
                    .child(backend_form)
                    .when(kind != BackendKindChoice::None, |card| {
                        card.child(
                            h_flex()
                                .mt_1()
                                .justify_between()
                                .items_center()
                                .child(div().text_xs().text_color(muted).child(locale.t(
                                    "凭证仅保存在本机配置文件，默认隐藏显示",
                                    "Credentials are stored locally and masked by default",
                                )))
                                .child(
                                    Button::new("e2ee-test-conn")
                                        .outline()
                                        .xsmall()
                                        .label(if self.settings.sync_busy {
                                            locale.t("测试中…", "Testing…")
                                        } else {
                                            locale.t("测试连接", "Test Connection")
                                        })
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.test_connection_action(window, cx)
                                            },
                                        )),
                                ),
                        )
                    }),
            )
            // E2EE toggle, Auto-sync frequency, Key & Pairing actions
            .when(kind != BackendKindChoice::None, |col| {
                let e2ee_on = self.app_state.sync_e2ee_enabled;
                let auto_secs = self.app_state.auto_sync_interval_secs;
                let warn_c = theme.warning;
                col.child(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded_lg()
                        .border_1()
                        .border_color(border)
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t(
                                    "云端加密模式（可自选）",
                                    "Cloud Encryption Mode",
                                )))
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(
                                            Button::new("e2ee-mode-on")
                                                .ghost()
                                                .xsmall()
                                                .label(locale.t("开启 E2EE 加密", "E2EE On"))
                                                .selected(e2ee_on)
                                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                    if this.settings.sync_busy || this.app_state.sync_e2ee_enabled { return; }
                                                    this.reset_sync_indicator();
                                                    this.app_state.sync_e2ee_enabled = true;
                                                    this.persist_state(Some(window), cx);
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("e2ee-mode-off")
                                                .ghost()
                                                .xsmall()
                                                .label(locale.t("关闭（明文同步）", "Plaintext Sync"))
                                                .selected(!e2ee_on)
                                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                    if this.settings.sync_busy || !this.app_state.sync_e2ee_enabled { return; }
                                                    this.reset_sync_indicator();
                                                    this.app_state.sync_e2ee_enabled = false;
                                                    this.persist_state(Some(window), cx);
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(div().text_xs().text_color(if e2ee_on { muted } else { warn_c }).child(if e2ee_on {
                            locale.t(
                                "安全提示：云端仅存密文，S3/GitHub 泄露也不暴露笔记；但请务必备份 52 位恢复密钥或设置主密码，重装系统若丢失将无法找回。",
                                "E2EE On: zero-knowledge ciphertext in cloud. Back up Recovery Key or set a Passphrase so reinstalling won't lose access.",
                            )
                        } else {
                            locale.t(
                                "风险提示：当前为明文同步，重装系统只需重新连上存储即可直接拉回，无需恢复密钥；但云服务商或账号泄露时可能看到明文内容。",
                                "Plaintext Sync: easy restore on reinstall without keys, but anyone with storage access can read notes.",
                            )
                        }))
                        .child(
                            h_flex()
                                .mt_1()
                                .justify_between()
                                .items_center()
                                .child(div().text_xs().text_color(muted).child(locale.t(
                                    "自动同步（含停笔 3 秒静默推送 & 关窗前自动补推）",
                                    "Auto Sync (incl. 3s post-save push & flush on close)",
                                )))
                                .child(h_flex().gap_1().children([
                                    (0u64, locale.t("仅手动", "Manual")),
                                    (60, locale.t("1 分钟", "1m")),
                                    (300, locale.t("5 分钟", "5m")),
                                    (900, locale.t("15 分钟", "15m")),
                                ].into_iter().map(|(s, lbl)| {
                                    Button::new(("auto-sync", s as usize))
                                        .ghost()
                                        .xsmall()
                                        .label(lbl)
                                        .selected(auto_secs == s)
                                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                            this.app_state.auto_sync_interval_secs = s;
                                            this.persist_state(Some(window), cx);
                                            cx.notify();
                                        }))
                                }))),
                        )
                        .when(!e2ee_on, |box_| {
                            box_.child(
                                h_flex()
                                    .mt_1()
                                    .justify_end()
                                    .child(
                                        Button::new("plain-sync-now")
                                            .primary()
                                            .xsmall()
                                            .icon(Lucide::RefreshCw)
                                            .label(if self.settings.sync_busy {
                                                locale.t("同步中…", "Syncing…")
                                            } else {
                                                locale.t("立即明文同步", "Sync Plaintext Now")
                                            })
                                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                                this.run_sync_now(window, cx)
                                            })),
                                    ),
                            )
                        }),
                )
                .when_some(self.settings.last_sync_msg.clone(), |col, msg| {
                    col.child(div().text_xs().text_color(muted).child(msg))
                })
                .when(e2ee_on, |col| {
                    col.child(
                        v_flex()
                            .gap_2()
                            .p_3()
                            .rounded_lg()
                            .border_1()
                            .border_color(border)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .child(Icon::new(Lucide::Shield).small().text_color(if has_vk {
                                                success
                                            } else {
                                                muted
                                            }))
                                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(if has_vk {
                                                locale.t("E2EE 密钥已就绪", "E2EE Key Ready")
                                            } else {
                                                locale.t("尚未配置 E2EE 密钥", "E2EE Key Not Set")
                                            })),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .when(!has_vk, |r| {
                                                r.child(
                                                    Button::new("e2ee-init")
                                                        .outline()
                                                        .xsmall()
                                                        .label(locale.t("① 初始化新加密库（生成密钥）", "Init New Vault"))
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, window, cx| {
                                                                this.init_e2ee_action(window, cx)
                                                            },
                                                        )),
                                                )
                                            })
                                            .when(has_vk, |r| {
                                                r.child(
                                                    Button::new("e2ee-regen-rec")
                                                        .outline()
                                                        .xsmall()
                                                        .label(locale.t("重签恢复密钥", "New Recovery Key"))
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, window, cx| {
                                                                this.regenerate_recovery_action(window, cx)
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new("e2ee-sync-now")
                                                        .primary()
                                                        .xsmall()
                                                        .icon(Lucide::RefreshCw)
                                                        .label(if self.settings.sync_busy {
                                                            locale.t("同步中…", "Syncing…")
                                                        } else {
                                                            locale.t("立即同步", "Sync Now")
                                                        })
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, window, cx| {
                                                                this.run_sync_now(window, cx)
                                                            },
                                                        )),
                                                )
                                            }),
                                    ),
                            )
                            .when(!has_vk, |box_| {
                                box_.child(div().text_xs().text_color(muted).child(locale.t(
                                    "首次使用请先测试连接，再点「① 初始化新加密库」生成 52 位恢复密钥；新设备接入已有云端库请在下方用恢复密钥、主密码或 6 位配对码解锁。",
                                    "First device: Test Connection then Init New Vault. New device: unlock via Recovery Key, Passphrase, or 6-digit code.",
                                )))
                            })
                            .when_some(self.settings.recovery_display.clone(), |box_, rec| {
                                let rec_copy = rec.clone();
                                let rec_export = rec.clone();
                                let qr_el = crate::qr::render_qr_element(&rec, 112.0);
                                box_.child(
                                    h_flex()
                                        .mt_1()
                                        .p_2()
                                        .gap_3()
                                        .items_center()
                                        .rounded_md()
                                        .bg(bg_card)
                                        .children(qr_el)
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_1()
                                                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).child(locale.t(
                                                    "恢复密钥（建议扫码/复制/导出应急恢复包存档）：",
                                                    "Recovery Key (scan QR, copy, or export kit):",
                                                )))
                                                .child(div().text_xs().child(rec))
                                                .child(
                                                    h_flex()
                                                        .gap_2()
                                                        .child(
                                                            Button::new("copy-recovery-key")
                                                                .ghost()
                                                                .xsmall()
                                                                .icon(Lucide::Copy)
                                                                .label(locale.t("复制恢复密钥", "Copy Key"))
                                                                .on_click(move |_: &ClickEvent, window, cx| {
                                                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                                                        rec_copy.clone(),
                                                                    ));
                                                                    window.push_notification(
                                                                        Notification::info("已复制恢复密钥"),
                                                                        cx,
                                                                    );
                                                                }),
                                                        )
                                                        .child(
                                                            Button::new("export-recovery-kit")
                                                                .outline()
                                                                .xsmall()
                                                                .icon(Lucide::ExternalLink)
                                                                .label(locale.t("导出应急恢复包 (.txt)", "Export Kit (.txt)"))
                                                                .on_click(cx.listener(
                                                                    move |this, _: &ClickEvent, window, cx| {
                                                                        this.export_recovery_kit_action(
                                                                            &rec_export,
                                                                            window,
                                                                            cx,
                                                                        )
                                                                    },
                                                                )),
                                                        ),
                                                ),
                                        ),
                                )
                            })
                            .when(!has_vk, |box_| {
                                box_.child(
                                    h_flex()
                                        .mt_1()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .child(Input::new(&self.settings.recovery_input).small()),
                                        )
                                        .child(
                                            Button::new("e2ee-unlock")
                                                .outline()
                                                .small()
                                                .label(locale.t("恢复密钥解锁", "Unlock"))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.unlock_e2ee_action(window, cx)
                                                    },
                                                )),
                                        ),
                                )
                            })
                            // Passphrase dual-backup row (set when unlocked, unlock when locked)
                            .child(
                                h_flex()
                                    .mt_1()
                                    .gap_2()
                                    .child(
                                        div().flex_1().child(
                                            Input::new(&self.settings.passphrase_input)
                                                .small()
                                                .mask_toggle(),
                                        ),
                                    )
                                    .child(
                                        Button::new("e2ee-passphrase-btn")
                                            .outline()
                                            .small()
                                            .label(if has_vk {
                                                locale.t("设置/修改主密码", "Set Passphrase")
                                            } else {
                                                locale.t("主密码解锁", "Unlock w/ Pass")
                                            })
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, window, cx| {
                                                    if has_vk {
                                                        this.set_passphrase_action(window, cx)
                                                    } else {
                                                        this.unlock_passphrase_action(window, cx)
                                                    }
                                                },
                                            )),
                                    ),
                            )
                            .when(!has_vk && self.app_state.sync_vk_b64.is_some(), |col| {
                                col.child(div().text_xs().child(locale.t("旧版加密库需先备份本地笔记，再选择新的空同步目录。", "Back up v1 notes before choosing a new empty sync location.")))
                            })
                            .when_some(self.settings.last_sync_msg.as_deref().filter(|s| self.settings.confirm_sync.is_some() && (is_mass_delete_error(s) || is_vault_mismatch_error(s))), |col, msg| {
                                let label = if is_mass_delete_error(msg) { locale.t("确认本次批量删除", "Confirm mass deletion") } else { locale.t("确认合并当前笔记库", "Merge this vault") };
                                col.child(Button::new("confirm-sync").outline().small().label(label)
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.start_sync(false, true, window, cx))))
                            }),
                    )
                    // Device Pairing (6-digit one-time code / plumo://pair URI)
                    .child(
                        v_flex()
                            .gap_2()
                            .p_3()
                            .rounded_lg()
                            .border_1()
                            .border_color(border)
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_center()
                                            .child(Icon::new(Lucide::Smartphone).small().text_color(muted))
                                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t(
                                                "新设备安全配对（免抄 52 位密钥）",
                                                "Device Pairing (6-digit one-time code)",
                                            ))),
                                    )
                                    .when(has_vk && pair.is_none(), |r| {
                                        r.child(
                                            Button::new("pair-generate")
                                                .outline()
                                                .xsmall()
                                                .label(locale.t("生成 6 位配对码", "Generate Code"))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.pair_action(PairAction::Start, window, cx)
                                                    },
                                                )),
                                        )
                                    }),
                            )
                            .when_some(pair.and_then(|s| match s { PairSession::Host(h, None) => Some(h), _ => None }), |box_, offer| {
                                let uri_copy = offer.uri();
                                let qr_el = crate::qr::render_qr_element(&uri_copy, 112.0);
                                box_.child(
                                    h_flex()
                                        .p_2()
                                        .gap_3()
                                        .justify_between()
                                        .items_center()
                                        .rounded_md()
                                        .bg(bg_card)
                                        .children(qr_el)
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_base()
                                                        .font_weight(FontWeight::BOLD)
                                                        .child(format!("{}  {}", locale.t("配对码:", "Code:"), offer.code)),
                                                )
                                                .child(div().text_xs().text_color(muted).child(offer.uri()))
                                                .child(
                                                    Button::new("copy-pair-uri")
                                                        .ghost()
                                                        .xsmall()
                                                        .icon(Lucide::Copy)
                                                        .label(locale.t("复制配对链接", "Copy URI"))
                                                        .on_click(move |_: &ClickEvent, window, cx| {
                                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                                uri_copy.clone(),
                                                            ));
                                                            window.push_notification(
                                                                Notification::info("已复制配对链接"),
                                                                cx,
                                                            );
                                                        }),
                                                ),
                                        ),
                                )
                            })
                            .when_some(pair, |col, s| {
                                let (label, approve) = match s {
                                    PairSession::Host(_, Some(name)) => (format!("{}: {name}", locale.t("请求加入", "Join request")), true),
                                    PairSession::Host(_, None) => (locale.t("等待新设备加入（5 分钟有效）", "Waiting for device (5 min)").to_string(), false),
                                    PairSession::Guest(_) => (format!("{}: {}", locale.t("等待原设备批准", "Awaiting approval"), self.app_state.sync_device.as_ref().map(|d| d.device_id.as_str()).unwrap_or_default()), false),
                                };
                                col.child(div().text_xs().child(label)).child(h_flex().gap_2()
                                    .child(Button::new("pair-status").outline().small()
                                        .label(if approve { locale.t("批准加入", "Approve") } else { locale.t("刷新配对状态", "Refresh") })
                                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.pair_action(if approve { PairAction::Approve } else { PairAction::Refresh }, window, cx))))
                                    .child(Button::new("pair-cancel").ghost().small().label(locale.t("取消", "Cancel"))
                                        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.pair_action(PairAction::Cancel, window, cx)))))
                            })
                            .when(!has_vk && pair.is_none(), |box_| {
                                box_.child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .child(Input::new(&self.settings.pairing_input).small()),
                                        )
                                        .child(
                                            Button::new("pair-accept")
                                                .outline()
                                                .small()
                                                .label(locale.t("配对加入", "Pair"))
                                                .on_click(cx.listener(
                                                    |this, _: &ClickEvent, window, cx| {
                                                        this.pair_action(PairAction::Join, window, cx)
                                                    },
                                                )),
                                        ),
                                )
                            }),
                    )
                    // Device Management (revoke + key rotation) & Cloud GC
                    .when(has_vk, |col| {
                        let my_id = self.app_state.sync_state.device_id.clone();
                        let devs = self.settings.remote_devices.clone();
                        col.child(
                            v_flex()
                                .gap_2()
                                .p_3()
                                .rounded_lg()
                                .border_1()
                                .border_color(border)
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t(
                                            "设备管理（踢出与密钥轮换）& 云端清理",
                                            "Devices (Revoke & Rotate) & Cloud GC",
                                        )))
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .child(
                                                    Button::new("dev-refresh")
                                                        .outline()
                                                        .xsmall()
                                                        .label(locale.t("刷新设备", "Refresh"))
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, window, cx| {
                                                                this.refresh_devices_action(window, cx)
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    Button::new("cloud-gc")
                                                        .outline()
                                                        .xsmall()
                                                        .icon(Lucide::Trash)
                                                        .label(locale.t("清理云端冗余包", "Cloud GC"))
                                                        .on_click(cx.listener(
                                                            |this, _: &ClickEvent, window, cx| {
                                                                this.run_gc_action(window, cx)
                                                            },
                                                        )),
                                                ),
                                        ),
                                )
                                .when(devs.is_empty(), |box_| {
                                    box_.child(div().text_xs().text_color(muted).child(locale.t(
                                        "点击「刷新设备」查看已授权设备；踢出丢失设备时会自动轮换新密钥并保留旧密钥环。",
                                        "Click Refresh to list authorized devices; revoking rotates VaultKey automatically.",
                                    )))
                                })
                                .children(devs.into_iter().map(|d| {
                                    let is_me = d.device_id == my_id;
                                    let target = d.device_id.clone();
                                    h_flex()
                                        .px_2p5()
                                        .py_1p5()
                                        .justify_between()
                                        .items_center()
                                        .rounded_md()
                                        .bg(bg_card)
                                        .child(
                                            div().text_xs().child(format!(
                                                "{}{}  (v{})",
                                                d.device_id,
                                                if is_me {
                                                    locale.t(" · 本机", " · This device")
                                                } else if d.revoked {
                                                    locale.t(" · 已踢出", " · Revoked")
                                                } else {
                                                    ""
                                                },
                                                d.key_generation
                                            )),
                                        )
                                        .when(!is_me && !d.revoked, |r| {
                                            r.child(
                                                Button::new(SharedString::from(format!("rev-{}", target)))
                                                    .ghost()
                                                    .xsmall()
                                                    .label(locale.t("踢出并轮换密钥", "Revoke & Rotate"))
                                                    .on_click(cx.listener(
                                                        move |this, _: &ClickEvent, window, cx| {
                                                            this.revoke_device_action(
                                                                target.clone(),
                                                                window,
                                                                cx,
                                                            )
                                                        },
                                                    )),
                                            )
                                        })
                                })),
                        )
                    })
                })
            })
            .child(self.render_attachment_rules(cx))
            // Local Storage Security (3 modes: Plaintext / AutoEncrypted / PasswordLocked)
            .child({
                let loc_mode = self.app_state.local_security_mode;
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t(
                        "本地硬盘存储安全（三档自选）",
                        "Local Disk Storage Security",
                    )))
                    .child(div().text_xs().text_color(muted).child(locale.t(
                        "控制笔记在本机硬盘上的存储形态：默认明文通用；「自动加密」防扫盘窃密且打开软件无感解密；「启动密码锁」需输密码进入。",
                        "Plaintext .md (default), Auto-Encrypted (seamless unlock, blocks disk scrapers), or Password-Locked on launch.",
                    )))
                    .child(h_flex().gap_1().flex_wrap().children([
                        (LocalSecurityMode::Plaintext, locale.t("① 本地明文 .md", "Plaintext .md")),
                        (LocalSecurityMode::AutoEncrypted, locale.t("② 本地加密（打开自动解密）", "Auto-Encrypted")),
                        (LocalSecurityMode::PasswordLocked, locale.t("③ 本地加密 + 启动密码锁", "Password Lock")),
                    ].into_iter().map(|(m, lbl)| {
                        Button::new(("local-sec", m as usize))
                            .ghost()
                            .xsmall()
                            .label(lbl)
                            .selected(loc_mode == m)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.switch_local_security_mode(m, window, cx);
                            }))
                    })))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().child(
                                    Input::new(&self.settings.local_sec_pw_input)
                                        .small()
                                        .mask_toggle(),
                                ),
                            )
                            .child(
                                Button::new("apply-local-pw-lock")
                                    .outline()
                                    .small()
                                    .label(locale.t("启用/修改启动密码", "Set Launch Password"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.switch_local_security_mode(
                                            LocalSecurityMode::PasswordLocked,
                                            window,
                                            cx,
                                        )
                                    })),
                            ),
                    )
            })
            .into_any_element()
    }

    fn render_settings_plugins(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let theme = cx.theme();
        let (border, muted, bg_card, success, warning, danger) = (
            theme.border,
            theme.muted_foreground,
            theme.secondary.opacity(0.35),
            theme.success,
            theme.warning,
            theme.danger,
        );
        let pdir = plugins_dir(&self.vault.root);
        let plugins = scan_plugins(&self.vault.root, &self.app_state.enabled_plugins);

        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .gap_3()
                    .justify_between()
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(locale.t("已安装插件", "Installed Plugins")))
                            .child(div().text_xs().text_color(muted).child(locale.t(
                                "插件随笔记库同步，但每台设备均需 SHA-256 校验后手动启用",
                                "Plugins sync with the vault; each device verifies SHA-256 before enabling",
                            ))),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .gap_1p5()
                            .child(
                                Button::new("plugin-create-sample")
                                    .outline()
                                    .xsmall()
                                    .icon(Lucide::Plus)
                                    .label(locale.t("创建示例（字数目标）", "Sample (Word Goal)"))
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        match write_sample_plugin(&this.vault.root) {
                                            Ok(_) => {
                                                let list = scan_plugins(
                                                    &this.vault.root,
                                                    &this.app_state.enabled_plugins,
                                                );
                                                if let Some(p) =
                                                    list.into_iter().find(|p| p.manifest.id == "word-goal")
                                                    && !p.sha256.is_empty()
                                                {
                                                    this.app_state
                                                        .enabled_plugins
                                                        .insert(p.manifest.id, p.sha256);
                                                    this.persist_state(Some(window), cx);
                                                }
                                                window.push_notification(
                                                    Notification::info(this.locale.t(
                                                        "已创建并启用示例插件「字数目标」，请查看底部状态栏",
                                                        "Created & enabled Word Goal plugin (check status bar)",
                                                    )),
                                                    cx,
                                                );
                                                cx.notify();
                                            }
                                            Err(err) => {
                                                window.push_notification(
                                                    Notification::error(format!("{err}")),
                                                    cx,
                                                );
                                            }
                                        }
                                    })),
                            )
                            .child(
                                Button::new("plugin-open-dir")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::FolderOpen)
                                    .label(locale.t("插件目录", "Folder"))
                                    .on_click(move |_: &ClickEvent, _, cx| {
                                        let _ = std::fs::create_dir_all(&pdir);
                                        cx.reveal_path(&pdir);
                                    }),
                            )
                            .child(
                                Button::new("plugin-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(Lucide::RefreshCw)
                                    .tooltip(locale.t("重新扫描插件目录", "Rescan plugins folder"))
                                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.notify())),
                            ),
                    ),
            )
            .when(plugins.is_empty(), |col| {
                col.child(
                    div()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(border)
                        .bg(bg_card)
                        .text_xs()
                        .text_color(muted)
                        .child(locale.t(
                            "当前笔记库还没有插件。可在上方「离线精选」或「在线插件」安装，或点右上角「创建示例（字数目标）」体验。",
                            "No plugins in .plumo/plugins/ yet. Install one from Offline picks or Online plugins above, or try Sample (Word Goal).",
                        )),
                )
            })
            .children(plugins.into_iter().map(|p| {
                let pid = p.manifest.id.clone();
                let pid_del = p.manifest.id.clone();
                let p_dir = p.dir.clone();
                let sha = p.sha256.clone();
                let enabled = p.enabled;
                let tampered = p.tampered;
                let perms = if p.manifest.permissions.is_empty() {
                    locale.t("无特殊权限", "No permissions").to_string()
                } else {
                    p.manifest.permissions.join(", ")
                };
                let short_hash: String = if sha.len() >= 12 {
                    sha[..12].to_string()
                } else {
                    sha.clone()
                };

                v_flex()
                    .p_3()
                    .gap_1p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(if tampered { danger } else { border })
                    .bg(bg_card)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(p.manifest.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(format!("v{}  ·  {}", p.manifest.version, p.manifest.author)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .items_center()
                                    .child(
                                        Button::new(SharedString::from(format!("plugin-toggle-{pid}")))
                                            .outline()
                                            .xsmall()
                                            .label(if enabled {
                                                locale.t("已启用（点击停用）", "Enabled")
                                            } else if tampered {
                                                locale.t("重新信任并启用", "Re-trust & Enable")
                                            } else {
                                                locale.t("启用", "Enable")
                                            })
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, window, cx| {
                                                    if enabled {
                                                        this.app_state.enabled_plugins.remove(&pid);
                                                    } else if !sha.is_empty() {
                                                        this.app_state
                                                            .enabled_plugins
                                                            .insert(pid.clone(), sha.clone());
                                                    }
                                                    this.persist_state(Some(window), cx);
                                                    cx.notify();
                                                },
                                            )),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("plugin-del-{pid_del}")))
                                            .ghost()
                                            .xsmall()
                                            .icon(Lucide::Trash)
                                            .tooltip(locale.t("删除插件（移入回收站）", "Delete plugin"))
                                            .on_click(cx.listener(
                                                move |this, _: &ClickEvent, window, cx| {
                                                    match move_to_trash(&p_dir) {
                                                        Ok(()) => {
                                                            this.app_state
                                                                .enabled_plugins
                                                                .remove(&pid_del);
                                                            this.persist_state(Some(window), cx);
                                                            window.push_notification(
                                                                Notification::info(this.locale.t(
                                                                    "插件已移入回收站",
                                                                    "Plugin moved to Trash",
                                                                )),
                                                                cx,
                                                            );
                                                            cx.notify();
                                                        }
                                                        Err(err) => {
                                                            window.push_notification(
                                                                Notification::error(format!("{err}")),
                                                                cx,
                                                            );
                                                        }
                                                    }
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .when(!p.manifest.description.is_empty(), |card| {
                        card.child(div().text_xs().text_color(muted).child(p.manifest.description))
                    })
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if enabled { success } else { muted })
                                    .child(format!("SHA-256: {short_hash}…")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("{}: {perms}", locale.t("权限", "Permissions"))),
                            ),
                    )
                    .when(tampered, |card| {
                        card.child(div().text_xs().text_color(warning).child(locale.t(
                            "检测到插件脚本哈希变更（可能来自远程同步或本地修改），已自动停用；确认安全后可重新信任。",
                            "Script SHA-256 changed since last approval; auto-disabled until re-trusted.",
                        )))
                    })
                    .when_some(p.error, |card, err| {
                        card.child(div().text_xs().text_color(danger).child(err))
                    })
            }))
            .into_any_element()
    }

    fn render_settings_ai(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let theme = cx.theme();
        let (border, muted, bg_card) = (
            theme.border,
            theme.muted_foreground,
            theme.secondary.opacity(0.35),
        );
        let ai_on = self.app_state.ai_config.enabled;
        let editing_prompt = self.settings.ai_prompt_draft.is_some();

        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(bg_card)
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .justify_between()
                            .items_center()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(170.))
                                    .child(
                                        div().text_sm().font_weight(FontWeight::MEDIUM).child(
                                            locale.t(
                                                "自定义 AI 写作助手",
                                                "Custom AI writing assistant",
                                            ),
                                        ),
                                    )
                                    .child(div().text_xs().text_color(muted).child(locale.t(
                                        "发送选区或整篇笔记前，每次都会确认。",
                                        "Plumo asks before sending selected text or a whole note.",
                                    ))),
                            )
                            .child(
                                Button::new("ai-toggle-enable")
                                    .outline()
                                    .xsmall()
                                    .selected(ai_on)
                                    .label(if ai_on {
                                        locale.t("停用", "Disable")
                                    } else {
                                        locale.t("启用", "Enable")
                                    })
                                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                        this.app_state.ai_config.enabled =
                                            !this.app_state.ai_config.enabled;
                                        if !this.app_state.ai_config.enabled {
                                            this.settings.ai_request = None;
                                            this.settings.ai_status_msg = None;
                                        }
                                        this.sync_ai_form_to_state(cx);
                                        this.persist_state(Some(window), cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(self.render_ai_service_fields(cx)),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(locale.t("写作预设", "Writing presets")),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .flex_wrap()
                                    .child(
                                        Button::new("ai-add-prompt")
                                            .outline()
                                            .xsmall()
                                            .icon(Lucide::Plus)
                                            .label(locale.t("添加预设", "Add preset"))
                                            .disabled(editing_prompt)
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    this.open_ai_prompt_draft(None, window, cx);
                                                },
                                            )),
                                    )
                                    .child(
                                        Button::new("ai-reset-prompts")
                                            .ghost()
                                            .xsmall()
                                            .label(locale.t("恢复默认预设", "Reset defaults"))
                                            .on_click(cx.listener(
                                                |this, _: &ClickEvent, window, cx| {
                                                    if this.store_ai_prompts(
                                                        default_ai_prompts(),
                                                        window,
                                                        cx,
                                                    ) {
                                                        this.settings.ai_prompt_draft = None;
                                                    }
                                                },
                                            )),
                                    ),
                            ),
                    )
                    .when_some(
                        self.settings
                            .ai_prompt_draft
                            .as_ref()
                            .filter(|draft| draft.id.is_none()),
                        |card, draft| card.child(self.render_ai_prompt_form(draft, cx)),
                    )
                    .children(
                        self.app_state
                            .ai_config
                            .prompts
                            .iter()
                            .map(|preset| self.render_ai_prompt_row(preset, cx)),
                    ),
            )
            .into_any_element()
    }

    fn render_ai_service_fields(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let muted = cx.theme().muted_foreground;
        let input_url = self.settings.ai_base_url.read(cx).value();
        let url = ai_key_url(&input_url);
        let current = AI_SERVICE_PRESETS
            .iter()
            .find(|(_, preset_url, _)| *preset_url == url);
        let current = current.map_or_else(
            || {
                if url.is_empty() {
                    locale.t("未设置", "None")
                } else {
                    locale.t("手动配置", "Custom")
                }
            },
            |(name, _, _)| *name,
        );

        v_flex()
            .gap_2()
            .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(
                locale.t("当前服务 — {service}", "Current service — {service}")
                    .replace("{service}", current),
            ))
            .child(div().text_xs().text_color(muted).child(locale.t(
                "选择服务可填入 API 基础地址和默认模型。两项均可手动修改。",
                "Choose a service to fill its API base URL and default model. Both fields are editable.",
            )))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .children(AI_SERVICE_PRESETS.into_iter().enumerate().map(|(index, (name, preset_url, model))| {
                        Button::new(("ai-service-preset", index))
                            .outline()
                            .xsmall()
                            .label(name)
                            .selected(preset_url == url)
                            .tooltip(format!("{preset_url}\n{model}"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.fill_ai_service(preset_url, model, window, cx);
                            }))
                    }))
                    .when(self.settings.ai_manual_service.is_some(), |row| {
                        row.child(
                            Button::new("ai-restore-manual-service")
                                .ghost()
                                .xsmall()
                                .label(locale.t("恢复手动地址和模型", "Restore manual URL and model"))
                                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                    if let Some((url, model)) = this.settings.ai_manual_service.take() {
                                        this.set_ai_service(&url, &model, window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .child(
                v_flex()
                    .gap_1()
                    .min_w_0()
                    .child(div().text_xs().text_color(muted).child(locale.t("API 基础地址", "API base URL")))
                    .child(Input::new(&self.settings.ai_base_url).small()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_start()
                    .child(
                        v_flex()
                            .gap_1()
                            .flex_1()
                            .min_w(px(145.))
                            .child(div().text_xs().text_color(muted).child(locale.t("模型", "Model")))
                            .child(Input::new(&self.settings.ai_model).small()),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .flex_1()
                            .min_w(px(145.))
                            .child(div().text_xs().text_color(muted).child(locale.t(
                                "当前地址的 API 密钥", "API key for this URL",
                            )))
                            .child(Input::new(&self.settings.ai_api_key).small().mask_toggle()),
                    ),
            )
            .child(div().text_xs().text_color(muted).child(locale.t(
                "密钥仅用于对应地址。Plumo 只保存当前地址的密钥，其他密钥保留到退出。Ollama 通常可留空。",
                "Each key applies to its own URL. Plumo saves the current URL’s key and keeps other keys for this session. Ollama usually needs no key.",
            )))
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(
                        Button::new("ai-test-btn")
                            .outline()
                            .xsmall()
                            .label(locale.t("测试连接", "Test connection"))
                            .disabled(self.settings.ai_request.is_some())
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.test_ai_action(window, cx);
                            })),
                    )
                    .when_some(self.settings.ai_status_msg.clone(), |row, message| {
                        row.child(div().flex_1().min_w(px(145.)).text_xs().text_color(muted).child(message))
                    }),
            )
            .into_any_element()
    }

    fn render_ai_prompt_row(&self, preset: &AiPromptPreset, cx: &mut Context<Self>) -> AnyElement {
        if let Some(draft) = self.settings.ai_prompt_draft.as_ref()
            && draft.id.as_deref() == Some(preset.id.as_str())
        {
            return self.render_ai_prompt_form(draft, cx);
        }

        let locale = self.locale;
        let (border, muted) = (cx.theme().border, cx.theme().muted_foreground);
        let edit_id = preset.id.clone();
        let delete_id = preset.id.clone();
        let mode = if preset.append {
            locale.t("追加到下方", "Append below")
        } else {
            locale.t("替换原文", "Replace original")
        };

        v_flex()
            .gap_1()
            .px_2p5()
            .py_2()
            .min_w_0()
            .rounded_md()
            .border_1()
            .border_color(border)
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.))
                            .truncate()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(preset.name.clone()),
                    )
                    .child(div().text_xs().text_color(muted).child(mode))
                    .child(
                        Button::new(SharedString::from(format!("ai-edit-{edit_id}")))
                            .ghost()
                            .xsmall()
                            .label(locale.t("编辑", "Edit"))
                            .disabled(self.settings.ai_prompt_draft.is_some())
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.open_ai_prompt_draft(Some(&edit_id), window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("ai-del-{delete_id}")))
                            .ghost()
                            .xsmall()
                            .icon(Lucide::Trash)
                            .tooltip(locale.t("删除预设", "Delete preset"))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                let mut prompts = this.app_state.ai_config.prompts.clone();
                                prompts.retain(|preset| preset.id != delete_id);
                                this.store_ai_prompts(prompts, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .line_clamp(2)
                    .child(preset.instruction.clone()),
            )
            .into_any_element()
    }

    fn render_ai_prompt_form(&self, draft: &AiPromptDraft, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_2()
            .p_2()
            .min_w_0()
            .rounded_md()
            .bg(cx.theme().secondary.opacity(0.35))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child(if draft.id.is_some() {
                        locale.t("编辑写作预设", "Edit writing preset")
                    } else {
                        locale.t("新建写作预设", "New writing preset")
                    }),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(locale.t("名称", "Name")),
                    )
                    .child(Input::new(&draft.name).small()),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(locale.t("指令", "Instruction")),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(92.))
                            .child(Editor::new(&draft.instruction).h_full()),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(locale.t("应用结果", "Apply result")),
                    )
                    .children(
                        [
                            (false, locale.t("替换原文", "Replace original")),
                            (true, locale.t("追加到下方", "Append below")),
                        ]
                        .into_iter()
                        .map(|(append, label)| {
                            Button::new(("ai-draft-mode", append as usize))
                                .outline()
                                .xsmall()
                                .label(label)
                                .selected(draft.append == append)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    if let Some(draft) = &mut this.settings.ai_prompt_draft {
                                        draft.append = append;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .justify_end()
                    .child(
                        Button::new("ai-cancel-prompt")
                            .ghost()
                            .xsmall()
                            .label(locale.t("取消", "Cancel"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.settings.ai_prompt_draft = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("ai-save-prompt")
                            .primary()
                            .xsmall()
                            .label(locale.t("保存", "Save"))
                            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.save_ai_prompt_draft(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_settings_about(&self, cx: &mut Context<Self>) -> AnyElement {
        let locale = self.locale;
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_3()
            .child(div().text_lg().font_weight(FontWeight::BOLD).child(concat!("Plumo v", env!("CARGO_PKG_VERSION"))))
            .child(div().text_sm().text_color(muted).child(locale.t(
                "轻量、原生、端到端加密的本地 Markdown 笔记。纯 Rust + GPUI 构建，不使用 WebView。",
                "Lightweight, native, end-to-end encrypted Markdown notes built with Rust + GPUI.",
            )))
            .child(div().text_xs().text_color(muted).child(locale.t(
                "支持：所见/源码/分屏/预览四模式 · LaTeX 矩阵 · Mermaid 多图表 · 动图/音频/三端页内视频 · E2EE 多后端同步与 6 位配对 · 声明式 JSON 主题 · 跨端插件系统",
                "Features: Live/Source/Split/Preview · LaTeX · Mermaid · GIF/Audio/Video · E2EE Sync & Pairing · JSON Themes · Cross-Platform Plugins",
            )))
            .child(self.render_update(cx))
            .into_any_element()
    }
}

enum PairResult {
    Pending(PairSession),
    Joined(Keyring, String),
    Approved,
    Cancelled,
}

fn pair_step(
    action: PairAction,
    session: Option<PairSession>,
    cfg: &SyncBackendConfig,
    id: &str,
    keys: Option<&Keyring>,
    dev: &DeviceKeypair,
    input: &str,
) -> Result<PairResult, String> {
    use PairAction::*;
    let backend = match keys {
        Some(keys) => checked_backend(cfg, id, Some(keys.current_generation()))?,
        None => cfg.build()?,
    };
    let b = backend.as_ref();
    let next = match (action, session) {
        (Start, _) if keys.is_some() => PairSession::Host(Box::new(PairingHost::start(b)?), None),
        (Join, _) => PairSession::Guest(join_pairing(b, input, dev, std::env::consts::OS)?),
        (Refresh, Some(PairSession::Host(mut host, _))) => {
            let request = match host.poll(b)? {
                HostPoll::Waiting => None,
                HostPoll::Request { device_id, name } => Some(format!("{name} ({device_id})")),
                HostPoll::Failed => return Err("配对码错误，配对已关闭".into()),
                HostPoll::Expired => return Err("配对已过期".into()),
            };
            PairSession::Host(host, request)
        }
        (Approve, Some(PairSession::Host(mut host, Some(_)))) => {
            host.approve(b, keys.ok_or("请先解锁加密库")?, dev)?;
            return Ok(PairResult::Approved);
        }
        (Refresh, Some(PairSession::Guest(guest))) => match guest.poll(b, dev)? {
            GuestPoll::Waiting => PairSession::Guest(guest),
            GuestPoll::Accepted { keyring, vault_id } => {
                return Ok(PairResult::Joined(keyring, vault_id));
            }
            GuestPoll::Rejected => return Err("配对已被拒绝".into()),
            GuestPoll::Expired => return Err("配对已过期".into()),
        },
        (Cancel, session) => {
            if let Some(PairSession::Host(host, _)) = session {
                host.cancel(b)?;
            }
            return Ok(PairResult::Cancelled);
        }
        _ => return Err("配对会话已失效，请重新发起".into()),
    };
    Ok(PairResult::Pending(next))
}
