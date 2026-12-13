//! Adding a device with a 6-digit code or a QR code (spec §6.7).
//!
//! The existing device (host) publishes a SPAKE2 message in
//! `pairing/<session>/offer`. The new device (guest) answers in
//! `pairing/<session>/join` with its own SPAKE2 message and its public
//! keys, sealed with the key both sides derive from the code. The code never
//! reaches the storage, and a wrong code ends the session, so every code
//! allows a single guess. Once the user approves on the host, the host adds
//! the guest like any member device (the vault key wrapped for the guest's
//! key, signed by the host) and tells the guest, over the sealed channel,
//! which device signed it. Neither the vault key nor storage credentials
//! pass through the pairing mailbox.

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::{
    ChaCha20Poly1305, KeyInit,
    aead::{Aead, Payload},
};
use ed25519_dalek::VerifyingKey;
use hkdf::Hkdf;
use rand::{Rng, RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::{
    crypto::{DeviceKeypair, WrappedKey},
    sync::{
        Keyring, MemberInfo, StorageBackend,
        keys::{add_member, get_json, load_keyring_file, put_json, require_manifest},
        util::{now_ms, random_hex, valid_device_id},
    },
};

/// The guest must join within this time.
const OFFER_TTL_MS: u64 = 5 * 60_000;
/// After joining, the guest waits this long for the approval.
const APPROVAL_WAIT_MS: u64 = 5 * 60_000;
const HOST_ID: &[u8] = b"plumo-pair-host";
const GUEST_ID: &[u8] = b"plumo-pair-guest";

#[derive(Serialize, Deserialize)]
struct Offer {
    v: u8,
    sid: String,
    msg_b64: String,
    created_at_ms: u64,
    expires_at_ms: u64,
}

#[derive(Serialize, Deserialize)]
struct Sealed {
    nonce_b64: String,
    ct_b64: String,
}

#[derive(Serialize, Deserialize)]
struct Join {
    msg_b64: String,
    request: Sealed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JoinRequest {
    device_id: String,
    name: String,
    x25519_pub_b64: String,
    ed25519_pub_b64: String,
}

#[derive(Serialize, Deserialize)]
struct Accept {
    vault_id: String,
    generation: u32,
    host_device_id: String,
    host_ed25519_pub_b64: String,
}

fn path(sid: &str, file: &str) -> String {
    format!("pairing/{sid}/{file}")
}

fn password(code: &str, sid: &str) -> Password {
    Password::new(format!("{code}|{sid}"))
}

/// `(guest → host, host → guest)` keys from the SPAKE2 secret.
fn session_keys(sid: &str, secret: &[u8]) -> ([u8; 32], [u8; 32]) {
    let hk = Hkdf::<Sha256>::new(Some(sid.as_bytes()), secret);
    let (mut b2a, mut a2b) = ([0u8; 32], [0u8; 32]);
    hk.expand(b"plumo-pair-b2a", &mut b2a)
        .expect("32-byte HKDF output");
    hk.expand(b"plumo-pair-a2b", &mut a2b)
        .expect("32-byte HKDF output");
    (b2a, a2b)
}

fn aad(sid: &str, label: &str) -> String {
    format!("plumo-pair-v2|{sid}|{label}")
}

fn seal(key: &[u8; 32], sid: &str, label: &str, data: &[u8]) -> Sealed {
    let mut nonce = [0u8; 12];
    OsRng.fill_bytes(&mut nonce);
    let aad = aad(sid, label);
    let ct = ChaCha20Poly1305::new(key.into())
        .encrypt(
            (&nonce).into(),
            Payload {
                msg: data,
                aad: aad.as_bytes(),
            },
        )
        .expect("ChaCha20-Poly1305 encryption cannot fail");
    Sealed {
        nonce_b64: B64.encode(nonce),
        ct_b64: B64.encode(ct),
    }
}

fn open(key: &[u8; 32], sid: &str, label: &str, sealed: &Sealed) -> Option<Vec<u8>> {
    let nonce: [u8; 12] = B64.decode(&sealed.nonce_b64).ok()?.try_into().ok()?;
    let ct = B64.decode(&sealed.ct_b64).ok()?;
    let aad = aad(sid, label);
    ChaCha20Poly1305::new(key.into())
        .decrypt(
            (&nonce).into(),
            Payload {
                msg: &ct,
                aad: aad.as_bytes(),
            },
        )
        .ok()
}

fn valid_sid(sid: &str) -> bool {
    sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn delete_session(backend: &dyn StorageBackend, sid: &str) -> Result<(), String> {
    for file in ["offer", "join", "accept"] {
        backend.delete(&path(sid, file))?;
    }
    Ok(())
}

/// Splits a typed code or a scanned `plumo://pair?…` link into
/// `(session id, code)`.
pub fn parse_pairing_input(input: &str) -> Result<(Option<String>, String), String> {
    let input = input.trim();
    let digits = |s: &str| -> Option<String> {
        let code: String = s.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
        (code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit())).then_some(code)
    };
    if let Some(query) = input.strip_prefix("plumo://pair?") {
        let (mut sid, mut code) = (None, None);
        for pair in query.split('&') {
            match pair.split_once('=') {
                Some(("s", v)) if valid_sid(v) => sid = Some(v.to_ascii_lowercase()),
                Some(("c", v)) => code = digits(v),
                _ => {}
            }
        }
        return match (sid, code) {
            (Some(sid), Some(code)) => Ok((Some(sid), code)),
            _ => Err("配对二维码无效".into()),
        };
    }
    digits(input)
        .map(|code| (None, code))
        .ok_or_else(|| "请输入 6 位数字配对码".into())
}

// ---------------------------------------------------------------------------
// Host (the device that already has the vault)

/// What the host sees while waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPoll {
    Waiting,
    /// A device entered the code and asks to join; approve or cancel.
    Request {
        device_id: String,
        name: String,
    },
    /// Someone answered with a wrong code; the session is closed.
    Failed,
    Expired,
}

/// A pairing session on the host. Lives in memory only: if the app quits,
/// the session is simply gone.
pub struct PairingHost {
    pub session_id: String,
    pub code: String,
    pub expires_at_ms: u64,
    spake: Option<Spake2<Ed25519Group>>,
    k_a2b: Option<[u8; 32]>,
    request: Option<JoinRequest>,
}

impl PairingHost {
    /// Publishes a new offer and returns the session with its code.
    pub fn start(backend: &dyn StorageBackend) -> Result<Self, String> {
        let sid = random_hex(16);
        let code = format!("{:06}", OsRng.gen_range(0..1_000_000u32));
        let (spake, msg) = Spake2::<Ed25519Group>::start_a(
            &password(&code, &sid),
            &Identity::new(HOST_ID),
            &Identity::new(GUEST_ID),
        );
        let now = now_ms();
        let offer = Offer {
            v: 2,
            sid: sid.clone(),
            msg_b64: B64.encode(msg),
            created_at_ms: now,
            expires_at_ms: now + OFFER_TTL_MS,
        };
        put_json(backend, &path(&sid, "offer"), &offer)?;
        Ok(Self {
            session_id: sid,
            code,
            expires_at_ms: offer.expires_at_ms,
            spake: Some(spake),
            k_a2b: None,
            request: None,
        })
    }

    /// The link shown as a QR code.
    pub fn uri(&self) -> String {
        format!("plumo://pair?v=2&s={}&c={}", self.session_id, self.code)
    }

    pub fn poll(&mut self, backend: &dyn StorageBackend) -> Result<HostPoll, String> {
        if let Some(req) = &self.request {
            return Ok(HostPoll::Request {
                device_id: req.device_id.clone(),
                name: req.name.clone(),
            });
        }
        if now_ms() > self.expires_at_ms + APPROVAL_WAIT_MS {
            self.cancel(backend)?;
            return Ok(HostPoll::Expired);
        }
        let Some(join) = get_json::<Join>(backend, &path(&self.session_id, "join"))? else {
            if now_ms() > self.expires_at_ms {
                self.cancel(backend)?;
                return Ok(HostPoll::Expired);
            }
            return Ok(HostPoll::Waiting);
        };
        let Some(spake) = self.spake.take() else {
            return Ok(HostPoll::Failed);
        };
        let request = B64
            .decode(&join.msg_b64)
            .ok()
            .and_then(|msg| spake.finish(&msg).ok())
            .and_then(|secret| {
                let (b2a, a2b) = session_keys(&self.session_id, &secret);
                let plain = open(&b2a, &self.session_id, "b2a", &join.request)?;
                let req: JoinRequest = serde_json::from_slice(&plain).ok()?;
                valid_device_id(&req.device_id).then_some((req, a2b))
            });
        match request {
            Some((req, a2b)) => {
                self.k_a2b = Some(a2b);
                let shown = HostPoll::Request {
                    device_id: req.device_id.clone(),
                    name: req.name.clone(),
                };
                self.request = Some(req);
                Ok(shown)
            }
            None => {
                // Wrong code: close the session so the code cannot be guessed again.
                self.cancel(backend)?;
                Ok(HostPoll::Failed)
            }
        }
    }

    /// Adds the requesting device to the vault and lets it know.
    pub fn approve(
        &mut self,
        backend: &dyn StorageBackend,
        keys: &Keyring,
        me: &DeviceKeypair,
    ) -> Result<(), String> {
        let (Some(req), Some(a2b)) = (self.request.take(), self.k_a2b) else {
            return Err("还没有设备请求加入".into());
        };
        let manifest = require_manifest(backend)?;
        if manifest.key_generation != keys.current_generation() {
            return Err("本机的密钥不是最新的，请先同步一次再配对".into());
        }
        let member = MemberInfo {
            device_id: req.device_id.clone(),
            name: req.name.chars().take(64).collect(),
            x25519_pub_b64: req.x25519_pub_b64.clone(),
            ed25519_pub_b64: req.ed25519_pub_b64.clone(),
            added_at_ms: now_ms(),
        };
        add_member(backend, keys.current()?, &member, me)?;
        let accept = Accept {
            vault_id: manifest.vault_id,
            generation: manifest.key_generation,
            host_device_id: me.device_id.clone(),
            host_ed25519_pub_b64: B64
                .encode(me.verifying_key().map_err(|e| e.to_string())?.as_bytes()),
        };
        let plain = serde_json::to_vec(&accept).map_err(|e| e.to_string())?;
        put_json(
            backend,
            &path(&self.session_id, "accept"),
            &seal(&a2b, &self.session_id, "a2b", &plain),
        )?;
        backend.delete(&path(&self.session_id, "offer"))?;
        backend.delete(&path(&self.session_id, "join"))?;
        Ok(())
    }

    /// Ends the session (also used to reject a request).
    pub fn cancel(&self, backend: &dyn StorageBackend) -> Result<(), String> {
        delete_session(backend, &self.session_id)
    }
}

// ---------------------------------------------------------------------------
// Guest (the new device)

/// What the guest sees while waiting for the approval.
pub enum GuestPoll {
    Waiting,
    /// Joined: persist the keyring and start syncing with `vault_id`.
    Accepted {
        keyring: Keyring,
        vault_id: String,
    },
    /// The host rejected or cancelled the request.
    Rejected,
    Expired,
}

/// A joined session on the guest; serializable so a mobile app can keep it
/// across restarts while it waits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingGuest {
    pub session_id: String,
    k_a2b_b64: String,
    pub expires_at_ms: u64,
}

