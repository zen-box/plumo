//! Multi-device sync over a dumb object store (spec §6.5–6.6).
//!
//! Every device appends signed, encrypted change batches to its own log
//! (`devices/<id>/log/<seq>`) and publishes its newest sequence number in
//! `heads/<id>`. No device ever rewrites another device's files, so no locks
//! are needed. File contents live in packs (small files, up to 8 MiB per
//! pack), single blobs, or 8 MiB chunks for files above 8 MiB.
//!
//! Each file version carries a version vector, so every device can tell a
//! newer version from a concurrent one, whatever order the logs arrive in.
//! Concurrent versions are settled the same way on every device: an edit
//! beats a deletion, otherwise the newest stamp wins, and every other
//! version is kept as a conflict copy with a deterministic name. A file
//! that is being edited locally is never overwritten. Files deleted by
//! another device go to `.plumo/trash/` for 30 days.
//!
//! The sync record ([`LocalSyncState`]) is bound to one local vault folder,
//! and a run that would delete most files stops and asks first.

pub(crate) mod backend;
pub(crate) mod keys;
mod policy;
pub(crate) mod util;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signature, Signer, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use backend::{
    GitHubBackend, LocalFolderBackend, ObjectMeta, S3Backend, StorageBackend, SyncBackendConfig,
    WebDavBackend, check_key,
};
pub use keys::{
    Keyring, MemberInfo, RegisteredDevice, RevokedDevice, TrustedSigner, VAULT_FORMAT,
    VaultManifest, init_encrypted_vault, list_registered_devices, read_manifest,
    regenerate_recovery_key, revoke_device_and_rotate_key, set_passphrase, unlock_with_passphrase,
    unlock_with_recovery_key,
};
pub use policy::{AttachmentPolicy, set_default_attachment_policy};
use policy::{Selection, is_note};

use crate::{
    crypto::{DeviceKeypair, VaultKey, hex_encode, object_generation},
    local_vault::{LOCAL_ENC_MAGIC, decrypt_local_bytes, encrypt_local_bytes, is_encrypted_bytes},
};
use util::{
    compact_utc, now_ms, parse_compact_utc, random_hex, safe_segment, sha256_hex, valid_device_id,
    write_atomic,
};

/// Packs are closed once they reach this size.
const PACK_MAX: usize = 8 << 20;
/// Encrypted objects smaller than this go into packs, larger ones into blobs.
const PACK_OBJECT_MAX: usize = 1 << 20;
/// Files above this size are split into chunks of this size.
const CHUNK_SIZE: usize = 8 << 20;
/// At most this many changes per log batch.
const BATCH_MAX_ENTRIES: usize = 2000;
/// Plain mode holds whole files in memory; larger ones are skipped.
const PLAIN_MAX_FILE: u64 = 512 << 20;
const DAY_MS: u64 = 86_400_000;
const TRASH_KEEP_MS: u64 = 30 * DAY_MS;
const TOMBSTONE_KEEP_MS: u64 = 60 * DAY_MS;
const GC_GRACE_MS: u64 = 30 * DAY_MS;
const PAIRING_KEEP_MS: u64 = DAY_MS;
/// A run that deletes more than this many files, and more than half of
/// them, needs confirmation.
const MASS_DELETE_MIN: usize = 20;
const MAX_WARNINGS: usize = 50;
const STATE_FORMAT: u8 = 2;
const LOG_SIG_CONTEXT: &[u8] = b"plumo-log-v2\n";
const TRASH_DIR: &str = ".plumo/trash";
const SCRATCH_DIR: &str = ".plumo/sync";
const MASS_DELETE_PREFIX: &str = "同步已暂停：检测到大量删除";
const VAULT_MISMATCH_PREFIX: &str = "同步已暂停：同步记录属于另一个笔记库";

// ---------------------------------------------------------------------------
// Remote records

/// Which version of a file each device has seen: device id → log sequence.
pub type VersionVector = BTreeMap<String, u64>;

/// Where a version's encrypted content lives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectLoc {
    /// Keyed content id (packs and single blobs), or the plaintext SHA-256
    /// for chunked files.
    pub object_id: String,
    /// Set when the object sits in `packs/<pack_id>` at `offset..offset + len`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_id: Option<String>,
    #[serde(default)]
    pub offset: u64,
    #[serde(default)]
    pub len: u64,
    /// Files above 8 MiB: the content ids of their 8 MiB chunks, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chunks: Vec<String>,
}

/// One file change in a device's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub rel_path: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<ObjectLoc>,
    /// Stamp in Unix ms (never lower than the version it replaces); only
    /// used to order concurrent versions.
    pub mtime_ms: u64,
    pub device_id: String,
    pub seq: u64,
    /// SHA-256 of the plaintext ("" for deletions).
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub vv: VersionVector,
}

/// `heads/<device>`: the device's newest complete log batch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadInfo {
    pub seq: u64,
    pub updated_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct BatchPayload {
    vault_id: String,
    device_id: String,
    seq: u64,
    entries: Vec<LogEntry>,
}

/// A log batch: the payload JSON and its Ed25519 signature by the device.
#[derive(Serialize, Deserialize)]
struct SignedBatch {
    payload: String,
    sig_b64: String,
}

// ---------------------------------------------------------------------------
// Local records

/// The last synced version of one path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KnownFile {
    pub hash: String,
    pub deleted: bool,
    pub stamp: u64,
    pub device_id: String,
    pub vv: VersionVector,
    /// Last remote size, including when the local file has since disappeared.
    pub size: u64,
    /// Plain mode: fingerprint of the remote copy at the last sync.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_fp: Option<String>,
}

/// Cached hash of a local file, valid while size and mtime stay the same.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatEntry {
    pub size: u64,
    pub mtime_ns: u64,
    pub hash: String,
}

/// What this device knows about one sync location. Persist it after every
/// run, also when the run failed: everything in it is committed only after
/// the matching remote or local change has been made.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalSyncState {
    pub format: u8,
    pub vault_id: String,
    pub device_id: String,
    /// The local vault folder this record belongs to.
    pub vault_root: Option<PathBuf>,
    /// [`SyncBackendConfig::location_id`] of the backend.
    pub location: String,
    /// `"e2ee"` or `"plain"`.
    pub mode: String,
    pub local_seq: u64,
    /// Device → last log batch applied here.
    pub remote_heads: BTreeMap<String, u64>,
    /// Device → fingerprint of its head file when it was last fully read.
    pub head_fps: BTreeMap<String, String>,
    pub files: BTreeMap<String, KnownFile>,
    pub stat_cache: BTreeMap<String, StatEntry>,
    /// E2EE paths paused by the local policy and their remote sizes. Their
    /// logs must be reconsidered even if no device head has changed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_paths: BTreeMap<String, u64>,
    pub trusted_signers: BTreeMap<String, TrustedSigner>,
    pub members_gen: u32,
    /// Set by the user to let the next run delete many files.
    pub allow_mass_delete: bool,
    pub last_trash_purge_ms: u64,
}

impl LocalSyncState {
    /// Forgets what was synced, keeping the vault folder binding.
    pub fn reset_progress(&mut self) {
        let vault_root = self.vault_root.take();
        *self = Self {
            vault_root,
            ..Self::default()
        };
    }

    /// Starts over for a newly created or unlocked remote vault.
    pub fn start_vault(&mut self, vault_id: &str) {
        self.reset_progress();
        self.vault_id = vault_id.to_string();
    }

    /// Binds the record to another local vault folder. The next run merges
    /// that folder with the remote vault (nothing is deleted on either side).
    pub fn rebind(&mut self, root: &Path) {
        let vault_id = std::mem::take(&mut self.vault_id);
        *self = Self {
            vault_root: Some(normalize_root(root)),
            vault_id,
            ..Self::default()
        };
    }
}

/// The result of one sync run.
#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub uploaded: usize,
    pub downloaded: usize,
    pub conflicts: usize,
    /// Local files moved to `.plumo/trash/` because another device deleted them.
    pub deleted: usize,
    pub skipped: usize,
    /// A rotated vault key was picked up: persist the keyring.
    pub keys_changed: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GcReport {
    pub deleted_packs: usize,
    pub deleted_blobs: usize,
    pub deleted_sessions: usize,
    pub freed_bytes: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SyncOptions<'a> {
    /// Key of notes encrypted at rest on this device (`PLUMOENC` files).
    pub local_key: Option<&'a [u8; 32]>,
    /// [`SyncBackendConfig::location_id`] of the backend.
    pub location: &'a str,
}

/// The run stopped because it would delete many files; set
/// [`LocalSyncState::allow_mass_delete`] and run again to go ahead.
pub fn is_mass_delete_error(err: &str) -> bool {
    err.starts_with(MASS_DELETE_PREFIX)
}

/// The record belongs to another vault folder; [`LocalSyncState::rebind`]
/// switches it to the current one.
pub fn is_vault_mismatch_error(err: &str) -> bool {
    err.starts_with(VAULT_MISMATCH_PREFIX)
}

/// Writes, reads back and deletes a probe object. Returns the round trip in ms.
pub fn test_backend_connection(backend: &dyn StorageBackend) -> Result<u128, String> {
    let started = std::time::Instant::now();
    let key = format!("plumo-probe-{}.txt", random_hex(6));
    let payload = b"plumo-probe";
    backend.put(&key, payload)?;
    let got = backend.get(&key, None);
    let _ = backend.delete(&key);
    if got?.as_deref() != Some(payload.as_slice()) {
        return Err("连接测试失败：读回的内容与写入的不一致".into());
    }
    Ok(started.elapsed().as_millis())
}

