//! Only the bundled packages may be installed. Never take a path or digest from disk.
use std::{
    collections::BTreeMap,
    fs::{self, File, Metadata},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use plumo_core::{
    local_vault::LocalSecurityMode,
    plugin::{PluginManifest, plugins_dir, sha256_hex},
};

use super::{PICKS, Package};

type Trust = BTreeMap<String, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Available,
    Installed,
    Enabled,
    Changed,
    Duplicate,
    Blocked,
    PriorTrust,
    Protected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Install,
    Enable,
    Revoke,
}

pub(super) fn writable(mode: LocalSecurityMode, locked: bool, has_key: bool) -> bool {
    !locked && (mode == LocalSecurityMode::Plaintext || has_key)
}

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions and other reparse points, not just symlinks.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

fn metadata(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if linked(&m) => Err(io::ErrorKind::InvalidInput.into()),
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn checked_dir(root: &Path, create: bool) -> io::Result<Option<PathBuf>> {
    if !metadata(root)?.is_some_and(|m| m.is_dir()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let root = root.canonicalize()?;
    let dir = plugins_dir(&root);
    for path in [&root.join(".plumo"), &dir] {
        if metadata(path)?.is_none() {
            if !create {
                return Ok(None);
            }
            fs::create_dir(path)?;
        }
        check_directory(path)?;
    }
    Ok(Some(dir))
}

fn check_directory(path: &Path) -> io::Result<()> {
    if metadata(path)?.is_some_and(|m| m.is_dir()) && path.canonicalize()? == path {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

fn read_small(path: &Path) -> io::Result<Option<Vec<u8>>> {
    const LIMIT: u64 = 32 * 1024;
    let Some(meta) = metadata(path)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

// The core scanner indexes by manifest.id, not directory name. Look for aliases
// without following another plugin's manifest.main or evaluating its source.
#[derive(Default)]
struct Inventory {
    files: BTreeMap<String, Option<Vec<u8>>>,
    aliases: Vec<String>,
    dir: PathBuf,
}

impl Inventory {
    fn read(root: &Path) -> io::Result<Self> {
        let mut inventory = Self::default();
        let Some(dir) = checked_dir(root, false)? else {
            return Ok(inventory);
        };
        for (index, item) in fs::read_dir(&dir)?.enumerate() {
            if index >= 256 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let path = item?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !metadata(&path)?.is_some_and(|m| m.is_dir()) {
                if PICKS.iter().any(|p| name.eq_ignore_ascii_case(p.id)) {
                    inventory.files.insert(name.to_ascii_lowercase(), None);
                }
                continue;
            }
            check_directory(&path)?;
            let manifest = read_small(&path.join("manifest.json"))?;
            if let Some(bytes) = &manifest
                && let Ok(m) = serde_json::from_slice::<PluginManifest>(bytes)
                && m.id != name
            {
                inventory.aliases.push(m.id);
            }
            if PICKS.iter().any(|p| p.id == name) {
                inventory.files.insert(name.into(), manifest);
            } else if PICKS.iter().any(|p| name.eq_ignore_ascii_case(p.id)) {
                inventory.aliases.push(name.to_ascii_lowercase());
            }
        }
        inventory.dir = dir;
        Ok(inventory)
    }

    fn status(&self, pkg: &Package, trust: &Trust) -> Status {
        let prior = trust.get(pkg.id);
        if self.aliases.iter().any(|id| id == pkg.id) {
            return Status::Duplicate;
        }
        let Some(manifest) = self.files.get(pkg.id) else {
            return if prior.is_some() {
                Status::PriorTrust
            } else {
                Status::Available
            };
        };
        if manifest.as_deref() != Some(pkg.manifest().as_bytes()) {
            return Status::Changed;
        }
        let path = self.dir.join(pkg.id);
        if check_directory(&path).is_err() {
            return Status::Blocked;
        }
        match read_small(&path.join("main.js")) {
            Ok(Some(bytes)) if bytes == pkg.source.as_bytes() => match prior {
                None => Status::Installed,
                Some(hash) if *hash == sha256_hex(&bytes) => Status::Enabled,
                Some(_) => Status::PriorTrust,
            },
            Ok(_) => Status::Changed,
            Err(_) => Status::Blocked,
        }
    }
}

pub(super) fn inspect(root: &Path, trust: &Trust, allowed: bool) -> Vec<Status> {
    if !allowed {
        return vec![Status::Protected; PICKS.len()];
    }
    match Inventory::read(root) {
        Ok(list) => PICKS.iter().map(|p| list.status(p, trust)).collect(),
        Err(_) => vec![Status::Blocked; PICKS.len()],
    }
}

fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    check_directory(dir)?;
    let mut file = File::create_new(dir.join(name))?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub(super) fn apply(
    root: &Path,
    trust: &mut Trust,
    allowed: bool,
    pkg: &Package,
    action: Action,
) -> io::Result<()> {
    if !allowed || !PICKS.iter().any(|pick| std::ptr::eq(pick, pkg)) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Revocation must also work when the installed copy has disappeared or changed.
    if action == Action::Revoke {
        trust.remove(pkg.id);
        return Ok(());
    }
    match (action, Inventory::read(root)?.status(pkg, trust)) {
        (Action::Install, Status::Available) => {
            let parent = checked_dir(root, true)?.ok_or(io::ErrorKind::NotFound)?;
            let dir = parent.join(pkg.id);
            fs::create_dir(&dir)?;
            // Publish the manifest last. Never clean up a directory someone else
            // may have populated during a failed write.
            write_new(&dir, "main.js", pkg.source.as_bytes())?;
            write_new(&dir, "manifest.json", pkg.manifest().as_bytes())?;
            if Inventory::read(root)?.status(pkg, trust) != Status::Installed {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        (Action::Enable, Status::Installed) => {
            trust.insert(pkg.id.into(), sha256_hex(pkg.source.as_bytes()));
        }
        _ => return Err(io::ErrorKind::AlreadyExists.into()),
    }
    Ok(())
}
