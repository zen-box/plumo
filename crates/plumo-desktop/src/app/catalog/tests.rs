use super::{Action, BuiltinScriptEngine, LocalSecurityMode, NoteContext, PICKS, Status, store};
use plumo_core::plugin::{UiNode, plugins_dir, run_enabled_plugins, scan_plugins, sha256_hex};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("plumo-catalog-{}-{now}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn every_pick_runs_only_after_explicit_trust() {
    let tmp = Temp::new();
    let mut trust = BTreeMap::new();
    let sample = NoteContext {
        words: 250,
        reading_minutes: 1,
        headings: 4,
        lines: 17,
        ..Default::default()
    };
    for (i, pkg) in PICKS.iter().enumerate() {
        assert_eq!(store::inspect(&tmp.0, &trust, true)[i], Status::Available);
        store::apply(&tmp.0, &mut trust, true, pkg, Action::Install).unwrap();
        assert!(trust.is_empty());
        let list = scan_plugins(&tmp.0, &trust);
        assert!(run_enabled_plugins(&list, &sample, &BuiltinScriptEngine).is_empty());
        let plugin = list.iter().find(|p| p.manifest.id == pkg.id).unwrap();
        assert_eq!(plugin.manifest.permissions, ["notes:read"]);
        assert_eq!(plugin.sha256, sha256_hex(pkg.source.as_bytes()));
        store::apply(&tmp.0, &mut trust, true, pkg, Action::Enable).unwrap();
        assert_eq!(store::inspect(&tmp.0, &trust, true)[i], Status::Enabled);
        let outputs =
            run_enabled_plugins(&scan_plugins(&tmp.0, &trust), &sample, &BuiltinScriptEngine);
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].plugin_id, pkg.id);
        match outputs[0].status_bar.as_ref().unwrap() {
            UiNode::Badge { text, .. } => assert_eq!(text, "~1 min"),
            UiNode::Progress { value, .. } => assert_eq!(*value, 0.25),
            UiNode::Text { text, .. } => assert_eq!(text, "4 H · 17 L"),
            node => panic!("unexpected status bar: {node:?}"),
        }
        store::apply(&tmp.0, &mut trust, true, pkg, Action::Revoke).unwrap();
        assert_eq!(store::inspect(&tmp.0, &trust, true)[i], Status::Installed);
    }
}

#[test]
fn same_size_edits_and_redirected_entry_are_not_trusted_or_replaced() {
    let tmp = Temp::new();
    let pkg = &PICKS[0];
    let mut trust = BTreeMap::new();
    store::apply(&tmp.0, &mut trust, true, pkg, Action::Install).unwrap();
    let dir = plugins_dir(&tmp.0).join(pkg.id);
    let entry = dir.join("main.js");
    let modified = pkg.source.replace("info", "warn");
    assert_eq!(modified.len(), pkg.source.len());
    fs::write(&entry, &modified).unwrap();
    assert_eq!(store::inspect(&tmp.0, &trust, true)[0], Status::Changed);
    for action in [Action::Enable, Action::Install] {
        assert!(store::apply(&tmp.0, &mut trust, true, pkg, action).is_err());
    }
    assert_eq!(fs::read_to_string(&entry).unwrap(), modified);
    fs::write(&entry, pkg.source).unwrap();
    let manifest = dir.join("manifest.json");
    fs::write(
        &manifest,
        pkg.manifest().replace("main.js", "../outside.js"),
    )
    .unwrap();
    assert!(store::apply(&tmp.0, &mut trust, true, pkg, Action::Enable).is_err());
    assert!(trust.is_empty());
    fs::write(&manifest, pkg.manifest()).unwrap();
    store::apply(&tmp.0, &mut trust, true, pkg, Action::Enable).unwrap();
    fs::write(
        &manifest,
        pkg.manifest().replace("notes:read", "notes:edit"),
    )
    .unwrap();
    assert_eq!(store::inspect(&tmp.0, &trust, true)[0], Status::Changed);
    store::apply(&tmp.0, &mut trust, true, pkg, Action::Revoke).unwrap();
    assert!(trust.is_empty());
}

