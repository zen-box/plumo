//! C-ABI + JSON FFI bridge for `plumo-core`.
//!
//! Designed for zero-friction integration with:
//! - **iOS / macOS (SwiftUI)**: import `include/plumo_ffi.h` + `mobile/ios/PlumoCore.swift`
//! - **Android (Flutter `dart:ffi` / Kotlin JNA)**: load `libplumo_ffi.so` + `mobile/android/plumo_core.dart`
//!
//! Every exported function returns a heap-allocated UTF-8 JSON string of the form:
//! - `{"ok":true,"data":...}`
//! - `{"ok":false,"error":"..."}` (sync/GC may also return `checkpointJson`)
//!
//! Callers MUST free every returned pointer with [`plumo_free_string`].

use std::{
    collections::BTreeMap,
    ffi::{CStr, CString, c_char},
    path::Path,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use plumo_core::{
    blocks::split_blocks,
    crypto::DeviceKeypair,
    local_vault::{read_note_with_key, write_note_with_key},
    outline,
    plugin::{BuiltinScriptEngine, NoteContext, run_enabled_plugins, scan_plugins},
    sync::{SyncBackendConfig, test_backend_connection},
    theme::load_vault_themes,
    vault::Vault,
    wordcount::count_words,
};
use serde::Serialize;

// ── Marshaling helpers ───────────────────────────────────────────────────────

fn ok_json<T: Serialize>(data: T) -> *mut c_char {
    let val = serde_json::json!({ "ok": true, "data": data });
    to_c_string(val.to_string())
}

fn err_json(msg: impl Into<String>) -> *mut c_char {
    let val = serde_json::json!({ "ok": false, "error": msg.into() });
    to_c_string(val.to_string())
}

fn to_c_string(s: String) -> *mut c_char {
    CString::new(s.replace('\0', ""))
        .unwrap_or_else(|_| CString::new("{\"ok\":false,\"error\":\"cstring error\"}").unwrap())
        .into_raw()
}

unsafe fn read_c_str(ptr: *const c_char) -> Result<String, String> {
    if ptr.is_null() {
        return Err("null string pointer".into());
    }
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map(|s| s.to_string())
        .map_err(|e| format!("invalid UTF-8: {e}"))
}

unsafe fn read_opt_c_str(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().ok()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn decode_key_32(b64: Option<String>) -> Result<Option<[u8; 32]>, String> {
    let Some(s) = b64 else {
        return Ok(None);
    };
    let bytes = B64
        .decode(s.trim())
        .map_err(|e| format!("invalid key base64: {e}"))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "expected 32-byte key".to_string())?;
    Ok(Some(arr))
}

mod sync_v2;
pub use sync_v2::*;

// ── Memory management & version ──────────────────────────────────────────────

/// Frees any string returned by `plumo_*` FFI functions.
///
/// # Safety
/// `ptr` must be null or a live pointer returned by a `plumo_*` function.
/// Free it only once, and do not use it again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        let _ = unsafe { CString::from_raw(ptr) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn plumo_core_version() -> *mut c_char {
    ok_json(serde_json::json!({
        "name": "plumo-core",
        "version": env!("CARGO_PKG_VERSION"),
        "apiVersion": 2,
    }))
}

