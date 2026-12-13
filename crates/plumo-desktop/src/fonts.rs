//! Custom `.ttf` / `.otf` font import (`<vault>/.plumo/fonts/`) and system font
//! discovery for both global typography and Word-style per-selection styling.

use std::{
    borrow::Cow,
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use gpui::App;

pub(crate) fn fonts_dir(vault_root: &Path) -> PathBuf {
    vault_root.join(".plumo").join("fonts")
}

/// Scans `<vault>/.plumo/fonts/` for `.ttf` / `.otf` files, registers them with
/// GPUI's `TextSystem`, and returns the detected font family names.
pub(crate) fn load_vault_fonts(vault_root: &Path, cx: &mut App) -> Vec<String> {
    let dir = fonts_dir(vault_root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf"))
        {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Vec::new();
    }

    let before: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();
    let mut payloads: Vec<Cow<'static, [u8]>> = Vec::new();
    let mut stems = Vec::new();
    for path in &files {
        if let Ok(bytes) = fs::read(path) {
            payloads.push(Cow::Owned(bytes));
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                stems.push(stem.to_string());
            }
        }
    }
    if !payloads.is_empty() {
        let _ = cx.text_system().add_fonts(payloads);
    }
    let after = cx.text_system().all_font_names();
    let mut added: Vec<String> = after
        .into_iter()
        .filter(|name| !before.contains(name))
        .collect();
    if added.is_empty() {
        added = stems;
    }
    added.sort();
    added.dedup();
    added
}

/// Copies a user-selected `.ttf` / `.otf` font into `<vault>/.plumo/fonts/` and
/// registers it immediately so it can be used without restarting.
pub(crate) fn import_font_file(
    vault_root: &Path,
    src: &Path,
    cx: &mut App,
) -> Result<String, String> {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext != "ttf" && ext != "otf" {
        return Err("仅支持导入 .ttf 或 .otf 字体文件".into());
    }
    let file_name = src
        .file_name()
        .ok_or_else(|| "无效的字体文件路径".to_string())?;
    let dir = fonts_dir(vault_root);
    fs::create_dir_all(&dir).map_err(|e| format!("创建字体目录失败: {e}"))?;
    let dest = dir.join(file_name);
    let bytes = fs::read(src).map_err(|e| format!("读取字体文件失败: {e}"))?;
    fs::write(&dest, &bytes).map_err(|e| format!("保存字体文件失败: {e}"))?;

    let before: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();
    let _ = cx.text_system().add_fonts(vec![Cow::Owned(bytes)]);
    let added = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .find(|n| !before.contains(n));
    Ok(added.unwrap_or_else(|| {
        dest.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Custom Font".into())
    }))
}

/// Lists imported font files currently stored under `<vault>/.plumo/fonts/`.
pub(crate) fn list_imported_font_files(vault_root: &Path) -> Vec<PathBuf> {
    let dir = fonts_dir(vault_root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf"))
        })
        .collect();
    out.sort();
    out
}
