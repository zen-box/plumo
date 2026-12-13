//! End-to-end tests of the sync engine against a local folder "remote".

use std::time::{Duration, SystemTime};

use super::*;
use crate::crypto::RecoveryKey;

struct Env {
    dir: PathBuf,
    backend: LocalFolderBackend,
}

impl Env {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("plumo_sync_{tag}_{}", random_hex(4)));
        let backend = LocalFolderBackend::new(dir.join("remote")).unwrap();
        Self { dir, backend }
    }

    /// Creates the encrypted vault on a first device.
    fn init(&self, id: &str) -> (Dev, RecoveryKey) {
        let kp = DeviceKeypair::generate(id);
        let (keys, recovery, vault_id) = init_encrypted_vault(&self.backend, &kp, id).unwrap();
        (self.device(kp, keys, &vault_id), recovery)
    }

    /// Adds a device with the recovery key.
    fn join(&self, id: &str, recovery: &RecoveryKey) -> Dev {
        let kp = DeviceKeypair::generate(id);
        let (keys, vault_id) =
            unlock_with_recovery_key(&self.backend, &recovery.to_formatted_string(), &kp, id)
                .unwrap();
        self.device(kp, keys, &vault_id)
    }

    /// A device for plain (unencrypted) sync.
    fn plain(&self, id: &str) -> Dev {
        self.device(DeviceKeypair::generate(id), Keyring::default(), "")
    }

    fn device(&self, kp: DeviceKeypair, keys: Keyring, vault_id: &str) -> Dev {
        let root = self.dir.join(&kp.device_id);
        fs::create_dir_all(&root).unwrap();
        let mut state = LocalSyncState::default();
        state.start_vault(vault_id);
        Dev {
            kp,
            keys,
            state,
            root,
            local_key: None,
        }
    }

    fn remote(&self, key: &str) -> PathBuf {
        local_path(&self.dir.join("remote"), key)
    }

    fn count(&self, prefix: &str) -> usize {
        self.backend.list(prefix).unwrap().len()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct Dev {
    kp: DeviceKeypair,
    keys: Keyring,
    state: LocalSyncState,
    root: PathBuf,
    local_key: Option<[u8; 32]>,
}

impl Dev {
    fn sync(&mut self, env: &Env) -> Result<SyncReport, String> {
        let opts = SyncOptions {
            local_key: self.local_key.as_ref(),
            location: "test",
        };
        sync_vault(
            &self.root,
            &env.backend,
            &mut self.keys,
            &self.kp,
            &mut self.state,
            &opts,
        )
    }

    /// A sync that must succeed without warnings.
    #[track_caller]
    fn sync_ok(&mut self, env: &Env) -> SyncReport {
        let report = self
            .sync(env)
            .unwrap_or_else(|e| panic!("{} failed to sync: {e}", self.kp.device_id));
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        report
    }

    #[track_caller]
    fn plain_sync(&mut self, env: &Env) -> SyncReport {
        let opts = SyncOptions {
            local_key: self.local_key.as_ref(),
            location: "test",
        };
        let id = self.kp.device_id.clone();
        sync_vault_plaintext(&self.root, &env.backend, &id, &mut self.state, &opts)
            .unwrap_or_else(|e| panic!("{id} failed to sync: {e}"))
    }

    fn write(&self, rel: &str, text: &str) {
        self.write_bytes(rel, text.as_bytes());
    }

    fn write_bytes(&self, rel: &str, data: &[u8]) {
        let path = local_path(&self.root, rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn read(&self, rel: &str) -> Option<String> {
        fs::read_to_string(local_path(&self.root, rel)).ok()
    }

    fn remove(&self, rel: &str) {
        fs::remove_file(local_path(&self.root, rel)).unwrap();
    }

    /// Every file outside `.plumo/`, with its content.
    fn snapshot(&self) -> BTreeMap<String, String> {
        fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, String>) {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let rel = join_name(prefix, &entry.file_name().to_string_lossy());
                if entry.file_type().unwrap().is_dir() {
                    if rel != ".plumo" {
                        walk(&entry.path(), &rel, out);
                    }
                } else {
                    let data = fs::read(entry.path()).unwrap();
                    out.insert(rel, String::from_utf8_lossy(&data).into_owned());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.root, "", &mut out);
        out
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if entry.file_name() == name {
            return Some(path);
        }
    }
    None
}

/// Deterministic incompressible bytes.
fn pattern(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn backdate(path: &Path, days: u64) {
    let when = SystemTime::now() - Duration::from_secs(days * 86_400);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

/// Writes a log batch and head for `kp` the way a (possibly hostile)
/// device would.
fn put_batch(
    env: &Env,
    vk: &VaultKey,
    kp: &DeviceKeypair,
    vault_id: &str,
    seq: u64,
    entries: Vec<LogEntry>,
) {
    let sealed = seal_batch(vk, kp, vault_id, seq, entries).unwrap();
    env.backend
        .put(&log_key(&kp.device_id, seq), &sealed)
        .unwrap();
    let head = serde_json::to_vec(&HeadInfo {
        seq,
        updated_ms: now_ms(),
    })
    .unwrap();
    env.backend
        .put(&head_key(&kp.device_id), &vk.encrypt_object(&head))
        .unwrap();
}

/// A well-formed entry whose content does not exist.
fn fake_entry(rel: &str, device: &str, seq: u64) -> LogEntry {
    let hash = "ab".repeat(32);
    LogEntry {
        rel_path: rel.into(),
        deleted: false,
        object: Some(ObjectLoc {
            object_id: hash.clone(),
            pack_id: None,
            offset: 0,
            len: 1,
            chunks: Vec::new(),
        }),
        mtime_ms: now_ms(),
        device_id: device.into(),
        seq,
        hash,
        size: 1,
        vv: BTreeMap::from([(device.to_string(), seq)]),
    }
}

// ---------------------------------------------------------------------------
// Merging rules

fn version(device: &str, seq: u64, stamp: u64, text: Option<&str>, vv: &[(&str, u64)]) -> LogEntry {
    let hash = text.map(|t| sha256_hex(t.as_bytes())).unwrap_or_default();
    LogEntry {
        rel_path: "n.md".into(),
        deleted: text.is_none(),
        object: text.map(|_| ObjectLoc {
            object_id: hash.clone(),
            pack_id: None,
            offset: 0,
            len: 1,
            chunks: Vec::new(),
        }),
        mtime_ms: stamp,
        device_id: device.into(),
        seq,
        hash,
        size: 0,
        vv: vv.iter().map(|(d, s)| (d.to_string(), *s)).collect(),
    }
}

fn known_of(e: &LogEntry) -> KnownFile {
    KnownFile {
        hash: e.hash.clone(),
        size: e.size,
        deleted: e.deleted,
        stamp: e.mtime_ms,
        device_id: e.device_id.clone(),
        vv: e.vv.clone(),
        remote_fp: None,
    }
}

fn h(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

#[test]
fn concurrent_versions_are_settled_the_same_way_everywhere() {
    let base = version("d-a", 1, 100, Some("v1"), &[("d-a", 1)]);
    let a = version("d-a", 2, 1_000, Some("A"), &[("d-a", 2)]);
    let b = version("d-b", 1, 2_000, Some("B"), &[("d-a", 1), ("d-b", 1)]);
    let known = known_of(&base);
    let v1 = h("v1");

    // A third device sees both, in either order.
    for entries in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
        let d = decide("n.md", Some(&known), &entries, Some((&v1, 500)), "d-c").unwrap();
        assert_eq!(d.write.as_ref().unwrap().hash, h("B"));
        assert_eq!(d.copies.len(), 1);
        assert_eq!(d.copies[0].rel, conflict_path("n.md", "d-a", 1_000));
        assert_eq!(
            d.known.vv,
            BTreeMap::from([("d-a".into(), 2), ("d-b".into(), 1)])
        );
    }
    // Device A keeps the same copy, made from its own file.
    let d = decide(
        "n.md",
        Some(&known_of(&a)),
        std::slice::from_ref(&b),
        Some((&h("A"), 900)),
        "d-a",
    )
    .unwrap();
    assert_eq!(d.write.as_ref().unwrap().hash, h("B"));
    assert_eq!(d.copies[0].rel, conflict_path("n.md", "d-a", 1_000));
    assert!(d.copies[0].from.is_none());
    // Device B keeps its version and copies A's.
    let d = decide(
        "n.md",
        Some(&known_of(&b)),
        std::slice::from_ref(&a),
        Some((&h("B"), 900)),
        "d-b",
    )
    .unwrap();
    assert!(d.write.is_none());
    assert_eq!(d.copies[0].rel, conflict_path("n.md", "d-a", 1_000));
}

#[test]
fn edits_beat_deletions_and_local_edits_are_kept() {
    let base = version("d-a", 1, 100, Some("v1"), &[("d-a", 1)]);
    let known = known_of(&base);
    let v1 = h("v1");
    let deletion = version("d-a", 2, 9_000, None, &[("d-a", 2)]);
    let edit = version("d-b", 1, 1_000, Some("B"), &[("d-a", 1), ("d-b", 1)]);

    // A concurrent edit wins over a later deletion.
    let d = decide(
        "n.md",
        Some(&known),
        &[deletion.clone(), edit.clone()],
        Some((&v1, 0)),
        "d-c",
    )
    .unwrap();
    assert!(!d.trash && !d.known.deleted);
    assert_eq!(d.write.unwrap().hash, h("B"));

    // An unchanged file follows a deletion.
    let d = decide(
        "n.md",
        Some(&known),
        std::slice::from_ref(&deletion),
        Some((&v1, 0)),
        "d-c",
    )
    .unwrap();
    assert!(d.trash && d.known.deleted);

    // A file edited here is never overwritten or deleted.
    let mine = h("mine");
    let d = decide(
        "n.md",
        Some(&known),
        &[deletion.clone(), edit.clone()],
        Some((&mine, 0)),
        "d-c",
    )
    .unwrap();
    assert!(d.write.is_none() && !d.trash);
    assert_eq!(d.copies.len(), 1);
    assert_eq!(d.copies[0].hash, h("B"));

    // A file deleted here comes back when it was edited elsewhere.
    let d = decide(
        "n.md",
        Some(&known),
        std::slice::from_ref(&edit),
        None,
        "d-c",
    )
    .unwrap();
    assert_eq!(d.write.unwrap().hash, h("B"));

    // Seen before: nothing to do.
    assert!(
        decide(
            "n.md",
            Some(&known_of(&edit)),
            std::slice::from_ref(&edit),
            Some((&h("B"), 0)),
            "d-c",
        )
        .is_none()
    );
}

#[test]
fn a_file_never_synced_here_meets_a_remote_one() {
    let remote = version("d-a", 1, 5_000, Some("remote"), &[("d-a", 1)]);
    let mine = h("mine");
    // The local file is newer: it stays and is pushed next.
    let d = decide(
        "n.md",
        None,
        std::slice::from_ref(&remote),
        Some((&mine, 6_000)),
        "d-b",
    )
    .unwrap();
    assert!(d.write.is_none());
    assert_eq!(d.copies[0].rel, conflict_path("n.md", "d-a", 5_000));
    // The remote file is newer: the local one becomes a copy.
    let d = decide(
        "n.md",
        None,
        std::slice::from_ref(&remote),
        Some((&mine, 4_000)),
        "d-b",
    )
    .unwrap();
    assert_eq!(d.write.unwrap().hash, h("remote"));
    assert_eq!(d.copies[0].rel, conflict_path("n.md", "d-b", 4_000));
    assert!(d.copies[0].from.is_none());
    // Same content: just recorded.
    let d = decide("n.md", None, &[remote], Some((&h("remote"), 1)), "d-b").unwrap();
    assert!(d.write.is_none() && d.copies.is_empty());
}

#[test]
fn paths_are_checked_and_conflict_names_are_stable() {
    for ok in [
        "a.md",
        "dir/sub/b.md",
        ".plumo/settings.json",
        "日记/2026.md",
        "a b/c.md",
    ] {
        assert!(check_rel(ok), "{ok}");
    }
    for bad in [
        "",
        "../a.md",
        "a/../b.md",
        "/a.md",
        "a//b.md",
        "C:/a.md",
        "a\\b.md",
        "a/./b.md",
        ".plumo/trash/a.md",
        ".plumo/sync/x.part",
        "x/.git/HEAD",
        "node_modules/x.js",
        "CON.md",
        "aux",
        "Thumbs.db",
        "a /b.md",
        "a./b.md",
        "~$doc.docx",
        "x.md.plumo-tmp",
    ] {
        assert!(!check_rel(bad), "{bad}");
    }
    let ms = 1_797_141_901_000;
    assert_eq!(
        conflict_path("dir/note.md", "d-abc_123-xyz", ms),
        "dir/note.conflict-dabc123x-20261213-060501.md"
    );
    assert_eq!(
        conflict_path("README", "d-a", ms),
        "README.conflict-da-20261213-060501"
    );
    assert_eq!(
        conflict_path(".env", "d-a", ms),
        ".env.conflict-da-20261213-060501"
    );
    let long = format!("{}.md", "长".repeat(80));
    let copy = conflict_path(&long, "d-a", ms);
    assert!(
        copy.len() <= 255 && copy.ends_with(".md") && safe_segment(&copy),
        "{copy}"
    );
}

// ---------------------------------------------------------------------------
// The engine

#[test]
fn concurrent_edits_on_three_devices_converge() {
    let env = Env::new("conv");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    let mut c = env.join("d-c", &recovery);

    a.write("note.md", "v1");
    assert_eq!(a.sync_ok(&env).uploaded, 1);
    assert_eq!(b.sync_ok(&env).downloaded, 1);
    assert_eq!(c.sync_ok(&env).downloaded, 1);

    a.write("note.md", "edit from A");
    b.write("note.md", "edit from B");
    a.sync_ok(&env);
    // B pushes without seeing A's edit, as if both ran at the same moment.
    let head = env.remote("heads/d-a");
    let hidden = env.dir.join("hidden-head");
    fs::rename(&head, &hidden).unwrap();
    b.sync_ok(&env);
    fs::rename(&hidden, &head).unwrap();

    assert_eq!(c.sync_ok(&env).conflicts, 1);
    assert_eq!(a.sync_ok(&env).conflicts, 1);
    assert_eq!(b.sync_ok(&env).conflicts, 1);
    for dev in [&mut a, &mut b, &mut c] {
        let r = dev.sync_ok(&env);
        assert_eq!(
            (r.uploaded, r.downloaded, r.conflicts),
            (0, 0, 0),
            "{}",
            dev.kp.device_id
        );
    }

    let snap = a.snapshot();
    assert_eq!(snap, b.snapshot());
    assert_eq!(snap, c.snapshot());
    assert_eq!(snap.len(), 2, "{snap:?}");
    assert_eq!(snap["note.md"], "edit from B");
    let (copy, text) = snap.iter().find(|(k, _)| *k != "note.md").unwrap();
    assert!(
        copy.starts_with("note.conflict-da-") && copy.ends_with(".md"),
        "{copy}"
    );
    assert_eq!(text, "edit from A");
}

#[test]
fn remote_deletions_go_to_the_trash_and_edits_beat_deletions() {
    let env = Env::new("del");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    a.write("a.md", "x");
    a.write("dir/b.md", "y");
    a.sync_ok(&env);
    b.sync_ok(&env);

    a.remove("a.md");
    a.sync_ok(&env);
    assert_eq!(b.sync_ok(&env).deleted, 1);
    assert_eq!(b.read("a.md"), None);
    let trashed = find_file(&local_path(&b.root, TRASH_DIR), "a.md").expect("in the trash");
    assert_eq!(fs::read_to_string(trashed).unwrap(), "x");

    // B edits a file that A deletes at the same time: the edit wins.
    a.remove("dir/b.md");
    a.sync_ok(&env);
    b.write("dir/b.md", "y2");
    assert_eq!(b.sync_ok(&env).deleted, 0);
    assert_eq!(b.read("dir/b.md").as_deref(), Some("y2"));
    a.sync_ok(&env);
    assert_eq!(a.read("dir/b.md").as_deref(), Some("y2"));
}

#[test]
fn mass_deletions_wait_for_confirmation() {
    let env = Env::new("mass");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    for i in 0..30 {
        a.write(&format!("n{i:02}.md"), &format!("note {i}"));
    }
    a.sync_ok(&env);
    b.sync_ok(&env);

    for i in 0..25 {
        a.remove(&format!("n{i:02}.md"));
    }
    let err = a.sync(&env).unwrap_err();
    assert!(is_mass_delete_error(&err), "{err}");
    a.state.allow_mass_delete = true;
    a.sync_ok(&env);
    assert!(!a.state.allow_mass_delete, "the confirmation is used up");

    let err = b.sync(&env).unwrap_err();
    assert!(is_mass_delete_error(&err), "{err}");
    assert_eq!(b.snapshot().len(), 30);
    b.state.allow_mass_delete = true;
    assert_eq!(b.sync_ok(&env).deleted, 25);
    assert_eq!(b.snapshot().len(), 5);
}

#[test]
fn the_sync_record_belongs_to_one_vault_folder() {
    let env = Env::new("bind");
    let (mut a, recovery) = env.init("d-a");
    a.write("one.md", "1");
    a.sync_ok(&env);

    let old_root = a.root.clone();
    a.root = env.dir.join("other");
    a.write("two.md", "2");
    let err = a.sync(&env).unwrap_err();
    assert!(is_vault_mismatch_error(&err), "{err}");

    let root = a.root.clone();
    a.state.rebind(&root);
    a.sync_ok(&env);
    // Merged: nothing deleted on either side, and no log was overwritten.
    assert_eq!(a.read("one.md").as_deref(), Some("1"));
    assert_eq!(a.read("two.md").as_deref(), Some("2"));
    assert_eq!(fs::read_to_string(old_root.join("one.md")).unwrap(), "1");
    assert!(env.remote("devices/d-a/log/00000002").exists());
    let mut other = env.join("d-b", &recovery);
    other.sync_ok(&env);
    assert_eq!(other.snapshot().len(), 2);
}

#[test]
fn a_different_vault_at_the_same_location_is_refused() {
    let env = Env::new("vid");
    let (mut a, _) = env.init("d-a");
    a.sync_ok(&env);
    a.state.vault_id = "v-0000000000000000".into();
    let err = a.sync(&env).unwrap_err();
    assert!(err.contains("库 ID"), "{err}");
}

#[test]
fn vault_and_sync_folder_must_not_overlap() {
    let env = Env::new("overlap");
    let (mut a, _) = env.init("d-a");
    a.root = env.dir.join("remote").join("notes");
    fs::create_dir_all(&a.root).unwrap();
    assert!(a.sync(&env).is_err());
    a.root = env.dir.clone();
    assert!(a.sync(&env).is_err());
}

#[test]
fn unsafe_or_forged_log_entries_are_ignored() {
    let env = Env::new("bad");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    a.write("ok.md", "fine");
    a.sync_ok(&env);
    let vk = a.keys.current().unwrap().clone();
    let vault_id = a.state.vault_id.clone();

    // Unsafe paths, correctly signed by A.
    let seq = a.state.local_seq + 1;
    let unsafe_paths = [
        "../evil.md",
        "sub/../../evil.md",
        "C:/evil.md",
        "a\\..\\evil.md",
        "/evil.md",
        ".plumo/trash/x.md",
        "x/.git/config",
        "CON.md",
        "Thumbs.db",
    ];
    let entries = unsafe_paths
        .iter()
        .map(|p| fake_entry(p, "d-a", seq))
        .collect();
    put_batch(&env, &vk, &a.kp, &vault_id, seq, entries);
    // A batch under A's name signed with another key.
    let impostor = DeviceKeypair::generate("d-a");
    put_batch(
        &env,
        &vk,
        &impostor,
        &vault_id,
        seq + 1,
        vec![fake_entry("forged.md", "d-a", seq + 1)],
    );
    // A device that is not a member (holding the vault key is not enough).
    let stranger = DeviceKeypair::generate("d-x");
    put_batch(
        &env,
        &vk,
        &stranger,
        &vault_id,
        1,
        vec![fake_entry("stranger.md", "d-x", 1)],
    );

    let r = b.sync(&env).unwrap();
    assert_eq!(b.snapshot().into_keys().collect::<Vec<_>>(), ["ok.md"]);
    assert_eq!(r.skipped, unsafe_paths.len());
    assert!(
        r.warnings.iter().any(|w| w.contains("签名校验失败")),
        "{:?}",
        r.warnings
    );
    assert!(
        r.warnings.iter().any(|w| w.contains("d-x")),
        "{:?}",
        r.warnings
    );
    assert!(!env.dir.join("evil.md").exists());
    assert!(find_file(&env.dir, "evil.md").is_none());
}

#[test]
fn missing_content_is_fetched_on_a_later_run() {
    let env = Env::new("late");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    a.write("late.md", "arrives late");
    a.sync_ok(&env);

    // A cloud drive folder delivered the log before the pack.
    let pack = env.backend.list("packs").unwrap().remove(0).key;
    let path = env.remote(&pack);
    let parked = env.dir.join("parked-pack");
    fs::rename(&path, &parked).unwrap();
    let r = b.sync(&env).unwrap();
    assert_eq!(r.downloaded, 0);
    assert_eq!(r.warnings.len(), 1, "{:?}", r.warnings);
    assert_eq!(b.read("late.md"), None);

    fs::rename(&parked, &path).unwrap();
    assert_eq!(b.sync_ok(&env).downloaded, 1);
    assert_eq!(b.read("late.md").as_deref(), Some("arrives late"));
}

#[test]
fn revoked_devices_lose_access_after_key_rotation() {
    let env = Env::new("rot");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    let mut c = env.join("d-c", &recovery);
    a.write("before.md", "old");
    a.sync_ok(&env);
    b.sync_ok(&env);
    c.write("from-c.md", "c");
    c.sync_ok(&env);
    set_passphrase(&env.backend, &a.keys, &a.kp, "correct horse battery").unwrap();

    let new_recovery =
        revoke_device_and_rotate_key(&env.backend, &mut a.keys, &a.kp, "d-c").unwrap();
    assert_eq!(a.keys.current_generation(), 2);
    a.write("after.md", "new");
    a.sync_ok(&env);
    assert_eq!(
        a.read("from-c.md").as_deref(),
        Some("c"),
        "written before the revocation"
    );

    let r = b.sync_ok(&env);
    assert!(r.keys_changed);
    assert_eq!(b.keys.current_generation(), 2);
    assert_eq!(b.read("after.md").as_deref(), Some("new"));
    assert_eq!(b.read("from-c.md").as_deref(), Some("c"));

    let err = c.sync(&env).unwrap_err();
    assert!(err.contains("移出"), "{err}");
    // What C writes with its old key after the revocation is ignored.
    let old_key = c.keys.current().unwrap().clone();
    let seq = c.state.local_seq + 1;
    put_batch(
        &env,
        &old_key,
        &c.kp,
        &c.state.vault_id,
        seq,
        vec![fake_entry("evil.md", "d-c", seq)],
    );
    b.sync_ok(&env);
    assert_eq!(b.read("evil.md"), None);

    // The old recovery key and the passphrase no longer unlock; the new key does.
    let d = DeviceKeypair::generate("d-d");
    let old = recovery.to_formatted_string();
    assert!(unlock_with_recovery_key(&env.backend, &old, &d, "D").is_err());
    assert!(unlock_with_passphrase(&env.backend, "correct horse battery", &d, "D").is_err());
    let (keys, _) =
        unlock_with_recovery_key(&env.backend, &new_recovery.to_formatted_string(), &d, "D")
            .unwrap();
    assert_eq!(keys.current_generation(), 2);
    assert!(keys.get(1).is_some(), "older data stays readable");

    let devices = list_registered_devices(&env.backend, &a.keys).unwrap();
    assert!(devices.iter().any(|d| d.device_id == "d-c" && d.revoked));
    assert!(devices.iter().any(|d| d.device_id == "d-b" && !d.revoked));
    assert!(devices.iter().any(|d| d.device_id == "d-d" && !d.revoked));
}

#[test]
fn notes_encrypted_at_rest_travel_as_plaintext() {
    let env = Env::new("enc");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    let key = [7u8; 32];
    a.write_bytes("secret.md", &encrypt_local_bytes(&key, b"hello"));
    a.write("pic.png", "png");

    let err = a.sync(&env).unwrap_err();
    assert!(err.contains("已在本机加密"), "{err}");
    a.local_key = Some(key);
    a.sync_ok(&env);

    b.sync_ok(&env);
    assert_eq!(b.read("secret.md").as_deref(), Some("hello"));
    b.write("secret.md", "hello again");
    b.sync_ok(&env);

    a.sync_ok(&env);
    let raw = fs::read(local_path(&a.root, "secret.md")).unwrap();
    assert!(is_encrypted_bytes(&raw));
    assert_eq!(decrypt_local_bytes(&key, &raw).unwrap(), b"hello again");
    assert_eq!(a.read("pic.png").as_deref(), Some("png"));
    assert_eq!(a.sync_ok(&env).uploaded, 0);
}

#[test]
fn large_files_are_chunked() {
    let env = Env::new("big");
    let (mut a, recovery) = env.init("d-a");
    let mut b = env.join("d-b", &recovery);
    let data = pattern(CHUNK_SIZE + 123, 3);
    a.write_bytes("media/video.bin", &data);
    a.sync_ok(&env);
    assert_eq!(env.count("blobs"), 2);
    assert_eq!(env.count("packs"), 0);

    assert_eq!(b.sync_ok(&env).downloaded, 1);
    assert!(fs::read(local_path(&b.root, "media/video.bin")).unwrap() == data);
    let scratch = local_path(&b.root, SCRATCH_DIR);
    assert!(fs::read_dir(scratch).map_or(true, |d| d.count() == 0));
    assert_eq!(b.sync_ok(&env).uploaded, 0);
}

#[test]
fn gc_removes_only_what_no_device_needs() {
    let env = Env::new("gc");
    let (mut a, recovery) = env.init("d-a");
    let big = PACK_OBJECT_MAX + 10;
    a.write("small.md", "one");
    a.write_bytes("big.bin", &pattern(big, 1));
    a.sync_ok(&env);
    a.write("small.md", "two");
    let big2 = pattern(big, 2);
    a.write_bytes("big.bin", &big2);
    a.sync_ok(&env);
    assert_eq!((env.count("packs"), env.count("blobs")), (2, 2));

    let r = gc_remote_vault(&env.backend, &mut a.keys, &a.kp, &mut a.state).unwrap();
    assert_eq!(
        (r.deleted_packs, r.deleted_blobs),
        (1, 0),
        "young blobs are kept"
    );
    for meta in env.backend.list("blobs").unwrap() {
        backdate(&env.remote(&meta.key), 31);
    }
    let r = gc_remote_vault(&env.backend, &mut a.keys, &a.kp, &mut a.state).unwrap();
    assert_eq!((r.deleted_packs, r.deleted_blobs), (0, 1));

    // A new device still gets the current versions.
    let mut b = env.join("d-b", &recovery);
    b.sync_ok(&env);
    assert_eq!(b.read("small.md").as_deref(), Some("two"));
    assert!(fs::read(local_path(&b.root, "big.bin")).unwrap() == big2);
}

#[test]
fn plain_mode_round_trip_conflict_and_deletion() {
    let env = Env::new("plain");
    let mut a = env.plain("d-a");
    let mut b = env.plain("d-b");
    a.write("note.md", "v1");
    assert_eq!(a.plain_sync(&env).uploaded, 1);
    assert_eq!(b.plain_sync(&env).downloaded, 1);
    assert_eq!(b.read("note.md").as_deref(), Some("v1"));

    a.write("note.md", "a longer edit from A");
    b.write("note.md", "B's edit");
    a.plain_sync(&env);
    assert_eq!(b.plain_sync(&env).conflicts, 1);
    a.plain_sync(&env);
    let snap = a.snapshot();
    assert_eq!(snap, b.snapshot());
    assert_eq!(snap.len(), 2);
    assert_eq!(snap["note.md"], "a longer edit from A");
    let copy = snap.keys().find(|k| *k != "note.md").unwrap().clone();
    assert_eq!(snap[&copy], "B's edit");

    a.remove(&copy);
    a.plain_sync(&env);
    assert_eq!(b.plain_sync(&env).deleted, 1);
    assert_eq!(b.snapshot().len(), 1);
    let r = a.plain_sync(&env);
    assert_eq!((r.uploaded, r.downloaded), (0, 0));

    // An encrypted vault is never synced in plain mode.
    let e2ee = Env::new("plain_e2ee");
    e2ee.init("d-a");
    let mut p = e2ee.plain("d-p");
    let opts = SyncOptions {
        local_key: None,
        location: "test",
    };
    assert!(
        sync_vault_plaintext(&p.root.clone(), &e2ee.backend, "d-p", &mut p.state, &opts).is_err()
    );
}

#[test]
fn attachment_policy_is_local_and_invalid_config_stops_sync() {
    let env = Env::new("policy_config");
    let mut dev = env.plain("d-a");
    let policy: AttachmentPolicy = serde_json::from_str(r#"{"videos":false}"#).unwrap();
    assert!(policy.audio && policy.images && policy.other && policy.documents && policy.archives);
    assert_eq!(policy.max_bytes, 0);
    assert!(policy.local_files.is_empty());
    policy.save(&dev.root).unwrap();
    assert!(!AttachmentPolicy::load(&dev.root).unwrap().videos);
    dev.write("movie.MP4", "movie");
    dev.write("slides.pdf", "document");
    assert_eq!(dev.plain_sync(&env).uploaded, 1);
    assert_eq!(env.count("plain"), 1);
    assert!(!dev.state.stat_cache.contains_key("movie.MP4"));
    dev.write(".plumo/sync/attachment-policy.json", "{");
    assert!(
        sync_vault_plaintext(
            &dev.root,
            &env.backend,
            "d-a",
            &mut dev.state,
            &SyncOptions::default()
        )
        .is_err()
    );
    assert_eq!(env.count("plain"), 1);
}

#[test]
fn attachment_policy_local_files_require_canonical_attachment_paths() {
    let env = Env::new("policy_paths");
    let dev = env.plain("d-a");
    for path in [
        "",
        "/a.jpg",
        "C:/a.jpg",
        r"dir\a.jpg",
        "./a.jpg",
        "dir/../a.jpg",
        "dir//a.jpg",
        "dir/",
        "a.md",
        "dir/NOTE.MD",
        ".plumo/settings.json",
        ".git/config",
    ] {
        let policy = AttachmentPolicy {
            local_files: BTreeSet::from([path.into()]),
            ..Default::default()
        };
        assert!(policy.save(&dev.root).is_err(), "saved {path:?}");
        dev.write_bytes(
            ".plumo/sync/attachment-policy.json",
            &serde_json::to_vec(&policy).unwrap(),
        );
        assert!(
            AttachmentPolicy::load(&dev.root).is_err(),
            "loaded {path:?}"
        );
    }
}

fn policy_sync(dev: &mut Dev, env: &Env, encrypted: bool) -> SyncReport {
    if encrypted {
        dev.sync_ok(env)
    } else {
        dev.plain_sync(env)
    }
}

fn policy_devices(env: &Env, encrypted: bool) -> (Dev, Dev) {
    if encrypted {
        let (a, recovery) = env.init("d-a");
        (a, env.join("d-b", &recovery))
    } else {
        (env.plain("d-a"), env.plain("d-b"))
    }
}

#[test]
fn attachment_policy_pause_never_propagates_deletions() {
    check_policy_pause(AttachmentPolicy {
        videos: false,
        ..Default::default()
    });
}

#[test]
fn attachment_policy_local_files_never_propagate_deletions() {
    check_policy_pause(AttachmentPolicy {
        local_files: BTreeSet::from(["a.mp4".into(), "b.mov".into(), "new.webm".into()]),
        ..Default::default()
    });
}

fn check_policy_pause(policy: AttachmentPolicy) {
    for encrypted in [false, true] {
        let env = Env::new("policy_pause");
        let (mut a, mut b) = policy_devices(&env, encrypted);
        a.write("a.mp4", "first");
        a.write("b.mov", "second");
        policy_sync(&mut a, &env, encrypted);
        policy_sync(&mut b, &env, encrypted);
        policy.save(&a.root).unwrap();
        a.remove("a.mp4");
        b.remove("b.mov");
        b.write("new.webm", "new");
        policy_sync(&mut b, &env, encrypted);
        for _ in 0..2 {
            let report = policy_sync(&mut a, &env, encrypted);
            assert_eq!(
                (report.uploaded, report.downloaded, report.deleted),
                (0, 0, 0)
            );
            assert_eq!(a.read("b.mov").as_deref(), Some("second"));
            assert!(a.read("new.webm").is_none());
            a.state = serde_json::from_slice(&serde_json::to_vec(&a.state).unwrap()).unwrap();
        }
        policy_sync(&mut b, &env, encrypted);
        assert_eq!(b.read("a.mp4").as_deref(), Some("first"));
        AttachmentPolicy::default().save(&a.root).unwrap();
        policy_sync(&mut a, &env, encrypted);
        policy_sync(&mut b, &env, encrypted);
        assert_eq!(a.read("a.mp4").as_deref(), Some("first"));
        assert_eq!(a.read("new.webm").as_deref(), Some("new"));
        assert_eq!(b.read("b.mov").as_deref(), Some("second"));
    }
}

#[test]
fn attachment_policy_shared_links_local_notes_and_size() {
    for encrypted in [false, true] {
        let env = Env::new("policy_links");
        let (mut a, mut b) = policy_devices(&env, encrypted);
        let policy = AttachmentPolicy {
            videos: false,
            max_bytes: 4,
            notes: BTreeMap::from([
                ("dir/n.md".into(), "text".into()),
                ("secret.md".into(), "local".into()),
                ("keep.md".into(), "all".into()),
            ]),
            ..Default::default()
        };
        policy.save(&a.root).unwrap();
        a.write(
            "dir/n.md",
            "![](../one%20pic.png) [link](../share.pdf) ![[../keep.mp4]]",
        );
        a.write("secret.md", "![](private.jpg)");
        a.write("keep.md", "![[keep.mp4|clip]]");
        a.write("normal.md", "[share](share.pdf)");
        a.write("one pic.png", "pic");
        a.write("private.jpg", "pic");
        a.write("share.pdf", "1234");
        a.write("keep.mp4", "long video");
        a.write("huge.zip", "12345");
        assert_eq!(policy_sync(&mut a, &env, encrypted).uploaded, 5);
        policy_sync(&mut b, &env, encrypted);
        assert_eq!(b.read("share.pdf").as_deref(), Some("1234"));
        assert_eq!(b.read("keep.mp4").as_deref(), Some("long video"));
        for path in ["one pic.png", "secret.md", "private.jpg", "huge.zip"] {
            assert!(b.read(path).is_none(), "unexpected upload: {path}");
        }
    }
}

#[test]
fn attachment_policy_applies_to_newly_downloaded_notes() {
    for encrypted in [false, true] {
        let env = Env::new("policy_download");
        let (mut a, mut b) = policy_devices(&env, encrypted);
        a.write("z.md", "![](assets/file.png)");
        a.write("assets/file.png", "pic");
        a.write("big.bin", "12345");
        policy_sync(&mut a, &env, encrypted);
        b.local_key = Some([42; 32]);
        AttachmentPolicy {
            notes: BTreeMap::from([("z.md".into(), "text".into())]),
            max_bytes: 4,
            ..Default::default()
        }
        .save(&b.root)
        .unwrap();
        assert_eq!(policy_sync(&mut b, &env, encrypted).downloaded, 1);
        assert!(b.root.join("z.md").exists());
        assert!(b.read("assets/file.png").is_none());
        assert!(b.read("big.bin").is_none());
        AttachmentPolicy::default().save(&b.root).unwrap();
        assert_eq!(policy_sync(&mut b, &env, encrypted).downloaded, 2);
    }
}

#[test]
fn attachment_policy_local_files_override_all_shared_and_unlinked() {
    for encrypted in [false, true] {
        let env = Env::new("policy_local_files");
        let (mut a, mut b) = policy_devices(&env, encrypted);
        let shared = "附件/one pic.png";
        let loose = "unlinked";
        let policy = AttachmentPolicy {
            notes: BTreeMap::from([("keep.md".into(), "all".into())]),
            local_files: BTreeSet::from([shared.into(), loose.into()]),
            ..Default::default()
        };
        policy.save(&a.root).unwrap();
        assert_eq!(
            AttachmentPolicy::load(&a.root).unwrap().local_files,
            policy.local_files
        );
        a.write("keep.md", "![[附件/one pic.png]] ![[one pic.png]]");
        a.write("normal.md", "![](附件/one%20pic.png)");
        a.write(shared, "private");
        a.write(loose, "loose");
        a.write("one pic.png", "public");
        assert_eq!(policy_sync(&mut a, &env, encrypted).uploaded, 3);
        for path in [shared, loose] {
            assert!(!a.state.stat_cache.contains_key(path));
        }
        policy_sync(&mut b, &env, encrypted);
        assert_eq!(b.read("keep.md"), a.read("keep.md"));
        assert_eq!(b.read("one pic.png").as_deref(), Some("public"));
        assert!(b.read(shared).is_none() && b.read(loose).is_none());

        // Reverse which device excludes the attachments to test downloads too.
        policy.save(&b.root).unwrap();
        AttachmentPolicy::default().save(&a.root).unwrap();
        assert_eq!(policy_sync(&mut a, &env, encrypted).uploaded, 2);
        assert_eq!(policy_sync(&mut b, &env, encrypted).downloaded, 0);
        assert!(b.read(shared).is_none() && b.read(loose).is_none());
        b.state = serde_json::from_slice(&serde_json::to_vec(&b.state).unwrap()).unwrap();
        let mut restored = AttachmentPolicy::load(&b.root).unwrap();
        restored.local_files.clear();
        restored.save(&b.root).unwrap();
        assert_eq!(policy_sync(&mut b, &env, encrypted).downloaded, 2);
        assert_eq!(a.snapshot(), b.snapshot());
    }
}
