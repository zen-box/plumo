#ifndef PLUMO_FFI_H
#define PLUMO_FFI_H

#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

/** Frees any UTF-8 JSON string returned by plumo_* functions. */
void plumo_free_string(char *ptr);

char *plumo_core_version(void);

/* Vault & Notes */
char *plumo_vault_list(const char *vault_root, const char *local_key_b64);
char *plumo_note_read(const char *path, const char *local_key_b64);
char *plumo_note_write(const char *path, const char *text, const char *local_key_b64);
char *plumo_note_create(const char *vault_root, const char *dir_rel);
char *plumo_note_rename(const char *vault_root, const char *path, const char *new_name);
char *plumo_vault_search(const char *vault_root, const char *query, const char *local_key_b64);
char *plumo_note_outline_and_stats(const char *text);

/* Themes & Plugins */
char *plumo_themes_load(const char *vault_root);
char *plumo_plugins_eval(const char *vault_root, const char *trusted_hashes_json, const char *note_ctx_json);

/* Sync API 2. All inputs below are required NUL-terminated UTF-8 strings.
 * Serialize the device_generate data object once as device_json. Store it privately.
 * Save data.checkpointJson verbatim (device private keys, generation map, state).
 * On run/GC failure also save top-level checkpointJson if present, before retrying.
 * Do not log these strings or place them inside synced directories. See mobile/README.md. */
char *plumo_device_generate(const char *device_id);
char *plumo_sync_test(const char *backend_json);
char *plumo_sync_init_e2ee_v2(const char *backend_json, const char *device_json, const char *name);
char *plumo_sync_init_plaintext_v2(const char *device_json);
char *plumo_sync_unlock_recovery_v2(const char *backend_json, const char *device_json, const char *name, const char *recovery_key);
char *plumo_sync_unlock_passphrase_v2(const char *backend_json, const char *device_json, const char *name, const char *passphrase);
char *plumo_sync_set_passphrase_v2(const char *backend_json, const char *checkpoint_json, const char *passphrase);
/* options_json: {} or optional localKeyB64, allowMassDelete and rebind fields. */
char *plumo_sync_run_v2(const char *vault_root, const char *backend_json, const char *checkpoint_json, const char *options_json);
char *plumo_sync_devices_v2(const char *backend_json, const char *checkpoint_json);
char *plumo_sync_revoke_device_v2(const char *backend_json, const char *checkpoint_json, const char *target_device_id);
char *plumo_sync_regenerate_recovery_v2(const char *backend_json, const char *checkpoint_json);
char *plumo_sync_gc_v2(const char *backend_json, const char *checkpoint_json);

/* One ephemeral host per process. Poll for request and ask the user to approve
 * or cancel. Guest keeps guestJson private until accepted, rejected or expired. */
char *plumo_pair_host_start_v2(const char *backend_json, const char *checkpoint_json);
char *plumo_pair_host_poll_v2(const char *session_id);
char *plumo_pair_host_approve_v2(const char *session_id, const char *checkpoint_json);
char *plumo_pair_host_cancel_v2(const char *session_id);
char *plumo_pair_join_v2(const char *backend_json, const char *code_or_uri, const char *device_json, const char *name);
char *plumo_pair_guest_poll_v2(const char *backend_json, const char *guest_json);

#ifdef __cplusplus
}
#endif

#endif /* PLUMO_FFI_H */
