//! End-to-End Encryption (E2EE) core for Plumo vaults.
//!
//! Implements the specification in `docs/架构与扩展规范.md` §6.3–6.4:
//! - 256-bit `VaultKey` (VK) with HKDF-SHA256 subkey derivation
//! - 52-char Base32 `RecoveryKey` (13 groups of 4) deriving X25519 wrap keypair
//! - Optional `Argon2id` passphrase wrapping
//! - Per-device `X25519` (key agreement) + `Ed25519` (signing) keypairs
//! - 64 KiB STREAM chunked `ChaCha20-Poly1305` with Padmé size padding
//! - `HMAC-SHA256(id_key, plaintext)` content-addressed object IDs

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use x25519_dalek::{PublicKey as X25519Public, StaticSecret as X25519Secret};
use zeroize::{Zeroize, ZeroizeOnDrop};

type HmacSha256 = Hmac<Sha256>;

pub const MAGIC: &[u8; 4] = b"PLMO";
pub const FORMAT_VERSION: u8 = 1;
pub const STREAM_CHUNK_SIZE: usize = 64 * 1024;
const HEADER_LEN: usize = 4 + 1 + 4 + 32; // magic + ver + key_gen + salt
const TAG_LEN: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    InvalidFormat(&'static str),
    InvalidRecoveryKey,
    DecryptionFailed,
    SignatureInvalid,
    KdfFailed(String),
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidFormat(msg) => write!(f, "加密数据格式错误: {msg}"),
            Self::InvalidRecoveryKey => write!(f, "恢复密钥格式无效（应为 52 位 Base32 字符）"),
            Self::DecryptionFailed => write!(f, "解密失败（密钥不匹配或数据已损坏）"),
            Self::SignatureInvalid => write!(f, "密钥信封签名校验失败"),
            Self::KdfFailed(msg) => write!(f, "密钥派生失败: {msg}"),
        }
    }
}

impl std::error::Error for CryptoError {}

/// 256-bit Vault Key (VK) with generation number. Zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct VaultKey {
    bytes: [u8; 32],
    pub generation: u32,
}

