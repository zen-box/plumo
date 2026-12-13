//! Local key conversion and offline backup. Never publish a partially written tree.
use super::*;
use plumo_core::local_vault::decrypt_local_bytes;
use std::{collections::BTreeMap, io::Read};

type Key<'a> = Option<&'a [u8; 32]>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
use plumo_core::vault::is_markdown as note;

impl Workspace {
    pub(crate) fn convert_local_storage(
        &mut self,
        next: AppState,
        key: Option<[u8; 32]>,
    ) -> Result<(), String> {
        let old = write_key(
            self.app_state.local_security_mode,
            self.local_unlock_key.as_ref(),
        )?;
        convert(&self.vault.root, old, key.as_ref(), || next.try_save())?;
        self.app_state = next;
        self.local_unlock_key = key;
        self.library_view = Default::default();
        self.record_recent();
        self.protection = Panel::default();
        Ok(())
    }
}

// Keep the old files until the new key configuration has been persisted.
pub(super) fn convert(
    root: &Path,
    old: Key,
    new: Key,
    commit: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let dir = directory(root, "recovery-v1")?;
    let mut paths = Vec::new();
    walk(root, &mut |path, _| {
        if note(path)
            && !path
                .strip_prefix(root)
                .map_err(err)?
                .iter()
                .any(|part| part == "node_modules")
        {
            paths.push(path.to_owned());
        }
        Ok(())
    })?;
    for item in fs::read_dir(dir).map_err(err)? {
        let p = item.map_err(err)?.path();
        if p.extension().is_some_and(|s| s == "rec") {
            paths.push(p);
        }
    }
    let marks = root.join(".plumo/library.json");
    if marks.try_exists().map_err(err)? {
        paths.push(marks);
    }
    let mut originals = Vec::new();
    let result = (|| {
        for path in paths {
            let meta = fs::symlink_metadata(&path).map_err(err)?;
            if !meta.is_file() || meta.permissions().readonly() {
                return Err(format!("无法转换 {}", path.display()));
            }
            let bytes = fs::read(&path).map_err(err)?;
            let plain = if is_encrypted_bytes(&bytes) {
                let pt = decrypt_local_bytes(old.ok_or("无法转换：缺少原密钥")?, &bytes)?;
                if new == old {
                    continue;
                }
                pt
            } else if new.is_none() {
                continue;
            } else {
                bytes.clone()
            };
            let converted = match new {
                Some(key) => encrypt_local_bytes(key, &plain),
                None => plain,
            };
            let rollback = path.with_file_name(format!(
                ".plumo-rollback-{}-{}",
                stamp(),
                path.file_name().unwrap().to_string_lossy()
            ));
            new_file(&rollback, &bytes)?;
            let result = replace(&path, &converted, || {
                if fs::read(&path).map_err(err)? != bytes {
                    return Err("转换时文件发生变化".into());
                }
                Ok(())
            });
            if let Err(e) = result {
                let _ = fs::remove_file(&rollback);
                return Err(e);
            }
            originals.push((path, rollback));
        }
        commit()
    })();
    let mut failures = Vec::new();
    for (path, rollback) in originals.into_iter().rev() {
        let cleanup = if result.is_err() {
            fs::rename(&rollback, &path)
        } else {
            fs::remove_file(&rollback)
        };
        if cleanup.is_err() {
            failures.push(rollback.display().to_string());
        }
    }
    if result.is_err() && !failures.is_empty() {
        return Err(format!(
            "回滚不完整，请保留原始文件：{}",
            failures.join("; ")
        ));
    }
    result
}

const MANIFEST: &str = ".plumo-backup-v1";
const BLOCK: usize = 1024 * 1024;
#[derive(Serialize, Deserialize)]
struct Manifest {
    id: String,
    files: BTreeMap<PathBuf, u64>,
}
fn inventory(root: &Path) -> Result<BTreeMap<PathBuf, (u64, SystemTime)>, String> {
    let mut files = BTreeMap::new();
    walk(root, &mut |path, len| {
        let modified = fs::metadata(path).and_then(|m| m.modified()).map_err(err)?;
        files.insert(
            path.strip_prefix(root).map_err(err)?.to_owned(),
            (len, modified),
        );
        Ok(())
    })?;
    Ok(files)
}

fn publish(
    target: &Path,
    name: &str,
    build: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let id = stamp();
    let partial = target.join(format!(".plumo-partial-{id}"));
    let final_path = target.join(format!("{name}-{id}"));
    fs::create_dir(&partial).map_err(err)?;
    let result = build(&partial).and_then(|_| fs::rename(&partial, &final_path).map_err(err));
    if result.is_err() {
        let _ = fs::remove_dir_all(&partial);
    }
    result.map(|_| final_path)
}

