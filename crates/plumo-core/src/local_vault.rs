//! Optional local-at-rest note encryption (`Plaintext` / `AutoEncrypted` / `PasswordLocked`).
//!
//! Encrypted `.md` files start with the 9-byte header `PLUMOENC\x01`, followed
//! by a 12-byte random nonce and ChaCha20-Poly1305 ciphertext. Plaintext files
//! without that header are read transparently so users can safely migrate
//! between modes without data loss.

use std::{
    fs,
    path::{Path, PathBuf},
};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, aead::Aead};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};

pub const LOCAL_ENC_MAGIC: &[u8; 9] = b"PLUMOENC\x01";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalSecurityMode {
    /// Ordinary plaintext `.md` files on disk (default, zero lock-in).
    #[default]
    Plaintext,
    /// Encrypted on disk (defends against file-stealing malware/scripts);
    /// unlocked automatically when Plumo opens using the local device key.
    AutoEncrypted,
    /// Encrypted on disk AND requires entering the local unlock password
    /// whenever Plumo starts.
    PasswordLocked,
}

pub fn is_encrypted_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= LOCAL_ENC_MAGIC.len() + 12 + 16
        && &bytes[..LOCAL_ENC_MAGIC.len()] == LOCAL_ENC_MAGIC
}

pub fn generate_local_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    OsRng.fill_bytes(&mut k);
    k
}

pub fn generate_local_salt() -> [u8; 16] {
    let mut s = [0u8; 16];
    OsRng.fill_bytes(&mut s);
    s
}

pub fn derive_local_password_key(password: &str, salt: &[u8; 16]) -> Result<[u8; 32], String> {
    let params =
        Params::new(32 * 1024, 3, 1, Some(32)).map_err(|e| format!("Argon2 参数错误: {e}"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon
        .hash_password_into(password.as_bytes(), salt, &mut out)
        .map_err(|e| format!("密码派生失败: {e}"))?;
    Ok(out)
}

pub fn encrypt_local_bytes(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let cipher = ChaCha20Poly1305::new(key.into());
    let ct = cipher
        .encrypt((&nonce).into(), plaintext)
        .expect("ChaCha20-Poly1305 encryption cannot fail");
    let mut out = Vec::with_capacity(LOCAL_ENC_MAGIC.len() + 12 + ct.len());
    out.extend_from_slice(LOCAL_ENC_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// Decrypts bytes if they carry `LOCAL_ENC_MAGIC`; otherwise returns them as-is.
pub fn decrypt_local_bytes(key: &[u8; 32], bytes: &[u8]) -> Result<Vec<u8>, String> {
    if !is_encrypted_bytes(bytes) {
        return Ok(bytes.to_vec());
    }
    let nonce_start = LOCAL_ENC_MAGIC.len();
    let ct_start = nonce_start + 12;
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&bytes[nonce_start..ct_start]);
    let cipher = ChaCha20Poly1305::new(key.into());
    cipher
        .decrypt((&nonce).into(), &bytes[ct_start..])
        .map_err(|_| "本地加密笔记解密失败（密码错误或密钥不匹配）".to_string())
}

/// Reads a note file, decrypting transparently when `local_key` is provided.
pub fn read_note_with_key(path: &Path, local_key: Option<&[u8; 32]>) -> Result<String, String> {
    let raw = fs::read(path).map_err(|e| format!("读取笔记失败: {e}"))?;
    let plain = if is_encrypted_bytes(&raw) {
        let key = local_key.ok_or_else(|| "该笔记已加密，请先解锁本地密钥".to_string())?;
        decrypt_local_bytes(key, &raw)?
    } else {
        raw
    };
    String::from_utf8(plain).map_err(|e| format!("笔记编码无效 (UTF-8): {e}"))
}

/// Writes a note file as plaintext or encrypted depending on `encrypt_key`.
pub fn write_note_with_key(
    path: &Path,
    text: &str,
    encrypt_key: Option<&[u8; 32]>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let data = match encrypt_key {
        Some(key) => encrypt_local_bytes(key, text.as_bytes()),
        None => text.as_bytes().to_vec(),
    };
    fs::write(path, data).map_err(|e| format!("写入笔记失败: {e}"))
}

/// Batch-converts all `.md` files in `vault_root` to encrypted (`encrypt = true`)
/// or back to plaintext (`encrypt = false`). Returns the number of files converted.
pub fn convert_vault_notes(
    vault_root: &Path,
    key: &[u8; 32],
    encrypt: bool,
) -> Result<usize, String> {
    let mut md_files = Vec::new();
    collect_md_files(vault_root, &mut md_files);
    let mut converted = 0usize;
    for path in md_files {
        let raw = fs::read(&path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
        let already_enc = is_encrypted_bytes(&raw);
        if encrypt && !already_enc {
            let ct = encrypt_local_bytes(key, &raw);
            fs::write(&path, ct).map_err(|e| format!("加密写入 {} 失败: {e}", path.display()))?;
            converted += 1;
        } else if !encrypt && already_enc {
            let pt = decrypt_local_bytes(key, &raw)?;
            fs::write(&path, pt).map_err(|e| format!("解密写入 {} 失败: {e}", path.display()))?;
            converted += 1;
        }
    }
    Ok(converted)
}

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || name_str == "node_modules" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_md_files(&path, out);
        } else if crate::vault::is_markdown(&path) {
            out.push(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_encrypt_decrypt_and_batch_convert() {
        let dir = std::env::temp_dir().join(format!("plumo_local_enc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let note = dir.join("secret.md");
        fs::write(&note, "# 机密笔记\n你好 Plumo").unwrap();

        let salt = generate_local_salt();
        let key = derive_local_password_key("MyStrongPass!123", &salt).unwrap();

        assert_eq!(convert_vault_notes(&dir, &key, true).unwrap(), 1);
        let raw_on_disk = fs::read(&note).unwrap();
        assert!(is_encrypted_bytes(&raw_on_disk));
        assert!(!raw_on_disk.windows(5).any(|w| w == b"Plumo"));

        // Transparent read with key
        let text = read_note_with_key(&note, Some(&key)).unwrap();
        assert_eq!(text, "# 机密笔记\n你好 Plumo");

        // Wrong key fails
        let wrong = generate_local_key();
        assert!(read_note_with_key(&note, Some(&wrong)).is_err());

        // Convert back to plaintext
        assert_eq!(convert_vault_notes(&dir, &key, false).unwrap(), 1);
        assert_eq!(fs::read_to_string(&note).unwrap(), "# 机密笔记\n你好 Plumo");

        let _ = fs::remove_dir_all(&dir);
    }
}