// ── Vault & Notes ────────────────────────────────────────────────────────────

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NoteDto {
    path: String,
    rel: String,
    title: String,
    excerpt: String,
    modified_ms: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VaultListDto {
    root: String,
    notes: Vec<NoteDto>,
    folders: Vec<String>,
}

/// Lists all notes and folders in `vault_root`. `local_key_b64` may be NULL.
///
/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_vault_list(
    vault_root: *const c_char,
    local_key_b64: *const c_char,
) -> *mut c_char {
    let root_s = match unsafe { read_c_str(vault_root) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let key = match decode_key_32(unsafe { read_opt_c_str(local_key_b64) }) {
        Ok(k) => k,
        Err(e) => return err_json(e),
    };
    let mut vault = match Vault::open(&root_s) {
        Ok(v) => v,
        Err(e) => return err_json(format!("open vault failed: {e}")),
    };
    if key.is_some() {
        vault.rescan_with_key(key.as_ref());
    }
    let notes = vault
        .notes
        .into_iter()
        .map(|n| {
            let modified_ms = n
                .modified
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            NoteDto {
                path: n.path.display().to_string(),
                rel: n.rel,
                title: n.title,
                excerpt: n.excerpt,
                modified_ms,
            }
        })
        .collect();
    ok_json(VaultListDto {
        root: vault.root.display().to_string(),
        notes,
        folders: vault.folders,
    })
}

/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_note_read(
    path: *const c_char,
    local_key_b64: *const c_char,
) -> *mut c_char {
    let p = match unsafe { read_c_str(path) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let key = match decode_key_32(unsafe { read_opt_c_str(local_key_b64) }) {
        Ok(k) => k,
        Err(e) => return err_json(e),
    };
    match read_note_with_key(Path::new(&p), key.as_ref()) {
        Ok(text) => ok_json(text),
        Err(e) => err_json(e),
    }
}

/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_note_write(
    path: *const c_char,
    text: *const c_char,
    local_key_b64: *const c_char,
) -> *mut c_char {
    let p = match unsafe { read_c_str(path) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let content = match unsafe { read_c_str(text) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let key = match decode_key_32(unsafe { read_opt_c_str(local_key_b64) }) {
        Ok(k) => k,
        Err(e) => return err_json(e),
    };
    match write_note_with_key(Path::new(&p), &content, key.as_ref()) {
        Ok(()) => ok_json(true),
        Err(e) => err_json(e),
    }
}

/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_note_create(
    vault_root: *const c_char,
    dir_rel: *const c_char,
) -> *mut c_char {
    let root_s = match unsafe { read_c_str(vault_root) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let rel = unsafe { read_opt_c_str(dir_rel) };
    let mut vault = match Vault::open(&root_s) {
        Ok(v) => v,
        Err(e) => return err_json(format!("open vault failed: {e}")),
    };
    let target_dir = match rel {
        Some(r) => vault.root.join(r),
        None => vault.root.clone(),
    };
    match vault.create_note_in(&target_dir) {
        Ok(path) => ok_json(path.display().to_string()),
        Err(e) => err_json(format!("create note failed: {e}")),
    }
}

/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_note_rename(
    vault_root: *const c_char,
    path: *const c_char,
    new_name: *const c_char,
) -> *mut c_char {
    let root_s = match unsafe { read_c_str(vault_root) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let p = match unsafe { read_c_str(path) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let name = match unsafe { read_c_str(new_name) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let mut vault = match Vault::open(&root_s) {
        Ok(v) => v,
        Err(e) => return err_json(format!("open vault failed: {e}")),
    };
    match vault.rename_note(Path::new(&p), &name) {
        Ok(new_path) => ok_json(new_path.display().to_string()),
        Err(e) => err_json(format!("rename failed: {e}")),
    }
}

/// Full-text search across all notes in `vault_root`.
///
/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_vault_search(
    vault_root: *const c_char,
    query: *const c_char,
    local_key_b64: *const c_char,
) -> *mut c_char {
    let root_s = match unsafe { read_c_str(vault_root) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let q = match unsafe { read_c_str(query) } {
        Ok(s) => s.trim().to_lowercase(),
        Err(e) => return err_json(e),
    };
    let key = match decode_key_32(unsafe { read_opt_c_str(local_key_b64) }) {
        Ok(k) => k,
        Err(e) => return err_json(e),
    };
    let mut vault = match Vault::open(&root_s) {
        Ok(v) => v,
        Err(e) => return err_json(format!("open vault failed: {e}")),
    };
    if key.is_some() {
        vault.rescan_with_key(key.as_ref());
    }
    let mut hits = Vec::new();
    if !q.is_empty() {
        for note in &vault.notes {
            let Ok(text) = read_note_with_key(&note.path, key.as_ref()) else {
                continue;
            };
            for (line_idx, line) in text.lines().enumerate() {
                if line.to_lowercase().contains(&q) {
                    hits.push(serde_json::json!({
                        "path": note.path.display().to_string(),
                        "title": note.title,
                        "line": line_idx,
                        "snippet": line.trim().chars().take(100).collect::<String>(),
                    }));
                    if hits.len() >= 80 {
                        break;
                    }
                }
            }
            if hits.len() >= 80 {
                break;
            }
        }
    }
    ok_json(hits)
}

/// # Safety
/// Non-null `text` must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_note_outline_and_stats(text: *const c_char) -> *mut c_char {
    let src = match unsafe { read_c_str(text) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let words = count_words(&src);
    let headings: Vec<_> = outline::headings(&src)
        .into_iter()
        .map(|h| {
            serde_json::json!({
                "level": h.level,
                "text": h.text,
                "line": h.line,
            })
        })
        .collect();
    let block_count = split_blocks(&src).len();
    ok_json(serde_json::json!({
        "words": words,
        "headings": headings,
        "blocks": block_count,
    }))
}

// ── Themes & Plugins ─────────────────────────────────────────────────────────

/// # Safety
/// Non-null `vault_root` must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_themes_load(vault_root: *const c_char) -> *mut c_char {
    let root_s = match unsafe { read_c_str(vault_root) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let themes: Vec<_> = load_vault_themes(Path::new(&root_s))
        .into_iter()
        .map(|t| {
            serde_json::json!({
                "id": t.id,
                "name": t.name,
                "author": t.author,
                "appearance": t.appearance,
                "background": t.background,
                "foreground": t.foreground,
                "muted": t.muted,
                "border": t.border,
                "accent": t.accent,
                "sidebar": t.sidebar,
                "fontSize": t.font_size,
                "isBuiltin": t.is_builtin,
            })
        })
        .collect();
    ok_json(themes)
}

/// # Safety
/// Every non-null input must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_plugins_eval(
    vault_root: *const c_char,
    trusted_hashes_json: *const c_char,
    note_ctx_json: *const c_char,
) -> *mut c_char {
    let root_s = match unsafe { read_c_str(vault_root) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    let trusted: BTreeMap<String, String> = match unsafe { read_opt_c_str(trusted_hashes_json) } {
        Some(s) => match serde_json::from_str(&s) {
            Ok(m) => m,
            Err(e) => return err_json(format!("invalid trusted_hashes json: {e}")),
        },
        None => BTreeMap::new(),
    };
    let ctx: NoteContext = match unsafe { read_c_str(note_ctx_json) }
        .and_then(|s| serde_json::from_str(&s).map_err(|e| format!("invalid note_ctx json: {e}")))
    {
        Ok(c) => c,
        Err(e) => return err_json(e),
    };
    let installed = scan_plugins(Path::new(&root_s), &trusted);
    let outputs: Vec<_> = run_enabled_plugins(&installed, &ctx, &BuiltinScriptEngine)
        .into_iter()
        .map(|o| {
            serde_json::json!({
                "pluginId": o.plugin_id,
                "pluginName": o.plugin_name,
                "statusBar": o.status_bar,
                "panel": o.panel,
            })
        })
        .collect();
    ok_json(outputs)
}

// ── E2EE Sync, Pairing, Passphrase, Device Management & GC ───────────────────

/// # Safety
/// Non-null `device_id` must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_device_generate(device_id: *const c_char) -> *mut c_char {
    let id = match unsafe { read_c_str(device_id) } {
        Ok(s) => s,
        Err(e) => return err_json(e),
    };
    ok_json(DeviceKeypair::generate(id))
}

/// # Safety
/// Non-null `backend_json` must point to a readable NUL-terminated string for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn plumo_sync_test(backend_json: *const c_char) -> *mut c_char {
    let cfg: SyncBackendConfig = match unsafe { read_c_str(backend_json) }
        .and_then(|s| serde_json::from_str(&s).map_err(|e| format!("invalid backend json: {e}")))
    {
        Ok(c) => c,
        Err(e) => return err_json(e),
    };
    let backend = match cfg.build() {
        Ok(b) => b,
        Err(e) => return err_json(e),
    };
    match test_backend_connection(backend.as_ref()) {
        Ok(ms) => ok_json(serde_json::json!({ "latencyMs": ms })),
        Err(e) => err_json(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    unsafe fn take_json(ptr: *mut c_char) -> serde_json::Value {
        let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        unsafe { plumo_free_string(ptr) };
        serde_json::from_str(&s).unwrap()
    }

    #[test]
    fn ffi_end_to_end_vault_search_sync_and_pairing() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("plumo_ffi_{}_{nonce}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        let vault_b = base.join("vault_b");
        std::fs::create_dir(&vault_b).unwrap();
        let vault_a = base.join("vault_a");
        let sync_dir = base.join("sync_remote");
        std::fs::create_dir_all(&vault_a).unwrap();
        std::fs::create_dir_all(&sync_dir).unwrap();

        let c_vault = CString::new(vault_a.to_str().unwrap()).unwrap();
        let created = unsafe { take_json(plumo_note_create(c_vault.as_ptr(), ptr::null())) };
        assert_eq!(created["ok"], true);
        let note_path = created["data"].as_str().unwrap().to_string();

        let c_path = CString::new(note_path.as_str()).unwrap();
        let c_body = CString::new("# 移动端 FFI 测试\n关键词 PlumoMobile").unwrap();
        let wr = unsafe {
            take_json(plumo_note_write(
                c_path.as_ptr(),
                c_body.as_ptr(),
                ptr::null(),
            ))
        };
        assert_eq!(wr["ok"], true);

        let c_q = CString::new("PlumoMobile").unwrap();
        let hits = unsafe {
            take_json(plumo_vault_search(
                c_vault.as_ptr(),
                c_q.as_ptr(),
                ptr::null(),
            ))
        };
        assert_eq!(hits["ok"], true);
        assert_eq!(hits["data"].as_array().unwrap().len(), 1);

        // Exercise the C boundary, including saving and restoring opaque JSON strings.
        macro_rules! call {
            ($func:ident $(, $arg:expr)*) => {{
                let res = unsafe { take_json($func($(CString::new($arg).unwrap().as_ptr()),*)) };
                assert_eq!(res["ok"], true, "{}: {}", stringify!($func), res["error"]);
                res["data"].clone()
            }};
        }
        let backend =
            serde_json::to_string(&SyncBackendConfig::LocalFolder { path: sync_dir }).unwrap();
        let a = call!(plumo_device_generate, "ios-dev-1").to_string();
        let b = call!(plumo_device_generate, "android-dev-2").to_string();
        let init = call!(
            plumo_sync_init_e2ee_v2,
            backend.as_str(),
            a.as_str(),
            "Host"
        );
        let checkpoint = |v: &serde_json::Value| v["checkpointJson"].as_str().unwrap().to_owned();
        let bk = backend.as_str();
        let root_a = vault_a.to_str().unwrap();
        let root_b = vault_b.to_str().unwrap();
        let pushed = call!(plumo_sync_run_v2, root_a, bk, checkpoint(&init), "{}");
        assert_eq!(pushed["uploaded"], 1);
        let host = checkpoint(&pushed);
        let offer = call!(plumo_pair_host_start_v2, bk, host.as_str());
        let id = offer["sessionId"].as_str().unwrap();
        assert_eq!(call!(plumo_pair_host_poll_v2, id)["status"], "waiting");
        let joined = call!(
            plumo_pair_join_v2,
            bk,
            offer["code"].as_str().unwrap(),
            b.as_str(),
            "Phone"
        );
        let guest = joined["guestJson"].as_str().unwrap();
        let waiting = call!(plumo_pair_guest_poll_v2, bk, guest);
        assert_eq!(waiting["status"], "waiting");
        assert!(waiting.get("checkpointJson").is_none());
        let req = call!(plumo_pair_host_poll_v2, id);
        assert_eq!(req["status"], "request");
        assert_eq!(req["deviceId"], "android-dev-2");
        assert_eq!(req["name"], "Phone");
        assert_eq!(call!(plumo_pair_host_approve_v2, id, host.as_str()), true);
        let accepted = call!(plumo_pair_guest_poll_v2, bk, guest);
        assert_eq!(accepted["status"], "accepted");
        assert_eq!(accepted["vaultId"], init["vaultId"]);
        let pulled = call!(plumo_sync_run_v2, root_b, bk, checkpoint(&accepted), "{}");
        assert_eq!(pulled["downloaded"], 1);
        let copy = vault_b.join(Path::new(&note_path).file_name().unwrap());
        assert_eq!(
            std::fs::read_to_string(copy).unwrap(),
            c_body.to_str().unwrap()
        );
        std::fs::write(vault_b.join("reply.md"), "reply").unwrap();
        let reply = call!(plumo_sync_run_v2, root_b, bk, checkpoint(&pulled), "{}");
        assert_eq!(reply["uploaded"], 1);
        let received = call!(plumo_sync_run_v2, root_a, bk, host.as_str(), "{}");
        assert_eq!(received["downloaded"], 1);
        assert_eq!(
            std::fs::read_to_string(vault_a.join("reply.md")).unwrap(),
            "reply"
        );
        let rotated = call!(
            plumo_sync_revoke_device_v2,
            bk,
            checkpoint(&received),
            "android-dev-2"
        );
        let saved: serde_json::Value = serde_json::from_str(&checkpoint(&rotated)).unwrap();
        assert_eq!(saved["keyring"].as_object().unwrap().len(), 2);
        let gc = call!(plumo_sync_gc_v2, bk, checkpoint(&rotated));
        assert!(gc["checkpointJson"].is_string());
        let revoked = unsafe {
            take_json(plumo_sync_run_v2(
                CString::new(root_b).unwrap().as_ptr(),
                CString::new(bk).unwrap().as_ptr(),
                CString::new(checkpoint(&reply)).unwrap().as_ptr(),
                c"{}".as_ptr(),
            ))
        };
        assert_eq!(revoked["ok"], false);
        assert!(revoked["checkpointJson"].is_string());

        let _ = std::fs::remove_dir_all(&base);
    }
}
