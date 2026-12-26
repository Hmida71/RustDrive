//! App configuration and data directory handling.
use crate::native;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct MainChannel {
    pub id: String,
    pub hash: String,
    #[serde(default)]
    pub title: String,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub api_id: Option<i64>,
    #[serde(default)]
    pub api_hash: String,
    #[serde(default)]
    pub channel: Option<MainChannel>,
    #[serde(default = "def_letter")]
    pub letter: String,
    #[serde(default = "def_true")]
    pub auto_mount: bool,
    #[serde(default = "def_true")]
    pub auto_start: bool,
    #[serde(default)]
    pub cifrar: bool,
    #[serde(default)]
    pub last_backup_msg_id: Option<i32>,
    #[serde(default = "def_cache")]
    pub cache_size_gb: f64,
    #[serde(default = "def_true")]
    pub miniaturas: bool,
    #[serde(default = "def_modo")]
    pub modo_envio: String,
    #[serde(default = "def_true")]
    pub sync_auto: bool,
    #[serde(default = "def_sync_interval")]
    pub sync_interval_min: u32,
    /// On: each drive folder maps to a private Telegram channel. Off: everything goes to the main channel.
    #[serde(default)]
    pub folder_channels: bool,
    /// Interface language code: en (default), fr, ar, es, zh, ko, ja.
    #[serde(default = "def_lang")]
    pub language: String,
}

fn def_letter() -> String {
    "T".into()
}
fn def_cache() -> f64 {
    10.0
}
fn def_true() -> bool {
    true
}
fn def_modo() -> String {
    "direto".into()
}
fn def_sync_interval() -> u32 {
    15
}
fn def_lang() -> String {
    "en".into()
}

impl Default for Config {
    fn default() -> Self {
        Config {
            api_id: None,
            api_hash: String::new(),
            channel: None,
            letter: def_letter(),
            auto_mount: true,
            auto_start: true,
            cifrar: false,
            last_backup_msg_id: None,
            cache_size_gb: def_cache(),
            miniaturas: true,
            modo_envio: def_modo(),
            sync_auto: true,
            sync_interval_min: 15,
            folder_channels: false,
            language: def_lang(),
        }
    }
}

fn migrate_legacy_files(src: &Path, dst: &Path) {
    if !src.is_dir() {
        return;
    }
    if std::fs::create_dir_all(dst).is_err() {
        return;
    }
    for name in ["config.json", "index.json", "indice-base.json", "session.dat", "key.dat"] {
        let sp = src.join(name);
        let dp = dst.join(name);
        if sp.is_file() && !dp.exists() {
            let _ = std::fs::copy(&sp, &dp);
        }
    }
}

fn dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write_probe");
    if std::fs::write(&probe, b"ok").is_ok() {
        let _ = std::fs::remove_file(&probe);
        true
    } else {
        false
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["RustDrive-data", "RustDrive-dados", "WebishouDrive-dados"] {
                let portable = dir.join(name);
                if portable.is_dir() && dir_writable(&portable) {
                    return portable;
                }
            }
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        let p = PathBuf::from(&appdata).join("RustDrive").join("data");
        if !p.join("config.json").is_file() {
            let old = PathBuf::from(&appdata).join("WebishouDrive").join("dados");
            migrate_legacy_files(&old, &p);
        }
        candidates.push(p);
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("RustDrive").join("data"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("RustDrive-data"));
        }
    }
    candidates.push(std::env::temp_dir().join("RustDrive").join("data"));

    for c in &candidates {
        if dir_writable(c) {
            return c.clone();
        }
    }
    candidates.into_iter().last().unwrap_or_else(|| PathBuf::from("."))
}

pub fn ensure_dirs(dir: &Path) {
    for sub in ["", "cache", "tmp", "logs"] {
        let _ = std::fs::create_dir_all(dir.join(sub));
    }
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    #[serde(default)]
    api_id: Option<i64>,
    #[serde(default)]
    api_hash: String,
}

fn credentials_path(dir: &Path) -> PathBuf {
    dir.join("credentials.dat")
}

pub fn load_config(dir: &Path) -> Config {
    let p = dir.join("config.json");
    let mut c = if let Ok(raw) = std::fs::read(&p) {
        serde_json::from_slice::<Config>(&raw).unwrap_or_default()
    } else {
        Config::default()
    };
    if let Some(raw) = native::read_protected(&credentials_path(dir)) {
        if let Ok(cr) = serde_json::from_slice::<Credentials>(&raw) {
            c.api_id = cr.api_id;
            c.api_hash = cr.api_hash;
            c
        } else {
            c
        }
    } else {
        // Migrate legacy plaintext API credentials out of config.json.
        if c.api_id.is_some() || !c.api_hash.is_empty() {
            save_config(dir, &c);
        }
        c
    }
}

pub fn save_config(dir: &Path, cfg: &Config) {
    let creds = Credentials { api_id: cfg.api_id, api_hash: cfg.api_hash.clone() };
    let cpath = credentials_path(dir);
    if creds.api_id.is_none() && creds.api_hash.is_empty() {
        let _ = std::fs::remove_file(&cpath);
    } else if let Ok(raw) = serde_json::to_vec(&creds) {
        let _ = native::write_protected(&cpath, &raw);
    }
    let mut clean = cfg.clone();
    clean.api_id = None;
    clean.api_hash.clear();
    let p = dir.join("config.json");
    let tmp = dir.join("config.json.tmp");
    if let Ok(json) = serde_json::to_vec_pretty(&clean) {
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

pub fn has_session(dir: &Path) -> bool {
    let p = dir.join("session.dat");
    p.metadata().map(|m| m.len() > 0).unwrap_or(false)
}

pub fn load_local_key(dir: &Path) -> Option<[u8; 32]> {
    let raw = native::read_protected(&dir.join("key.dat"))?;
    if raw.len() == 32 {
        let mut k = [0u8; 32];
        k.copy_from_slice(&raw);
        Some(k)
    } else {
        None
    }
}

pub fn save_local_key(dir: &Path, key: &[u8; 32]) {
    let _ = native::write_protected(&dir.join("key.dat"), key);
}

pub fn forget_local_key(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("key.dat"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_credentials_are_not_kept_in_plaintext_config() {
        let dir = std::env::temp_dir().join(format!(
            "rustdrive-config-test-{}",
            crate::crypto::hex(&crate::crypto::random_bytes(4))
        ));
        let _ = std::fs::create_dir_all(&dir);
        // Legacy plaintext config.
        let legacy = r#"{"apiId":12345,"apiHash":"secret-hash-value","letter":"W"}"#;
        std::fs::write(dir.join("config.json"), legacy).unwrap();

        let cfg = load_config(&dir);
        assert_eq!(cfg.api_id, Some(12345));
        assert_eq!(cfg.api_hash, "secret-hash-value");

        let raw = std::fs::read_to_string(dir.join("config.json")).unwrap();
        assert!(!raw.contains("secret-hash-value"), "{raw}");
        assert!(!raw.contains("12345"), "{raw}");
        assert!(raw.contains("\"apiHash\": \"\""), "{raw}");
        assert!(dir.join("credentials.dat").is_file());

        let again = load_config(&dir);
        assert_eq!(again.api_id, Some(12345));
        assert_eq!(again.api_hash, "secret-hash-value");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
