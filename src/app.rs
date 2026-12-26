//! Shared application state between the GUI, the WebDAV server and the Telegram worker.
use crate::config::{self, Config};
use crate::crypto::{self, Key};
use crate::i18n::{self, Lang};
use crate::index::{ChatRef, IndexStore, Part};
use serde_json::json;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::Mutex;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

#[derive(Clone, Debug)]
pub struct QrView {
    pub size: usize,
    pub modules: Vec<bool>,
    pub link: String,
}

#[derive(Clone, Debug, Default)]
pub struct ChatRow {
    pub key: String,
    pub title: String,
    pub kind: String,
    pub mine: bool,
    pub ref_type: String,
    pub id: String,
    pub hash: String,
    pub on: bool,
    pub last_id: i32,
    pub synced_at: i64,
}

#[derive(Clone, Debug, Default)]
pub struct UiState {
    pub logged_in: bool,
    pub account: String,
    pub status: String,
    pub waiting_code: bool,
    pub waiting_password: bool,
    pub qr_active: bool,
    pub qr_hint: String,
    pub busy_upload: u32,
    pub busy_download: u32,
    pub mounted: bool,
    pub mount_letter: String,
    pub mount_mode: String,
    pub error: String,
    pub sync_running: bool,
    pub sync_status: String,
    pub chats_loaded: bool,
}

pub enum UploadSource {
    Bytes(Vec<u8>),
    File(PathBuf),
    /// Temp file that grows while the copy is still running (direct upload mode).
    Live { path: PathBuf, size: u64, live: std::sync::Arc<LiveProgress> },
}

/// Shared counters for a direct upload that runs while the WebDAV body still arrives.
/// `written` = bytes the copy already sent to this PC, `uploaded` = bytes Telegram has.
/// The WebDAV reader stops reading when the gap gets big, so the copy moves at the real
/// upload speed instead of disk speed.
pub struct LiveProgress {
    pub written: AtomicU64,
    pub uploaded: AtomicU64,
    /// The body reader finished (true) or broke off (false).
    pub done: AtomicBool,
    pub failed: AtomicBool,
    /// The Telegram upload stopped with an error.
    pub up_failed: AtomicBool,
    pub tx_in: tokio::sync::watch::Sender<u64>,
    pub tx_out: tokio::sync::watch::Sender<u64>,
}

impl LiveProgress {
    pub fn new() -> Self {
        let (tx_in, _) = tokio::sync::watch::channel(0u64);
        let (tx_out, _) = tokio::sync::watch::channel(0u64);
        Self {
            written: AtomicU64::new(0),
            uploaded: AtomicU64::new(0),
            done: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            up_failed: AtomicBool::new(false),
            tx_in,
            tx_out,
        }
    }
    pub fn add_written(&self, n: u64) {
        self.written.store(n, Ordering::SeqCst);
        // send_replace also stores the value when no reader is waiting yet.
        self.tx_in.send_replace(n);
    }
    pub fn finish_reading(&self, ok: bool) {
        if !ok {
            self.failed.store(true, Ordering::SeqCst);
        }
        let n = self.written.load(Ordering::SeqCst);
        // Publish the final amount before `done`, then wake waiters once more after
        // `done` is set. A worker that sees `done` must also see the final amount,
        // otherwise the last 512 KB part is wrongly reported as missing.
        self.tx_in.send_replace(n);
        self.done.store(true, Ordering::SeqCst);
        self.tx_in.send_replace(n);
    }
}

/// A file prepared by the Telegram worker for a WebDAV GET response.
/// `base` is the byte offset inside the Telegram part where `path` starts.
pub struct FetchedRange {
    pub path: PathBuf,
    pub base: u64,
    /// Temporary range file: delete it once the response has been streamed.
    pub temp: bool,
}

