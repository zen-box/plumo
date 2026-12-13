//! Vault keys: the keyring, creating and unlocking a vault, device
//! membership, and revoking a device with key rotation (spec §6.3–6.4, §6.7).
//!
//! Remote layout (vault format 2):
//! - `vault.json`: plaintext manifest (format, vault id, key generation)
//! - `keys/recovery.json`, `keys/passphrase.json`: the vault key (VK)
//!   wrapped for the recovery key / the passphrase
//! - `keys/device-<id>.json`: VK wrapped for each member device, signed by
//!   the device that added it
//! - `keys/keyring.json`: every key generation, encrypted with the newest
//! - `keys/revoked.json`: revoked devices and the last log each may still add
//! - `members/g<generation>/<id>.json`: each member's public keys, encrypted
//!   with that generation's key (old generations stay, so a device that
//!   missed a rotation can still check who signed the new key)

use std::{collections::BTreeMap, fmt};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use x25519_dalek::PublicKey as X25519Public;

use super::{
    HeadInfo, LocalSyncState,
    backend::StorageBackend,
    read_head,
    util::{now_ms, random_hex, valid_device_id},
};
use crate::crypto::{
    DeviceKeypair, RecoveryKey, VaultKey, WrappedKey, object_generation, passphrase_x25519,
};

/// The remote format this version reads and writes.
pub const VAULT_FORMAT: u8 = 2;
const MANIFEST: &str = "vault.json";
const RECOVERY: &str = "keys/recovery.json";
const PASSPHRASE: &str = "keys/passphrase.json";
const KEYRING: &str = "keys/keyring.json";
const REVOKED: &str = "keys/revoked.json";
const MIN_PASSPHRASE_CHARS: usize = 8;

/// `vault.json`: the only plaintext file of an encrypted vault.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultManifest {
    pub format_version: u8,
    pub vault_id: String,
    pub key_generation: u32,
}

/// Every vault key generation this device holds. Objects record the
/// generation that encrypted them, so old data stays readable after a
/// rotation while new data uses the newest key.
#[derive(Clone, Default)]
pub struct Keyring {
    keys: BTreeMap<u32, VaultKey>,
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keyring")
            .field("generations", &self.keys.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Keyring {
    pub fn new(vk: VaultKey) -> Self {
        let mut ring = Self::default();
        ring.insert(vk);
        ring
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn insert(&mut self, vk: VaultKey) {
        self.keys.insert(vk.generation, vk);
    }

    pub fn get(&self, generation: u32) -> Option<&VaultKey> {
        self.keys.get(&generation)
    }

    /// The newest generation, or 0 when empty.
    pub fn current_generation(&self) -> u32 {
        self.keys.keys().next_back().copied().unwrap_or(0)
    }

    /// The newest key: everything new is encrypted with it.
    pub fn current(&self) -> Result<&VaultKey, String> {
        self.keys
            .values()
            .next_back()
            .ok_or_else(|| "尚未解锁云端加密库".to_string())
    }

    /// Decrypts an object with the generation recorded in its header.
    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        let generation = object_generation(ciphertext).ok_or("加密数据格式错误")?;
        let key = self
            .get(generation)
            .ok_or_else(|| format!("缺少第 {generation} 代密钥，请用恢复密钥重新解锁"))?;
        key.decrypt_object(ciphertext).map_err(|e| e.to_string())
    }

    /// Generation → base64 key, for storage behind the OS keystore.
    pub fn to_b64_map(&self) -> BTreeMap<u32, String> {
        self.keys
            .iter()
            .map(|(g, k)| (*g, B64.encode(k.as_bytes())))
            .collect()
    }

    pub fn from_b64_map(map: &BTreeMap<u32, String>) -> Result<Self, String> {
        let mut ring = Self::default();
        for (generation, b64) in map {
            let bytes: [u8; 32] = B64
                .decode(b64.trim())
                .ok()
                .and_then(|v| v.try_into().ok())
                .ok_or_else(|| format!("第 {generation} 代密钥格式无效"))?;
            ring.insert(VaultKey::from_bytes(bytes, *generation));
        }
        Ok(ring)
    }
}

/// A member device's public keys (`members/g<N>/<id>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberInfo {
    pub device_id: String,
    #[serde(default)]
    pub name: String,
    pub x25519_pub_b64: String,
    pub ed25519_pub_b64: String,
    pub added_at_ms: u64,
}

impl MemberInfo {
    pub fn of(device: &DeviceKeypair, name: &str) -> Result<Self, String> {
        Ok(Self {
            device_id: device.device_id.clone(),
            name: name.trim().chars().take(64).collect(),
            x25519_pub_b64: B64.encode(
                device
                    .x25519_public()
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            ),
            ed25519_pub_b64: B64.encode(
                device
                    .verifying_key()
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            ),
            added_at_ms: now_ms(),
        })
    }

