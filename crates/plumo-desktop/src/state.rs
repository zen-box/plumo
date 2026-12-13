//! Persistent desktop application state stored in the OS config directory.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use plumo_core::{
    ai::AiConfig,
    crypto::DeviceKeypair,
    local_vault::LocalSecurityMode,
    sync::{Keyring, LocalSyncState, SyncBackendConfig},
};
use serde::{Deserialize, Serialize};

use crate::i18n::Locale;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewMode {
    Live,
    #[default]
    Source,
    Split,
    Preview,
}

impl ViewMode {
    pub fn next(self) -> Self {
        match self {
            Self::Live => Self::Source,
            Self::Source => Self::Split,
            Self::Split => Self::Preview,
            Self::Preview => Self::Live,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub last_vault: Option<PathBuf>,
    pub recent_vaults: Vec<PathBuf>,
    pub open_tabs: Vec<PathBuf>,
    pub active_tab: Option<PathBuf>,
    pub dark_mode: bool,
    pub theme_id: String,
    pub editor_font_size: f32,
    pub custom_font_family: Option<String>,
    pub locale: Locale,
    pub view_mode: ViewMode,
    pub sidebar_visible: bool,
    pub sidebar_width: f32,
    pub sidebar_tree_mode: bool,
    pub show_toc: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub window_x: Option<f32>,
    pub window_y: Option<f32>,
    /// Custom keyboard shortcut overrides (`action_id -> gpui keystroke`).
    pub keybindings: BTreeMap<String, String>,
    /// E2EE sync backend configuration.
    pub sync_backend: SyncBackendConfig,
    /// Local device X25519 + Ed25519 identity.
    pub sync_device: Option<DeviceKeypair>,
    /// Keep v1 material separate. It cannot unlock a v2 vault.
    pub sync_vk_b64: Option<String>,
    pub sync_keyring: BTreeMap<u32, String>,
    pub sync_key_location: String,
    pub sync_key_vault: String,
    /// Whether cloud sync uses zero-knowledge E2EE (`true`) or plaintext (`false`).
    pub sync_e2ee_enabled: bool,
    /// Auto-sync interval in seconds (`0` = manual only, `60` = 1m, `300` = 5m, `900` = 15m).
    pub auto_sync_interval_secs: u64,
    /// Local at-rest note security mode (`Plaintext` / `AutoEncrypted` / `PasswordLocked`).
    pub local_security_mode: LocalSecurityMode,
    /// Local device key for `AutoEncrypted` seamless startup decryption.
    pub local_enc_key_b64: Option<String>,
    /// Argon2id salt & verifier token for `PasswordLocked` startup unlock screen.
    pub local_pw_salt_b64: Option<String>,
    pub local_pw_verifier_b64: Option<String>,
    /// Local sync cursor & known file hashes.
    pub sync_state: LocalSyncState,
    /// Local device trusted plugin allowlist (`plugin_id -> verified main.js sha256`).
    pub enabled_plugins: BTreeMap<String, String>,
    /// Optional BYOK OpenAI-compatible AI writing assistant config.
    pub ai_config: AiConfig,
    pub speech_reader: crate::app::SpeechService,
    pub speech_transcript: crate::app::SpeechService,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            last_vault: None,
            recent_vaults: Vec::new(),
            open_tabs: Vec::new(),
            active_tab: None,
            dark_mode: false,
            theme_id: "plumo-light".to_string(),
            editor_font_size: 15.0,
            custom_font_family: None,
            locale: Locale::detect(),
            view_mode: ViewMode::Source,
            sidebar_visible: true,
            sidebar_width: 280.,
            sidebar_tree_mode: false,
            show_toc: true,
            window_width: 1280.,
            window_height: 800.,
            window_x: None,
            window_y: None,
            keybindings: BTreeMap::new(),
            sync_backend: SyncBackendConfig::None,
            sync_device: None,
            sync_vk_b64: None,
            sync_keyring: BTreeMap::new(),
            sync_key_location: String::new(),
            sync_key_vault: String::new(),
            sync_e2ee_enabled: true,
            auto_sync_interval_secs: 300,
            local_security_mode: LocalSecurityMode::Plaintext,
            local_enc_key_b64: None,
            local_pw_salt_b64: None,
            local_pw_verifier_b64: None,
            sync_state: LocalSyncState::default(),
            enabled_plugins: BTreeMap::new(),
            ai_config: AiConfig::default(),
            speech_reader: Default::default(),
            speech_transcript: Default::default(),
        }
    }
}

