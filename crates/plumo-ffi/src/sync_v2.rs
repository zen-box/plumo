//! Sync v2: keep device, all key generations and progress together across calls.
use std::{
    collections::BTreeMap,
    ffi::c_char,
    path::Path,
    sync::{Mutex, MutexGuard},
};

use plumo_core::{
    crypto::DeviceKeypair,
    pairing::{GuestPoll, HostPoll, PairingGuest, PairingHost, join_pairing},
    sync::{self, Keyring, LocalSyncState, StorageBackend, SyncBackendConfig, SyncOptions},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{decode_key_32, err_json, ok_json, read_c_str, to_c_string};

// All v2 arguments are required UTF-8 strings. Keep unsafe marshaling here.
macro_rules! export {
    ($name:ident ($($arg:ident),+) $body:block) => {
        /// # Safety
        /// Arguments must point to readable NUL-terminated strings for this call.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name($($arg: *const c_char),+) -> *mut c_char {
            let run = || -> Result<*mut c_char, String> {
                $(let $arg = unsafe { read_c_str($arg) }?;)+
                $body
            };
            run().unwrap_or_else(err_json)
        }
    };
}

fn parse<T: DeserializeOwned>(s: &str) -> Result<T, String> {
    serde_json::from_str(s).map_err(|e| format!("invalid JSON: {e}"))
}

fn encode(value: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(value).map_err(|e| e.to_string())
}

fn backend(s: &str) -> Result<Box<dyn StorageBackend>, String> {
    parse::<SyncBackendConfig>(s)?.build()
}

fn validate_device(d: &DeviceKeypair) -> Result<(), String> {
    if !(1..=64).contains(&d.device_id.len())
        || !d
            .device_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("invalid device id".into());
    }
    d.signing_key().map_err(|e| e.to_string())?;
    d.x25519_secret().map_err(|e| e.to_string())?;
    Ok(())
}

fn device(s: &str) -> Result<DeviceKeypair, String> {
    let dev = parse(s)?;
    validate_device(&dev)?;
    Ok(dev)
}

#[derive(Serialize, Deserialize)]
struct Checkpoint {
    device: DeviceKeypair,
    encrypted: bool,
    keyring: BTreeMap<u32, String>,
    state: LocalSyncState,
}

impl Checkpoint {
    fn new(device: DeviceKeypair, keys: Keyring, vault_id: &str) -> Self {
        let mut state = LocalSyncState::default();
        state.start_vault(vault_id);
        Self {
            device,
            encrypted: !keys.is_empty(),
            keyring: keys.to_b64_map(),
            state,
        }
    }

    fn load(s: &str) -> Result<(Self, Keyring), String> {
        let cp: Self = parse(s)?;
        validate_device(&cp.device)?;
        let keys = Keyring::from_b64_map(&cp.keyring)?;
        if cp.encrypted == keys.is_empty()
            || cp.encrypted == cp.state.vault_id.is_empty()
            || cp.keyring.contains_key(&0)
            || (!cp.state.device_id.is_empty() && cp.state.device_id != cp.device.device_id)
        {
            return Err("invalid sync checkpoint".into());
        }
        Ok((cp, keys))
    }

    fn current(s: &str, remote: &dyn StorageBackend) -> Result<(Self, Keyring), String> {
        let (cp, keys) = Self::load(s)?;
        let manifest = sync::read_manifest(remote)?.ok_or("missing vault manifest")?;
        if !cp.encrypted
            || manifest.vault_id != cp.state.vault_id
            || manifest.key_generation != keys.current_generation()
        {
            return Err("vault or key generation mismatch; sync before managing keys".into());
        }
        Ok((cp, keys))
    }

    // Sync and GC can advance progress or refresh keys before a later operation fails.
    fn finish(
        mut self,
        keys: &Keyring,
        result: Result<Value, String>,
    ) -> Result<*mut c_char, String> {
        self.keyring = keys.to_b64_map();
        let saved = encode(&self)?;
        match result {
            Ok(mut data) => {
                data["checkpointJson"] = Value::String(saved);
                Ok(ok_json(data))
            }
            Err(error) => Ok(to_c_string(json!({"ok":false, "error":error, "checkpointJson":saved,
                "massDelete":sync::is_mass_delete_error(&error), "vaultMismatch":sync::is_vault_mismatch_error(&error)}).to_string())),
        }
    }
}

