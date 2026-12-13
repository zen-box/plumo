//! Owned inputs for a worker. Return partial progress even on errors.
use std::path::PathBuf;

use plumo_core::{
    crypto::DeviceKeypair,
    local_vault::LocalSecurityMode,
    sync::{
        Keyring, LocalSyncState, StorageBackend, SyncBackendConfig, SyncOptions, SyncReport,
        VAULT_FORMAT, read_manifest, sync_vault, sync_vault_plaintext,
    },
};

use crate::state::AppState;

pub(super) fn checked_backend(
    cfg: &SyncBackendConfig,
    id: &str,
    generation: Option<u32>,
) -> Result<Box<dyn StorageBackend>, String> {
    let backend = cfg.build()?;
    let manifest = read_manifest(backend.as_ref())?.ok_or("未找到云端加密库")?;
    if manifest.format_version != VAULT_FORMAT {
        return Err("旧格式加密库不能直接升级，请备份本地笔记并使用新的同步位置".into());
    }
    if manifest.vault_id != id {
        return Err("同步位置的加密库已更换，请重新解锁".into());
    }
    if generation.is_some_and(|g| g != manifest.key_generation) {
        return Err("密钥版本已变化，请先同步".into());
    }
    Ok(backend)
}

pub(crate) struct SyncJob {
    cfg: SyncBackendConfig,
    root: PathBuf,
    local_key: Option<[u8; 32]>,
    device: DeviceKeypair,
    state: LocalSyncState,
    keys: Option<Keyring>,
    vault_id: String,
}

impl SyncJob {
    pub(crate) fn new(
        app: &AppState,
        root: PathBuf,
        local_key: Option<[u8; 32]>,
        device: DeviceKeypair,
    ) -> Result<Self, String> {
        if app.local_security_mode != LocalSecurityMode::Plaintext && local_key.is_none() {
            return Err("请先解锁本地笔记库".into());
        }
        let cfg = app.sync_backend.clone();
        let mut state = app.sync_state.clone();
        let keys = if app.sync_e2ee_enabled {
            let keys = app
                .keyring_for(&cfg)
                .ok_or("请先初始化或解锁此位置的加密库")?;
            if state.mode == "plain" || state.vault_id != app.sync_key_vault {
                state.start_vault(&app.sync_key_vault);
            }
            Some(keys)
        } else {
            None
        };
        Ok(Self {
            cfg,
            root,
            local_key,
            device,
            state,
            keys,
            vault_id: app.sync_key_vault.clone(),
        })
    }

    pub(crate) fn run(&mut self, confirm_delete: bool) -> Result<SyncReport, String> {
        let location = self.cfg.location_id();
        let opts = SyncOptions {
            location: &location,
            local_key: self.local_key.as_ref(),
        };
        self.state.allow_mass_delete = confirm_delete;
        if let Some(keys) = &mut self.keys {
            let backend = checked_backend(&self.cfg, &self.vault_id, None)?;
            sync_vault(
                &self.root,
                backend.as_ref(),
                keys,
                &self.device,
                &mut self.state,
                &opts,
            )
        } else {
            let backend = self.cfg.build()?;
            sync_vault_plaintext(
                &self.root,
                backend.as_ref(),
                &self.device.device_id,
                &mut self.state,
                &opts,
            )
        }
    }

