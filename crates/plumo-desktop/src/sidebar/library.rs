//! Vault-scoped navigation state. Paths from disk are only compared with known notes,
//! never joined to a root to open a file.
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::{Context, Window};
use gpui_kit::component::{WindowExt, notification::Notification};
use plumo_core::local_vault::{
    LocalSecurityMode, decrypt_local_bytes, encrypt_local_bytes, is_encrypted_bytes,
};
use serde::{Deserialize, Serialize};

use crate::app::Workspace;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    All,
    Favorites,
    Recent,
}

#[derive(Default)]
pub(crate) struct LibraryView {
    root: PathBuf,
    encrypted: bool,
    pub(super) marks: Marks,
    pub(super) scope: Scope,
    pub(super) extra: usize,
    pub(super) failed: bool,
    pub(crate) search: Option<Arc<()>>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Marks {
    pub(super) favorites: BTreeSet<String>,
    pub(super) recent: Vec<String>,
}

impl Marks {
    fn visit(&mut self, rel: String) {
        self.recent.retain(|item| item != &rel);
        self.recent.insert(0, rel);
        self.recent.truncate(40);
    }

    fn load(path: &Path, key: Option<&[u8; 32]>) -> io::Result<Self> {
        let data = match fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let plain = if is_encrypted_bytes(&data) {
            let key = key.ok_or_else(|| io::Error::other("locked"))?;
            decrypt_local_bytes(key, &data).map_err(io::Error::other)?
        } else {
            data
        };
        serde_json::from_slice(&plain).map_err(io::Error::other)
    }

    fn save(&self, path: &Path, key: Option<&[u8; 32]>) -> io::Result<()> {
        let data = serde_json::to_vec(self)?;
        let data = match key {
            Some(key) => encrypt_local_bytes(key, &data),
            None => data,
        };
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let write = file.write_all(&data).and_then(|_| file.sync_all());
        drop(file);
        let result = write.and_then(|_| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

fn marks_path(root: &Path) -> io::Result<PathBuf> {
    let folder = root.join(".plumo");
    if !folder.try_exists()? {
        fs::create_dir(&folder)?;
    }
    let path = folder.join("library.json");
    if !folder.symlink_metadata()?.is_dir()
        || folder.canonicalize()?.parent() != Some(root.canonicalize()?.as_path())
    {
        return Err(io::Error::other("invalid metadata directory"));
    }
    match path.symlink_metadata() {
        Ok(m) if !m.is_file() || m.len() > 4 * 1024 * 1024 => {
            Err(io::Error::other("invalid library file"))
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(path),
    }
}

impl Workspace {
    pub(crate) fn record_recent(&mut self) {
        let Some(doc) = self.active.and_then(|i| self.docs.get(i)) else {
            return;
        };
        let path = doc.path.clone();
        self.update_marks(&path, false);
    }

    fn update_marks(&mut self, path: &Path, toggle: bool) {
        if self.locked_screen {
            return;
        }
        let Some(index) = self.vault.index_of(path) else {
            return;
        };
        let rel = &self.vault.notes[index].rel;
        let encrypted = self.app_state.local_security_mode != LocalSecurityMode::Plaintext;
        let key = self.local_unlock_key.as_ref().filter(|_| encrypted);
        let view = &mut self.library_view;
        let changed = view.root != self.vault.root || view.encrypted != encrypted;
        if changed {
            *view = LibraryView {
                root: self.vault.root.clone(),
                encrypted,
                ..Default::default()
            };
        }
        if !changed && !toggle && !view.failed && view.marks.recent.first() == Some(rel) {
            return;
        }
        view.failed = (|| -> io::Result<()> {
            if encrypted && key.is_none() {
                return Err(io::Error::other("locked"));
            }
            let path = marks_path(&view.root)?;
            // Re-read before updating, including after a key change or external edit.
            let mut marks = Marks::load(&path, key)?;
            if toggle {
                if !marks.favorites.remove(rel) {
                    marks.favorites.insert(rel.clone());
                }
            } else {
                marks.visit(rel.clone());
            }
            marks.save(&path, key)?;
            view.marks = marks;
            Ok(())
        })()
        .is_err();
    }

    pub(super) fn toggle_favorite(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.update_marks(path, true);
        if self.library_view.failed {
            window.push_notification(
                Notification::error(self.locale.t(
                    "无法保存收藏，请检查 .plumo 目录和本地密钥",
                    "Cannot save favorites. Check .plumo and the local key.",
                )),
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn scope(&self) -> Scope {
        if self.library_view.root == self.vault.root {
            self.library_view.scope
        } else {
            Scope::All
        }
    }

    pub(super) fn favorite(&self, rel: &str) -> bool {
        self.library_view.root == self.vault.root && self.library_view.marks.favorites.contains(rel)
    }

    pub(super) fn toggle_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.library_view.scope = if self.scope() == scope {
            Scope::All
        } else {
            scope
        };
        self.library_view.extra = 0;
        self.list_scroll.set_offset(Default::default());
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_deduplicates_and_bounds_history() {
        let mut marks = Marks::default();
        for n in 0..45 {
            marks.visit(format!("{n}.md"));
        }
        marks.visit("20.md".into());
        assert_eq!(marks.recent.len(), 40);
        assert_eq!(marks.recent[0], "20.md");
        assert_eq!(marks.recent.iter().filter(|s| *s == "20.md").count(), 1);
    }

    #[test]
    fn marks_roundtrip_and_refuse_wrong_key() {
        let root = std::env::temp_dir().join(format!(
            "plumo-lib-{}-{:?}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let path = marks_path(&root).unwrap();
        let mut marks = Marks::default();
        marks.favorites.insert("子目录/private.md".into());
        marks.save(&path, None).unwrap();
        assert_eq!(Marks::load(&path, None).unwrap().favorites, marks.favorites);
        marks.save(&path, Some(&[1; 32])).unwrap();
        assert!(is_encrypted_bytes(&fs::read(&path).unwrap()));
        assert!(Marks::load(&path, None).is_err());
        assert!(Marks::load(&path, Some(&[2; 32])).is_err());
        assert_eq!(
            Marks::load(&path, Some(&[1; 32])).unwrap().favorites,
            marks.favorites
        );
        fs::remove_dir_all(root).unwrap();
    }
}