    fn x25519_public(&self) -> Result<X25519Public, String> {
        let bytes: [u8; 32] = B64
            .decode(&self.x25519_pub_b64)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or("设备公钥格式无效")?;
        Ok(X25519Public::from(bytes))
    }
}

/// A revoked device: its logs up to `max_seq` (written before revocation)
/// are still accepted, nothing after.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokedDevice {
    pub device_id: String,
    #[serde(default)]
    pub name: String,
    pub ed25519_pub_b64: String,
    pub max_seq: u64,
    pub revoked_at_ms: u64,
}

/// A device whose log signatures this device accepts (cached in the sync state).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedSigner {
    pub ed25519_pub_b64: String,
    /// For revoked devices: the last log sequence still accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seq: Option<u64>,
    #[serde(default)]
    pub name: String,
}

/// One row of the device list in the settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisteredDevice {
    pub device_id: String,
    #[serde(default)]
    pub name: String,
    pub added_at_ms: u64,
    pub last_sync_ms: u64,
    pub revoked: bool,
    pub key_generation: u32,
}

#[derive(Serialize, Deserialize)]
struct PassphraseEnvelope {
    salt_b64: String,
    wrapped: WrappedKey,
}

// ---------------------------------------------------------------------------
// Remote file helpers

pub(crate) fn get_json<T: DeserializeOwned>(
    backend: &dyn StorageBackend,
    key: &str,
) -> Result<Option<T>, String> {
    match backend.get(key, None)? {
        None => Ok(None),
        Some(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| format!("解析 {key} 失败：{e}")),
    }
}

pub(crate) fn put_json<T: Serialize>(
    backend: &dyn StorageBackend,
    key: &str,
    value: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| format!("序列化 {key} 失败：{e}"))?;
    backend.put(key, &bytes)
}

fn put_sealed<T: Serialize>(
    backend: &dyn StorageBackend,
    vk: &VaultKey,
    key: &str,
    value: &T,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| format!("序列化 {key} 失败：{e}"))?;
    backend.put(key, &vk.encrypt_object(&bytes))
}

fn device_key_path(device_id: &str) -> String {
    format!("keys/device-{device_id}.json")
}

fn member_dir(generation: u32) -> String {
    format!("members/g{generation}")
}

fn member_path(generation: u32, device_id: &str) -> String {
    format!("{}/{device_id}.json", member_dir(generation))
}

pub fn read_manifest(backend: &dyn StorageBackend) -> Result<Option<VaultManifest>, String> {
    get_json(backend, MANIFEST)
}

pub(crate) fn require_manifest(backend: &dyn StorageBackend) -> Result<VaultManifest, String> {
    let manifest =
        read_manifest(backend)?.ok_or("这个同步位置还没有 Plumo 加密库，请先在一台设备上初始化")?;
    if manifest.format_version != VAULT_FORMAT {
        return Err(format!(
            "云端加密库是 v{} 格式，当前版本只支持 v{VAULT_FORMAT}。请换一个空的同步位置重新初始化",
            manifest.format_version
        ));
    }
    Ok(manifest)
}

fn store_keyring_file(backend: &dyn StorageBackend, keys: &Keyring) -> Result<(), String> {
    put_sealed(backend, keys.current()?, KEYRING, &keys.to_b64_map())
}

