//! RustDrive - use Telegram as a private drive on Windows.
//! Native Rust core + custom-drawn Win32 GUI + pure C helpers; no Electron, no WebView, no rclone-only wrappers.
#![windows_subsystem = "windows"]

mod app;
mod autostart;
mod config;
mod crypto;
mod drive;
mod fuse_fs;
mod i18n;
mod index;
mod logo;
mod native;
mod session;
mod sig;
mod sync;
mod tg;
mod tray;
mod ui;
mod webdav;

use app::{Command, Shared, UiState};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU16};
use std::sync::{Arc, Mutex};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let start_hidden = args.iter().any(|a| a == "--tray" || a == "--minimized" || a == "--background");
    let no_autostart = args.iter().any(|a| a == "--no-autostart");
    if let Some(pos) = args.iter().position(|a| a == "--autostart") {
        let val = args.get(pos + 1).map(|s| s.as_str());
        let on = match val {
            Some("1") | Some("on") | Some("true") | Some("enable") => true,
            Some("0") | Some("off") | Some("false") | Some("disable") => false,
            _ => true,
        };
        let ok = autostart::set(on);
        println!(
            "RustDrive auto-start {} ({})",
            if on { "enabled" } else { "disabled" },
            if ok { "ok" } else { "failed" }
        );
        std::process::exit(if ok { 0 } else { 1 });
    }

    // Single instance: a second launch wakes the running window instead of starting a duplicate.
    let Some(_instance_mutex) = sig::claim() else {
        return;
    };

    let dir = config::data_dir();
    config::ensure_dirs(&dir);
    let cfg = config::load_config(&dir);
    // `--no-autostart` (used by the uninstaller) cleans the Run entry up.
    if no_autostart && cfg.auto_start {
        let _ = autostart::set(false);
    } else if !no_autostart {
        autostart::sync_if_enabled(cfg.auto_start);
    }
    let idx = index::IndexStore::load(&dir.join("index.json")).unwrap_or_else(index::IndexStore::new);
    let key = config::load_local_key(&dir);
    let has_session = config::has_session(&dir);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Command>();

    let lang = i18n::Lang::from_code(&cfg.language);
    let initial_status = if has_session && cfg.api_id.is_some() {
        i18n::tr(lang, "Connecting to Telegram...").to_string()
    } else {
        i18n::tr(lang, "Sign in with Telegram to continue").to_string()
    };

    let shared = Arc::new(Shared {
        dir: dir.clone(),
        cfg: Mutex::new(cfg.clone()),
        ui: Mutex::new(UiState { status: initial_status, ..UiState::default() }),
        logs: Mutex::new(VecDeque::new()),
        index: Mutex::new(idx),
        key: Mutex::new(key),
        qr: Mutex::new(None),
        chats: Mutex::new(Vec::new()),
        port: AtomicU16::new(0),
        mounting: AtomicBool::new(false),
        token: crypto::hex(&crypto::random_bytes(32)),
        cmd_tx: tx,
    });

    fuse_fs::attach(&shared);
    drive::clean_orphan_uploads(&shared);
    shared.log(format!("RustDrive starting. Data folder: {}", dir.display()));
    if shared.cfg.lock().unwrap().cifrar && shared.key().is_none() {
        shared.log("This drive is encrypted but its key is locked on this PC. Enter the encryption password and press Enable / Unlock.");
    }
    if cfg.api_id.is_none() && !has_session {
        shared.log("Enter your Telegram API ID and API Hash from my.telegram.org, then press Save + Connect.");
    }

    // Worker thread: owns the async runtime, the Telegram client and the local WebDAV server.
    let worker_shared = shared.clone();
    let spawn = std::thread::Builder::new()
        .name("rustdrive-core".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    worker_shared.log(format!("Could not start the async runtime: {e}"));
                    return;
                }
            };
            rt.block_on(async move {
                let dav_shared = worker_shared.clone();
                tokio::spawn(async move {
                    webdav::serve(dav_shared).await;
                });
                let worker = tg::Worker::new(worker_shared.clone(), rx);
                worker.run().await;
            });
        });
    if let Err(e) = spawn {
        shared.log(format!("Could not start the core thread: {e}"));
    }

    // Wait briefly for the WebDAV port so the GUI can show the URL immediately.
    for _ in 0..400 {
        if shared.port() != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let code = ui::run(shared, ui::Opts { start_hidden });
    std::process::exit(code);
}