/// The text of the recovery kit file offered after creating a vault.
pub fn format_recovery_kit(recovery_key: &str, vault_id: &str, backend_label: &str) -> String {
    format!(
        "============================================================\n\
         Plumo 端到端加密（E2EE）应急恢复包 / Emergency Recovery Kit\n\
         ============================================================\n\n\
         Vault ID   : {vault_id}\n\
         Storage    : {backend_label}\n\n\
         52 位恢复密钥 (Recovery Key):\n\
         {recovery_key}\n\n\
         【重要提示】\n\
         1. 请将本文件妥善保存到密码管理器、U 盘或打印存放。\n\
         2. 更换电脑或重装系统后，配置相同的云端存储并输入上方恢复密钥，\n\
            即可解密并拉回全部笔记与附件。\n\
         3. 如果在设置中同时配置了「主密码」，两者互为双保险。\n"
    )
}

fn head_key(device_id: &str) -> String {
    format!("heads/{device_id}")
}

fn log_key(device_id: &str, seq: u64) -> String {
    format!("devices/{device_id}/log/{seq:08}")
}

fn blob_key(id: &str) -> String {
    format!("blobs/{}/{id}", &id[..2])
}

pub(crate) fn read_head(
    backend: &dyn StorageBackend,
    keys: &Keyring,
    device_id: &str,
) -> Result<Option<HeadInfo>, String> {
    let Some(ct) = backend.get(&head_key(device_id), None)? else {
        return Ok(None);
    };
    let pt = keys.decrypt(&ct)?;
    serde_json::from_slice(&pt)
        .map(Some)
        .map_err(|e| format!("解析 heads/{device_id} 失败：{e}"))
}

// ---------------------------------------------------------------------------
// Paths

fn ignored_dir(rel: &str, name: &str) -> bool {
    matches!(name, ".git" | "node_modules")
        || rel == TRASH_DIR
        || rel.eq_ignore_ascii_case(SCRATCH_DIR)
}

fn ignored_file(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
        || name.starts_with("~$")
        || name.starts_with(".~lock.")
        || name.ends_with(".plumo-tmp")
        || name.ends_with(".plumo-sync-tmp")
}

/// A relative path this device can sync: safe on every platform, inside
/// the vault, and not ignored.
fn check_rel(rel: &str) -> bool {
    if rel.is_empty() || rel.len() > 1024 || !rel.split('/').all(safe_segment) {
        return false;
    }
    let segments: Vec<&str> = rel.split('/').collect();
    let (name, dirs) = segments.split_last().expect("non-empty");
    let mut prefix = String::new();
    for dir in dirs {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(dir);
        if ignored_dir(&prefix, dir) {
            return false;
        }
    }
    !ignored_file(name)
}

/// Notes are the files the app encrypts at rest (see `local_vault`).
fn encrypt_locally(rel: &str) -> bool {
    is_note(rel)
        && !rel
            .split('/')
            .any(|s| s.starts_with('.') || s == "node_modules")
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_pack_id(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `<device>-<seq>-<n>` → `(device, seq)`.
fn parse_pack_id(id: &str) -> Option<(&str, u64)> {
    let mut parts = id.rsplitn(3, '-');
    let _n = parts.next()?;
    let seq = parts.next()?.parse().ok()?;
    Some((parts.next()?, seq))
}

fn valid_loc(loc: &ObjectLoc) -> bool {
    match &loc.pack_id {
        Some(pack) => {
            valid_pack_id(pack)
                && loc.chunks.is_empty()
                && loc.len > 0
                && loc.len <= (2 * PACK_MAX) as u64
                && loc.offset.checked_add(loc.len).is_some()
        }
        None if !loc.chunks.is_empty() => loc.chunks.iter().all(|c| is_hex64(c)),
        None => is_hex64(&loc.object_id),
    }
}

fn valid_entry(e: &LogEntry) -> bool {
    check_rel(&e.rel_path)
        && if e.deleted {
            e.object.is_none()
        } else {
            is_hex64(&e.hash) && e.object.as_ref().is_some_and(valid_loc)
        }
}

fn split_name(rel: &str) -> (&str, &str) {
    rel.rsplit_once('/').unwrap_or(("", rel))
}

fn join_name(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// `dir/name.conflict-<device>-<YYYYMMDD-HHMMSS>.ext`, the same on every
/// device for the same losing version.
fn conflict_path(rel: &str, device_id: &str, stamp: u64) -> String {
    let (dir, name) = split_name(rel);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    };
    let device: String = device_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect();
    let tag = format!(".conflict-{device}-{}", compact_utc(stamp));
    let room = 255usize.saturating_sub(tag.len() + ext.map_or(0, |e| e.len() + 1));
    let mut stem = stem.to_string();
    while stem.len() > room {
        stem.pop();
    }
    let stem = stem.trim_end_matches(['.', ' ']);
    let file = match ext {
        Some(ext) => format!("{stem}{tag}.{ext}"),
        None => format!("{stem}{tag}"),
    };
    join_name(dir, &file)
}

fn with_suffix(rel: &str, suffix: &str) -> String {
    let (dir, name) = split_name(rel);
    let file = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}-{suffix}.{ext}"),
        _ => format!("{name}-{suffix}"),
    };
    join_name(dir, &file)
}

// ---------------------------------------------------------------------------
// Local files

#[derive(Debug, Clone)]
struct LocalFile {
    size: u64,
    mtime_ns: u64,
    hash: String,
}

impl LocalFile {
    fn status(&self) -> (&str, u64) {
        (&self.hash, self.mtime_ns / 1_000_000)
    }
}

type LocalMap = BTreeMap<String, LocalFile>;

fn normalize_root(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

fn display_path(path: &Path) -> String {
    let shown = path.display().to_string();
    shown
        .strip_prefix(r"\\?\")
        .map(str::to_string)
        .unwrap_or(shown)
}

fn check_root(root: &Path, backend: &dyn StorageBackend) -> Result<PathBuf, String> {
    let meta = fs::metadata(root).map_err(|e| format!("笔记库文件夹不可用：{e}"))?;
    if !meta.is_dir() {
        return Err("笔记库路径不是文件夹".into());
    }
    let root = normalize_root(root);
    if let Some(remote) = backend.local_root() {
        let remote = normalize_root(remote);
        if remote.starts_with(&root) || root.starts_with(&remote) {
            return Err("同步文件夹不能放在笔记库里面，也不能包含笔记库".into());
        }
    }
    Ok(root)
}

fn prepare_state(
    state: &mut LocalSyncState,
    root: &Path,
    device_id: &str,
    mode: &str,
    location: &str,
) -> Result<(), String> {
    if let Some(bound) = &state.vault_root
        && bound != root
    {
        return Err(format!(
            "{VAULT_MISMATCH_PREFIX}（{}），当前打开的是 {}。确认后可改为同步当前库，它会与云端内容合并",
            display_path(bound),
            display_path(root)
        ));
    }
    if state.format != STATE_FORMAT
        || state.mode != mode
        || state.location != location
        || state.device_id != device_id
    {
        // A fresh record (see `start_vault` / `rebind`) keeps its vault id.
        let keep_id = (state.mode.is_empty() || state.mode == mode)
            && (state.location.is_empty() || state.location == location);
        let vault_id = std::mem::take(&mut state.vault_id);
        state.reset_progress();
        if keep_id {
            state.vault_id = vault_id;
        }
        state.format = STATE_FORMAT;
        state.mode = mode.to_string();
        state.location = location.to_string();
        state.device_id = device_id.to_string();
    }
    state.vault_root = Some(root.to_path_buf());
    Ok(())
}

fn local_path(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    path.extend(rel.split('/'));
    path
}

fn stat_of(meta: &fs::Metadata) -> (u64, u64) {
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as u64);
    (meta.len(), mtime_ns)
}

fn read_full(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match reader.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn locked_note(path: &Path) -> String {
    format!(
        "{} 已在本机加密，请先解锁本地笔记再同步",
        display_path(path)
    )
}

/// SHA-256 and size of a file's plaintext (notes encrypted at rest are
/// decrypted first). `Ok(None)` when the file has disappeared.
fn file_digest(path: &Path, local_key: Option<&[u8; 32]>) -> Result<Option<(String, u64)>, String> {
    let fail = |e: io::Error| format!("读取 {} 失败：{e}", display_path(path));
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fail(e)),
    };
    let mut head = [0u8; 64];
    let n = read_full(&mut file, &mut head).map_err(fail)?;
    if head[..n].starts_with(LOCAL_ENC_MAGIC) {
        let mut raw = head[..n].to_vec();
        file.read_to_end(&mut raw).map_err(fail)?;
        if is_encrypted_bytes(&raw) {
            let key = local_key.ok_or_else(|| locked_note(path))?;
            let plain = decrypt_local_bytes(key, &raw)?;
            return Ok(Some((sha256_hex(&plain), plain.len() as u64)));
        }
        return Ok(Some((sha256_hex(&raw), raw.len() as u64)));
    }
    let mut hasher = Sha256::new();
    hasher.update(&head[..n]);
    let rest = io::copy(&mut file, &mut hasher).map_err(fail)?;
    Ok(Some((hex_encode(&hasher.finalize()), n as u64 + rest)))
}

/// A file's plaintext. `Ok(None)` when it has disappeared.
fn read_plain(path: &Path, local_key: Option<&[u8; 32]>) -> Result<Option<Vec<u8>>, String> {
    let raw = match fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取 {} 失败：{e}", display_path(path))),
    };
    if !is_encrypted_bytes(&raw) {
        return Ok(Some(raw));
    }
    let key = local_key.ok_or_else(|| locked_note(path))?;
    decrypt_local_bytes(key, &raw).map(Some)
}

