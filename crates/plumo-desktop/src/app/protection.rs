//! Local recovery records are never used as sync inputs. A restore creates a new
//! note, even when the original path has disappeared.
use super::*;
use plumo_core::local_vault::{encrypt_local_bytes, is_encrypted_bytes};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    time::{SystemTime, UNIX_EPOCH},
};
mod panel;
mod storage;
pub(super) use panel::Panel;
use storage::backup;

fn stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

pub(super) fn write_key(
    mode: LocalSecurityMode,
    key: Option<&[u8; 32]>,
) -> Result<Option<&[u8; 32]>, String> {
    match mode {
        LocalSecurityMode::Plaintext => Ok(None),
        _ => key
            .map(Some)
            .ok_or_else(|| "请先解锁本地笔记库".to_string()),
    }
}

fn payload(text: &str, key: Option<&[u8; 32]>) -> Vec<u8> {
    match key {
        Some(k) => encrypt_local_bytes(k, text.as_bytes()),
        None => text.as_bytes().to_vec(),
    }
}

fn new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result {
        let _ = fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}

pub(crate) fn replace(
    path: &Path,
    bytes: &[u8],
    check: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let temp = path.with_file_name(format!(".plumo-{}-{}.tmp", std::process::id(), stamp()));
    new_file(&temp, bytes)?;
    let result = (|| {
        if let Ok(meta) = fs::symlink_metadata(path) {
            if !meta.is_file() || meta.permissions().readonly() {
                return Err("不是可写的常规文件".into());
            }
            fs::set_permissions(&temp, meta.permissions()).map_err(|e| e.to_string())?;
        }
        check()?;
        fs::rename(&temp, path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn directory(root: &Path, name: &str) -> Result<PathBuf, String> {
    let base = root.canonicalize().map_err(|e| e.to_string())?;
    let mut dir = base.clone();
    for part in [".plumo", name] {
        dir.push(part);
        if let Err(e) = fs::create_dir(&dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.to_string());
        }
        if !fs::symlink_metadata(&dir)
            .map_err(|e| e.to_string())?
            .is_dir()
            || !dir
                .canonicalize()
                .map_err(|e| e.to_string())?
                .starts_with(&base)
        {
            return Err("恢复目录不可用".into());
        }
    }
    Ok(dir)
}

#[derive(Serialize, Deserialize, Debug)]
struct Snapshot {
    relative: String,
    text: String,
}

fn id_for(path: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

pub(super) fn archive(
    root: &Path,
    path: &Path,
    text: &str,
    key: Option<&[u8; 32]>,
    kind: &str,
) -> Result<PathBuf, String> {
    let dir = directory(root, "recovery-v1")?;
    let relative = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    let prefix = format!("{kind}-{:016x}", id_for(&relative));
    static SESSION: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let sequence = if kind == "draft" {
        *SESSION.get_or_init(stamp)
    } else {
        stamp()
    };
    let name = format!("{prefix}-{sequence}.rec");
    let entry = dir.join(name);
    let data = serde_json::to_string(&Snapshot {
        relative,
        text: text.to_owned(),
    })
    .map_err(|e| e.to_string())?;
    replace(&entry, &payload(&data, key), || Ok(()))?;
    if kind == "history" {
        let mut files: Vec<_> = fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .filter(|e| {
                e.file_name().to_string_lossy().starts_with(&prefix)
                    && e.path().extension().is_some_and(|v| v == "rec")
            })
            .map(|e| e.path())
            .collect();
        files.sort();
        for old in files.iter().rev().skip(40) {
            let _ = fs::remove_file(old);
        }
    }
    Ok(entry)
}

fn snapshot(path: &Path, key: Option<&[u8; 32]>) -> Result<Snapshot, String> {
    serde_json::from_str(&read_note_with_key(path, key)?).map_err(|e| e.to_string())
}

pub(super) fn guarded_save(
    root: &Path,
    path: &Path,
    expected: &str,
    text: &str,
    key: Option<&[u8; 32]>,
) -> Result<(), String> {
    let check = || {
        let disk = read_note_with_key(path, key)?;
        if disk != expected && disk != text {
            return Err("文件已在外部修改，未覆盖磁盘版本".to_owned());
        }
        Ok(())
    };
    let draft = archive(root, path, text, key, "draft")?;
    let result = (|| {
        check()?;
        if text != expected {
            archive(root, path, expected, key, "history")?;
        }
        replace(path, &payload(text, key), check)
    })();
    match result {
        Ok(()) => {
            let _ = fs::remove_file(draft);
            Ok(())
        }
        Err(err) => Err(format!("{err}。编辑内容已保存到恢复面板的草稿中")),
    }
}

pub(super) fn archive_deleted(
    root: &Path,
    path: &Path,
    key: Option<&[u8; 32]>,
    trash: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let text = read_note_with_key(path, key)?;
    let entry = archive(root, path, &text, key, "deleted")?;
    let result = (|| {
        if read_note_with_key(path, key)? != text {
            return Err("删除前检测到外部改动，操作已取消".into());
        }
        trash(path).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(entry);
    }
    result
}

fn recover(root: &Path, record: &Path, key: Option<&[u8; 32]>) -> Result<PathBuf, String> {
    let data = snapshot(record, key)?;
    let stem = Path::new(&data.relative)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Note");
    let stem: String = stem
        .chars()
        .filter(|c| c.is_alphanumeric() || " -_".contains(*c))
        .take(60)
        .collect();
    let copy = root.join(format!("{stem} (recovered {}).md", stamp()));
    new_file(&copy, &payload(&data.text, key))?;
    Ok(copy)
}

#[derive(Default)]
struct Usage {
    bytes: u64,
    videos: u64,
    files: usize,
}

fn walk(
    root: &Path,
    visit: &mut impl FnMut(&Path, u64) -> Result<(), String>,
) -> Result<(), String> {
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let ty = entry.file_type().map_err(|e| e.to_string())?;
        if ty.is_dir() {
            walk(&entry.path(), visit)?;
        } else if ty.is_file() {
            visit(
                &entry.path(),
                entry.metadata().map_err(|e| e.to_string())?.len(),
            )?;
        }
    }
    Ok(())
}

fn usage(root: &Path) -> Result<Usage, String> {
    let mut info = Usage::default();
    walk(root, &mut |path, len| {
        info.bytes += len;
        info.files += 1;
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if matches!(
            ext.as_str(),
            "mp4" | "mkv" | "webm" | "avi" | "mov" | "m4v" | "wmv" | "flv"
        ) {
            info.videos += len;
        }
        Ok(())
    })?;
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("plumo-safe-{}-{}", std::process::id(), stamp()));
            fs::create_dir_all(dir.join("notes")).unwrap();
            Self(dir)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn external_changes_and_deletes_leave_recoverable_drafts() {
        let f = Fixture::new();
        let root = f.0.join("notes");
        let p = root.join("a.md");
        fs::write(&p, "remote").unwrap();
        assert!(guarded_save(&root, &p, "old", "mine", None).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "remote");
        fs::remove_file(&p).unwrap();
        assert!(guarded_save(&root, &p, "old", "new draft", None).is_err());
        assert!(!p.exists());
        let draft = fs::read_dir(directory(&root, "recovery-v1").unwrap())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let copy = recover(&root, &draft, None).unwrap();
        assert_eq!(fs::read_to_string(copy).unwrap(), "new draft");
    }
    #[test]
    fn encrypted_history_trash_and_collision_safe_restore() {
        let f = Fixture::new();
        let root = f.0.join("notes");
        let p = root.join("a.md");
        let key = Some(&[12u8; 32]);
        assert!(write_key(LocalSecurityMode::PasswordLocked, None).is_err());
        fs::write(&p, payload("first", key)).unwrap();
        guarded_save(&root, &p, "first", "second", key).unwrap();
        assert!(archive_deleted(&root, &p, key, |_| Err(std::io::Error::other("busy"))).is_err());
        assert_eq!(read_note_with_key(&p, key).unwrap(), "second");
        archive_deleted(&root, &p, key, |p| fs::remove_file(p)).unwrap();
        fs::write(&p, payload("replacement", key)).unwrap();
        let mut found = Vec::new();
        for entry in fs::read_dir(directory(&root, "recovery-v1").unwrap()).unwrap() {
            let entry = entry.unwrap().path();
            assert!(is_encrypted_bytes(&fs::read(&entry).unwrap()));
            assert!(snapshot(&entry, None).is_err());
            let copy = recover(&root, &entry, key).unwrap();
            found.push(read_note_with_key(&copy, key).unwrap());
        }
        found.sort();
        assert_eq!(found, ["first", "second"]);
        assert_eq!(read_note_with_key(&p, key).unwrap(), "replacement");
    }
    #[test]
    fn rekey_rolls_back_on_config_failure_and_preserves_empty_notes() {
        let f = Fixture::new();
        let root = f.0.join("notes");
        let note = root.join("empty.md");
        fs::write(&note, "").unwrap();
        let record = archive(&root, &note, "remember", None, "history").unwrap();
        let marks = root.join(".plumo/library.json");
        fs::write(&marks, "{}").unwrap();
        let a = Some(&[2; 32]);
        let b = Some(&[3; 32]);
        storage::convert(&root, None, a, || Ok(())).unwrap();
        for item in [&note, &marks, &record] {
            assert!(is_encrypted_bytes(&fs::read(item).unwrap()));
        }
        assert!(storage::convert(&root, a, b, || Err("config".into())).is_err());
        assert_eq!(read_note_with_key(&note, a).unwrap(), "");
        assert_eq!(snapshot(&record, a).unwrap().text, "remember");
        assert!(storage::convert(&root, b, None, || Ok(())).is_err());
        storage::convert(&root, a, b, || Ok(())).unwrap();
        assert_eq!(snapshot(&record, b).unwrap().text, "remember");
        assert_eq!(read_note_with_key(&marks, b).unwrap(), "{}");
    }
    #[test]
    fn encrypted_backup_authenticates_video_and_restores_a_copy() {
        let f = Fixture::new();
        let root = f.0.join("notes");
        let dest = f.0.join("copies");
        fs::create_dir(&dest).unwrap();
        let key = Some(&[1; 32]);
        let clip = vec![42; 1_100_000];
        fs::write(root.join("test.md"), payload("saved", key)).unwrap();
        fs::write(root.join("clip.mp4"), &clip).unwrap();
        let copy = backup(&root, &dest, key).unwrap();
        assert_ne!(fs::read(copy.join("clip.mp4")).unwrap(), clip);
        let restored = storage::restore(&copy, key).unwrap();
        assert_eq!(
            read_note_with_key(&restored.join("test.md"), key).unwrap(),
            "saved"
        );
        assert_eq!(fs::read(restored.join("clip.mp4")).unwrap(), clip);
        assert!(storage::restore(&copy, Some(&[2; 32])).is_err());
        fs::write(copy.join("clip.mp4"), "truncated").unwrap();
        assert!(storage::restore(&copy, key).is_err());
    }
    #[test]
    fn backup_excludes_private_metadata_and_rejects_overlap() {
        let f = Fixture::new();
        let root = f.0.join("notes");
        let dest = f.0.join("copies");
        fs::create_dir(&dest).unwrap();
        fs::write(root.join("test.md"), "saved").unwrap();
        fs::write(root.join("clip.mp4"), "video").unwrap();
        directory(&root, "recovery-v1").unwrap();
        assert!(backup(&root, &root, None).is_err());
        assert!(backup(&root, &dest, Some(&[1; 32])).is_err());
        let copy = backup(&root, &dest, None).unwrap();
        assert_eq!(fs::read_to_string(copy.join("test.md")).unwrap(), "saved");
        assert!(!copy.join(".plumo").exists());
        assert_eq!(usage(&copy).unwrap().videos, 5);
    }
}

// Install the new rule before moving the file. Keep the old rule so a
// previously excluded remote copy is not pulled back into the vault.
pub(super) fn rename_with_policy(
    vault: &mut Vault,
    path: &Path,
    name: &str,
) -> Result<PathBuf, String> {
    use plumo_core::sync::AttachmentPolicy;
    let name = name.trim();
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
        return Err("请使用非隐藏的笔记文件名".into());
    }
    let target = if plumo_core::vault::is_markdown(Path::new(name)) {
        path.with_file_name(name)
    } else {
        path.with_file_name(format!("{name}.md"))
    };
    let relative = |p: &Path| {
        p.strip_prefix(&vault.root)
            .ok()
            .and_then(Path::to_str)
            .map(|s| s.replace('\\', "/"))
            .ok_or("笔记路径不可用")
    };
    let old = relative(path)?;
    let new = relative(&target)?;
    let before = AttachmentPolicy::load(&vault.root)?;
    let mode = before.notes.get(&old);
    let existing = before.notes.get(&new);
    if existing.is_some() && existing != mode {
        return Err("目标文件名已有不同的同步规则，请换一个名称".into());
    }
    let changed = mode.is_some() && existing.is_none();
    if let Some(rule) = mode
        && changed
    {
        let mut next = before.clone();
        next.notes.insert(new, rule.clone());
        next.save(&vault.root)?;
    }
    match vault.rename_note(path, name) {
        Ok(p) => Ok(p),
        Err(e) => {
            if changed {
                before.save(&vault.root)?;
            }
            Err(e.to_string())
        }
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use plumo_core::sync::AttachmentPolicy;

    #[test]
    fn rename_keeps_exclusions_and_rekey_covers_long_extension() {
        let root =
            std::env::temp_dir().join(format!("plumo-rename-{}-{}", std::process::id(), stamp()));
        fs::create_dir(&root).unwrap();
        let note = root.join("old.md");
        fs::write(&note, "private").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        let mut policy = AttachmentPolicy::default();
        policy.notes.insert("old.md".into(), "local".into());
        policy.notes.insert("public.md".into(), "all".into());
        policy.save(&root).unwrap();
        assert!(rename_with_policy(&mut vault, &note, "public").is_err());
        assert!(note.exists());
        let renamed = rename_with_policy(&mut vault, &note, "new.markdown").unwrap();
        assert_eq!(
            AttachmentPolicy::load(&root).unwrap().notes["new.markdown"],
            "local"
        );
        storage::convert(&root, None, Some(&[7; 32]), || Ok(())).unwrap();
        assert!(is_encrypted_bytes(&fs::read(renamed).unwrap()));
        fs::remove_dir_all(root).unwrap();
    }
}
