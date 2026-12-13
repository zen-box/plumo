//! The file selected in the picker is the only possible replacement target.
use plumo_core::theme::{Appearance, ResolvedTheme, ThemeFile, builtin_themes, parse_hex_color};
use serde_json::{Value, json};
use std::{
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const KEYS: [&str; 6] = [
    "background",
    "foreground",
    "muted",
    "border",
    "accent",
    "sidebar",
];
const LIMIT: u64 = 64 * 1024;
pub(super) type Color = (u8, u8, u8, u8);

pub(super) fn parse(text: &str) -> Option<Color> {
    let text = text.trim();
    // Core slices by byte offset. Check before passing arbitrary input to it.
    let digits = text.strip_prefix('#')?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    parse_hex_color(text)
}

#[derive(Clone)]
pub(super) struct Values {
    pub name: String,
    pub appearance: Appearance,
    pub colors: [String; 6],
}

impl Values {
    pub fn valid_name(&self) -> bool {
        !self.name.trim().is_empty()
            && self.name.chars().count() <= 80
            && !self.name.contains(char::is_control)
    }
}

#[derive(Clone, PartialEq)]
struct Snapshot {
    path: PathBuf,
    bytes: Vec<u8>,
}

#[derive(Clone)]
pub(super) struct Source {
    pub id: String,
    pub values: Values,
    file: Option<Snapshot>,
    pub can_replace: bool,
}

impl Source {
    pub fn filename(&self) -> Option<&str> {
        self.file.as_ref()?.path.file_name()?.to_str()
    }

    fn builtin(theme: ResolvedTheme) -> Self {
        let colors = [
            theme.background,
            theme.foreground,
            theme.muted,
            theme.border,
            theme.accent,
            theme.sidebar,
        ]
        .map(|(r, g, b, a)| {
            if a == 255 {
                format!("#{r:02X}{g:02X}{b:02X}")
            } else {
                format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
            }
        });
        Self {
            id: theme.id,
            values: Values {
                name: theme.name,
                appearance: theme.appearance,
                colors,
            },
            file: None,
            can_replace: false,
        }
    }
}

pub(super) fn presets() -> Vec<Source> {
    builtin_themes().into_iter().map(Source::builtin).collect()
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn checked(path: &Path) -> io::Result<Metadata> {
    let m = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        } // includes junctions
    }
    if m.is_symlink() {
        return Err(invalid());
    }
    Ok(m)
}