/// Lists and hashes every syncable file. Any read error aborts the scan:
/// a partial scan would look like mass deletion.
fn scan_vault(
    root: &Path,
    cache: &mut BTreeMap<String, StatEntry>,
    local_key: Option<&[u8; 32]>,
    report: &mut SyncReport,
    selection: &Selection,
) -> Result<LocalMap, String> {
    let now_ns = now_ms().saturating_mul(1_000_000);
    let mut out = LocalMap::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let fail = |e: io::Error| format!("读取文件夹 {} 失败：{e}", display_path(&dir));
        for entry in fs::read_dir(&dir).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                report.skipped += 1;
                continue;
            };
            let rel = join_name(&prefix, name);
            let kind = entry.file_type().map_err(fail)?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if ignored_dir(&rel, name) {
                    continue;
                }
                if safe_segment(name) {
                    stack.push((entry.path(), rel));
                } else {
                    report.skipped += 1;
                }
                continue;
            }
            if !kind.is_file() || ignored_file(name) {
                continue;
            }
            if !safe_segment(name) || rel.len() > 1024 {
                report.skipped += 1;
                continue;
            }
            let (size, mtime_ns) = stat_of(&entry.metadata().map_err(fail)?);
            if !selection.needs_hash(&rel, size) {
                // Present but excluded: not a deletion, and not a valid cached hash.
                out.insert(
                    rel,
                    LocalFile {
                        size,
                        mtime_ns,
                        hash: String::new(),
                    },
                );
                continue;
            }
            // A file changed twice within one mtime tick keeps its mtime,
            // so very recent files are always hashed again.
            let cached = cache
                .get(&rel)
                .filter(|c| {
                    c.size == size
                        && c.mtime_ns == mtime_ns
                        && mtime_ns != 0
                        && now_ns.saturating_sub(mtime_ns) > 2_000_000_000
                })
                .map(|c| c.hash.clone());
            let hash = match cached {
                Some(hash) => hash,
                None => match file_digest(&entry.path(), local_key)? {
                    Some((hash, _)) => hash,
                    None => continue,
                },
            };
            out.insert(
                rel,
                LocalFile {
                    size,
                    mtime_ns,
                    hash,
                },
            );
        }
    }
    *cache = out
        .iter()
        .filter(|(_, f)| !f.hash.is_empty())
        .map(|(rel, f)| {
            (
                rel.clone(),
                StatEntry {
                    size: f.size,
                    mtime_ns: f.mtime_ns,
                    hash: f.hash.clone(),
                },
            )
        })
        .collect();
    Ok(out)
}