impl VaultKey {
    pub fn generate(generation: u32) -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        Self { bytes, generation }
    }

    pub fn from_bytes(bytes: [u8; 32], generation: u32) -> Self {
        Self { bytes, generation }
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }

    fn derive_subkey(&self, salt: &[u8], info: &[u8]) -> [u8; 32] {
        let hk = Hkdf::<Sha256>::new(Some(salt), &self.bytes);
        let mut okm = [0u8; 32];
        hk.expand(info, &mut okm)
            .expect("32-byte HKDF output is always valid");
        okm
    }

    /// Computes content-addressed object ID = hex(HMAC-SHA256(id_key, plaintext)).
    pub fn content_id(&self, plaintext: &[u8]) -> String {
        let id_key = self.derive_subkey(b"plumo-id-salt", b"plumo-content-id-v1");
        let mut mac =
            <HmacSha256 as Mac>::new_from_slice(&id_key).expect("HMAC accepts 32-byte key");
        mac.update(plaintext);
        hex_encode(&mac.finalize().into_bytes())
    }

    /// Encrypts `plaintext` with Padmé padding + 64 KiB STREAM ChaCha20-Poly1305.
    pub fn encrypt_object(&self, plaintext: &[u8]) -> Vec<u8> {
        let mut salt = [0u8; 32];
        OsRng.fill_bytes(&mut salt);
        let obj_key = self.derive_subkey(&salt, b"plumo-object-v1");
        let cipher = ChaCha20Poly1305::new((&obj_key).into());

        // Frame payload: [u64 original_len LE][plaintext][zero Padmé padding]
        let padded_body_len = padme_padded_len(plaintext.len());
        let mut framed = Vec::with_capacity(8 + padded_body_len);
        framed.extend_from_slice(&(plaintext.len() as u64).to_le_bytes());
        framed.extend_from_slice(plaintext);
        framed.resize(8 + padded_body_len, 0u8);

        let mut header = Vec::with_capacity(HEADER_LEN);
        header.extend_from_slice(MAGIC);
        header.push(FORMAT_VERSION);
        header.extend_from_slice(&self.generation.to_be_bytes());
        header.extend_from_slice(&salt);

        let num_chunks = framed.len().div_ceil(STREAM_CHUNK_SIZE).max(1);
        let mut out = Vec::with_capacity(HEADER_LEN + framed.len() + num_chunks * TAG_LEN);
        out.extend_from_slice(&header);

        for (idx, chunk) in framed.chunks(STREAM_CHUNK_SIZE).enumerate() {
            let is_last = idx + 1 == num_chunks;
            let nonce = stream_nonce(idx as u64, is_last);
            let aad = if idx == 0 { header.as_slice() } else { &[] };
            let ct = cipher
                .encrypt((&nonce).into(), Payload { msg: chunk, aad })
                .expect("ChaCha20-Poly1305 encryption cannot fail");
            out.extend_from_slice(&ct);
        }
        out
    }

    /// Decrypts an object produced by [`VaultKey::encrypt_object`].
    pub fn decrypt_object(&self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if ciphertext.len() < HEADER_LEN + TAG_LEN {
            return Err(CryptoError::InvalidFormat("密文过短"));
        }
        let header = &ciphertext[..HEADER_LEN];
        if &header[0..4] != MAGIC {
            return Err(CryptoError::InvalidFormat("魔数不匹配"));
        }
        if header[4] != FORMAT_VERSION {
            return Err(CryptoError::InvalidFormat("不支持的加密格式版本"));
        }
        let _gen = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
        let salt = &header[9..41];

        let obj_key = self.derive_subkey(salt, b"plumo-object-v1");
        let cipher = ChaCha20Poly1305::new((&obj_key).into());

        let body = &ciphertext[HEADER_LEN..];
        let enc_chunk_size = STREAM_CHUNK_SIZE + TAG_LEN;
        let num_chunks = body.len().div_ceil(enc_chunk_size);
        if num_chunks == 0 {
            return Err(CryptoError::InvalidFormat("缺少密文块"));
        }

        let mut framed = Vec::with_capacity(body.len());
        for (idx, enc_chunk) in body.chunks(enc_chunk_size).enumerate() {
            let is_last = idx + 1 == num_chunks;
            let nonce = stream_nonce(idx as u64, is_last);
            let aad = if idx == 0 { header } else { &[] };
            let pt = cipher
                .decrypt(
                    (&nonce).into(),
                    Payload {
                        msg: enc_chunk,
                        aad,
                    },
                )
                .map_err(|_| CryptoError::DecryptionFailed)?;
            framed.extend_from_slice(&pt);
        }

        if framed.len() < 8 {
            return Err(CryptoError::InvalidFormat("缺少长度头"));
        }
        let orig_len = u64::from_le_bytes(framed[..8].try_into().unwrap()) as usize;
        if 8 + orig_len > framed.len() {
            return Err(CryptoError::InvalidFormat("载荷长度越界"));
        }
        Ok(framed[8..8 + orig_len].to_vec())
    }
}

/// The key generation recorded in the header of an [`VaultKey::encrypt_object`] output.
pub fn object_generation(ciphertext: &[u8]) -> Option<u32> {
    (ciphertext.len() >= HEADER_LEN && &ciphertext[..4] == MAGIC && ciphertext[4] == FORMAT_VERSION)
        .then(|| u32::from_be_bytes([ciphertext[5], ciphertext[6], ciphertext[7], ciphertext[8]]))
}

/// 12-byte STREAM nonce: 8-byte big-endian chunk counter + 3 zero bytes + 1-byte final flag.
fn stream_nonce(counter: u64, is_last: bool) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..8].copy_from_slice(&counter.to_be_bytes());
    n[11] = u8::from(is_last);
    n
}