export!(plumo_sync_init_e2ee_v2(config, dev, name) {
    let me = device(&dev)?;
    let (keys, rec, id) = sync::init_encrypted_vault(&*backend(&config)?, &me, &name)?;
    Ok(ok_json(json!({"checkpointJson":encode(&Checkpoint::new(me, keys, &id))?,
        "vaultId":id, "recoveryKey":rec.to_formatted_string()})))
});

export!(plumo_sync_init_plaintext_v2(dev) {
    let cp = Checkpoint::new(device(&dev)?, Keyring::default(), "");
    Ok(ok_json(json!({"checkpointJson":encode(&cp)?})))
});

export!(plumo_sync_unlock_recovery_v2(config, dev, name, recovery) {
    let me = device(&dev)?;
    let (keys, id) = sync::unlock_with_recovery_key(&*backend(&config)?, &recovery, &me, &name)?;
    Ok(ok_json(json!({"checkpointJson":encode(&Checkpoint::new(me, keys, &id))?, "vaultId":id})))
});

export!(plumo_sync_unlock_passphrase_v2(config, dev, name, passphrase) {
    let me = device(&dev)?;
    let (keys, id) = sync::unlock_with_passphrase(&*backend(&config)?, &passphrase, &me, &name)?;
    Ok(ok_json(json!({"checkpointJson":encode(&Checkpoint::new(me, keys, &id))?, "vaultId":id})))
});

export!(plumo_sync_set_passphrase_v2(config, saved, passphrase) {
    let remote = backend(&config)?;
    let (cp, keys) = Checkpoint::current(&saved, &*remote)?;
    sync::set_passphrase(&*remote, &keys, &cp.device, &passphrase)?;
    Ok(ok_json(true))
});

export!(plumo_sync_regenerate_recovery_v2(config, saved) {
    let remote = backend(&config)?;
    let (cp, keys) = Checkpoint::current(&saved, &*remote)?;
    let rec = sync::regenerate_recovery_key(&*remote, &keys, &cp.device)?;
    Ok(ok_json(json!({"recoveryKey":rec.to_formatted_string()})))
});

export!(plumo_sync_devices_v2(config, saved) {
    let remote = backend(&config)?;
    let (_, keys) = Checkpoint::current(&saved, &*remote)?;
    Ok(ok_json(sync::list_registered_devices(&*remote, &keys)?))
});

export!(plumo_sync_revoke_device_v2(config, saved, target) {
    let remote = backend(&config)?;
    let (cp, mut keys) = Checkpoint::current(&saved, &*remote)?;
    let rec = sync::revoke_device_and_rotate_key(&*remote, &mut keys, &cp.device, &target)?;
    cp.finish(&keys, Ok(json!({"recoveryKey":rec.to_formatted_string()})))
});

export!(plumo_sync_gc_v2(config, saved) {
    let remote = backend(&config)?;
    let (mut cp, mut keys) = Checkpoint::load(&saved)?;
    keys.current()?;
    let result = sync::gc_remote_vault(&*remote, &mut keys, &cp.device, &mut cp.state);
    cp.finish(&keys, result.map(|r| json!({"deletedPacks":r.deleted_packs, "deletedBlobs":r.deleted_blobs,
        "deletedSessions":r.deleted_sessions, "freedBytes":r.freed_bytes})))
});

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct RunOptions {
    local_key_b64: Option<String>,
    allow_mass_delete: bool,
    rebind: bool,
}

export!(plumo_sync_run_v2(root, config, saved, options) {
    let cfg: SyncBackendConfig = parse(&config)?;
    let remote = cfg.build()?;
    let (mut cp, mut keys) = Checkpoint::load(&saved)?;
    let options: RunOptions = parse(&options)?;
    let local_key = decode_key_32(options.local_key_b64)?;
    let location = cfg.location_id();
    if !cp.state.location.is_empty() && cp.state.location != location {
        return Err("sync location changed; initialize or unlock separately".into());
    }
    let opts = SyncOptions { local_key: local_key.as_ref(), location: &location };
    let root = Path::new(&root);
    if options.rebind {
        cp.state.rebind(root);
    }
    cp.state.allow_mass_delete = options.allow_mass_delete;
    let result = if cp.encrypted {
        sync::sync_vault(root, &*remote, &mut keys, &cp.device, &mut cp.state, &opts)
    } else {
        sync::sync_vault_plaintext(root, &*remote, &cp.device.device_id, &mut cp.state, &opts)
    };
    cp.state.allow_mass_delete = false;
    cp.finish(&keys, result.map(|r| json!({"uploaded":r.uploaded, "downloaded":r.downloaded,
        "deleted":r.deleted, "conflicts":r.conflicts, "skipped":r.skipped,
        "keysChanged":r.keys_changed, "warnings":r.warnings})))
});

