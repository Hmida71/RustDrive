//! Optional file encryption, compatible with Tele2Drive's format:
//! AES-256-CTR per file (random 16-byte IV stored base64 in part `cx`),
//! master key wrapped with scrypt (N=32768, r=8, p=1) + AES-256-GCM.
use aes::cipher::{KeyIvInit, StreamCipher};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut v);
    v
}

pub fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Vault {
    pub v: u32,
    pub id: String,
    pub sal: String,
    pub iv: String,
    pub chave: String,
    pub tag: String,
    pub at: i64,
}

fn derive(password: &str, salt: &[u8]) -> Key {
    let mut key = [0u8; 32];
    let params = scrypt::Params::new(15, 8, 1, 32).expect("scrypt params");
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut key).expect("scrypt");
    key
}

/// Short fingerprint of the master key (does not reveal it).
pub fn key_id(key: &Key) -> String {
    let mut h = Sha256::new();
    h.update(b"teledisco-id");
    h.update(key);
    hex(&h.finalize())[..16].to_string()
}

pub fn wrap_key(key: &Key, password: &str) -> Result<Vault, String> {
    if password.chars().count() < 6 {
        return Err("The password must be at least 6 characters.".into());
    }
    let salt = random_bytes(16);
    let iv = random_bytes(12);
    let derived = derive(password, &salt);
    let cipher = Aes256Gcm::new_from_slice(&derived).map_err(|e| e.to_string())?;
    let encrypted = cipher
        .encrypt(Nonce::from_slice(&iv), key.as_slice())
        .map_err(|_| "Could not encrypt the key".to_string())?;
    // aes-gcm appends the 16-byte tag
    let (ct, tag) = encrypted.split_at(encrypted.len() - 16);
    Ok(Vault {
        v: 1,
        id: key_id(key),
        sal: B64.encode(&salt),
        iv: B64.encode(&iv),
        chave: B64.encode(ct),
        tag: B64.encode(tag),
        at: now_ms(),
    })
}

pub fn unwrap_key(vault: &Vault, password: &str) -> Result<Key, String> {
    let salt = B64.decode(&vault.sal).map_err(|_| "Wrong encryption password.".to_string())?;
    let iv = B64.decode(&vault.iv).map_err(|_| "Wrong encryption password.".to_string())?;
    let mut ct = B64.decode(&vault.chave).map_err(|_| "Wrong encryption password.".to_string())?;
    let tag = B64.decode(&vault.tag).map_err(|_| "Wrong encryption password.".to_string())?;
    ct.extend_from_slice(&tag);
    let derived = derive(password, &salt);
    let cipher = Aes256Gcm::new_from_slice(&derived).map_err(|_| "Wrong encryption password.".to_string())?;
    let plain = cipher
        .decrypt(Nonce::from_slice(&iv), ct.as_slice())
        .map_err(|_| "Wrong encryption password.".to_string())?;
    if plain.len() != 32 {
        return Err("Wrong encryption password.".into());
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&plain);
    Ok(key)
}

/// En/decrypt a buffer that starts at byte `offset` of the file (AES-256-CTR).
/// Counter block = IV + floor(offset/16) (128-bit big-endian), skipping offset%16 bytes.
pub fn apply_ctr(key: &Key, iv_b64: &str, offset: u64, buf: &mut [u8]) -> Result<(), String> {
    let iv = B64.decode(iv_b64).map_err(|_| "Invalid IV".to_string())?;
    if iv.len() != 16 {
        return Err("Invalid IV length".into());
    }
    let mut full = [0u8; 16];
    full.copy_from_slice(&iv);
    let block = offset / 16;
    let skip = (offset % 16) as usize;
    let ctr = u128::from_be_bytes(full).wrapping_add(block as u128).to_be_bytes();
    let mut cipher = ctr::Ctr128BE::<aes::Aes256>::new(key.into(), &ctr.into());
    if skip > 0 {
        let mut zeros = [0u8; 16];
        cipher.apply_keystream(&mut zeros[..skip]);
    }
    cipher.apply_keystream(buf);
    Ok(())
}

/// Create a fresh encrypting stream state for a new upload. Returns (iv_b64, state).
pub fn new_ctr(key: &Key) -> (String, CtrState) {
    let iv = random_bytes(16);
    let mut arr = [0u8; 16];
    arr.copy_from_slice(&iv);
    let cipher = ctr::Ctr128BE::<aes::Aes256>::new(key.into(), &arr.into());
    (B64.encode(&iv), CtrState(cipher))
}

#[allow(dead_code)]
pub struct CtrState(pub ctr::Ctr128BE<aes::Aes256>);