/// Padmé padding (≤ 12% overhead, hides exact file length).
pub fn padme_padded_len(len: usize) -> usize {
    if len <= 1 {
        return 1;
    }
    let e = (usize::BITS - 1 - len.leading_zeros()) as usize;
    let s = (usize::BITS - 1 - e.leading_zeros()) as usize + 1;
    let last_bits = e.saturating_sub(s);
    let bit_mask = (1usize << last_bits) - 1;
    (len + bit_mask) & !bit_mask
}

// ---------------------------------------------------------------------------
// Recovery Key (256-bit -> 52 Base32 chars in 13 groups of 4)

const B32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct RecoveryKey {
    bytes: [u8; 32],
}

impl RecoveryKey {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        Self { bytes }
    }

    /// Formats as 13 groups of 4 uppercase Base32 characters (`XXXX-XXXX-...`).
    pub fn to_formatted_string(&self) -> String {
        let raw = base32_encode(&self.bytes);
        raw.as_bytes()
            .chunks(4)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("-")
    }

    pub fn parse(input: &str) -> Result<Self, CryptoError> {
        let clean: String = input
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let bytes = base32_decode(&clean).ok_or(CryptoError::InvalidRecoveryKey)?;
        if bytes.len() != 32 {
            return Err(CryptoError::InvalidRecoveryKey);
        }
        let mut arr = [0u8; 32];
        arr.copy_from_slice(&bytes);
        Ok(Self { bytes: arr })
    }

    pub fn x25519_secret(&self) -> X25519Secret {
        let hk = Hkdf::<Sha256>::new(Some(b"plumo-recovery-salt"), &self.bytes);
        let mut sk = [0u8; 32];
        hk.expand(b"plumo-recovery-x25519-v1", &mut sk).unwrap();
        X25519Secret::from(sk)
    }

    pub fn x25519_public(&self) -> X25519Public {
        X25519Public::from(&self.x25519_secret())
    }
}

/// Derives an X25519 wrapping keypair from a user passphrase using Argon2id.
pub fn passphrase_x25519(passphrase: &str, salt: &[u8; 16]) -> Result<X25519Secret, CryptoError> {
    let params = Params::new(32 * 1024, 3, 1, Some(32))
        .map_err(|e| CryptoError::KdfFailed(e.to_string()))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|e| CryptoError::KdfFailed(e.to_string()))?;
    Ok(X25519Secret::from(out))
}

// ---------------------------------------------------------------------------
// Per-device keypair & signed VK key-wrapping envelope

#[derive(Clone, Serialize, Deserialize)]
pub struct DeviceKeypair {
    pub device_id: String,
    x25519_sk_b64: String,
    ed25519_sk_b64: String,
}

impl fmt::Debug for DeviceKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKeypair")
            .field("device_id", &self.device_id)
            .field("keys", &"<redacted>")
            .finish()
    }
}

impl DeviceKeypair {
    pub fn generate(device_id: impl Into<String>) -> Self {
        let mut x_bytes = [0u8; 32];
        let mut e_bytes = [0u8; 32];
        OsRng.fill_bytes(&mut x_bytes);
        OsRng.fill_bytes(&mut e_bytes);
        Self {
            device_id: device_id.into(),
            x25519_sk_b64: B64.encode(x_bytes),
            ed25519_sk_b64: B64.encode(e_bytes),
        }
    }

    pub fn x25519_secret(&self) -> Result<X25519Secret, CryptoError> {
        let bytes = decode_32(&self.x25519_sk_b64)?;
        Ok(X25519Secret::from(bytes))
    }

    pub fn x25519_public(&self) -> Result<X25519Public, CryptoError> {
        Ok(X25519Public::from(&self.x25519_secret()?))
    }

    pub fn signing_key(&self) -> Result<SigningKey, CryptoError> {
        let bytes = decode_32(&self.ed25519_sk_b64)?;
        Ok(SigningKey::from_bytes(&bytes))
    }

    pub fn verifying_key(&self) -> Result<VerifyingKey, CryptoError> {
        Ok(self.signing_key()?.verifying_key())
    }
}

/// Signed envelope wrapping `VaultKey` for a recipient's X25519 public key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WrappedKey {
    pub generation: u32,
    pub ephemeral_pub_b64: String,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
    pub signer_pub_b64: String,
    pub signature_b64: String,
}