pub enum Command {
    SetApi { id: i64, hash: String },
    StartQr,
    CancelQr,
    SendCode { phone: String },
    SubmitCode { code: String },
    SubmitPassword { password: String },
    Logout,
    UploadFile {
        src: UploadSource,
        dest: String,
        tg_name: String,
        caption: String,
        reply: oneshot::Sender<Result<Part, String>>,
    },
    FetchRange {
        part: Part,
        start: u64,
        end: u64,
        reply: oneshot::Sender<Result<FetchedRange, String>>,
    },
    DeleteMsgs { chat: Option<ChatRef>, ids: Vec<i32> },
    TouchIndex,
    FolderMoved { from: String, to: String, copy: bool },
    FolderRemoved { top: String },
    BackupNow,
    ListChats,
    SaveChats { on: Vec<(String, bool)> },
    SyncNow,
    CheckChanges,
    ReactivateFolder { key: String },
}

pub struct Shared {
    pub dir: PathBuf,
    pub cfg: Mutex<Config>,
    pub ui: Mutex<UiState>,
    pub logs: Mutex<VecDeque<String>>,
    pub index: Mutex<IndexStore>,
    pub key: Mutex<Option<Key>>,
    pub qr: Mutex<Option<QrView>>,
    pub chats: Mutex<Vec<ChatRow>>,
    pub port: AtomicU16,
    pub mounting: AtomicBool,
    /// Random per-run secret required by the loopback WebDAV server.
    pub token: String,
    pub cmd_tx: mpsc::UnboundedSender<Command>,
}

impl Shared {
    pub fn log(&self, msg: impl AsRef<str>) {
        let line = format!("[{}] {}", time_hm(), msg.as_ref());
        if let Ok(mut l) = self.logs.lock() {
            l.push_back(line.clone());
            while l.len() > 400 {
                l.pop_front();
            }
        }
        let log_path = self.dir.join("logs").join("activity.log");
        if let Ok(m) = std::fs::metadata(&log_path) {
            if m.len() > 2 * 1024 * 1024 {
                let old = self.dir.join("logs").join("activity.log.1");
                let _ = std::fs::remove_file(&old);
                let _ = std::fs::rename(&log_path, &old);
            }
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = writeln!(f, "{line}");
        }
    }
    pub fn set_status(&self, msg: impl Into<String>) {
        if let Ok(mut u) = self.ui.lock() {
            u.status = msg.into();
        }
    }
    pub fn lang(&self) -> Lang {
        match self.cfg.lock() {
            Ok(c) => Lang::from_code(&c.language),
            Err(_) => Lang::En,
        }
    }
    /// Translate a static UI key into the current interface language.
    pub fn t(&self, key: &'static str) -> &'static str {
        i18n::tr(self.lang(), key)
    }
    /// Translate a template and fill its `{0}`, `{1}`, ... placeholders.
    pub fn tf(&self, key: &'static str, args: &[&str]) -> String {
        i18n::fmt(self.lang(), key, args)
    }
    pub fn save_cfg(&self) {
        let cfg = self.cfg.lock().unwrap().clone();
        config::save_config(&self.dir, &cfg);
    }
    pub fn save_index(&self) {
        let idx = self.index.lock().unwrap();
        let _ = idx.save(&self.dir.join("index.json"));
    }
    pub fn touch_index(&self) {
        let _ = self.cmd_tx.send(Command::TouchIndex);
    }
    pub fn key(&self) -> Option<Key> {
        *self.key.lock().unwrap()
    }
    pub fn is_encrypting(&self) -> bool {
        self.cfg.lock().unwrap().cifrar && self.key().is_some()
    }
    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }
    pub fn is_mounting(&self) -> bool {
        self.mounting.load(Ordering::SeqCst)
    }
    pub fn index_path(&self) -> PathBuf {
        self.dir.join("index.json")
    }
    pub fn busy_upload(&self, delta: i32) {
        if let Ok(mut u) = self.ui.lock() {
            u.busy_upload = (u.busy_upload as i32 + delta).max(0) as u32;
        }
    }
    pub fn busy_download(&self, delta: i32) {
        if let Ok(mut u) = self.ui.lock() {
            u.busy_download = (u.busy_download as i32 + delta).max(0) as u32;
        }
    }
    /// (files, folders, bytes) from the index.
    pub fn stats(&self) -> (u64, u64, u64) {
        match self.index.lock() {
            Ok(idx) => idx.stats(),
            Err(_) => (0, 0, 0),
        }
    }
    pub fn set_cache_size(&self, gb: f64) {
        let gb = if gb.is_finite() { gb.max(0.0).min(100.0) } else { 0.0 };
        self.cfg.lock().unwrap().cache_size_gb = gb;
        self.save_cfg();
    }
}