/// Adds the older generations listed in `keys/keyring.json`.
pub(crate) fn load_keyring_file(
    backend: &dyn StorageBackend,
    keys: &mut Keyring,
) -> Result<(), String> {
    let Some(ct) = backend.get(KEYRING, None)? else {
        return Ok(());
    };
    let pt = keys.decrypt(&ct)?;
    let map: BTreeMap<u32, String> =
        serde_json::from_slice(&pt).map_err(|e| format!("解析密钥环失败：{e}"))?;
    for (generation, key) in Keyring::from_b64_map(&map)?.keys {
        keys.keys.entry(generation).or_insert(key);
    }
    Ok(())
}

/// Wraps the vault key for `member` and records its public keys.
pub(crate) fn add_member(
    backend: &dyn StorageBackend,
    vk: &VaultKey,
    member: &MemberInfo,
    approver: &DeviceKeypair,
) -> Result<(), String> {
    if !valid_device_id(&member.device_id) {
        return Err("设备 ID 无效".into());
    }
    let signer = approver.signing_key().map_err(|e| e.to_string())?;
    let wrap = WrappedKey::wrap(vk, &member.x25519_public()?, &signer);
    put_json(backend, &device_key_path(&member.device_id), &wrap)?;
    put_sealed(
        backend,
        vk,
        &member_path(vk.generation, &member.device_id),
        member,
    )
}

/// Members recorded for `generation` (files encrypted with exactly that key).
fn read_members(
    backend: &dyn StorageBackend,
    keys: &Keyring,
    generation: u32,
) -> Result<Vec<MemberInfo>, String> {
    let mut out = Vec::new();
    let dir = format!("{}/", member_dir(generation));
    for meta in backend.list(&member_dir(generation))? {
        let Some(id) = meta
            .key
            .strip_prefix(&dir)
            .and_then(|k| k.strip_suffix(".json"))
        else {
            continue;
        };
        if !valid_device_id(id) {
            continue;
        }
        let Some(ct) = backend.get(&meta.key, None)? else {
            continue;
        };
        if object_generation(&ct) != Some(generation) {
            continue;
        }
        let Ok(pt) = keys.decrypt(&ct) else {
            continue;
        };
        if let Ok(info) = serde_json::from_slice::<MemberInfo>(&pt)
            && info.device_id == id
        {
            out.push(info);
        }
    }
    Ok(out)
}

fn read_revoked(
    backend: &dyn StorageBackend,
    keys: &Keyring,
) -> Result<Vec<RevokedDevice>, String> {
    let Some(ct) = backend.get(REVOKED, None)? else {
        return Ok(Vec::new());
    };
    // Only a list written with the newest key counts: a revoked device
    // still holds older keys.
    if object_generation(&ct) != Some(keys.current_generation()) {
        return Ok(Vec::new());
    }
    serde_json::from_slice(&keys.decrypt(&ct)?).map_err(|e| format!("解析撤销列表失败：{e}"))
}

/// Rebuilds the cached list of devices whose logs this device accepts.
pub(crate) fn refresh_trust(
    backend: &dyn StorageBackend,
    keys: &Keyring,
    me: &DeviceKeypair,
    state: &mut LocalSyncState,
) -> Result<(), String> {
    let generation = keys.current_generation();
    let mut trusted = BTreeMap::new();
    for m in read_members(backend, keys, generation)? {
        trusted.insert(
            m.device_id,
            TrustedSigner {
                ed25519_pub_b64: m.ed25519_pub_b64,
                max_seq: None,
                name: m.name,
            },
        );
    }
    for r in read_revoked(backend, keys)? {
        trusted.insert(
            r.device_id,
            TrustedSigner {
                ed25519_pub_b64: r.ed25519_pub_b64,
                max_seq: Some(r.max_seq),
                name: r.name,
            },
        );
    }
    let mine = MemberInfo::of(me, "")?;
    trusted.insert(
        me.device_id.clone(),
        TrustedSigner {
            ed25519_pub_b64: mine.ed25519_pub_b64,
            max_seq: None,
            name: String::new(),
        },
    );
    state.trusted_signers = trusted;
    state.members_gen = generation;
    Ok(())
}