impl WrappedKey {
    pub fn wrap(vk: &VaultKey, recipient_pub: &X25519Public, signer: &SigningKey) -> Self {
        let mut eph_bytes = [0u8; 32];
        OsRng.fill_bytes(&mut eph_bytes);
        let eph_sk = X25519Secret::from(eph_bytes);
        let eph_pub = X25519Public::from(&eph_sk);

        let shared = eph_sk.diffie_hellman(recipient_pub);
        let hk = Hkdf::<Sha256>::new(Some(eph_pub.as_bytes()), shared.as_bytes());
        let mut wrap_key = [0u8; 32];
        hk.expand(b"plumo-vk-wrap-v1", &mut wrap_key).unwrap();

        let mut nonce = [0u8; 12];
        OsRng.fill_bytes(&mut nonce);
        let cipher = ChaCha20Poly1305::new((&wrap_key).into());
        let ct = cipher
            .encrypt((&nonce).into(), vk.as_bytes().as_slice())
            .expect("wrap encryption cannot fail");

        let mut signed_msg = Vec::with_capacity(4 + 32 + 12 + ct.len());
        signed_msg.extend_from_slice(&vk.generation.to_be_bytes());
        signed_msg.extend_from_slice(eph_pub.as_bytes());
        signed_msg.extend_from_slice(&nonce);
        signed_msg.extend_from_slice(&ct);
        let sig: Signature = signer.sign(&signed_msg);

        Self {
            generation: vk.generation,
            ephemeral_pub_b64: B64.encode(eph_pub.as_bytes()),
            nonce_b64: B64.encode(nonce),
            ciphertext_b64: B64.encode(ct),
            signer_pub_b64: B64.encode(signer.verifying_key().as_bytes()),
            signature_b64: B64.encode(sig.to_bytes()),
        }
    }

    pub fn unwrap(
        &self,
        recipient_sk: &X25519Secret,
        expected_signer: Option<&VerifyingKey>,
    ) -> Result<VaultKey, CryptoError> {
        let eph_pub_bytes = decode_32(&self.ephemeral_pub_b64)?;
        let signer_pub_bytes = decode_32(&self.signer_pub_b64)?;
        let nonce_vec = B64
            .decode(&self.nonce_b64)
            .map_err(|_| CryptoError::InvalidFormat("nonce base64"))?;
        if nonce_vec.len() != 12 {
            return Err(CryptoError::InvalidFormat("nonce len"));
        }
        let ct = B64
            .decode(&self.ciphertext_b64)
            .map_err(|_| CryptoError::InvalidFormat("ct base64"))?;
        let sig_vec = B64
            .decode(&self.signature_b64)
            .map_err(|_| CryptoError::InvalidFormat("sig base64"))?;
        let sig_bytes: [u8; 64] = sig_vec
            .try_into()
            .map_err(|_| CryptoError::InvalidFormat("sig len"))?;

        let signer_vk = VerifyingKey::from_bytes(&signer_pub_bytes)
            .map_err(|_| CryptoError::SignatureInvalid)?;
        if let Some(exp) = expected_signer
            && exp != &signer_vk
        {
            return Err(CryptoError::SignatureInvalid);
        }

        let mut signed_msg = Vec::with_capacity(4 + 32 + 12 + ct.len());
        signed_msg.extend_from_slice(&self.generation.to_be_bytes());
        signed_msg.extend_from_slice(&eph_pub_bytes);
        signed_msg.extend_from_slice(&nonce_vec);
        signed_msg.extend_from_slice(&ct);
        let sig = Signature::from_bytes(&sig_bytes);
        signer_vk
            .verify(&signed_msg, &sig)
            .map_err(|_| CryptoError::SignatureInvalid)?;

        let eph_pub = X25519Public::from(eph_pub_bytes);
        let shared = recipient_sk.diffie_hellman(&eph_pub);
        let hk = Hkdf::<Sha256>::new(Some(&eph_pub_bytes), shared.as_bytes());
        let mut wrap_key = [0u8; 32];
        hk.expand(b"plumo-vk-wrap-v1", &mut wrap_key).unwrap();

        let cipher = ChaCha20Poly1305::new((&wrap_key).into());
        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&nonce_vec);
        let pt = cipher
            .decrypt((&nonce).into(), ct.as_slice())
            .map_err(|_| CryptoError::DecryptionFailed)?;
        let vk_bytes: [u8; 32] = pt
            .try_into()
            .map_err(|_| CryptoError::InvalidFormat("vk len"))?;
        Ok(VaultKey::from_bytes(vk_bytes, self.generation))
    }
}