#[test]
fn shared_trust_duplicate_id_and_partial_install_block_writes() {
    let tmp = Temp::new();
    let pkg = &PICKS[0];
    let mut trust = BTreeMap::from([(pkg.id.to_owned(), sha256_hex(pkg.source.as_bytes()))]);
    assert_eq!(store::inspect(&tmp.0, &trust, true)[0], Status::PriorTrust);
    assert!(store::apply(&tmp.0, &mut trust, true, pkg, Action::Install).is_err());
    assert!(!plugins_dir(&tmp.0).exists());
    store::apply(&tmp.0, &mut trust, true, pkg, Action::Revoke).unwrap();
    let other = plugins_dir(&tmp.0).join("different-folder");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("manifest.json"), pkg.manifest()).unwrap();
    assert_eq!(store::inspect(&tmp.0, &trust, true)[0], Status::Duplicate);
    assert!(store::apply(&tmp.0, &mut trust, true, pkg, Action::Install).is_err());
    let target = plugins_dir(&tmp.0).join(pkg.id);
    fs::rename(other, &target).unwrap();
    assert_eq!(store::inspect(&tmp.0, &trust, true)[0], Status::Changed);
    assert!(store::apply(&tmp.0, &mut trust, true, pkg, Action::Install).is_err());
    assert!(!target.join("main.js").exists());
}

#[test]
fn protected_vault_only_offers_bundled_information() {
    let tmp = Temp::new();
    let mut trust = BTreeMap::new();
    for mode in [
        LocalSecurityMode::AutoEncrypted,
        LocalSecurityMode::PasswordLocked,
    ] {
        assert!(!store::writable(mode, false, false));
        assert!(store::writable(mode, false, true));
        assert!(!store::writable(mode, true, true));
    }
    assert!(!store::writable(LocalSecurityMode::Plaintext, true, false));
    assert_eq!(store::inspect(&tmp.0, &trust, false)[0], Status::Protected);
    for action in [Action::Install, Action::Enable, Action::Revoke] {
        assert!(store::apply(&tmp.0, &mut trust, false, &PICKS[0], action).is_err());
    }
    assert_eq!(fs::read_dir(&tmp.0).unwrap().count(), 0);
}

#[test]
fn unlocked_encrypted_vault_installs_public_plugin_without_touching_note() {
    let tmp = Temp::new();
    let note = tmp.0.join("private.md");
    let key = [7; 32];
    let original = plumo_core::local_vault::encrypt_local_bytes(&key, b"private test content");
    fs::write(&note, &original).unwrap();
    let mut trust = BTreeMap::new();
    let allowed = store::writable(LocalSecurityMode::PasswordLocked, false, true);
    store::apply(&tmp.0, &mut trust, allowed, &PICKS[0], Action::Install).unwrap();
    assert!(trust.is_empty());
    assert_eq!(fs::read(note).unwrap(), original);
}

#[cfg(any(unix, windows))]
#[test]
fn redirected_plugins_folder_is_not_followed() {
    let tmp = Temp::new();
    let outside = Temp::new();
    let mut trust = BTreeMap::new();
    fs::create_dir(tmp.0.join(".plumo")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside.0, plugins_dir(&tmp.0)).unwrap();
    #[cfg(windows)]
    if let Err(err) = std::os::windows::fs::symlink_dir(&outside.0, plugins_dir(&tmp.0)) {
        if err.raw_os_error() == Some(1314) {
            return; // Windows without symlink privileges.
        }
        panic!("{err}");
    }
    assert_eq!(store::inspect(&tmp.0, &trust, true)[0], Status::Blocked);
    assert!(store::apply(&tmp.0, &mut trust, true, &PICKS[0], Action::Install).is_err());
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 0);
}
