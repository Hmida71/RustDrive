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

pub struct CtrState(pub ctr::Ctr128BE<aes::Aes256>);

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