fn find_offer(backend: &dyn StorageBackend, sid: Option<&str>) -> Result<Offer, String> {
    let now = now_ms();
    let sids: Vec<String> = match sid {
        Some(sid) => vec![sid.to_string()],
        None => backend
            .list("pairing")?
            .into_iter()
            .filter_map(|m| {
                let sid = m.key.strip_prefix("pairing/")?.strip_suffix("/offer")?;
                valid_sid(sid).then(|| sid.to_string())
            })
            .collect(),
    };
    let mut best: Option<Offer> = None;
    for sid in sids {
        let Some(offer) = get_json::<Offer>(backend, &path(&sid, "offer"))? else {
            continue;
        };
        if offer.v != 2 || offer.sid != sid || offer.expires_at_ms < now {
            continue;
        }
        if backend.get(&path(&sid, "join"), None)?.is_some() {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|b| offer.created_at_ms > b.created_at_ms)
        {
            best = Some(offer);
        }
    }
    best.ok_or_else(|| "没有找到有效的配对请求：配对码可能已过期或已被使用".into())
}

/// Answers a host's offer with the code (or the scanned link) and this
/// device's public keys. Then poll the returned session for the approval.
pub fn join_pairing(
    backend: &dyn StorageBackend,
    code_or_uri: &str,
    me: &DeviceKeypair,
    device_name: &str,
) -> Result<PairingGuest, String> {
    let (sid, code) = parse_pairing_input(code_or_uri)?;
    let offer = find_offer(backend, sid.as_deref())?;
    let msg_a = B64.decode(&offer.msg_b64).map_err(|_| "配对请求格式无效")?;
    let (spake, msg_b) = Spake2::<Ed25519Group>::start_b(
        &password(&code, &offer.sid),
        &Identity::new(HOST_ID),
        &Identity::new(GUEST_ID),
    );
    let secret = spake.finish(&msg_a).map_err(|_| "配对请求格式无效")?;
    let (b2a, a2b) = session_keys(&offer.sid, &secret);
    let member = MemberInfo::of(me, device_name)?;
    let request = JoinRequest {
        device_id: member.device_id,
        name: member.name,
        x25519_pub_b64: member.x25519_pub_b64,
        ed25519_pub_b64: member.ed25519_pub_b64,
    };
    let plain = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    let join = Join {
        msg_b64: B64.encode(msg_b),
        request: seal(&b2a, &offer.sid, "b2a", &plain),
    };
    put_json(backend, &path(&offer.sid, "join"), &join)?;
    Ok(PairingGuest {
        session_id: offer.sid,
        k_a2b_b64: B64.encode(a2b),
        expires_at_ms: offer.expires_at_ms + APPROVAL_WAIT_MS,
    })
}