/// Default keystroke for each customizable action ID.
pub fn default_keybindings() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
    #[cfg(target_os = "macos")]
    macro_rules! p {
        ($k:literal) => {
            concat!("cmd-", $k)
        };
    }
    #[cfg(not(target_os = "macos"))]
    macro_rules! p {
        ($k:literal) => {
            concat!("ctrl-", $k)
        };
    }
    vec![
        ("save", p!("s"), "保存笔记", "Save Note"),
        ("new_note", p!("n"), "新建笔记", "New Note"),
        ("open_folder", p!("o"), "打开文件夹", "Open Folder"),
        ("focus_filter", p!("p"), "筛选笔记", "Filter Notes"),
        ("close_tab", p!("w"), "关闭标签页", "Close Tab"),
        ("toggle_preview", p!("e"), "切换视图模式", "Cycle View Mode"),
        (
            "toggle_sidebar",
            p!("\\"),
            "显示 / 隐藏侧栏",
            "Toggle Sidebar",
        ),
        ("toggle_focus", "f8", "专注模式", "Focus Mode"),
        (
            "toggle_theme",
            p!("shift-l"),
            "深色 / 浅色主题",
            "Toggle Theme",
        ),
        ("open_settings", p!(","), "打开设置", "Open Settings"),
        (
            "fulltext_search",
            p!("shift-f"),
            "全文搜索",
            "Full-Text Search",
        ),
        (
            "command_palette",
            p!("shift-p"),
            "命令面板",
            "Command Palette",
        ),
        ("format_bold", p!("b"), "加粗", "Bold"),
        ("format_italic", p!("i"), "斜体", "Italic"),
        ("format_link", p!("k"), "插入链接", "Insert Link"),
    ]
}

impl AppState {
    pub fn keystroke_for(&self, action_id: &str) -> String {
        if let Some(custom) = self.keybindings.get(action_id)
            && !custom.trim().is_empty()
        {
            return custom.clone();
        }
        default_keybindings()
            .into_iter()
            .find(|(id, _, _, _)| *id == action_id)
            .map(|(_, k, _, _)| k.to_string())
            .unwrap_or_default()
    }

    /// Display form of an action's current binding, e.g. `Ctrl+Shift+F`.
    pub fn shortcut(&self, action_id: &str) -> String {
        pretty_keystroke(&self.keystroke_for(action_id))
    }

    pub(crate) fn shortcut_hint(&self, label: &str, action_id: &str) -> String {
        format!("{label} ({})", self.shortcut(action_id))
    }
}