fn directory(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    if !checked(root)?.is_dir() {
        return Err(invalid());
    }
    let mut path = root.canonicalize()?;
    for component in [".plumo", "themes"] {
        path.push(component);
        match checked(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(None);
                }
                fs::create_dir(&path)?;
            }
            result => {
                result?;
            }
        }
        if !checked(&path)?.is_dir() || path.canonicalize()? != path {
            return Err(invalid());
        }
    }
    Ok(Some(path))
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let m = checked(path)?;
    if !m.is_file() || m.len() > LIMIT || path.canonicalize()? != path {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn list(root: &Path) -> io::Result<Vec<Source>> {
    let mut sources = presets();
    let Some(dir) = directory(root, false)? else {
        return Ok(sources);
    };
    let builtins = sources.len();
    let mut ids = std::collections::HashSet::new();
    let mut conflicts = std::collections::HashSet::new();
    for (index, entry) in fs::read_dir(dir)?.enumerate() {
        if index >= 256 {
            return Err(invalid());
        }
        let path = entry?.path();
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let bytes = read(&path)?;
        let Ok(file) = serde_json::from_slice::<ThemeFile>(&bytes) else {
            continue;
        };
        let raw: Value = serde_json::from_slice(&bytes)?;
        if !raw.is_object() || raw.get("colors").is_some_and(|v| !v.is_object()) {
            return Err(invalid());
        }
        let id = if file.id.trim().is_empty() {
            path.file_stem()
                .ok_or_else(invalid)?
                .to_string_lossy()
                .into_owned()
        } else {
            file.id
        };
        if !ids.insert(id.clone()) {
            conflicts.insert(id.clone());
        }
        let base = file.base.as_deref().unwrap_or(match file.appearance {
            Appearance::Light => "plumo-light",
            Appearance::Dark => "plumo-dark",
        });
        let mut colors = sources[..builtins]
            .iter()
            .find(|s| s.id == base)
            .unwrap_or(&sources[0])
            .values
            .colors
            .clone();
        for (key, color) in KEYS.iter().zip(&mut colors) {
            if let Some(value) = raw["colors"][*key].as_str() {
                // select_theme re-reads all themes through core, including unrelated files.
                if !value.trim().is_ascii() {
                    return Err(invalid());
                }
                *color = value.to_owned();
            }
        }
        if file.schema_version != 1
            || !raw["name"].is_string()
            || path.file_name().and_then(|s| s.to_str()).is_none()
        {
            continue;
        }
        let can_replace = raw["id"].as_str() == Some(id.as_str())
            && !sources[..builtins].iter().any(|s| s.id == id)
            && (raw["colors"].is_object()
                || raw["appearance"].is_string()
                || raw["base"].is_string());
        sources.push(Source {
            id,
            values: Values {
                name: file.name,
                appearance: file.appearance,
                colors,
            },
            file: Some(Snapshot { path, bytes }),
            can_replace,
        });
    }
    for source in &mut sources[builtins..] {
        source.can_replace &= !conflicts.contains(&source.id);
    }
    sources[builtins..].sort_by(|a, b| a.filename().cmp(&b.filename()));
    Ok(sources)
}

fn encode(source: &Source, values: &Values, id: &str) -> io::Result<Vec<u8>> {
    if !values.valid_name() || values.colors.iter().any(|c| parse(c).is_none()) {
        return Err(invalid());
    }
    // Keep typography, radius, other color tokens and unknown extension fields intact.
    let mut doc: Value = match &source.file {
        Some(snapshot) => serde_json::from_slice(&snapshot.bytes)?,
        None => json!({"schemaVersion": 1, "version": "1.0.0", "author": "You", "base": source.id}),
    };
    doc["id"] = json!(id);
    doc["name"] = json!(values.name.trim());
    doc["appearance"] = json!(values.appearance);
    for (key, value) in KEYS.iter().zip(&values.colors) {
        doc["colors"][*key] = json!(value.trim().to_ascii_uppercase());
    }
    let bytes = serde_json::to_vec_pretty(&doc)?;
    if bytes.len() as u64 > LIMIT {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn save(
    root: &Path,
    source: &Source,
    values: &Values,
    copy: bool,
) -> io::Result<Source> {
    let replace = !copy && source.can_replace;
    let id = if replace {
        source.id.clone()
    } else {
        format!("custom-{:016x}", rand::random::<u64>())
    };
    let bytes = encode(source, values, &id)?;
    let inventory = list(root)?;
    let dir = directory(root, !replace)?.ok_or_else(invalid)?;
    let path = if replace {
        let original = source.file.as_ref().ok_or_else(invalid)?;
        if !inventory
            .iter()
            .any(|s| s.can_replace && s.file == source.file)
            || original.path.parent() != Some(dir.as_path())
        {
            return Err(invalid());
        }
        original.path.clone()
    } else {
        if inventory.iter().any(|s| s.id == id) || fs::read_dir(&dir)?.take(256).count() >= 256 {
            return Err(invalid());
        }
        dir.join(format!("{id}.json"))
    };
    let temp = dir.join(format!(".edit-{:016x}.tmp", rand::random::<u64>()));
    let mut output = File::create_new(&temp)?;
    let result = (|| {
        output.write_all(&bytes)?;
        output.sync_all()?;
        drop(output);
        if directory(root, false)?.as_ref() != Some(&dir) || read(&temp)? != bytes {
            return Err(invalid());
        }
        if replace {
            if read(&path)? != source.file.as_ref().ok_or_else(invalid)?.bytes {
                return Err(invalid());
            }
            fs::rename(&temp, &path)?;
        } else {
            // Publish atomically without replacing anything, including a dangling link.
            if let Err(error) = fs::hard_link(&temp, &path) {
                if error.kind() == io::ErrorKind::AlreadyExists
                    || directory(root, false)?.as_ref() != Some(&dir)
                {
                    return Err(error);
                }
                // Removable filesystems may not support hard links. Still never truncate.
                let mut copy = File::create_new(&path)?;
                copy.write_all(&bytes)?;
                copy.sync_all()?;
            }
        }
        Ok(())
    })();
    if (!replace || result.is_err()) && directory(root, false)?.as_ref() == Some(&dir) {
        let _ = fs::remove_file(&temp);
    }
    result?;
    let saved = list(root)?.into_iter().find(|s| {
        s.can_replace
            && s.id == id
            && s.file
                .as_ref()
                .is_some_and(|f| f.path == path && f.bytes == bytes)
    });
    saved.ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Vault(PathBuf);

    impl Vault {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("plumo-theme-edit-{:016x}", rand::random::<u64>()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Vault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn validate_before_creating_files() {
        let vault = Vault::new();
        let base = presets().remove(0);
        let mut values = base.values.clone();
        for color in ["#FFF", "aa1122", "#aa11xx", "#+01122", "#啊abc"] {
            values.colors[0] = color.into();
            assert!(save(&vault.0, &base, &values, true).is_err());
        }
        values.colors[0] = "#abcdef".into();
        values.name = "  ".into();
        assert!(save(&vault.0, &base, &values, true).is_err());
        assert!(!vault.0.join(".plumo").exists());
    }

    #[test]
    fn builtin_and_save_as_always_create_distinct_core_themes() {
        let vault = Vault::new();
        let base = presets().remove(0);
        let mut values = base.values.clone();
        values.name = "Morning".into();
        values.appearance = Appearance::Dark;
        values.colors[4] = "#ab12Cd80".into();
        let first = save(&vault.0, &base, &values, false).unwrap();
        let second = save(&vault.0, &first, &values, true).unwrap();
        assert_ne!(base.id, first.id);
        assert_ne!(first.id, second.id);
        let themes = plumo_core::theme::load_vault_themes(&vault.0);
        for id in [first.id, second.id] {
            let theme = themes.iter().find(|t| t.id == id).unwrap();
            assert_eq!(theme.appearance, Appearance::Dark);
            assert_eq!(theme.accent, (171, 18, 205, 128));
        }
    }

    #[test]
    fn replace_only_selected_snapshot_and_preserve_other_fields() {
        let vault = Vault::new();
        let dir = directory(&vault.0, true).unwrap().unwrap();
        let path = dir.join("selected.json");
        let other = dir.join("alias.json");
        fs::write(&other, b"{}").unwrap();
        fs::write(
            &path,
            br#"{"id":"alias","name":"A","base":"sakura","colors":{},"extra":42}"#,
        )
        .unwrap();
        let source = list(&vault.0).unwrap().pop().unwrap();
        assert_eq!(source.values.colors[0], "#FFF8F8");
        let mut values = source.values.clone();
        values.name = "B".into();
        let saved = save(&vault.0, &source, &values, false).unwrap();
        assert_eq!(fs::read(&other).unwrap(), b"{}");
        let doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(doc["extra"], 42);
        assert_eq!(doc["name"], "B");
        fs::write(&path, b"external").unwrap();
        assert!(save(&vault.0, &saved, &values, false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external");
        fs::remove_file(&path).unwrap();
        assert!(save(&vault.0, &saved, &values, false).is_err());
        assert!(!path.exists());
    }

    #[test]
    fn new_id_conflict_blocks_replacement() {
        let vault = Vault::new();
        let base = presets().remove(0);
        let saved = save(&vault.0, &base, &base.values, true).unwrap();
        let snapshot = saved.file.as_ref().unwrap();
        fs::write(
            snapshot.path.with_file_name("duplicate.json"),
            &snapshot.bytes,
        )
        .unwrap();
        assert!(save(&vault.0, &saved, &base.values, false).is_err());
        assert!(list(&vault.0).unwrap().iter().all(|s| !s.can_replace));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn reject_link_in_place_of_selected_file() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as symlink;
        let vault = Vault::new();
        let base = presets().remove(0);
        let saved = save(&vault.0, &base, &base.values, true).unwrap();
        let path = &saved.file.as_ref().unwrap().path;
        let other = vault.0.join("other");
        fs::rename(path, &other).unwrap();
        if let Err(error) = symlink(&other, path) {
            if cfg!(windows) && error.raw_os_error() == Some(1314) {
                return;
            }
            panic!("{error}");
        }
        assert!(save(&vault.0, &saved, &base.values, false).is_err());
        assert!(path.is_symlink());
    }
}