impl Shared {
    /// Enable AES-256-CTR encryption: create master key, wrap with password, store wrapped vault in index meta.
    pub fn enable_encryption(&self, password: &str) -> Result<(), String> {
        let key = {
            let mut rng_key = [0u8; 32];
            use rand::RngCore;
            rand::thread_rng().fill_bytes(&mut rng_key);
            rng_key
        };
        let vault = crypto::wrap_key(&key, password)?;
        config::save_local_key(&self.dir, &key);
        *self.key.lock().unwrap() = Some(key);
        {
            let mut idx = self.index.lock().unwrap();
            idx.meta.insert("cifra".into(), serde_json::to_value(&vault).unwrap());
        }
        self.cfg.lock().unwrap().cifrar = true;
        self.save_cfg();
        self.save_index();
        self.log("Encryption enabled (AES-256-CTR). The password is required to unlock the key on another PC.");
        self.touch_index();
        Ok(())
    }

    pub fn unlock_encryption(&self, password: &str) -> Result<(), String> {
        let vault_val = {
            let idx = self.index.lock().unwrap();
            idx.meta.get("cifra").cloned()
        };
        let Some(v) = vault_val else {
            return Err("This drive has no encryption vault in its index.".into());
        };
        let vault: crypto::Vault = serde_json::from_value(v).map_err(|_| "Invalid vault in index".to_string())?;
        let key = crypto::unwrap_key(&vault, password)?;
        config::save_local_key(&self.dir, &key);
        *self.key.lock().unwrap() = Some(key);
        self.cfg.lock().unwrap().cifrar = true;
        self.save_cfg();
        self.log("Encryption key unlocked on this PC.");
        Ok(())
    }

    pub fn forget_key(&self) {
        config::forget_local_key(&self.dir);
        *self.key.lock().unwrap() = None;
        self.cfg.lock().unwrap().cifrar = false;
        self.save_cfg();
        self.log("Encryption key removed from this PC. Encrypted files cannot be read until you unlock again.");
    }

    /// Update folder-channel bookkeeping after a MOVE/COPY (called before sending the worker command).
    pub fn note_folder_move(&self, from: &str, to: &str, copy: bool) {
        let _ = self.cmd_tx.send(Command::FolderMoved { from: from.to_string(), to: to.to_string(), copy });
    }

    pub fn note_folder_removed(&self, p: &str) {
        if let Some(top) = IndexStore::top_folder(p) {
            if crate::index::key_of(&top) == crate::index::key_of(p) {
                let _ = self.cmd_tx.send(Command::FolderRemoved { top });
            }
        }
    }
}

pub fn time_hm() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let local = secs + 3600; // display only; timezone-agnostic offset avoided in logs elsewhere
    format!("{:02}:{:02}", (local / 3600) % 24, (local / 60) % 60)
}

#[allow(dead_code)]
pub fn vault_json(password: &str) -> Result<(Key, serde_json::Value), String> {
    let mut key = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut key);
    let vault = crypto::wrap_key(&key, password)?;
    Ok((key, serde_json::to_value(&vault).unwrap()))
}

pub fn make_pasta_entry(path: &str, title: &str, id: &str, hash: &str) -> serde_json::Value {
    json!({
        "path": path,
        "title": title,
        "ref": { "type": "channel", "id": id, "hash": hash },
        "lastId": 0,
        "at": crypto::now_ms(),
    })
}