    pub(crate) fn commit(mut self, app: &mut AppState) {
        self.state.allow_mass_delete = false;
        app.sync_state = self.state;
        if let Some(keys) = self.keys {
            app.sync_keyring = keys.to_b64_map();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{PairAction, PairResult, PairSession, pair_step};
    use super::*;
    use plumo_core::sync::init_encrypted_vault;
    use std::{fs, time::SystemTime};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let stamp = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let root =
                std::env::temp_dir().join(format!("plumo-desktop-{}-{stamp}", std::process::id()));
            fs::create_dir(&root).unwrap();
            for dir in ["remote", "a", "b"] {
                fs::create_dir(root.join(dir)).unwrap();
            }
            Self(root)
        }

        fn config(&self) -> SyncBackendConfig {
            SyncBackendConfig::LocalFolder {
                path: self.0.join("remote"),
            }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn desktop_pair_approve_restart_and_sync_both_ways() -> Result<(), String> {
        let env = Fixture::new();
        let cfg = env.config();
        let a = DeviceKeypair::generate("desktop-a");
        let b = DeviceKeypair::generate("desktop-b");
        let (keys, _, id) = init_encrypted_vault(cfg.build()?.as_ref(), &a, "A")?;
        let host_step =
            |action, session| pair_step(action, session, &cfg, &id, Some(&keys), &a, "");
        let PairResult::Pending(host) = host_step(PairAction::Start, None)? else {
            panic!()
        };
        let PairSession::Host(h, _) = &host else {
            panic!()
        };
        let PairResult::Pending(guest) =
            pair_step(PairAction::Join, None, &cfg, "", None, &b, &h.code)?
        else {
            panic!()
        };
        let PairResult::Pending(guest) =
            pair_step(PairAction::Refresh, Some(guest), &cfg, "", None, &b, "")?
        else {
            panic!()
        };
        let PairResult::Pending(host) = host_step(PairAction::Refresh, Some(host))? else {
            panic!()
        };
        assert!(matches!(&host, PairSession::Host(_, Some(req)) if req.contains("desktop-b")));
        assert!(matches!(
            host_step(PairAction::Approve, Some(host))?,
            PairResult::Approved
        ));
        let PairResult::Joined(guest_keys, guest_id) =
            pair_step(PairAction::Refresh, Some(guest), &cfg, "", None, &b, "")?
        else {
            panic!()
        };
        assert_eq!(id, guest_id);
        let mut first = AppState {
            sync_backend: cfg.clone(),
            sync_device: Some(a.clone()),
            ..Default::default()
        };
        let mut second = AppState {
            sync_backend: cfg.clone(),
            sync_device: Some(b.clone()),
            ..Default::default()
        };
        first.attach_vault(keys, id, cfg.location_id(), &env.0.join("a"));
        second.attach_vault(guest_keys, guest_id, cfg.location_id(), &env.0.join("b"));
        let run = |app: &mut AppState, dir: &str| -> Result<(), String> {
            let mut job =
                SyncJob::new(app, env.0.join(dir), None, app.sync_device.clone().unwrap())?;
            job.run(false)?;
            job.commit(app);
            *app = serde_json::from_slice(&serde_json::to_vec(app).unwrap()).unwrap();
            Ok(())
        };
        fs::write(env.0.join("a/one.md"), "from A").unwrap();
        run(&mut first, "a")?;
        run(&mut second, "b")?;
        assert_eq!(
            fs::read_to_string(env.0.join("b/one.md")).unwrap(),
            "from A"
        );
        fs::write(env.0.join("b/two.md"), "from B").unwrap();
        run(&mut second, "b")?;
        run(&mut first, "a")?;
        assert_eq!(
            fs::read_to_string(env.0.join("a/two.md")).unwrap(),
            "from B"
        );
        Ok(())
    }

    #[test]
    fn unlocking_again_preserves_progress_and_requires_folder_confirmation() -> Result<(), String> {
        let env = Fixture::new();
        let cfg = env.config();
        let dev = DeviceKeypair::generate("desktop-test");
        let (keys, _, id) = init_encrypted_vault(cfg.build()?.as_ref(), &dev, "A")?;
        let mut app = AppState {
            sync_backend: cfg.clone(),
            sync_device: Some(dev.clone()),
            ..Default::default()
        };
        let a = env.0.join("a");
        let b = env.0.join("b");
        app.attach_vault(keys.clone(), id.clone(), cfg.location_id(), &a);
        fs::write(a.join("private.md"), "A").unwrap();
        let mut job = SyncJob::new(&app, a, None, dev.clone())?;
        job.run(false)?;
        job.commit(&mut app);
        app.attach_vault(keys, id, cfg.location_id(), &b);
        assert!(app.sync_state.files.contains_key("private.md"));
        let mut job = SyncJob::new(&app, b.clone(), None, dev)?;
        assert!(plumo_core::sync::is_vault_mismatch_error(
            &job.run(false).unwrap_err()
        ));
        assert!(!b.join("private.md").exists());
        Ok(())
    }

    #[test]
    fn old_configuration_and_v1_remote_are_not_reused_or_overwritten() {
        let env = Fixture::new();
        let cfg = env.config();
        let manifest = br#"{"format_version":1,"vault_id":"old","key_generation":1}"#;
        let file = env.0.join("remote/vault.json");
        fs::write(&file, manifest).unwrap();
        let mut app: AppState = serde_json::from_str(r#"{"sync_vk_b64":"old","dark_mode":true,"sync_state":{"known_files":{},"vault_id":"old"}}"#).unwrap();
        assert!(app.dark_mode && app.keyring_for(&cfg).is_none());
        let dev = DeviceKeypair::generate("desktop-test");
        app.sync_backend = cfg.clone();
        assert!(SyncJob::new(&app, env.0.join("a"), None, dev.clone()).is_err());
        assert!(checked_backend(&cfg, "old", None).is_err());
        assert!(init_encrypted_vault(cfg.build().unwrap().as_ref(), &dev, "test").is_err());
        let other = Fixture::new();
        let (mut keys, _, _) =
            init_encrypted_vault(other.config().build().unwrap().as_ref(), &dev, "A").unwrap();
        fs::write(env.0.join("a/private.md"), "not for v1").unwrap();
        assert!(
            sync_vault(
                &env.0.join("a"),
                cfg.build().unwrap().as_ref(),
                &mut keys,
                &dev,
                &mut LocalSyncState::default(),
                &SyncOptions::default(),
            )
            .is_err()
        );
        app.sync_e2ee_enabled = false;
        let mut job = SyncJob::new(&app, env.0.join("a"), None, dev.clone()).unwrap();
        assert!(job.run(true).is_err());
        job.commit(&mut app);
        assert!(!app.sync_state.allow_mass_delete);
        assert_eq!(fs::read(file).unwrap(), manifest);
        assert_eq!(fs::read_dir(env.0.join("remote")).unwrap().count(), 1);
        app.local_security_mode = LocalSecurityMode::PasswordLocked;
        assert!(SyncJob::new(&app, env.0.join("a"), None, dev).is_err());
    }
}