#[allow(dead_code)]
impl CtrState {
    pub fn apply(&mut self, buf: &mut [u8]) {
        self.0.apply_keystream(buf);
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------- Encrypt-then-MAC (HMAC-SHA256) for encrypted files ----------
//
// Files keep the AES-256-CTR format (compatible with Tele2Drive) but new
// encrypted uploads also store a 32-byte HMAC-SHA256 over the ciphertext.
// This detects tampering with the encrypted data stored in Telegram.

const MAC_KEY_DOMAIN: &[u8] = b"rustdrive-mac-key-v1";
const PART_MAC_DOMAIN: &[u8] = b"rustdrive-part-mac-v1";

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block_key = [0u8; 64];
    if key.len() > 64 {
        let mut h = Sha256::new();
        h.update(key);
        let d = h.finalize();
        block_key[..32].copy_from_slice(&d);
    } else {
        block_key[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= block_key[i];
        opad[i] ^= block_key[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let out = outer.finalize();
    let mut res = [0u8; 32];
    res.copy_from_slice(&out);
    res
}

/// Derive the per-drive MAC key from the master encryption key.
pub fn mac_key(key: &Key) -> [u8; 32] {
    hmac_sha256(key, MAC_KEY_DOMAIN)
}

/// Streaming HMAC-SHA256 over a part's ciphertext, bound to its IV and size.
pub struct PartMac {
    inner: Sha256,
    opad_key: [u8; 64],
}

impl PartMac {
    pub fn new(key: &Key, iv_b64: &str, size: u64) -> Result<Self, String> {
        let iv = B64.decode(iv_b64).map_err(|_| "Invalid IV".to_string())?;
        if iv.len() != 16 {
            return Err("Invalid IV length".into());
        }
        let mk = mac_key(key);
        let mut block_key = [0u8; 64];
        block_key[..32].copy_from_slice(&mk);
        let mut ipad = [0x36u8; 64];
        let mut opad_key = [0x5cu8; 64];
        for i in 0..64 {
            ipad[i] ^= block_key[i];
            opad_key[i] ^= block_key[i];
        }
        let mut inner = Sha256::new();
        inner.update(ipad);
        inner.update(PART_MAC_DOMAIN);
        inner.update(iv);
        inner.update(size.to_le_bytes());
        Ok(Self { inner, opad_key })
    }

    pub fn update(&mut self, ciphertext: &[u8]) {
        self.inner.update(ciphertext);
    }

    pub fn finalize(self) -> String {
        let inner_digest = self.inner.finalize();
        let mut outer = Sha256::new();
        outer.update(self.opad_key);
        outer.update(inner_digest);
        let out = outer.finalize();
        B64.encode(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> Key {
        [7u8; 32]
    }

    #[test]
    fn ctr_roundtrip_and_offsets() {
        let key = test_key();
        let (iv, _) = new_ctr(&key);
        let mut whole = b"rustdrive test payload 0123456789".to_vec();
        apply_ctr(&key, &iv, 0, &mut whole).unwrap();
        assert_ne!(&whole[..], &b"rustdrive test payload 0123456789"[..]);
        let mut piece = whole[5..17].to_vec();
        apply_ctr(&key, &iv, 5, &mut piece).unwrap();
        assert_eq!(&piece[..], &b"rive test pa"[..]);
    }

    #[test]
    fn part_mac_detects_tampering() {
        let key = test_key();
        let (iv, _) = new_ctr(&key);
        let plain = b"secret file contents".to_vec();
        let mut ct = plain.clone();
        apply_ctr(&key, &iv, 0, &mut ct).unwrap();
        let mut m = PartMac::new(&key, &iv, plain.len() as u64).unwrap();
        m.update(&ct);
        let tag = m.finalize();
        let mut m2 = PartMac::new(&key, &iv, plain.len() as u64).unwrap();
        m2.update(&ct);
        assert_eq!(tag, m2.finalize());

        let mut bad = ct.clone();
        bad[0] ^= 1;
        let mut m3 = PartMac::new(&key, &iv, plain.len() as u64).unwrap();
        m3.update(&bad);
        assert_ne!(tag, m3.finalize());

        let mut other_size = PartMac::new(&key, &iv, plain.len() as u64 + 1).unwrap();
        other_size.update(&ct);
        assert_ne!(tag, other_size.finalize());
    }

    #[test]
    fn wrap_unwrap_key_roundtrip_and_wrong_password() {
        let key = [42u8; 32];
        let vault = wrap_key(&key, "correct horse").unwrap();
        assert_eq!(unwrap_key(&vault, "correct horse").unwrap(), key);
        assert!(unwrap_key(&vault, "wrong password").is_err());
    }
}