impl PairingGuest {
    pub fn poll(
        &self,
        backend: &dyn StorageBackend,
        me: &DeviceKeypair,
    ) -> Result<GuestPoll, String> {
        let sid = &self.session_id;
        let mut accept = get_json::<Sealed>(backend, &path(sid, "accept"))?;
        if accept.is_none() {
            if now_ms() > self.expires_at_ms {
                let _ = delete_session(backend, sid);
                return Ok(GuestPoll::Expired);
            }
            if backend.get(&path(sid, "offer"), None)?.is_some() {
                return Ok(GuestPoll::Waiting);
            }
            // The host removes the offer right after writing the approval.
            accept = get_json::<Sealed>(backend, &path(sid, "accept"))?;
        }
        let Some(sealed) = accept else {
            return Ok(GuestPoll::Rejected);
        };
        let a2b: [u8; 32] = B64
            .decode(&self.k_a2b_b64)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or("配对会话数据无效")?;
        let plain = open(&a2b, sid, "a2b", &sealed).ok_or("配对确认无法验证")?;
        let accept: Accept =
            serde_json::from_slice(&plain).map_err(|e| format!("配对确认格式错误：{e}"))?;
        let manifest = require_manifest(backend)?;
        if manifest.vault_id != accept.vault_id {
            return Err("配对的加密库与这个同步位置上的不一致".into());
        }
        let wrapped: WrappedKey = get_json(backend, &format!("keys/device-{}.json", me.device_id))?
            .ok_or("没有找到为本设备签发的密钥")?;
        let host: [u8; 32] = B64
            .decode(&accept.host_ed25519_pub_b64)
            .ok()
            .and_then(|v| v.try_into().ok())
            .ok_or("配对确认格式错误")?;
        let host = VerifyingKey::from_bytes(&host).map_err(|_| "配对确认格式错误")?;
        let secret = me.x25519_secret().map_err(|e| e.to_string())?;
        let vk = wrapped
            .unwrap(&secret, Some(&host))
            .map_err(|_| "本设备的密钥不是由批准配对的设备签发的".to_string())?;
        let mut keyring = Keyring::new(vk);
        load_keyring_file(backend, &mut keyring)?;
        let _ = backend.delete(&path(sid, "accept"));
        Ok(GuestPoll::Accepted {
            keyring,
            vault_id: accept.vault_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::{LocalFolderBackend, init_encrypted_vault};

    fn temp_backend(tag: &str) -> (std::path::PathBuf, LocalFolderBackend) {
        let dir = std::env::temp_dir().join(format!("plumo_pair_{tag}_{}", random_hex(4)));
        let backend = LocalFolderBackend::new(dir.clone()).unwrap();
        (dir, backend)
    }

    #[test]
    fn pairing_adds_device_without_exposing_code_or_key() {
        let (dir, backend) = temp_backend("ok");
        let host_dev = DeviceKeypair::generate("d-host");
        let (keys, _, vault_id) = init_encrypted_vault(&backend, &host_dev, "Desktop").unwrap();

        let mut host = PairingHost::start(&backend).unwrap();
        assert_eq!(host.poll(&backend).unwrap(), HostPoll::Waiting);
        let guest_dev = DeviceKeypair::generate("d-phone");
        let guest = join_pairing(&backend, &host.uri(), &guest_dev, "Phone").unwrap();
        assert!(matches!(
            guest.poll(&backend, &guest_dev).unwrap(),
            GuestPoll::Waiting
        ));

        // The mailbox holds neither the code nor the vault key.
        let key_b64 = B64.encode(keys.current().unwrap().as_bytes());
        for meta in backend.list("pairing").unwrap() {
            let raw = String::from_utf8_lossy(&backend.get(&meta.key, None).unwrap().unwrap())
                .into_owned();
            assert!(
                !raw.contains(&host.code) && !raw.contains(&key_b64),
                "{}",
                meta.key
            );
        }

        assert_eq!(
            host.poll(&backend).unwrap(),
            HostPoll::Request {
                device_id: "d-phone".into(),
                name: "Phone".into()
            }
        );
        host.approve(&backend, &keys, &host_dev).unwrap();
        match guest.poll(&backend, &guest_dev).unwrap() {
            GuestPoll::Accepted {
                keyring,
                vault_id: id,
            } => {
                assert_eq!(id, vault_id);
                assert_eq!(
                    keyring.current().unwrap().as_bytes(),
                    keys.current().unwrap().as_bytes()
                );
            }
            _ => panic!("pairing was not accepted"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_code_closes_the_session() {
        let (dir, backend) = temp_backend("bad");
        let host_dev = DeviceKeypair::generate("d-host");
        init_encrypted_vault(&backend, &host_dev, "Desktop").unwrap();
        let mut host = PairingHost::start(&backend).unwrap();
        let wrong = format!("{:06}", (host.code.parse::<u32>().unwrap() + 1) % 1_000_000);
        let guest_dev = DeviceKeypair::generate("d-evil");
        let guest = join_pairing(&backend, &wrong, &guest_dev, "Evil").unwrap();
        assert_eq!(host.poll(&backend).unwrap(), HostPoll::Failed);
        assert!(backend.list("pairing").unwrap().is_empty());
        assert!(matches!(
            guest.poll(&backend, &guest_dev).unwrap(),
            GuestPoll::Rejected
        ));
        // The right code no longer works either.
        assert!(join_pairing(&backend, &host.code, &guest_dev, "Evil").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parses_codes_and_links() {
        assert_eq!(
            parse_pairing_input(" 123 456 ").unwrap(),
            (None, "123456".into())
        );
        let sid = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_pairing_input(&format!("plumo://pair?v=2&s={sid}&c=654321")).unwrap(),
            (Some(sid.to_string()), "654321".into())
        );
        assert!(parse_pairing_input("12345").is_err());
        assert!(parse_pairing_input("plumo://pair?v=2&s=../x&c=123456").is_err());
    }
}
