//! Declarative JSON theme engine (`docs/架构与扩展规范.md` §4).
//!
//! Themes live in `<vault>/.plumo/themes/<id>.json`, inherit missing fields
//! from `base` (`plumo-light` / `plumo-dark`), and map cleanly across GPUI
//! desktop and future mobile shells.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThemeColors {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub muted: Option<String>,
    pub border: Option<String>,
    pub accent: Option<String>,
    pub accent_foreground: Option<String>,
    pub sidebar: Option<String>,
    pub selection: Option<String>,
    pub danger: Option<String>,
    pub warning: Option<String>,
    pub success: Option<String>,
    pub info: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThemeTypography {
    pub ui: Vec<String>,
    pub text: Vec<String>,
    pub mono: Vec<String>,
    pub size: Option<f32>,
    pub line_height: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThemeRadius {
    pub small: Option<f32>,
    pub medium: Option<f32>,
    pub large: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThemeFile {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub appearance: Appearance,
    pub base: Option<String>,
    pub colors: ThemeColors,
    pub typography: ThemeTypography,
    pub radius: ThemeRadius,
}

impl Default for ThemeFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            id: "plumo-light".into(),
            name: "Plumo Light".into(),
            version: "1.0.0".into(),
            author: "Plumo".into(),
            appearance: Appearance::Light,
            base: None,
            colors: ThemeColors::default(),
            typography: ThemeTypography::default(),
            radius: ThemeRadius::default(),
        }
    }
}

/// Fully resolved theme ready for UI shells to apply.
#[derive(Debug, Clone)]
pub struct ResolvedTheme {
    pub id: String,
    pub name: String,
    pub author: String,
    pub appearance: Appearance,
    pub background: (u8, u8, u8, u8),
    pub foreground: (u8, u8, u8, u8),
    pub muted: (u8, u8, u8, u8),
    pub border: (u8, u8, u8, u8),
    pub accent: (u8, u8, u8, u8),
    pub sidebar: (u8, u8, u8, u8),
    pub font_size: f32,
    pub is_builtin: bool,
    pub file_path: Option<PathBuf>,
}

/// Parses `#RRGGBB` or `#RRGGBBAA` into `(r, g, b, a)`.
pub fn parse_hex_color(hex: &str) -> Option<(u8, u8, u8, u8)> {
    let s = hex.trim().strip_prefix('#')?;
    match s.len() {
        6 => Some((
            u8::from_str_radix(&s[0..2], 16).ok()?,
            u8::from_str_radix(&s[2..4], 16).ok()?,
            u8::from_str_radix(&s[4..6], 16).ok()?,
            255,
        )),
        8 => Some((
            u8::from_str_radix(&s[0..2], 16).ok()?,
            u8::from_str_radix(&s[2..4], 16).ok()?,
            u8::from_str_radix(&s[4..6], 16).ok()?,
            u8::from_str_radix(&s[6..8], 16).ok()?,
        )),
        _ => None,
    }
}

pub fn builtin_themes() -> Vec<ResolvedTheme> {
    vec![
        ResolvedTheme {
            id: "plumo-light".into(),
            name: "默认浅色 (Plumo Light)".into(),
            author: "Plumo".into(),
            appearance: Appearance::Light,
            background: (255, 255, 255, 255),
            foreground: (24, 24, 27, 255),
            muted: (113, 113, 122, 255),
            border: (228, 228, 231, 255),
            accent: (37, 99, 235, 255),
            sidebar: (250, 250, 250, 255),
            font_size: 15.0,
            is_builtin: true,
            file_path: None,
        },
        ResolvedTheme {
            id: "plumo-dark".into(),
            name: "默认深色 (Plumo Dark)".into(),
            author: "Plumo".into(),
            appearance: Appearance::Dark,
            background: (24, 24, 27, 255),
            foreground: (244, 244, 245, 255),
            muted: (161, 161, 170, 255),
            border: (39, 39, 42, 255),
            accent: (96, 165, 250, 255),
            sidebar: (18, 18, 21, 255),
            font_size: 15.0,
            is_builtin: true,
            file_path: None,
        },
        ResolvedTheme {
            id: "sakura".into(),
            name: "樱 (Sakura)".into(),
            author: "Plumo".into(),
            appearance: Appearance::Light,
            background: (255, 248, 248, 255),
            foreground: (58, 46, 46, 255),
            muted: (148, 122, 126, 255),
            border: (240, 218, 223, 255),
            accent: (226, 109, 138, 255),
            sidebar: (253, 242, 244, 255),
            font_size: 15.0,
            is_builtin: true,
            file_path: None,
        },
        ResolvedTheme {
            id: "nord-night".into(),
            name: "北欧夜 (Nord Night)".into(),
            author: "Plumo".into(),
            appearance: Appearance::Dark,
            background: (46, 52, 64, 255),
            foreground: (236, 239, 244, 255),
            muted: (158, 170, 192, 255),
            border: (67, 76, 94, 255),
            accent: (136, 192, 208, 255),
            sidebar: (38, 43, 54, 255),
            font_size: 15.0,
            is_builtin: true,
            file_path: None,
        },
    ]
}