/// Checks the manifest and picks up a rotated key. Returns whether the
/// keyring changed (the caller must persist it).
pub(crate) fn refresh_keys(
    backend: &dyn StorageBackend,
    keys: &mut Keyring,
    me: &DeviceKeypair,
    state: &mut LocalSyncState,
) -> Result<bool, String> {
    let manifest = require_manifest(backend)?;
    if state.vault_id.is_empty() {
        state.vault_id = manifest.vault_id.clone();
    } else if state.vault_id != manifest.vault_id {
        return Err("这个同步位置上的加密库已不是本机解锁的那个（库 ID 不同），请重新解锁".into());
    }
    let have = keys.current_generation();
    if have == 0 {
        return Err("尚未解锁云端加密库".into());
    }
    if manifest.key_generation < have {
        return Err("云端密钥版本比本机旧，可能被回滚或篡改，已停止同步".into());
    }
    let mut changed = false;
    if manifest.key_generation > have {
        let removed =
            || "本设备已被移出加密库（密钥已轮换）。如需继续同步，请用恢复密钥重新解锁".to_string();
        let wrapped: WrappedKey =
            get_json(backend, &device_key_path(&me.device_id))?.ok_or_else(removed)?;
        if wrapped.generation != manifest.key_generation {
            return Err(removed());
        }
        // The new key must be signed by a device that was a member before
        // the rotation and is not on the new revocation list (which only
        // the new key can read).
        let untrusted = || "新密钥不是由受信任的设备签发的，已停止同步".to_string();
        let signer = read_members(backend, keys, have)?
            .into_iter()
            .find(|m| m.ed25519_pub_b64 == wrapped.signer_pub_b64)
            .ok_or_else(untrusted)?;
        let secret = me.x25519_secret().map_err(|e| e.to_string())?;
        let vk = wrapped.unwrap(&secret, None).map_err(|e| e.to_string())?;
        let mut next = keys.clone();
        next.insert(vk);
        load_keyring_file(backend, &mut next)?;
        if read_revoked(backend, &next)?
            .iter()
            .any(|r| r.device_id == signer.device_id || r.ed25519_pub_b64 == signer.ed25519_pub_b64)
        {
            return Err(untrusted());
        }
        *keys = next;
        changed = true;
    }
    if changed || state.members_gen != keys.current_generation() || state.trusted_signers.is_empty()
    {
        refresh_trust(backend, keys, me, state)?;
    }
    Ok(changed)
}

// ---------------------------------------------------------------------------
// Public operations

/// Creates a new encrypted vault on an empty sync location. Refuses when a
/// vault already exists there (re-initializing would orphan its data and
/// its recovery key). Returns `(keyring, recovery key, vault id)`.
pub fn init_encrypted_vault(
    backend: &dyn StorageBackend,
    device: &DeviceKeypair,
    device_name: &str,
) -> Result<(Keyring, RecoveryKey, String), String> {
    if backend.get(MANIFEST, None)?.is_some() {
        return Err(
            "这个同步位置已经有 Plumo 加密库了：请用恢复密钥、主密码或配对码加入，不要重新初始化"
                .into(),
        );
    }
    let vk = VaultKey::generate(1);
    let recovery = RecoveryKey::generate();
    let vault_id = format!("v-{}", random_hex(8));
    let signer = device.signing_key().map_err(|e| e.to_string())?;
    put_json(
        backend,
        RECOVERY,
        &WrappedKey::wrap(&vk, &recovery.x25519_public(), &signer),
    )?;
    add_member(backend, &vk, &MemberInfo::of(device, device_name)?, device)?;
    let keys = Keyring::new(vk);
    store_keyring_file(backend, &keys)?;
    // The manifest goes last: until it exists the vault does not.
    put_json(
        backend,
        MANIFEST,
        &VaultManifest {
            format_version: VAULT_FORMAT,
            vault_id: vault_id.clone(),
            key_generation: 1,
        },
    )?;
    if require_manifest(backend)?.vault_id != vault_id {
        return Err("另一台设备同时初始化了这个同步位置，请改用恢复密钥或配对加入".into());
    }
    Ok((keys, recovery, vault_id))
}