// Bind each authenticated block to a snapshot, relative path and byte offset.
fn stream(
    src: &Path,
    out: &Path,
    relative: &Path,
    manifest: &Manifest,
    key: Key,
    restore: bool,
) -> Result<(), String> {
    let len = manifest.files[relative];
    let mut input = fs::File::open(src).map_err(err)?;
    fs::create_dir_all(out.parent().unwrap()).map_err(err)?;
    let mut output = fs::File::create_new(out).map_err(err)?;
    let mut pos = 0;
    while pos < len {
        let take = (len - pos).min(BLOCK as u64) as usize;
        let header = serde_json::to_vec(&(&manifest.id, relative, pos, len)).map_err(err)?;
        let data = if let Some(k) = key {
            if restore {
                let mut encrypted = vec![
                    0;
                    take + header.len()
                        + plumo_core::local_vault::LOCAL_ENC_MAGIC.len()
                        + 12
                        + 16
                ];
                input.read_exact(&mut encrypted).map_err(err)?;
                if !is_encrypted_bytes(&encrypted) {
                    return Err("无效的备份数据".into());
                }
                let plain = decrypt_local_bytes(k, &encrypted)?;
                plain
                    .strip_prefix(header.as_slice())
                    .ok_or("备份分块不匹配")?
                    .to_vec()
            } else {
                let start = header.len();
                let mut block = header;
                block.resize(start + take, 0);
                input.read_exact(&mut block[start..]).map_err(err)?;
                encrypt_local_bytes(k, &block)
            }
        } else {
            let mut block = vec![0; take];
            input.read_exact(&mut block).map_err(err)?;
            block
        };
        output.write_all(&data).map_err(err)?;
        pos += take as u64;
    }
    if input.read(&mut [0]).map_err(err)? != 0 {
        return Err("备份文件大小不匹配".into());
    }
    output.sync_all().map_err(err)
}

pub(super) fn backup(root: &Path, target: &Path, key: Key) -> Result<PathBuf, String> {
    let source = root.canonicalize().map_err(err)?;
    let dest = target.canonicalize().map_err(err)?;
    if dest.starts_with(&source) || source.starts_with(&dest) {
        return Err("备份目录和笔记库不能重叠".into());
    }
    let before = inventory(&source)?;
    let manifest = Manifest {
        id: stamp().to_string(),
        files: before
            .iter()
            .map(|(p, (size, _))| (p.clone(), *size))
            .collect(),
    };
    publish(&dest, "Plumo", |partial| {
        for rel in manifest.files.keys() {
            let path = source.join(rel);
            if let Some(k) = key
                && note(rel)
                && manifest.files[rel] != 0
            {
                let bytes = fs::read(&path).map_err(err)?;
                if !is_encrypted_bytes(&bytes) {
                    return Err(format!("已停止备份，检测到未加密笔记：{}", rel.display()));
                }
                decrypt_local_bytes(k, &bytes)?;
            }
            stream(&path, &partial.join(rel), rel, &manifest, key, false)?;
        }
        if before != inventory(&source)? {
            return Err("备份期间笔记库发生变化，请重试".into());
        }
        let json = serde_json::to_string(&manifest).map_err(err)?;
        new_file(&partial.join(MANIFEST), &payload(&json, key))
    })
}

pub(super) fn restore(folder: &Path, key: Key) -> Result<PathBuf, String> {
    let source = folder.canonicalize().map_err(err)?;
    let raw = fs::read(source.join(MANIFEST)).map_err(err)?;
    if is_encrypted_bytes(&raw) != key.is_some() {
        return Err("请使用备份时的本地加密设置恢复".into());
    }
    let data = if let Some(k) = key {
        decrypt_local_bytes(k, &raw)?
    } else {
        raw
    };
    let manifest: Manifest = serde_json::from_slice(&data).map_err(err)?;
    // Only use paths from a fresh filesystem walk, not arbitrary manifest paths.
    let actual = inventory(&source)?;
    if !actual.keys().eq(manifest.files.keys()) {
        return Err("备份文件清单不匹配".into());
    }
    publish(
        source.parent().ok_or("无法定位恢复目录")?,
        "Plumo-Restored",
        |partial| {
            for rel in actual.keys() {
                stream(
                    &source.join(rel),
                    &partial.join(rel),
                    rel,
                    &manifest,
                    key,
                    true,
                )?;
            }
            Ok(())
        },
    )
}