/// Why `rel` cannot be written or trashed: a symlink, a folder in its place,
/// or a file where a parent folder should be.
fn path_blocked(root: &Path, rel: &str) -> Option<String> {
    let mut path = root.to_path_buf();
    let segments: Vec<&str> = rel.split('/').collect();
    for (i, seg) in segments.iter().enumerate() {
        path.push(seg);
        let last = i + 1 == segments.len();
        match fs::symlink_metadata(&path) {
            Ok(m) if m.file_type().is_symlink() => {
                return Some(format!("{rel} 的路径上有符号链接"));
            }
            Ok(m) if last && m.is_dir() => return Some(format!("本地 {rel} 是文件夹")),
            Ok(m) if !last && !m.is_dir() => {
                return Some(format!("本地 {rel} 的上级路径是文件"));
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

fn ensure_parent(root: &Path, rel: &str) -> Result<(), String> {
    let path = local_path(root, rel);
    match path.parent() {
        Some(parent) => {
            fs::create_dir_all(parent).map_err(|e| format!("创建文件夹失败（{rel}）：{e}"))
        }
        None => Ok(()),
    }
}

fn write_local(
    root: &Path,
    rel: &str,
    data: &[u8],
    local_key: Option<&[u8; 32]>,
) -> Result<(), String> {
    ensure_parent(root, rel)?;
    let encrypted;
    let bytes = match local_key {
        Some(key) if encrypt_locally(rel) => {
            encrypted = encrypt_local_bytes(key, data);
            encrypted.as_slice()
        }
        _ => data,
    };
    write_atomic(&local_path(root, rel), bytes).map_err(|e| format!("写入 {rel} 失败：{e}"))
}

/// Moves a local file to `.plumo/trash/<batch>/<rel>`.
fn trash_local(root: &Path, rel: &str, batch: &str) -> Result<(), String> {
    let src = local_path(root, rel);
    let mut dst = local_path(root, TRASH_DIR);
    dst.push(batch);
    dst.extend(rel.split('/'));
    if dst.exists() {
        let name = dst
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        dst.set_file_name(with_suffix(&name, &random_hex(3)));
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建回收站失败：{e}"))?;
    }
    let moved = fs::rename(&src, &dst).or_else(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        fs::copy(&src, &dst).and_then(|_| fs::remove_file(&src))
    });
    moved.map_err(|e| format!("把 {rel} 移入回收站失败：{e}"))
}

/// Removes trash batches older than 30 days, at most once a day.
fn purge_trash(root: &Path, state: &mut LocalSyncState) {
    let now = now_ms();
    if now.saturating_sub(state.last_trash_purge_ms) < DAY_MS {
        return;
    }
    state.last_trash_purge_ms = now;
    let Ok(entries) = fs::read_dir(local_path(root, TRASH_DIR)) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .file_name()
            .to_str()
            .and_then(parse_compact_utc)
            .is_some_and(|t| now.saturating_sub(t) > TRASH_KEEP_MS);
        if old && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Removes download leftovers of interrupted runs.
fn clean_scratch(root: &Path) {
    let Ok(entries) = fs::read_dir(local_path(root, SCRATCH_DIR)) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().ends_with(".part") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn mass_delete_guard(allow: bool, count: usize, live: usize, side: &str) -> Result<(), String> {
    if !allow && count > MASS_DELETE_MIN && count * 2 > live {
        return Err(format!(
            "{MASS_DELETE_PREFIX}：{side}要删除 {count} 个文件（共 {live} 个）。如果确实要删除，请确认后再同步"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Batches

fn open_batch(
    keys: &Keyring,
    trusted: &BTreeMap<String, TrustedSigner>,
    vault_id: &str,
    device_id: &str,
    seq: u64,
    ct: &[u8],
) -> Result<Vec<LogEntry>, String> {
    let signer = trusted.get(device_id).ok_or("未知设备")?;
    if signer.max_seq.is_some_and(|max| seq > max) {
        return Err("该设备已被移除".into());
    }
    let pt = keys.decrypt(ct)?;
    let signed: SignedBatch = serde_json::from_slice(&pt).map_err(|e| format!("格式错误：{e}"))?;
    let public: [u8; 32] = B64
        .decode(&signer.ed25519_pub_b64)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or("设备公钥无效")?;
    let verifying = VerifyingKey::from_bytes(&public).map_err(|_| "设备公钥无效")?;
    let sig: [u8; 64] = B64
        .decode(&signed.sig_b64)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or("签名格式错误")?;
    let mut msg = Vec::with_capacity(LOG_SIG_CONTEXT.len() + signed.payload.len());
    msg.extend_from_slice(LOG_SIG_CONTEXT);
    msg.extend_from_slice(signed.payload.as_bytes());
    verifying
        .verify_strict(&msg, &Signature::from_bytes(&sig))
        .map_err(|_| "签名校验失败")?;
    let payload: BatchPayload =
        serde_json::from_str(&signed.payload).map_err(|e| format!("格式错误：{e}"))?;
    if payload.vault_id != vault_id || payload.device_id != device_id || payload.seq != seq {
        return Err("记录与库、设备或序号不符".into());
    }
    if payload
        .entries
        .iter()
        .any(|e| e.device_id != device_id || e.seq != seq || e.vv.get(device_id) != Some(&seq))
    {
        return Err("记录内容不一致".into());
    }
    Ok(payload.entries)
}

fn seal_batch(
    vk: &VaultKey,
    me: &DeviceKeypair,
    vault_id: &str,
    seq: u64,
    entries: Vec<LogEntry>,
) -> Result<Vec<u8>, String> {
    let payload = serde_json::to_string(&BatchPayload {
        vault_id: vault_id.to_string(),
        device_id: me.device_id.clone(),
        seq,
        entries,
    })
    .map_err(|e| e.to_string())?;
    let mut msg = Vec::with_capacity(LOG_SIG_CONTEXT.len() + payload.len());
    msg.extend_from_slice(LOG_SIG_CONTEXT);
    msg.extend_from_slice(payload.as_bytes());
    let sig = me.signing_key().map_err(|e| e.to_string())?.sign(&msg);
    let signed = serde_json::to_vec(&SignedBatch {
        payload,
        sig_b64: B64.encode(sig.to_bytes()),
    })
    .map_err(|e| e.to_string())?;
    Ok(vk.encrypt_object(&signed))
}

// ---------------------------------------------------------------------------
// Merging

/// `a` has seen everything `b` has.
fn vv_ge(a: &VersionVector, b: &VersionVector) -> bool {
    b.iter().all(|(d, s)| a.get(d).is_some_and(|x| x >= s))
}

struct Version<'a> {
    hash: &'a str,
    deleted: bool,
    stamp: u64,
    device: &'a str,
    vv: &'a VersionVector,
    /// `None` for the known version.
    entry: Option<&'a LogEntry>,
}

fn newest<'v, 'a: 'v>(versions: impl Iterator<Item = &'v Version<'a>>) -> Option<&'v Version<'a>> {
    versions.max_by(|a, b| a.rank().cmp(&b.rank()))
}

impl Version<'_> {
    /// Order among concurrent versions: edits before deletions, then stamp,
    /// then device id.
    fn rank(&self) -> (bool, u64, &str) {
        (!self.deleted, self.stamp, self.device)
    }
}

struct ConflictCopy {
    rel: String,
    hash: String,
    /// `None`: copy the local file.
    from: Option<LogEntry>,
}

#[derive(Default)]
struct Decision {
    /// Version to write at the path.
    write: Option<LogEntry>,
    /// Move the local file to the trash.
    trash: bool,
    copies: Vec<ConflictCopy>,
    known: KnownFile,
}

impl Decision {
    fn add_copy(
        &mut self,
        path: &str,
        device: &str,
        stamp: u64,
        hash: &str,
        from: Option<&LogEntry>,
    ) {
        if self.copies.iter().any(|c| c.hash == hash) {
            return;
        }
        self.copies.push(ConflictCopy {
            rel: conflict_path(path, device, stamp),
            hash: hash.to_string(),
            from: from.cloned(),
        });
    }

    fn sources(&self) -> impl Iterator<Item = &ObjectLoc> {
        self.write
            .iter()
            .chain(self.copies.iter().filter_map(|c| c.from.as_ref()))
            .filter_map(|e| e.object.as_ref())
    }

    fn sort_key(&self) -> (Option<&str>, u64) {
        self.sources()
            .next()
            .map_or((None, 0), |loc| (loc.pack_id.as_deref(), loc.offset))
    }
}

/// Settles one path given its known version, the new entries for it and
/// the local file `(hash, mtime_ms)`. `None` when nothing changes.
fn decide(
    path: &str,
    known: Option<&KnownFile>,
    entries: &[LogEntry],
    local: Option<(&str, u64)>,
    me: &str,
) -> Option<Decision> {
    let mut all = Vec::with_capacity(entries.len() + 1);
    if let Some(k) = known {
        all.push(Version {
            hash: &k.hash,
            deleted: k.deleted,
            stamp: k.stamp,
            device: &k.device_id,
            vv: &k.vv,
            entry: None,
        });
    }
    all.extend(entries.iter().map(|e| Version {
        hash: &e.hash,
        deleted: e.deleted,
        stamp: e.mtime_ms,
        device: &e.device_id,
        vv: &e.vv,
        entry: Some(e),
    }));
    // The versions nobody else has seen (equal vectors are the same version).
    let maximal: Vec<&Version> = all
        .iter()
        .enumerate()
        .filter(|&(i, v)| {
            !all.iter().enumerate().any(|(j, o)| {
                j != i
                    && (if o.vv == v.vv {
                        j < i
                    } else {
                        vv_ge(o.vv, v.vv)
                    })
            })
        })
        .map(|(_, v)| v)
        .collect();
    let incoming: Vec<&Version> = maximal
        .iter()
        .copied()
        .filter(|v| v.entry.is_some())
        .collect();
    let w_in = newest(incoming.iter().copied())?;
    let mut vv = VersionVector::new();
    for v in &maximal {
        for (device, seq) in v.vv {
            let slot = vv.entry(device.clone()).or_insert(0);
            *slot = (*slot).max(*seq);
        }
    }

    let mut d = Decision::default();
    let base = known.filter(|k| !k.deleted).map(|k| k.hash.as_str());
    let local_hash = local.map(|(h, _)| h);
    let target = if local_hash == base {
        // Unchanged here: take the winner, keep the others as copies.
        let w = newest(maximal.iter().copied()).expect("not empty");
        for v in &maximal {
            if !v.deleted && v.hash != w.hash {
                d.add_copy(path, v.device, v.stamp, v.hash, v.entry);
            }
        }
        if let Some(e) = w.entry {
            if w.deleted {
                d.trash = local.is_some();
            } else if local_hash != Some(w.hash) {
                d.write = Some(e.clone());
            }
        }
        w
    } else if let Some((lhash, lmtime)) = local {
        if known.is_none() {
            // A file this device never synced: the newer of the two wins.
            let local_wins =
                w_in.deleted || w_in.hash == lhash || (lmtime, me) > (w_in.stamp, w_in.device);
            let keep = if local_wins { lhash } else { w_in.hash };
            if !local_wins {
                d.add_copy(path, me, lmtime, lhash, None);
                d.write = w_in.entry.cloned();
            }
            for v in &incoming {
                if !v.deleted && v.hash != keep && v.hash != lhash {
                    d.add_copy(path, v.device, v.stamp, v.hash, v.entry);
                }
            }
        } else {
            // Edited here since the last sync: the local file stays, other
            // new versions become copies, and the edit is pushed next.
            for v in &incoming {
                if !v.deleted && v.hash != lhash && Some(v.hash) != base {
                    d.add_copy(path, v.device, v.stamp, v.hash, v.entry);
                }
            }
        }
        w_in
    } else {
        // Deleted here since the last sync: an edit elsewhere brings it back.
        match newest(incoming.iter().copied().filter(|v| !v.deleted)) {
            Some(w) => {
                d.write = w.entry.cloned();
                for v in &incoming {
                    if !v.deleted && v.hash != w.hash {
                        d.add_copy(path, v.device, v.stamp, v.hash, v.entry);
                    }
                }
                w
            }
            None => w_in,
        }
    };
    d.known = KnownFile {
        hash: target.hash.to_string(),
        size: target
            .entry
            .map_or_else(|| known.map_or(0, |k| k.size), |e| e.size),
        deleted: target.deleted,
        stamp: target.stamp,
        device_id: target.device.to_string(),
        vv,
        remote_fp: None,
    };
    Some(d)
}

// ---------------------------------------------------------------------------
// Transfers

/// Reads pack objects with one ranged GET per pack (or one full GET when
/// the backend has no ranges), keeping the last two packs.
struct Fetcher<'a> {
    backend: &'a dyn StorageBackend,
    spans: HashMap<String, (u64, u64)>,
    cache: Vec<(String, u64, Vec<u8>)>,
}

impl<'a> Fetcher<'a> {
    fn new(backend: &'a dyn StorageBackend) -> Self {
        Self {
            backend,
            spans: HashMap::new(),
            cache: Vec::new(),
        }
    }

    fn want(&mut self, loc: &ObjectLoc) {
        if let Some(pack) = &loc.pack_id {
            let (start, end) = (loc.offset, loc.offset + loc.len);
            let span = self.spans.entry(pack.clone()).or_insert((start, end));
            span.0 = span.0.min(start);
            span.1 = span.1.max(end);
        }
    }

    fn cached(&self, pack: &str, start: u64, end: u64) -> Option<Vec<u8>> {
        self.cache.iter().rev().find_map(|(p, base, bytes)| {
            (p == pack && *base <= start && end - base <= bytes.len() as u64)
                .then(|| bytes[(start - base) as usize..(end - base) as usize].to_vec())
        })
    }

    /// The encrypted object, or `None` when it is missing remotely.
    fn fetch(&mut self, loc: &ObjectLoc) -> Result<Option<Vec<u8>>, String> {
        let Some(pack) = &loc.pack_id else {
            return self.backend.get(&blob_key(&loc.object_id), None);
        };
        let (start, end) = (loc.offset, loc.offset + loc.len);
        if let Some(hit) = self.cached(pack, start, end) {
            return Ok(Some(hit));
        }
        let range = self.backend.supports_range().then(|| {
            let (s, e) = self
                .spans
                .get(pack)
                .copied()
                .filter(|&(s, e)| s <= start && e >= end)
                .unwrap_or((start, end));
            s..e
        });
        let base = range.as_ref().map_or(0, |r| r.start);
        let Some(bytes) = self.backend.get(&format!("packs/{pack}"), range)? else {
            return Ok(None);
        };
        if self.cache.len() >= 2 {
            self.cache.remove(0);
        }
        self.cache.push((pack.clone(), base, bytes));
        Ok(self.cached(pack, start, end))
    }
}

/// Collects small encrypted objects into `packs/<device>-<seq>-<n>`.
struct Packer {
    prefix: String,
    n: u32,
    buf: Vec<u8>,
    ids: HashMap<String, ObjectLoc>,
}

impl Packer {
    fn new(device_id: &str, seq: u64) -> Self {
        Self {
            prefix: format!("{device_id}-{seq:08}"),
            n: 0,
            buf: Vec::new(),
            ids: HashMap::new(),
        }
    }

    fn pack_id(&self) -> String {
        format!("{}-{:03}", self.prefix, self.n)
    }

    fn add(
        &mut self,
        backend: &dyn StorageBackend,
        id: &str,
        ct: &[u8],
    ) -> Result<ObjectLoc, String> {
        if let Some(loc) = self.ids.get(id) {
            return Ok(loc.clone());
        }
        if !self.buf.is_empty() && self.buf.len() + ct.len() > PACK_MAX {
            self.flush(backend)?;
        }
        let loc = ObjectLoc {
            object_id: id.to_string(),
            pack_id: Some(self.pack_id()),
            offset: self.buf.len() as u64,
            len: ct.len() as u64,
            chunks: Vec::new(),
        };
        self.buf.extend_from_slice(ct);
        self.ids.insert(id.to_string(), loc.clone());
        Ok(loc)
    }

    fn flush(&mut self, backend: &dyn StorageBackend) -> Result<(), String> {
        if self.buf.is_empty() {
            return Ok(());
        }
        backend.put(&format!("packs/{}", self.pack_id()), &self.buf)?;
        self.buf.clear();
        self.n += 1;
        Ok(())
    }
}

/// Downloaded content waiting to be put in place.
enum Staged {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// The content of one version, or why it is not available.
enum Fetched {
    Ready(Staged),
    /// Not in the remote store (yet): cloud drive folders can deliver a log
    /// before the pack it refers to, so the next run tries again.
    Missing,
    /// Unreadable or not matching its hash: skipped for good.
    Damaged,
}

/// What became of one path's decision.
enum Outcome {
    Done,
    Skipped,
    /// Content is missing: read the batches involved again next run.
    Retry,
}

fn discard(staged: Option<Staged>) {
    if let Some(Staged::File(tmp)) = staged {
        let _ = fs::remove_file(tmp);
    }
}

struct Uploaded {
    loc: ObjectLoc,
    hash: String,
    size: u64,
    stat: Option<StatEntry>,
}

// ---------------------------------------------------------------------------
// The E2EE engine

struct Engine<'a> {
    root: PathBuf,
    backend: &'a dyn StorageBackend,
    keys: &'a mut Keyring,
    me: &'a DeviceKeypair,
    state: &'a mut LocalSyncState,
    local_key: Option<&'a [u8; 32]>,
    report: SyncReport,
    trash_batch: String,
    trust_refreshed: bool,
    /// Lower-cased local path → local path, to avoid case-only collisions.
    folds: HashMap<String, String>,
    selection: Selection,
}

/// Runs one end-to-end encrypted sync: pull and merge the other devices'
/// changes, then push this device's. Persist `keys` and `state` afterwards,
/// also when it fails.
pub fn sync_vault(
    vault_root: &Path,
    backend: &dyn StorageBackend,
    keys: &mut Keyring,
    device: &DeviceKeypair,
    state: &mut LocalSyncState,
    opts: &SyncOptions,
) -> Result<SyncReport, String> {
    let root = check_root(vault_root, backend)?;
    let mut selection = Selection::load(&root)?;
    prepare_state(state, &root, &device.device_id, "e2ee", opts.location)?;
    let keys_changed = keys::refresh_keys(backend, keys, device, state)?;
    clean_scratch(&root);
    let mut report = SyncReport {
        keys_changed,
        ..SyncReport::default()
    };
    let mut local = scan_vault(
        &root,
        &mut state.stat_cache,
        opts.local_key,
        &mut report,
        &selection,
    )?;
    if !state.paused_paths.is_empty() {
        selection.index(&root, local.keys(), opts.local_key)?;
        // Re-merge resumed paths as new. A disappearance while excluded
        // must not be turned into a deletion on the other device.
        let before = state.paused_paths.len();
        state.paused_paths.retain(|path, size| {
            !selection.allows(path, (*size).max(local.get(path).map_or(0, |f| f.size)))
        });
        if before != state.paused_paths.len() {
            state.remote_heads.clear();
            state.head_fps.clear();
        }
    }
    let folds = local
        .keys()
        .map(|k| (k.to_lowercase(), k.clone()))
        .collect();
    let mut engine = Engine {
        root,
        backend,
        keys,
        me: device,
        state,
        local_key: opts.local_key,
        report,
        trash_batch: compact_utc(now_ms()),
        trust_refreshed: false,
        folds,
        selection,
    };
    engine.pull(&mut local)?;
    engine.push(&local)?;
    engine.finish();
    Ok(engine.report)
}

impl Engine<'_> {
    fn warn(&mut self, msg: String) {
        if self.report.warnings.len() < MAX_WARNINGS {
            self.report.warnings.push(msg);
        }
    }

    fn signer(&mut self, id: &str) -> Option<TrustedSigner> {
        if !self.state.trusted_signers.contains_key(id) && !self.trust_refreshed {
            self.trust_refreshed = true;
            if let Err(e) = keys::refresh_trust(self.backend, self.keys, self.me, self.state) {
                self.warn(format!("读取设备列表失败：{e}"));
            }
        }
        self.state.trusted_signers.get(id).cloned()
    }

    fn pull(&mut self, local: &mut LocalMap) -> Result<(), String> {
        let mut incoming: BTreeMap<String, Vec<LogEntry>> = BTreeMap::new();
        let mut progress = Vec::new();
        for meta in self.backend.list("heads")? {
            let Some(id) = meta
                .key
                .strip_prefix("heads/")
                .filter(|id| valid_device_id(id))
            else {
                continue;
            };
            let fp = meta.fingerprint();
            if fp.is_some() && self.state.head_fps.get(id) == fp.as_ref() {
                continue;
            }
            let head = match read_head(self.backend, self.keys, id) {
                Ok(Some(head)) => head,
                Ok(None) => continue,
                Err(e) => {
                    self.warn(format!("读取设备 {id} 的进度失败：{e}"));
                    continue;
                }
            };
            if id == self.me.device_id {
                self.state.local_seq = self.state.local_seq.max(head.seq);
            }
            let from = self.state.remote_heads.get(id).copied().unwrap_or(0);
            let mut target = head.seq;
            if target > from {
                match self.signer(id) {
                    Some(signer) => target = signer.max_seq.map_or(target, |m| target.min(m)),
                    None => {
                        self.warn(format!("设备 {id} 不在成员列表中，已忽略它的修改"));
                        continue;
                    }
                }
            }
            let mut reached = from;
            for seq in from + 1..=target {
                let Some(ct) = self.backend.get(&log_key(id, seq), None)? else {
                    self.warn(format!("设备 {id} 的第 {seq} 批修改暂时读不到，稍后重试"));
                    break;
                };
                if object_generation(&ct).is_some_and(|g| g > self.keys.current_generation()) {
                    break;
                }
                let opened = open_batch(
                    self.keys,
                    &self.state.trusted_signers,
                    &self.state.vault_id,
                    id,
                    seq,
                    &ct,
                );
                match opened {
                    Ok(entries) => {
                        for e in entries {
                            if valid_entry(&e) {
                                incoming.entry(e.rel_path.clone()).or_default().push(e);
                            } else {
                                self.report.skipped += 1;
                            }
                        }
                    }
                    Err(e) => self.warn(format!("已跳过设备 {id} 的第 {seq} 批修改：{e}")),
                }
                reached = seq;
            }
            progress.push((id.to_string(), reached, fp.filter(|_| reached >= target)));
        }

        let mut retry = HashSet::new();
        if self.selection.has_note_overrides() {
            let notes = incoming.extract_if(.., |path, _| is_note(path)).collect();
            self.merge_paths(local, notes, &mut retry)?;
            self.selection
                .index(&self.root, local.keys(), self.local_key)?;
        }
        self.merge_paths(local, incoming, &mut retry)?;
        for (id, reached, fp) in progress {
            if retry.contains(&id) {
                continue;
            }
            self.state.remote_heads.insert(id.clone(), reached);
            match fp {
                Some(fp) => self.state.head_fps.insert(id, fp),
                None => self.state.head_fps.remove(&id),
            };
        }
        Ok(())
    }

    fn merge_paths(
        &mut self,
        local: &mut LocalMap,
        incoming: BTreeMap<String, Vec<LogEntry>>,
        retry: &mut HashSet<String>,
    ) -> Result<(), String> {
        let live_known = self.state.files.values().filter(|k| !k.deleted).count();
        let mut plans = Vec::with_capacity(incoming.len());
        let mut deletions = 0;
        for (path, entries) in incoming {
            // Only current versions count. A superseded large file must not
            // prevent a later, smaller replacement from being downloaded.
            let remote_size = entries
                .iter()
                .filter(|e| {
                    !e.deleted && !entries.iter().any(|o| o.vv != e.vv && vv_ge(&o.vv, &e.vv))
                })
                .map(|e| e.size)
                .max()
                .unwrap_or(0);
            let size = remote_size.max(local.get(&path).map_or(0, |f| f.size));
            if !self.selection.allows(&path, size) {
                self.state.files.remove(&path);
                self.state.paused_paths.insert(path, remote_size);
                self.report.skipped += 1;
                continue;
            }
            self.state.paused_paths.remove(&path);
            let status = local.get(&path).map(LocalFile::status);
            let decision = decide(
                &path,
                self.state.files.get(&path),
                &entries,
                status,
                &self.me.device_id,
            );
            if let Some(d) = decision {
                deletions += usize::from(d.trash);
                let seen = status.map(|(hash, _)| hash.to_string());
                plans.push((path, entries, d, seen));
            }
        }
        mass_delete_guard(self.state.allow_mass_delete, deletions, live_known, "云端")?;

        let mut fetcher = Fetcher::new(self.backend);
        for (_, _, d, _) in &plans {
            for loc in d.sources() {
                fetcher.want(loc);
            }
        }
        plans.sort_by(|a, b| a.2.sort_key().cmp(&b.2.sort_key()));
        for (path, entries, planned, seen) in plans {
            // Decide again if the file changed since the scan (edited by the
            // user, or created by an earlier path of this run).
            let changed = self.refresh_local(&path, local)?
                || local.get(&path).map(|f| &f.hash) != seen.as_ref();
            if changed
                && let Some(f) = local.get(&path)
                && !self.selection.allows(&path, f.size)
            {
                retry.extend(entries.iter().map(|e| e.device_id.clone()));
                continue;
            }
            let decision = if changed {
                let status = local.get(&path).map(LocalFile::status);
                decide(
                    &path,
                    self.state.files.get(&path),
                    &entries,
                    status,
                    &self.me.device_id,
                )
            } else {
                Some(planned)
            };
            let Some(d) = decision else {
                continue;
            };
            match self.apply(&path, &d, &mut fetcher, local)? {
                Outcome::Done => {
                    self.state.files.insert(path, d.known);
                }
                Outcome::Skipped => {}
                // Every version of the path comes back next run, so none
                // of them is lost (re-reading applied batches is harmless).
                Outcome::Retry => retry.extend(entries.iter().map(|e| e.device_id.clone())),
            }
        }
        Ok(())
    }

    /// Re-reads one local file in case it changed since the scan. Returns
    /// whether it did.
    fn refresh_local(&mut self, rel: &str, local: &mut LocalMap) -> Result<bool, String> {
        let path = local_path(&self.root, rel);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(self.forget_local(rel, local));
            }
            Err(e) => return Err(format!("读取 {rel} 失败：{e}")),
        };
        let (size, mtime_ns) = stat_of(&meta);
        if local
            .get(rel)
            .is_some_and(|f| f.size == size && f.mtime_ns == mtime_ns)
        {
            return Ok(false);
        }
        let Some((hash, _)) = file_digest(&path, self.local_key)? else {
            return Ok(self.forget_local(rel, local));
        };
        self.folds.insert(rel.to_lowercase(), rel.to_string());
        local.insert(
            rel.to_string(),
            LocalFile {
                size,
                mtime_ns,
                hash,
            },
        );
        Ok(true)
    }

    fn forget_local(&mut self, rel: &str, local: &mut LocalMap) -> bool {
        self.state.stat_cache.remove(rel);
        if self
            .folds
            .get(&rel.to_lowercase())
            .is_some_and(|r| r == rel)
        {
            self.folds.remove(&rel.to_lowercase());
        }
        local.remove(rel).is_some()
    }

    /// Records a file this run just wrote, so neither the push nor the next
    /// scan has to hash it again.
    fn record_local(&mut self, rel: &str, hash: &str, local: &mut LocalMap) {
        let Ok(meta) = fs::metadata(local_path(&self.root, rel)) else {
            return;
        };
        let (size, mtime_ns) = stat_of(&meta);
        self.folds.insert(rel.to_lowercase(), rel.to_string());
        self.state.stat_cache.insert(
            rel.to_string(),
            StatEntry {
                size,
                mtime_ns,
                hash: hash.to_string(),
            },
        );
        local.insert(
            rel.to_string(),
            LocalFile {
                size,
                mtime_ns,
                hash: hash.to_string(),
            },
        );
    }

    /// A free name for a conflict copy, or `None` when a file with the same
    /// content is already there.
    fn free_conflict_path(&self, rel: &str, hash: &str, local: &LocalMap) -> Option<String> {
        for n in 0..100 {
            let candidate = if n == 0 {
                rel.to_string()
            } else {
                with_suffix(rel, &n.to_string())
            };
            match local.get(&candidate) {
                Some(f) if f.hash == hash => return None,
                Some(_) => {}
                None if self.folds.contains_key(&candidate.to_lowercase())
                    || fs::symlink_metadata(local_path(&self.root, &candidate)).is_ok() => {}
                None => return Some(candidate),
            }
        }
        Some(with_suffix(rel, &random_hex(4)))
    }

    /// Carries out one path's decision. Unless it is `Done`, the path and
    /// its sync record stay as they were.
    fn apply(
        &mut self,
        path: &str,
        d: &Decision,
        fetcher: &mut Fetcher,
        local: &mut LocalMap,
    ) -> Result<Outcome, String> {
        if d.write.is_some() || d.trash {
            if let Some(why) = path_blocked(&self.root, path) {
                self.warn(format!("{why}，已跳过"));
                self.report.skipped += 1;
                return Ok(Outcome::Skipped);
            }
            if !local.contains_key(path)
                && let Some(other) = self.folds.get(&path.to_lowercase())
                && other != path
            {
                self.warn(format!("{path} 与本地的 {other} 只有大小写不同，已跳过"));
                self.report.skipped += 1;
                return Ok(Outcome::Skipped);
            }
        }
        // Fetch everything first, so missing content leaves the path untouched.
        let main = match &d.write {
            Some(e) => match self.stage(e, path, fetcher)? {
                Fetched::Ready(staged) => Some(staged),
                Fetched::Missing => {
                    self.report.skipped += 1;
                    return Ok(Outcome::Retry);
                }
                Fetched::Damaged => {
                    self.report.skipped += 1;
                    return Ok(Outcome::Skipped);
                }
            },
            None => None,
        };
        let mut copies = Vec::with_capacity(d.copies.len());
        for c in &d.copies {
            let staged = match &c.from {
                None => None,
                Some(e) => match self.stage(e, &c.rel, fetcher)? {
                    Fetched::Ready(staged) => Some(staged),
                    // A copy that cannot be read cannot be kept.
                    Fetched::Damaged => continue,
                    Fetched::Missing => {
                        discard(main);
                        copies.into_iter().for_each(|(_, s)| discard(s));
                        self.report.skipped += 1;
                        return Ok(Outcome::Retry);
                    }
                },
            };
            copies.push((c, staged));
        }
        // Copies first: the local file may be one of them.
        for (c, staged) in copies {
            let Some(target) = self.free_conflict_path(&c.rel, &c.hash, local) else {
                discard(staged);
                continue;
            };
            if let Some(why) = path_blocked(&self.root, &target) {
                discard(staged);
                self.warn(format!("{why}，冲突副本未保存"));
                continue;
            }
            match staged {
                Some(staged) => self.put_staged(&target, staged)?,
                None => {
                    ensure_parent(&self.root, &target)?;
                    fs::copy(
                        local_path(&self.root, path),
                        local_path(&self.root, &target),
                    )
                    .map_err(|e| format!("保存冲突副本 {target} 失败：{e}"))?;
                }
            }
            self.record_local(&target, &c.hash, local);
            self.report.conflicts += 1;
        }
        if let Some(staged) = main {
            self.put_staged(path, staged)?;
            self.record_local(path, &d.known.hash, local);
            self.report.downloaded += 1;
        }
        if d.trash && local.contains_key(path) {
            trash_local(&self.root, path, &self.trash_batch)?;
            self.forget_local(path, local);
            self.report.deleted += 1;
        }
        Ok(Outcome::Done)
    }

    fn missing(&mut self, e: &LogEntry) -> Fetched {
        self.warn(format!("{} 的内容暂时读不到，下次同步再试", e.rel_path));
        Fetched::Missing
    }

    fn damaged(&mut self, e: &LogEntry, why: &str) -> Fetched {
        self.warn(format!("{} 的内容{why}，已跳过", e.rel_path));
        Fetched::Damaged
    }

    /// Fetches, decrypts and verifies a version's content.
    fn stage(
        &mut self,
        e: &LogEntry,
        target: &str,
        fetcher: &mut Fetcher,
    ) -> Result<Fetched, String> {
        let Some(loc) = &e.object else {
            return Ok(Fetched::Damaged);
        };
        if !loc.chunks.is_empty() {
            return self.stage_chunked(e, loc, target);
        }
        let Some(ct) = fetcher.fetch(loc)? else {
            return Ok(self.missing(e));
        };
        Ok(match self.keys.decrypt(&ct) {
            Ok(pt) if sha256_hex(&pt) == e.hash => Fetched::Ready(Staged::Bytes(pt)),
            Ok(_) => self.damaged(e, "校验失败"),
            Err(err) => self.damaged(e, &format!("无法解密（{err}）")),
        })
    }

    /// Large files are assembled in a scratch file, never in memory (unless
    /// they must be encrypted at rest).
    fn stage_chunked(
        &mut self,
        e: &LogEntry,
        loc: &ObjectLoc,
        target: &str,
    ) -> Result<Fetched, String> {
        let scratch = local_path(&self.root, SCRATCH_DIR);
        let tmp = scratch.join(format!("{}.part", random_hex(8)));
        let mut file = if self.local_key.is_some() && encrypt_locally(target) {
            None
        } else {
            fs::create_dir_all(&scratch).map_err(|e| format!("创建临时文件夹失败：{e}"))?;
            Some(fs::File::create(&tmp).map_err(|e| format!("创建临时文件失败：{e}"))?)
        };
        let mut buf = Vec::new();
        let mut hasher = Sha256::new();
        let mut failure = None;
        for id in &loc.chunks {
            let Some(ct) = self.backend.get(&blob_key(id), None)? else {
                failure = Some(true);
                break;
            };
            let Ok(piece) = self.keys.decrypt(&ct) else {
                failure = Some(false);
                break;
            };
            hasher.update(&piece);
            let written = match file.as_mut() {
                Some(f) => f.write_all(&piece),
                None => {
                    buf.extend_from_slice(&piece);
                    Ok(())
                }
            };
            if let Err(err) = written {
                drop(file.take());
                let _ = fs::remove_file(&tmp);
                return Err(format!("写入临时文件失败：{err}"));
            }
        }
        let complete = failure.is_none() && hex_encode(&hasher.finalize()) == e.hash;
        match file {
            Some(f) => {
                drop(f);
                if complete {
                    return Ok(Fetched::Ready(Staged::File(tmp)));
                }
                let _ = fs::remove_file(&tmp);
            }
            None if complete => return Ok(Fetched::Ready(Staged::Bytes(buf))),
            None => {}
        }
        Ok(match failure {
            Some(true) => self.missing(e),
            _ => self.damaged(e, "已损坏"),
        })
    }

    fn put_staged(&self, rel: &str, staged: Staged) -> Result<(), String> {
        match staged {
            Staged::Bytes(data) => write_local(&self.root, rel, &data, self.local_key),
            Staged::File(tmp) => {
                ensure_parent(&self.root, rel)?;
                let dest = local_path(&self.root, rel);
                let moved = fs::rename(&tmp, &dest)
                    .or_else(|_| fs::copy(&tmp, &dest).and_then(|_| fs::remove_file(&tmp)));
                moved.map_err(|e| format!("写入 {rel} 失败：{e}"))
            }
        }
    }

    fn push(&mut self, local: &LocalMap) -> Result<(), String> {
        // Paths without an incoming change can also become excluded. Forget
        // their baseline, but remember to replay the logs on re-inclusion.
        self.state.files.retain(|path, known| {
            let size = known.size.max(local.get(path).map_or(0, |f| f.size));
            if self.selection.allows(path, size) {
                true
            } else {
                self.state.paused_paths.insert(path.clone(), known.size);
                self.report.skipped += 1;
                false
            }
        });
        let mut changes: Vec<(String, bool)> = local
            .iter()
            .filter(|(rel, f)| {
                !self.state.paused_paths.contains_key(*rel) && self.selection.allows(rel, f.size)
            })
            .filter(|(rel, f)| {
                !self
                    .state
                    .files
                    .get(*rel)
                    .is_some_and(|k| !k.deleted && k.hash == f.hash)
            })
            .map(|(rel, _)| (rel.clone(), false))
            .collect();
        let gone: Vec<(String, bool)> = self
            .state
            .files
            .iter()
            .filter(|(rel, k)| !k.deleted && !local.contains_key(*rel))
            .map(|(rel, _)| (rel.clone(), true))
            .collect();
        let live = self.state.files.values().filter(|k| !k.deleted).count();
        mass_delete_guard(self.state.allow_mass_delete, gone.len(), live, "本地")?;
        changes.extend(gone);
        if changes.is_empty() {
            return Ok(());
        }
        // Never reuse a log sequence number, also after this record was reset.
        if let Some(head) = read_head(self.backend, self.keys, &self.me.device_id)? {
            self.state.local_seq = self.state.local_seq.max(head.seq);
        }
        for batch in changes.chunks(BATCH_MAX_ENTRIES) {
            self.push_batch(batch)?;
        }
        Ok(())
    }

    fn push_batch(&mut self, batch: &[(String, bool)]) -> Result<(), String> {
        let seq = self.state.local_seq + 1;
        let vk = self.keys.current()?.clone();
        let me = self.me.device_id.clone();
        let mut packer = Packer::new(&me, seq);
        let mut blobs = HashSet::new();
        let mut entries = Vec::with_capacity(batch.len());
        let mut stats = Vec::new();
        let now = now_ms();
        for (rel, deleted) in batch {
            let known = self.state.files.get(rel);
            let stamp = now.max(known.map_or(0, |k| k.stamp + 1));
            let mut vv = known.map(|k| k.vv.clone()).unwrap_or_default();
            vv.insert(me.clone(), seq);
            let mut entry = LogEntry {
                rel_path: rel.clone(),
                deleted: *deleted,
                object: None,
                mtime_ms: stamp,
                device_id: me.clone(),
                seq,
                hash: String::new(),
                size: 0,
                vv,
            };
            if !*deleted {
                let path = local_path(&self.root, rel);
                let Some(up) = self.upload_file(&vk, rel, &path, &mut packer, &mut blobs)? else {
                    continue;
                };
                if known.is_some_and(|k| !k.deleted && k.hash == up.hash) {
                    continue;
                }
                if let Some(stat) = up.stat {
                    stats.push((rel.clone(), stat));
                }
                entry.object = Some(up.loc);
                entry.hash = up.hash;
                entry.size = up.size;
            }
            entries.push(entry);
        }
        packer.flush(self.backend)?;
        if entries.is_empty() {
            return Ok(());
        }
        let sealed = seal_batch(&vk, self.me, &self.state.vault_id, seq, entries.clone())?;
        self.backend.put(&log_key(&me, seq), &sealed)?;
        let head = serde_json::to_vec(&HeadInfo {
            seq,
            updated_ms: now_ms(),
        })
        .map_err(|e| e.to_string())?;
        self.backend
            .put(&head_key(&me), &vk.encrypt_object(&head))?;

        self.state.local_seq = seq;
        self.state.remote_heads.insert(me, seq);
        for e in entries {
            self.report.uploaded += usize::from(!e.deleted);
            self.state.files.insert(
                e.rel_path,
                KnownFile {
                    hash: e.hash,
                    size: e.size,
                    deleted: e.deleted,
                    stamp: e.mtime_ms,
                    device_id: e.device_id,
                    vv: e.vv,
                    remote_fp: None,
                },
            );
        }
        for (rel, stat) in stats {
            self.state.stat_cache.insert(rel, stat);
        }
        Ok(())
    }

    /// Encrypts and uploads one file. `Ok(None)` when it has disappeared.
    fn upload_file(
        &self,
        vk: &VaultKey,
        rel: &str,
        path: &Path,
        packer: &mut Packer,
        blobs: &mut HashSet<String>,
    ) -> Result<Option<Uploaded>, String> {
        let before = match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => stat_of(&meta),
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("读取 {} 失败：{e}", display_path(path))),
        };
        if !self.selection.allows(rel, before.0) {
            return Ok(None);
        }
        let mut magic = [0u8; LOCAL_ENC_MAGIC.len()];
        let encrypted_at_rest = fs::File::open(path)
            .and_then(|mut f| read_full(&mut f, &mut magic))
            .is_ok_and(|n| n == magic.len() && &magic == LOCAL_ENC_MAGIC);
        let (loc, hash, size) = if before.0 > CHUNK_SIZE as u64 && !encrypted_at_rest {
            let file = match fs::File::open(path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(format!("读取 {} 失败：{e}", display_path(path))),
            };
            self.put_chunked(vk, file)?
        } else {
            let Some(data) = read_plain(path, self.local_key)? else {
                return Ok(None);
            };
            if data.len() > CHUNK_SIZE {
                self.put_chunked(vk, data.as_slice())?
            } else {
                let id = vk.content_id(&data);
                let ct = vk.encrypt_object(&data);
                let loc = if ct.len() < PACK_OBJECT_MAX {
                    packer.add(self.backend, &id, &ct)?
                } else {
                    if blobs.insert(id.clone()) {
                        self.backend.put(&blob_key(&id), &ct)?;
                    }
                    ObjectLoc {
                        object_id: id,
                        pack_id: None,
                        offset: 0,
                        len: ct.len() as u64,
                        chunks: Vec::new(),
                    }
                };
                (loc, sha256_hex(&data), data.len() as u64)
            }
        };
        let after = fs::symlink_metadata(path)
            .ok()
            .filter(fs::Metadata::is_file)
            .map(|m| stat_of(&m));
        let stat = (after == Some(before)).then(|| StatEntry {
            size: before.0,
            mtime_ns: before.1,
            hash: hash.clone(),
        });
        Ok(Some(Uploaded {
            loc,
            hash,
            size,
            stat,
        }))
    }

    /// Uploads a large file as 8 MiB chunks, streaming.
    fn put_chunked(
        &self,
        vk: &VaultKey,
        mut reader: impl Read,
    ) -> Result<(ObjectLoc, String, u64), String> {
        let mut hasher = Sha256::new();
        let mut chunks = Vec::new();
        let mut total = 0u64;
        let mut buf = vec![0u8; CHUNK_SIZE];
        loop {
            let n = read_full(&mut reader, &mut buf).map_err(|e| format!("读取文件失败：{e}"))?;
            if n == 0 {
                break;
            }
            let piece = &buf[..n];
            hasher.update(piece);
            total += n as u64;
            let id = vk.content_id(piece);
            self.backend
                .put(&blob_key(&id), &vk.encrypt_object(piece))?;
            chunks.push(id);
            if n < CHUNK_SIZE {
                break;
            }
        }
        let hash = hex_encode(&hasher.finalize());
        let loc = ObjectLoc {
            object_id: hash.clone(),
            pack_id: None,
            offset: 0,
            len: total,
            chunks,
        };
        Ok((loc, hash, total))
    }

    fn finish(&mut self) {
        let now = now_ms();
        self.state
            .files
            .retain(|_, k| !(k.deleted && now.saturating_sub(k.stamp) > TOMBSTONE_KEEP_MS));
        purge_trash(&self.root, self.state);
        self.state.allow_mass_delete = false;
    }
}