/// Loads built-in themes plus any `.plumo/themes/*.json` custom themes in `vault_root`.
pub fn load_vault_themes(vault_root: &Path) -> Vec<ResolvedTheme> {
    let mut themes = builtin_themes();
    let by_id: HashMap<String, ResolvedTheme> =
        themes.iter().map(|t| (t.id.clone(), t.clone())).collect();

    let dir = vault_root.join(".plumo").join("themes");
    let Ok(entries) = fs::read_dir(&dir) else {
        return themes;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(file) = serde_json::from_str::<ThemeFile>(&raw) else {
            continue;
        };
        let base_id = file.base.as_deref().unwrap_or(match file.appearance {
            Appearance::Light => "plumo-light",
            Appearance::Dark => "plumo-dark",
        });
        let base = by_id
            .get(base_id)
            .cloned()
            .unwrap_or_else(|| themes[0].clone());
        let resolved = ResolvedTheme {
            id: if file.id.trim().is_empty() {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "custom".into())
            } else {
                file.id
            },
            name: if file.name.trim().is_empty() {
                "自定义主题".into()
            } else {
                file.name
            },
            author: file.author,
            appearance: file.appearance,
            background: file
                .colors
                .background
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(base.background),
            foreground: file
                .colors
                .foreground
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(base.foreground),
            muted: file
                .colors
                .muted
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(base.muted),
            border: file
                .colors
                .border
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(base.border),
            accent: file
                .colors
                .accent
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(base.accent),
            sidebar: file
                .colors
                .sidebar
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(base.sidebar),
            font_size: file
                .typography
                .size
                .unwrap_or(base.font_size)
                .clamp(12., 24.),
            is_builtin: false,
            file_path: Some(path),
        };
        if let Some(pos) = themes.iter().position(|t| t.id == resolved.id) {
            themes[pos] = resolved;
        } else {
            themes.push(resolved);
        }
    }
    themes
}

/// Writes an example custom JSON theme into `<vault>/.plumo/themes/matcha.json`.
pub fn write_sample_theme(vault_root: &Path) -> std::io::Result<std::path::PathBuf> {
    let dir = vault_root.join(".plumo").join("themes");
    fs::create_dir_all(&dir)?;
    let path = dir.join("matcha.json");
    let sample = r##"{
  "schemaVersion": 1,
  "id": "matcha",
  "name": "抹茶 (Matcha)",
  "version": "1.0.0",
  "author": "You",
  "appearance": "light",
  "base": "plumo-light",
  "colors": {
    "background": "#F7FAF5",
    "foreground": "#243028",
    "muted": "#6B7F71",
    "border": "#DCE6D8",
    "accent": "#4D8B55",
    "sidebar": "#EFF5EC"
  },
  "typography": {
    "size": 15
  }
}
"##;
    fs::write(&path, sample)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_loads_custom_theme() {
        assert_eq!(parse_hex_color("#FFF8F8"), Some((255, 248, 248, 255)));
        assert_eq!(parse_hex_color("#E26D8A33"), Some((226, 109, 138, 51)));
        assert_eq!(parse_hex_color("invalid"), None);

        let dir = std::env::temp_dir().join(format!("plumo-theme-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        write_sample_theme(&dir).unwrap();
        let list = load_vault_themes(&dir);
        let matcha = list.iter().find(|t| t.id == "matcha").unwrap();
        assert_eq!(matcha.background, (247, 250, 245, 255));
        assert!(!matcha.is_builtin);
        let _ = fs::remove_dir_all(&dir);
    }
}