fn finish_unlock(
    backend: &dyn StorageBackend,
    manifest: VaultManifest,
    vk: VaultKey,
    device: &DeviceKeypair,
    device_name: &str,
) -> Result<(Keyring, String), String> {
    if vk.generation != manifest.key_generation {
        return Err("云端密钥正在轮换，请稍后重试".into());
    }
    let mut keys = Keyring::new(vk);
    load_keyring_file(backend, &mut keys)?;
    add_member(
        backend,
        keys.current()?,
        &MemberInfo::of(device, device_name)?,
        device,
    )?;
    Ok((keys, manifest.vault_id))
}

/// Unlocks with the 52-character recovery key and registers this device.
/// Returns `(keyring, vault id)`.
pub fn unlock_with_recovery_key(
    backend: &dyn StorageBackend,
    recovery_key: &str,
    device: &DeviceKeypair,
    device_name: &str,
) -> Result<(Keyring, String), String> {
    let recovery = RecoveryKey::parse(recovery_key).map_err(|e| e.to_string())?;
    let manifest = require_manifest(backend)?;
    let wrapped: WrappedKey =
        get_json(backend, RECOVERY)?.ok_or("云端缺少恢复密钥信封（keys/recovery.json）")?;
    let vk = wrapped
        .unwrap(&recovery.x25519_secret(), None)
        .map_err(|_| "恢复密钥不正确".to_string())?;
    finish_unlock(backend, manifest, vk, device, device_name)
}

/// Unlocks with the passphrase and registers this device.
pub fn unlock_with_passphrase(
    backend: &dyn StorageBackend,
    passphrase: &str,
    device: &DeviceKeypair,
    device_name: &str,
) -> Result<(Keyring, String), String> {
    let manifest = require_manifest(backend)?;
    let env: PassphraseEnvelope =
        get_json(backend, PASSPHRASE)?.ok_or("云端没有设置主密码（或密钥轮换后尚未重新设置）")?;
    let salt: [u8; 16] = B64
        .decode(&env.salt_b64)
        .ok()
        .and_then(|v| v.try_into().ok())
        .ok_or("主密码盐值无效")?;
    let secret = passphrase_x25519(passphrase, &salt).map_err(|e| e.to_string())?;
    let vk = env
        .wrapped
        .unwrap(&secret, None)
        .map_err(|_| "主密码错误".to_string())?;
    finish_unlock(backend, manifest, vk, device, device_name)
}

/// Adds (or replaces) the passphrase slot, a second way to unlock besides
/// the recovery key.
pub fn set_passphrase(
    backend: &dyn StorageBackend,
    keys: &Keyring,
    device: &DeviceKeypair,
    passphrase: &str,
) -> Result<(), String> {
    if passphrase.chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(format!("主密码至少需要 {MIN_PASSPHRASE_CHARS} 个字符"));
    }
    let mut salt = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut salt);
    let secret = passphrase_x25519(passphrase, &salt).map_err(|e| e.to_string())?;
    let signer = device.signing_key().map_err(|e| e.to_string())?;
    let env = PassphraseEnvelope {
        salt_b64: B64.encode(salt),
        wrapped: WrappedKey::wrap(keys.current()?, &X25519Public::from(&secret), &signer),
    };
    put_json(backend, PASSPHRASE, &env)
}

/// Issues a new recovery key; the old one stops working.
pub fn regenerate_recovery_key(
    backend: &dyn StorageBackend,
    keys: &Keyring,
    device: &DeviceKeypair,
) -> Result<RecoveryKey, String> {
    let recovery = RecoveryKey::generate();
    let signer = device.signing_key().map_err(|e| e.to_string())?;
    put_json(
        backend,
        RECOVERY,
        &WrappedKey::wrap(keys.current()?, &recovery.x25519_public(), &signer),
    )?;
    Ok(recovery)
}