/// `ctrl-shift-f` → `Ctrl+Shift+F`; chords separated by spaces stay separated.
pub fn pretty_keystroke(keys: &str) -> String {
    let chord = |chord: &str| {
        let (mods, key) = match chord.strip_suffix("--") {
            Some(mods) => (mods, "-"),
            None => chord.rsplit_once('-').unwrap_or(("", chord)),
        };
        let mut out: Vec<String> = mods
            .split('-')
            .filter(|m| !m.is_empty())
            .map(|m| match m {
                "ctrl" => "Ctrl".into(),
                "shift" => "Shift".into(),
                "alt" => "Alt".into(),
                "cmd" | "platform" | "super" => "Cmd".into(),
                other => other.to_string(),
            })
            .collect();
        let mut chars = key.chars();
        out.push(match chars.next() {
            Some(first) => first.to_uppercase().chain(chars).collect(),
            None => String::new(),
        });
        out.join("+")
    };
    keys.split_whitespace()
        .map(chord)
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn keystrokes_read_like_menus() {
    assert_eq!(pretty_keystroke("ctrl-shift-f"), "Ctrl+Shift+F");
    assert_eq!(pretty_keystroke("ctrl-\\"), "Ctrl+\\");
    assert_eq!(pretty_keystroke("ctrl-,"), "Ctrl+,");
    assert_eq!(pretty_keystroke("ctrl--"), "Ctrl+-");
    assert_eq!(pretty_keystroke("f8"), "F8");
    assert_eq!(pretty_keystroke("ctrl-k ctrl-s"), "Ctrl+K Ctrl+S");
    assert_eq!(pretty_keystroke(""), "");
}

impl AppState {
    pub fn keyring_for(&self, cfg: &SyncBackendConfig) -> Option<Keyring> {
        if self.sync_keyring.is_empty()
            || self.sync_key_vault.is_empty()
            || self.sync_key_location != cfg.location_id()
        {
            return None;
        }
        Keyring::from_b64_map(&self.sync_keyring).ok()
    }

    pub fn attach_vault(
        &mut self,
        keys: Keyring,
        id: String,
        location: String,
        root: &std::path::Path,
    ) {
        // Unlocking again is not consent to merge a different local folder.
        let same_vault = self.sync_key_vault == id && self.sync_key_location == location;
        if !same_vault || self.sync_state.vault_id != id || self.sync_state.mode == "plain" {
            self.sync_state.start_vault(&id);
        }
        if !same_vault || self.sync_state.vault_root.is_none() {
            self.sync_state.rebind(root);
        }
        self.sync_keyring = keys.to_b64_map();
        self.sync_key_location = location;
        self.sync_key_vault = id;
        self.sync_e2ee_enabled = true;
        if let Some(dev) = &self.sync_device {
            self.sync_state.device_id.clone_from(&dev.device_id);
        }
    }

    fn state_path() -> Option<PathBuf> {
        config_home().map(|dir| dir.join("state.json"))
    }

    fn unprotect_secrets(&mut self) {
        for key in self.sync_keyring.values_mut() {
            *key = crate::keystore::unprotect_secret(key);
        }
        if let Some(v) = &mut self.sync_vk_b64 {
            *v = crate::keystore::unprotect_secret(v);
        }
        if let Some(v) = &mut self.local_enc_key_b64 {
            *v = crate::keystore::unprotect_secret(v);
        }
        self.ai_config.api_key = crate::keystore::unprotect_secret(&self.ai_config.api_key);
        for config in [&mut self.speech_reader, &mut self.speech_transcript] {
            config.api_key = crate::keystore::unprotect_required(&config.api_key);
        }
        match &mut self.sync_backend {
            SyncBackendConfig::WebDav { password, .. } => {
                *password = crate::keystore::unprotect_secret(password);
            }
            SyncBackendConfig::S3 {
                access_key,
                secret_key,
                ..
            } => {
                *access_key = crate::keystore::unprotect_secret(access_key);
                *secret_key = crate::keystore::unprotect_secret(secret_key);
            }
            SyncBackendConfig::GitHub { token, .. } => {
                *token = crate::keystore::unprotect_secret(token);
            }
            _ => {}
        }
    }

    fn with_protected_secrets(&self) -> Self {
        let mut copy = self.clone();
        for key in copy.sync_keyring.values_mut() {
            *key = crate::keystore::protect_secret(key);
        }
        if let Some(v) = &mut copy.sync_vk_b64 {
            *v = crate::keystore::protect_secret(v);
        }
        if let Some(v) = &mut copy.local_enc_key_b64 {
            *v = crate::keystore::protect_secret(v);
        }
        copy.ai_config.api_key = crate::keystore::protect_secret(&copy.ai_config.api_key);
        for config in [&mut copy.speech_reader, &mut copy.speech_transcript] {
            config.api_key = crate::keystore::protect_required(&config.api_key);
        }
        match &mut copy.sync_backend {
            SyncBackendConfig::WebDav { password, .. } => {
                *password = crate::keystore::protect_secret(password);
            }
            SyncBackendConfig::S3 {
                access_key,
                secret_key,
                ..
            } => {
                *access_key = crate::keystore::protect_secret(access_key);
                *secret_key = crate::keystore::protect_secret(secret_key);
            }
            SyncBackendConfig::GitHub { token, .. } => {
                *token = crate::keystore::protect_secret(token);
            }
            _ => {}
        }
        copy
    }

    pub fn load() -> Self {
        let Some(path) = Self::state_path() else {
            return Self::default();
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut state: Self = serde_json::from_str(&raw).unwrap_or_default();
        state.unprotect_secrets();
        state.sidebar_width = state.sidebar_width.clamp(180., 520.);
        state.editor_font_size = state.editor_font_size.clamp(12., 24.);
        state.window_width = state.window_width.clamp(720., 4096.);
        state.window_height = state.window_height.clamp(480., 2160.);
        state
    }

    pub fn save(&self) {
        let _ = self.try_save();
    }

    pub(crate) fn try_save(&self) -> Result<(), String> {
        let path = Self::state_path().ok_or("无法定位应用配置")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let protected = self.with_protected_secrets();
        let json = serde_json::to_vec_pretty(&protected).map_err(|e| e.to_string())?;
        crate::app::protection::replace(&path, &json, || Ok(()))
    }

    pub fn record_vault(&mut self, vault: &PathBuf) {
        self.last_vault = Some(vault.clone());
        self.recent_vaults.retain(|p| p != vault);
        self.recent_vaults.insert(0, vault.clone());
        self.recent_vaults.truncate(8);
    }

    pub(crate) fn forget_recent_vault(&mut self, vault: &Path) -> Result<(), String> {
        let previous = self.recent_vaults.clone();
        self.recent_vaults.retain(|path| path.as_path() != vault);
        if let Err(error) = self.try_save() {
            self.recent_vaults = previous;
            return Err(error);
        }
        Ok(())
    }
}

pub(crate) fn config_home() -> Option<PathBuf> {
    std::env::var_os("PLUMO_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| dirs::config_dir().map(|dir| dir.join("plumo")))
}

#[cfg(test)]
#[test]
fn online_speech_credentials_are_separate_and_never_persist_as_plaintext() {
    let mut state = AppState::default();
    assert!(!state.speech_reader.enabled && !state.speech_transcript.enabled);
    state.speech_reader.api_key = "synthetic-reader-key".into();
    state.speech_transcript.api_key = "synthetic-transcriber-key".into();
    let protected = state.with_protected_secrets();
    let serialized = serde_json::to_string(&protected).unwrap();
    assert!(!serialized.contains("synthetic-reader-key"));
    assert!(!serialized.contains("synthetic-transcriber-key"));
    assert!(!format!("{state:?}").contains("synthetic-reader-key"));
    let mut reloaded: AppState = serde_json::from_str(&serialized).unwrap();
    reloaded.unprotect_secrets();
    if !protected.speech_reader.api_key.is_empty() {
        assert_eq!(reloaded.speech_reader.api_key, state.speech_reader.api_key);
    }
    if !protected.speech_transcript.api_key.is_empty() {
        assert_eq!(
            reloaded.speech_transcript.api_key,
            state.speech_transcript.api_key
        );
    }
}
