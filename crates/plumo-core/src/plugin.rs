//! Cross-platform plugin core: manifest parsing, SHA-256 integrity verification,
//! declarative `UiNode` schema, and the sandboxed `ScriptEngine` abstraction.
//!
//! Plugins live under `<vault>/.plumo/plugins/<plugin-id>/` and sync across
//! devices as ordinary encrypted vault files, while each device maintains its
//! own trusted-hash allowlist (`enabled_plugins: id -> sha256`) so a synced or
//! tampered plugin can never auto-execute without explicit user approval.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// ── Manifest ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "default_api_version")]
    pub api_version: u32,
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_main")]
    pub main: String,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub contributes: PluginContributes,
}

fn default_api_version() -> u32 {
    1
}

fn default_main() -> String {
    "main.js".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginContributes {
    #[serde(default)]
    pub commands: Vec<PluginCommand>,
    #[serde(default)]
    pub status_bar: bool,
    #[serde(default)]
    pub views: Vec<PluginView>,
    #[serde(default)]
    pub settings: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCommand {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub shortcut: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginView {
    pub id: String,
    pub title: String,
    #[serde(default = "default_location")]
    pub location: String,
}

fn default_location() -> String {
    "sidebar".to_string()
}

// ── Declarative UI Node schema ───────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum UiNode {
    Text {
        text: String,
        #[serde(default)]
        style: Option<String>,
    },
    Markdown {
        content: String,
    },
    Row {
        #[serde(default)]
        gap: Option<f32>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Column {
        #[serde(default)]
        gap: Option<f32>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Badge {
        text: String,
        #[serde(default)]
        tone: Option<String>,
    },
    Divider,
    Progress {
        /// Clamped to `0.0..=1.0`.
        value: f32,
        #[serde(default)]
        label: Option<String>,
    },
    Button {
        label: String,
        action: String,
        #[serde(default)]
        payload: Option<String>,
    },
    List {
        #[serde(default)]
        items: Vec<UiNode>,
    },
}

// ── Runtime context & installed plugin descriptor ────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NoteContext {
    pub path: String,
    pub title: String,
    pub words: usize,
    pub chars: usize,
    pub lines: usize,
    pub headings: usize,
    pub reading_minutes: usize,
    pub is_dirty: bool,
}

#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
    pub entry_path: PathBuf,
    pub sha256: String,
    pub enabled: bool,
    pub tampered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PluginOutput {
    pub plugin_id: String,
    pub plugin_name: String,
    pub status_bar: Option<UiNode>,
    pub panel: Option<UiNode>,
}

// ── Script Engine abstraction ────────────────────────────────────────────────

/// Platform-independent script execution boundary.
///
/// The default [`BuiltinScriptEngine`] has zero C/native toolchain dependencies
/// so `plumo-core` compiles cleanly on Windows/macOS/Linux/iOS/Android.
/// A QuickJS (`rquickjs`) or WASM (`wasmi`) engine can implement this same trait
/// later without changing `PluginHost` or any UI renderer.
pub trait ScriptEngine: Send + Sync {
    fn eval_status_bar(
        &self,
        source: &str,
        ctx: &NoteContext,
        settings: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Option<UiNode>, String>;

    fn eval_panel(
        &self,
        source: &str,
        ctx: &NoteContext,
        settings: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Option<UiNode>, String>;
}

/// Zero-dependency sandboxed script runner that evaluates `plumo.statusBar({...})`
/// and `plumo.panel({...})` declarations with live note-context interpolation.
pub struct BuiltinScriptEngine;

impl ScriptEngine for BuiltinScriptEngine {
    fn eval_status_bar(
        &self,
        source: &str,
        ctx: &NoteContext,
        settings: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Option<UiNode>, String> {
        eval_call(source, "plumo.statusBar(", ctx, settings)
    }

    fn eval_panel(
        &self,
        source: &str,
        ctx: &NoteContext,
        settings: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Option<UiNode>, String> {
        eval_call(source, "plumo.panel(", ctx, settings)
    }
}

fn eval_call(
    source: &str,
    marker: &str,
    ctx: &NoteContext,
    settings: &BTreeMap<String, serde_json::Value>,
) -> Result<Option<UiNode>, String> {
    let Some(start) = source.find(marker) else {
        return Ok(None);
    };
    let rest = &source[start + marker.len()..];
    let Some(obj_str) = extract_balanced_json_object(rest) else {
        return Err(format!("unterminated object literal after `{marker}`"));
    };
    let mut val: serde_json::Value =
        serde_json::from_str(obj_str).map_err(|e| format!("invalid UiNode JSON: {e}"))?;
    let vars = build_vars(ctx, settings);
    interpolate_value(&mut val, &vars);
    let node: UiNode =
        serde_json::from_value(val).map_err(|e| format!("UiNode schema error: {e}"))?;
    Ok(Some(node))
}

fn extract_balanced_json_object(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escape = false;
    for (i, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&s[start..=start + i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn build_vars(
    ctx: &NoteContext,
    settings: &BTreeMap<String, serde_json::Value>,
) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    let goal = settings
        .get("goal")
        .and_then(|v| v.as_u64())
        .unwrap_or(1000)
        .max(1) as usize;
    let progress = (ctx.words as f32 / goal as f32).clamp(0.0, 1.0);
    let percent = (progress * 100.0).round() as usize;
    let tone = if progress >= 1.0 {
        "success"
    } else if progress >= 0.5 {
        "info"
    } else {
        "default"
    };

    vars.insert("title".into(), ctx.title.clone());
    vars.insert("path".into(), ctx.path.clone());
    vars.insert("words".into(), ctx.words.to_string());
    vars.insert("chars".into(), ctx.chars.to_string());
    vars.insert("lines".into(), ctx.lines.to_string());
    vars.insert("headings".into(), ctx.headings.to_string());
    vars.insert("reading_minutes".into(), ctx.reading_minutes.to_string());
    vars.insert("goal".into(), goal.to_string());
    vars.insert("percent".into(), percent.to_string());
    vars.insert("progress".into(), format!("{progress:.3}"));
    vars.insert("goal_tone".into(), tone.to_string());

    for (k, v) in settings {
        let s = match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        vars.insert(format!("settings.{k}"), s);
    }
    vars
}

fn interpolate_value(val: &mut serde_json::Value, vars: &BTreeMap<String, String>) {
    match val {
        serde_json::Value::String(s) => {
            // Exact numeric placeholder for fields like `"value": "{{progress}}"`
            if s.starts_with("{{") && s.ends_with("}}") && s.matches("{{").count() == 1 {
                let key = s[2..s.len() - 2].trim();
                if key == "progress"
                    && let Some(raw) = vars.get(key)
                    && let Ok(num) = raw.parse::<f64>()
                    && let Some(n) = serde_json::Number::from_f64(num)
                {
                    *val = serde_json::Value::Number(n);
                    return;
                }
            }
            let mut out = s.clone();
            for (k, v) in vars {
                let needle = format!("{{{{{k}}}}}");
                if out.contains(&needle) {
                    out = out.replace(&needle, v);
                }
            }
            *s = out;
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                interpolate_value(item, vars);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                interpolate_value(v, vars);
            }
        }
        _ => {}
    }
}

// ── Scanning, hashing & execution ────────────────────────────────────────────

pub fn plugins_dir(vault_root: &Path) -> PathBuf {
    vault_root.join(".plumo").join("plugins")
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Scan `<vault>/.plumo/plugins/*/` and verify each plugin's `main` file
/// against the local device's trusted SHA-256 map (`enabled_plugins`).
pub fn scan_plugins(
    vault_root: &Path,
    trusted_hashes: &BTreeMap<String, String>,
) -> Vec<InstalledPlugin> {
    let dir = plugins_dir(vault_root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut plugins = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("manifest.json");
        let Ok(raw_manifest) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let manifest: PluginManifest = match serde_json::from_str(&raw_manifest) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let entry_path = path.join(&manifest.main);
        let (sha256, error) = match fs::read(&entry_path) {
            Ok(bytes) => (sha256_hex(&bytes), None),
            Err(e) => (
                String::new(),
                Some(format!("missing entry `{}`: {e}", manifest.main)),
            ),
        };
        let (enabled, tampered) = match trusted_hashes.get(&manifest.id) {
            Some(expected) if !sha256.is_empty() && expected == &sha256 => (true, false),
            Some(_) => (false, true),
            None => (false, false),
        };
        plugins.push(InstalledPlugin {
            manifest,
            dir: path,
            entry_path,
            sha256,
            enabled,
            tampered,
            error,
        });
    }
    plugins.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    plugins
}

/// Evaluate all enabled, non-tampered plugins against the current note context.
pub fn run_enabled_plugins(
    plugins: &[InstalledPlugin],
    ctx: &NoteContext,
    engine: &dyn ScriptEngine,
) -> Vec<PluginOutput> {
    let mut outputs = Vec::new();
    for p in plugins {
        if !p.enabled || p.tampered || p.error.is_some() {
            continue;
        }
        let Ok(source) = fs::read_to_string(&p.entry_path) else {
            continue;
        };
        let status_bar = if p.manifest.contributes.status_bar {
            engine
                .eval_status_bar(&source, ctx, &p.manifest.contributes.settings)
                .ok()
                .flatten()
        } else {
            None
        };
        let panel = if !p.manifest.contributes.views.is_empty() {
            engine
                .eval_panel(&source, ctx, &p.manifest.contributes.settings)
                .ok()
                .flatten()
        } else {
            None
        };
        if status_bar.is_some() || panel.is_some() {
            outputs.push(PluginOutput {
                plugin_id: p.manifest.id.clone(),
                plugin_name: p.manifest.name.clone(),
                status_bar,
                panel,
            });
        }
    }
    outputs
}

/// Write a ready-to-enable sample plugin (`word-goal`) into
/// `<vault>/.plumo/plugins/word-goal/` so users can test plugins with one click.
pub fn write_sample_plugin(vault_root: &Path) -> io::Result<PathBuf> {
    let dir = plugins_dir(vault_root).join("word-goal");
    fs::create_dir_all(&dir)?;

    let manifest = r#"{
  "id": "word-goal",
  "name": "字数目标 / Word Goal",
  "version": "1.0.0",
  "apiVersion": 1,
  "author": "Plumo",
  "description": "在底部状态栏显示当前笔记的字数目标进度条与预计阅读时长",
  "main": "main.js",
  "platforms": ["desktop", "ios", "android"],
  "permissions": ["notes:read"],
  "contributes": {
    "statusBar": true,
    "settings": {
      "goal": 500
    }
  }
}
"#;

    let main_js = r#"// Plumo Sample Plugin: Word Goal (API v1)
// Returns a declarative UiNode rendered natively by Desktop (GPUI) & Mobile.
plumo.statusBar({
  "type": "row",
  "gap": 6,
  "children": [
    {
      "type": "progress",
      "value": "{{progress}}",
      "label": "{{words}}/{{goal}} ({{percent}}%)"
    },
    {
      "type": "badge",
      "text": "~{{reading_minutes}} min",
      "tone": "{{goal_tone}}"
    }
  ]
});
"#;

    fs::write(dir.join("manifest.json"), manifest)?;
    fs::write(dir.join("main.js"), main_js)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("plumo_plugin_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn sample_plugin_scans_verifies_hash_and_renders_ui_node() {
        let root = temp_dir("sample");
        write_sample_plugin(&root).unwrap();

        // Initially not trusted -> disabled, not tampered
        let mut trusted = BTreeMap::new();
        let list = scan_plugins(&root, &trusted);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].manifest.id, "word-goal");
        assert!(!list[0].enabled);
        assert!(!list[0].tampered);
        assert_eq!(list[0].sha256.len(), 64);

        // Trust its SHA-256 -> enabled and produces UiNode
        trusted.insert("word-goal".into(), list[0].sha256.clone());
        let list = scan_plugins(&root, &trusted);
        assert!(list[0].enabled);
        assert!(!list[0].tampered);

        let ctx = NoteContext {
            path: "demo.md".into(),
            title: "Demo".into(),
            words: 250,
            chars: 500,
            lines: 20,
            headings: 3,
            reading_minutes: 2,
            is_dirty: false,
        };
        let outs = run_enabled_plugins(&list, &ctx, &BuiltinScriptEngine);
        assert_eq!(outs.len(), 1);
        match outs[0].status_bar.as_ref().unwrap() {
            UiNode::Row { children, .. } => {
                assert_eq!(children.len(), 2);
                match &children[0] {
                    UiNode::Progress { value, label } => {
                        assert!((*value - 0.5).abs() < 0.01);
                        assert_eq!(label.as_deref(), Some("250/500 (50%)"));
                    }
                    other => panic!("expected Progress, got {other:?}"),
                }
            }
            other => panic!("expected Row, got {other:?}"),
        }

        // Tamper main.js -> flagged as tampered and automatically disabled
        fs::write(root.join(".plumo/plugins/word-goal/main.js"), "// tampered").unwrap();
        let list = scan_plugins(&root, &trusted);
        assert!(!list[0].enabled);
        assert!(list[0].tampered);

        let _ = fs::remove_dir_all(&root);
    }
}