/// Member and revoked devices, with the time each last pushed.
pub fn list_registered_devices(
    backend: &dyn StorageBackend,
    keys: &Keyring,
) -> Result<Vec<RegisteredDevice>, String> {
    let generation = keys.current_generation();
    let last_sync = |id: &str| {
        read_head(backend, keys, id)
            .ok()
            .flatten()
            .map_or(0, |h: HeadInfo| h.updated_ms)
    };
    let mut out: Vec<RegisteredDevice> = read_members(backend, keys, generation)?
        .into_iter()
        .map(|m| RegisteredDevice {
            last_sync_ms: last_sync(&m.device_id),
            device_id: m.device_id,
            name: m.name,
            added_at_ms: m.added_at_ms,
            revoked: false,
            key_generation: generation,
        })
        .collect();
    for r in read_revoked(backend, keys)? {
        out.retain(|d| d.device_id != r.device_id);
        out.push(RegisteredDevice {
            last_sync_ms: last_sync(&r.device_id),
            device_id: r.device_id,
            name: r.name,
            added_at_ms: r.revoked_at_ms,
            revoked: true,
            key_generation: generation.saturating_sub(1),
        });
    }
    Ok(out)
}

/// Removes `target` from the vault: rotates to a new vault key wrapped for
/// every remaining member, issues a new recovery key (returned; the old one
/// stops working) and drops the passphrase slot, which cannot be re-wrapped
/// without the passphrase. The revoked device keeps the old keys, so it can
/// still read what was synced before; it cannot read anything new.
pub fn revoke_device_and_rotate_key(
    backend: &dyn StorageBackend,
    keys: &mut Keyring,
    me: &DeviceKeypair,
    target: &str,
) -> Result<RecoveryKey, String> {
    if target == me.device_id {
        return Err("不能移除本设备".into());
    }
    let manifest = require_manifest(backend)?;
    let generation = keys.current_generation();
    if manifest.key_generation != generation {
        return Err("本机的密钥不是最新的，请先同步一次再操作".into());
    }
    let members = read_members(backend, keys, generation)?;
    let target_info = members
        .iter()
        .find(|m| m.device_id == target)
        .cloned()
        .ok_or("该设备不在当前成员列表中")?;
    let target_seq = read_head(backend, keys, target)?.map_or(0, |h| h.seq);

    let new_vk = VaultKey::generate(generation + 1);
    let recovery = RecoveryKey::generate();
    let signer = me.signing_key().map_err(|e| e.to_string())?;
    let mut remaining: Vec<MemberInfo> = members
        .into_iter()
        .filter(|m| m.device_id != target)
        .collect();
    if !remaining.iter().any(|m| m.device_id == me.device_id) {
        remaining.push(MemberInfo::of(me, "")?);
    }
    for m in &remaining {
        add_member(backend, &new_vk, m, me)?;
    }
    put_json(
        backend,
        RECOVERY,
        &WrappedKey::wrap(&new_vk, &recovery.x25519_public(), &signer),
    )?;
    backend.delete(PASSPHRASE)?;

    let mut revoked = read_revoked(backend, keys)?;
    revoked.retain(|r| r.device_id != target);
    revoked.push(RevokedDevice {
        device_id: target.to_string(),
        name: target_info.name,
        ed25519_pub_b64: target_info.ed25519_pub_b64,
        max_seq: target_seq,
        revoked_at_ms: now_ms(),
    });
    put_sealed(backend, &new_vk, REVOKED, &revoked)?;
    let mut next = keys.clone();
    next.insert(new_vk);
    store_keyring_file(backend, &next)?;
    backend.delete(&device_key_path(target))?;
    put_json(
        backend,
        MANIFEST,
        &VaultManifest {
            key_generation: generation + 1,
            ..manifest
        },
    )?;
    *keys = next;
    Ok(recovery)
}