// ---------------------------------------------------------------------------
// Garbage collection

/// Deletes remote objects no current version needs: packs of finished
/// batches that nothing references, unreferenced blobs older than 30 days
/// (backends without modification times keep them), and pairing sessions
/// older than a day. Stops without deleting anything if any log cannot be
/// read and verified.
pub fn gc_remote_vault(
    backend: &dyn StorageBackend,
    keys: &mut Keyring,
    me: &DeviceKeypair,
    state: &mut LocalSyncState,
) -> Result<GcReport, String> {
    keys::refresh_keys(backend, keys, me, state)?;
    let mut heads = BTreeMap::new();
    for meta in backend.list("heads")? {
        let Some(id) = meta
            .key
            .strip_prefix("heads/")
            .filter(|id| valid_device_id(id))
        else {
            continue;
        };
        if let Some(head) = read_head(backend, keys, id)? {
            heads.insert(id.to_string(), head.seq);
        }
    }
    // The newest version per (path, device) is what any device may still need.
    let mut latest: HashMap<(String, String), LogEntry> = HashMap::new();
    let mut refreshed = false;
    for (id, head) in &heads {
        if !state.trusted_signers.contains_key(id) && !refreshed {
            keys::refresh_trust(backend, keys, me, state)?;
            refreshed = true;
        }
        let signer = state
            .trusted_signers
            .get(id)
            .ok_or_else(|| format!("无法验证设备 {id} 的记录，已取消清理"))?;
        let last = signer.max_seq.map_or(*head, |m| m.min(*head));
        for seq in 1..=last {
            let ct = backend
                .get(&log_key(id, seq), None)?
                .ok_or_else(|| format!("设备 {id} 的第 {seq} 批记录缺失，已取消清理"))?;
            let entries = open_batch(keys, &state.trusted_signers, &state.vault_id, id, seq, &ct)
                .map_err(|e| {
                format!("设备 {id} 的第 {seq} 批记录无法读取（{e}），已取消清理")
            })?;
            for e in entries {
                latest.insert((e.rel_path.clone(), id.clone()), e);
            }
        }
    }
    let mut live = HashSet::new();
    for loc in latest
        .values()
        .filter(|e| !e.deleted)
        .filter_map(|e| e.object.as_ref())
        .filter(|loc| valid_loc(loc))
    {
        match &loc.pack_id {
            Some(pack) => {
                live.insert(format!("packs/{pack}"));
            }
            None if !loc.chunks.is_empty() => live.extend(loc.chunks.iter().map(|c| blob_key(c))),
            None => {
                live.insert(blob_key(&loc.object_id));
            }
        }
    }
    let now = now_ms();
    let older =
        |m: &ObjectMeta, age: u64| m.modified_ms.is_some_and(|t| now.saturating_sub(t) > age);
    let mut report = GcReport::default();
    for meta in backend.list("packs")? {
        if live.contains(&meta.key) {
            continue;
        }
        let finished = meta
            .key
            .strip_prefix("packs/")
            .and_then(parse_pack_id)
            .is_some_and(|(dev, seq)| heads.get(dev).is_some_and(|h| seq <= *h));
        if finished || older(&meta, GC_GRACE_MS) {
            backend.delete(&meta.key)?;
            report.deleted_packs += 1;
            report.freed_bytes += meta.size;
        }
    }
    for meta in backend.list("blobs")? {
        if !live.contains(&meta.key) && older(&meta, GC_GRACE_MS) {
            backend.delete(&meta.key)?;
            report.deleted_blobs += 1;
            report.freed_bytes += meta.size;
        }
    }
    let mut sessions: BTreeMap<String, Vec<ObjectMeta>> = BTreeMap::new();
    for meta in backend.list("pairing")? {
        if let Some(sid) = meta.key.split('/').nth(1) {
            sessions.entry(sid.to_string()).or_default().push(meta);
        }
    }
    for files in sessions.values() {
        if files.iter().all(|m| older(m, PAIRING_KEEP_MS)) {
            for m in files {
                backend.delete(&m.key)?;
            }
            report.deleted_sessions += 1;
        }
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// Plain mode

fn plain_key(rel: &str) -> String {
    format!("plain/{rel}")
}

enum PlainAct {
    Upload,
    DeleteRemote,
    Download,
    TrashLocal,
    Merge,
    Forget,
}

/// Unencrypted sync (when the user turned E2EE off): files are stored as
/// they are under `plain/<path>` and compared by fingerprint.
pub fn sync_vault_plaintext(
    vault_root: &Path,
    backend: &dyn StorageBackend,
    device_id: &str,
    state: &mut LocalSyncState,
    opts: &SyncOptions,
) -> Result<SyncReport, String> {
    let root = check_root(vault_root, backend)?;
    let mut selection = Selection::load(&root)?;
    prepare_state(state, &root, device_id, "plain", opts.location)?;
    if read_manifest(backend)?.is_some() {
        return Err("这个同步位置是端到端加密库，请开启端到端加密后再同步".into());
    }
    let mut report = SyncReport::default();
    let local = scan_vault(
        &root,
        &mut state.stat_cache,
        opts.local_key,
        &mut report,
        &selection,
    )?;
    let remote: BTreeMap<String, ObjectMeta> = backend
        .list("plain")?
        .into_iter()
        .filter_map(|m| {
            let rel = m.key.strip_prefix("plain/")?.to_string();
            check_rel(&rel).then_some((rel, m))
        })
        .collect();
    let mut paths: BTreeSet<String> = local
        .keys()
        .chain(remote.keys())
        .chain(state.files.keys())
        .cloned()
        .collect();
    if selection.has_note_overrides() {
        let notes = paths
            .extract_if(.., |path| is_note(path))
            .collect::<BTreeSet<_>>();
        sync_plain_paths(
            &root,
            backend,
            device_id,
            state,
            opts,
            &mut report,
            &selection,
            &local,
            &remote,
            &notes,
        )?;
        selection.index(&root, notes.iter(), opts.local_key)?;
    }
    sync_plain_paths(
        &root,
        backend,
        device_id,
        state,
        opts,
        &mut report,
        &selection,
        &local,
        &remote,
        &paths,
    )?;
    purge_trash(&root, state);
    state.allow_mass_delete = false;
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn sync_plain_paths(
    root: &Path,
    backend: &dyn StorageBackend,
    device_id: &str,
    state: &mut LocalSyncState,
    opts: &SyncOptions,
    report: &mut SyncReport,
    selection: &Selection,
    local: &LocalMap,
    remote: &BTreeMap<String, ObjectMeta>,
    paths: &BTreeSet<String>,
) -> Result<(), String> {
    let mut acts = Vec::new();
    let (mut local_dels, mut remote_dels) = (0, 0);
    for rel in paths.iter().cloned() {
        let k = state.files.get(&rel);
        let l = local.get(&rel);
        let r = remote.get(&rel);
        let size = l.map_or(0, |f| f.size).max(r.map_or(0, |m| m.size));
        if !selection.allows(&rel, size) {
            // A subsequent inclusion should merge, not propagate stale deletes.
            state.files.remove(&rel);
            report.skipped += 1;
            continue;
        }
        let local_changed = l.map(|f| &f.hash) != k.map(|k| &k.hash);
        let remote_changed =
            r.and_then(ObjectMeta::fingerprint) != k.and_then(|k| k.remote_fp.clone());
        let act = match (local_changed, remote_changed, l.is_some(), r.is_some()) {
            (false, false, ..) => continue,
            (_, _, false, false) => PlainAct::Forget,
            (true, false, true, _) | (true, true, true, false) => PlainAct::Upload,
            (true, false, false, true) => {
                remote_dels += 1;
                PlainAct::DeleteRemote
            }
            (false, true, _, true) | (true, true, false, true) => PlainAct::Download,
            (false, true, true, false) => {
                local_dels += 1;
                PlainAct::TrashLocal
            }
            (true, true, true, true) => PlainAct::Merge,
        };
        acts.push((rel, act));
    }
    let live = state.files.len();
    mass_delete_guard(state.allow_mass_delete, local_dels, live, "云端")?;
    mass_delete_guard(state.allow_mass_delete, remote_dels, live, "本地")?;

    let batch = compact_utc(now_ms());
    let mut uploaded: BTreeMap<String, u64> = BTreeMap::new();
    let unchanged = |rel: &str| {
        let scanned = local.get(rel);
        let now = fs::symlink_metadata(local_path(root, rel)).ok();
        match (scanned, now) {
            (Some(f), Some(m)) => m.is_file() && stat_of(&m) == (f.size, f.mtime_ns),
            (None, None) => true,
            _ => false,
        }
    };
    let upload = |rel: &str,
                  state: &mut LocalSyncState,
                  uploaded: &mut BTreeMap<String, u64>|
     -> Result<bool, String> {
        let path = local_path(root, rel);
        if fs::metadata(&path).is_ok_and(|m| m.len() > PLAIN_MAX_FILE) {
            return Ok(false);
        }
        let Some(data) = read_plain(&path, opts.local_key)? else {
            return Ok(false);
        };
        if !selection.allows(rel, data.len() as u64) {
            return Ok(false);
        }
        backend.put(&plain_key(rel), &data)?;
        state.files.insert(
            rel.to_string(),
            KnownFile {
                hash: sha256_hex(&data),
                size: data.len() as u64,
                ..KnownFile::default()
            },
        );
        uploaded.insert(rel.to_string(), data.len() as u64);
        Ok(true)
    };
    for (rel, act) in acts {
        match act {
            PlainAct::Forget => {
                state.files.remove(&rel);
            }
            PlainAct::Upload => {
                if upload(&rel, state, &mut uploaded)? {
                    report.uploaded += 1;
                } else {
                    report.skipped += 1;
                }
            }
            PlainAct::DeleteRemote => {
                backend.delete(&plain_key(&rel))?;
                state.files.remove(&rel);
            }
            PlainAct::TrashLocal => {
                if !unchanged(&rel) || path_blocked(root, &rel).is_some() {
                    report.skipped += 1;
                    continue;
                }
                trash_local(root, &rel, &batch)?;
                state.files.remove(&rel);
                report.deleted += 1;
            }
            PlainAct::Download | PlainAct::Merge => {
                let merge = matches!(act, PlainAct::Merge);
                if !unchanged(&rel) || path_blocked(root, &rel).is_some() {
                    report.skipped += 1;
                    continue;
                }
                let Some(data) = backend.get(&plain_key(&rel), None)? else {
                    continue;
                };
                if !selection.allows(&rel, data.len() as u64) {
                    report.skipped += 1;
                    continue;
                }
                let hash = sha256_hex(&data);
                if merge && local.get(&rel).is_some_and(|f| f.hash != hash) {
                    let copy = conflict_path(&rel, device_id, now_ms());
                    ensure_parent(root, &copy)?;
                    fs::copy(local_path(root, &rel), local_path(root, &copy))
                        .map_err(|e| format!("保存冲突副本 {copy} 失败：{e}"))?;
                    upload(&copy, state, &mut uploaded)?;
                    report.conflicts += 1;
                }
                if local.get(&rel).is_none_or(|f| f.hash != hash) {
                    write_local(root, &rel, &data, opts.local_key)?;
                    report.downloaded += 1;
                }
                state.files.insert(
                    rel.clone(),
                    KnownFile {
                        hash,
                        size: data.len() as u64,
                        remote_fp: remote.get(&rel).and_then(ObjectMeta::fingerprint),
                        ..KnownFile::default()
                    },
                );
            }
        }
    }
    if !uploaded.is_empty() {
        for meta in backend.list("plain")? {
            if let Some(rel) = meta.key.strip_prefix("plain/")
                && uploaded.get(rel) == Some(&meta.size)
                && let Some(k) = state.files.get_mut(rel)
            {
                k.remote_fp = meta.fingerprint();
            }
        }
    }
    Ok(())
}