// ---------------------------------------------------------------------------
// Encoding helpers

fn decode_32(b64: &str) -> Result<[u8; 32], CryptoError> {
    let v = B64
        .decode(b64)
        .map_err(|_| CryptoError::InvalidFormat("base64"))?;
    v.try_into()
        .map_err(|_| CryptoError::InvalidFormat("expected 32 bytes"))
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn base32_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in data {
        acc = (acc << 8) | (b as u32);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(B32_ALPHABET[((acc >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(B32_ALPHABET[((acc << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((s.len() * 5) / 8);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for ch in s.bytes() {
        let val = match ch {
            b'A'..=b'Z' => (ch - b'A') as u32,
            b'2'..=b'7' => (ch - b'2' + 26) as u32,
            _ => return None,
        };
        acc = (acc << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_encrypt_decrypt_roundtrip_and_tamper_detection() {
        let vk = VaultKey::generate(1);
        // Test empty, small, and multi-chunk (> 64 KiB) payloads.
        let large: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        for data in [
            b"".as_slice(),
            b"# Hello Plumo E2EE".as_slice(),
            large.as_slice(),
        ] {
            let ct = vk.encrypt_object(data);
            assert_ne!(ct, data);
            let pt = vk.decrypt_object(&ct).unwrap();
            assert_eq!(pt, data);

            // Flipping a bit must fail authentication.
            let mut tampered = ct.clone();
            let last = tampered.len() - 1;
            tampered[last] ^= 0x01;
            assert!(vk.decrypt_object(&tampered).is_err());

            // Truncating must fail authentication.
            let truncated = &ct[..ct.len() - 10];
            assert!(vk.decrypt_object(truncated).is_err());
        }
    }

    #[test]
    fn recovery_key_and_device_wrap_roundtrip() {
        let vk = VaultKey::generate(3);
        let dev = DeviceKeypair::generate("dev-1");
        let rec = RecoveryKey::generate();
        let formatted = rec.to_formatted_string();
        assert_eq!(formatted.split('-').count(), 13);

        let parsed = RecoveryKey::parse(&formatted.to_lowercase()).unwrap();
        let wrapped = WrappedKey::wrap(&vk, &parsed.x25519_public(), &dev.signing_key().unwrap());
        let unwrapped = wrapped
            .unwrap(&parsed.x25519_secret(), Some(&dev.verifying_key().unwrap()))
            .unwrap();
        assert_eq!(unwrapped.as_bytes(), vk.as_bytes());
        assert_eq!(unwrapped.generation, 3);
    }

    #[test]
    fn passphrase_wrap_roundtrip() {
        let vk = VaultKey::generate(1);
        let dev = DeviceKeypair::generate("dev-1");
        let salt = [7u8; 16];
        let sk = passphrase_x25519("my-strong-passphrase", &salt).unwrap();
        let pk = X25519Public::from(&sk);
        let wrapped = WrappedKey::wrap(&vk, &pk, &dev.signing_key().unwrap());
        let recovered = wrapped.unwrap(&sk, None).unwrap();
        assert_eq!(recovered.as_bytes(), vk.as_bytes());
    }

    #[test]
    fn padme_overhead_under_12_percent() {
        for n in [10, 100, 1024, 5000, 65536, 123_456] {
            let p = padme_padded_len(n);
            assert!(p >= n);
            if n >= 100 {
                assert!((p as f64) <= (n as f64) * 1.13);
            }
        }
    }
}