// The SPAKE host is deliberately not serializable. Keep one in-process offer,
// bound to its original backend. A stale UI callback must not approve a new offer.
struct Host {
    session: PairingHost,
    remote: Box<dyn StorageBackend>,
    device_id: String,
}
static HOST: Mutex<Option<Host>> = Mutex::new(None);

fn host(id: &str) -> Result<MutexGuard<'static, Option<Host>>, String> {
    let slot = HOST.try_lock().map_err(|_| "host busy")?;
    if !slot.as_ref().is_some_and(|h| h.session.session_id == id) {
        return Err("unknown pairing session".into());
    }
    Ok(slot)
}

export!(plumo_pair_host_start_v2(config, saved) {
    let mut slot = HOST.try_lock().map_err(|_| "host busy")?;
    if slot.is_some() {
        return Err("cancel the active pairing session first".into());
    }
    let remote = backend(&config)?;
    let (cp, _) = Checkpoint::current(&saved, &*remote)?;
    let session = PairingHost::start(&*remote)?;
    let data = json!({"sessionId":session.session_id, "code":session.code, "uri":session.uri(),
        "expiresAtMs":session.expires_at_ms});
    *slot = Some(Host { session, remote, device_id: cp.device.device_id.clone() });
    Ok(ok_json(data))
});

export!(plumo_pair_host_poll_v2(id) {
    let mut slot = host(&id)?;
    let h = slot.as_mut().ok_or("no host")?;
    let status = h.session.poll(&*h.remote)?;
    if matches!(status, HostPoll::Failed | HostPoll::Expired) {
        *slot = None;
    }
    Ok(ok_json(match status {
        HostPoll::Waiting => json!({"status":"waiting"}),
        HostPoll::Request { device_id, name } => json!({"status":"request", "deviceId":device_id, "name":name}),
        HostPoll::Failed => json!({"status":"failed"}),
        HostPoll::Expired => json!({"status":"expired"}),
    }))
});

export!(plumo_pair_host_approve_v2(id, saved) {
    let mut slot = host(&id)?;
    let h = slot.as_mut().ok_or("no host")?;
    let (cp, keys) = Checkpoint::current(&saved, &*h.remote)?;
    if h.device_id != cp.device.device_id {
        return Err("wrong pairing host".into());
    }
    h.session.approve(&*h.remote, &keys, &cp.device)?;
    *slot = None;
    Ok(ok_json(true))
});

export!(plumo_pair_host_cancel_v2(id) {
    let h = host(&id)?.take().ok_or("no host")?;
    h.session.cancel(&*h.remote)?;
    Ok(ok_json(true))
});

#[derive(Serialize, Deserialize)]
struct Guest {
    device: DeviceKeypair,
    session: PairingGuest,
    location: String,
}

export!(plumo_pair_join_v2(config, code, dev, name) {
    let cfg: SyncBackendConfig = parse(&config)?;
    let device = device(&dev)?;
    let session = join_pairing(&*cfg.build()?, &code, &device, &name)?;
    let guest = Guest { device, session, location: cfg.location_id() };
    Ok(ok_json(json!({"guestJson":encode(&guest)?, "expiresAtMs":guest.session.expires_at_ms})))
});

export!(plumo_pair_guest_poll_v2(config, saved) {
    let guest: Guest = parse(&saved)?;
    let cfg: SyncBackendConfig = parse(&config)?;
    let sid = &guest.session.session_id;
    if cfg.location_id() != guest.location || sid.len() != 32 || !sid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid guest session or location".into());
    }
    validate_device(&guest.device)?;
    Ok(ok_json(match guest.session.poll(&*cfg.build()?, &guest.device)? {
        GuestPoll::Waiting => json!({"status":"waiting"}),
        GuestPoll::Expired => json!({"status":"expired"}),
        GuestPoll::Rejected => json!({"status":"rejected"}),
        GuestPoll::Accepted { keyring, vault_id } => {
            let cp = Checkpoint::new(guest.device, keyring, &vault_id);
            json!({"status":"accepted", "vaultId":vault_id, "checkpointJson":encode(&cp)?})
        }
    }))
});
