//! Drive mount/unmount helpers shared by the UI and the tray menu.
//! "With disk cache" mode: rclone + WinFsp -> a real local disk letter. The copy
//! finishes at disk speed and rclone uploads in the background.
//! "Direct upload" mode: our WinFsp FUSE file system (c/wd_fuse.c) -> also a real
//! local disk letter, not a network share. Reads/writes are proxied to the local
//! server; the copy stalls on Telegram backpressure and waits for the upload.
//! If WinFsp is missing, direct mode falls back to the Windows WebDAV client.
use crate::app::Shared;
use crate::native;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

const CREATE_NO_WINDOW: u32 = 0x08000000;
static RCLONE_CHILD: Mutex<Option<Child>> = Mutex::new(None);
static RCLONE_RC_PORT: Mutex<Option<u16>> = Mutex::new(None);
static MOUNT_OP: Mutex<()> = Mutex::new(());

struct MountGuard<'a>(&'a Shared);

impl<'a> MountGuard<'a> {
    fn new(s: &'a Shared) -> Self {
        s.mounting.store(true, Ordering::SeqCst);
        Self(s)
    }
}

impl Drop for MountGuard<'_> {
    fn drop(&mut self) {
        self.0.mounting.store(false, Ordering::SeqCst);
    }
}

fn free_local_port() -> Option<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).ok()?;
    l.local_addr().ok().map(|a| a.port())
}

pub fn open_path(path: &str) {
    let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let p: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), p.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
    }
}

pub fn current_letter(s: &Shared) -> char {
    let l = {
        let u = s.ui.lock().unwrap();
        u.mount_letter
            .chars()
            .next()
            .unwrap_or_else(|| s.cfg.lock().unwrap().letter.chars().next().unwrap_or('T'))
    };
    l.to_ascii_uppercase()
}

fn find_rclone() -> Option<PathBuf> {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("vendor").join("rclone.exe"));
            cands.push(dir.join("resources").join("vendor").join("rclone.exe"));
            cands.push(dir.join("rclone.exe"));
            let mut cur = Some(dir);
            for _ in 0..3 {
                if let Some(d) = cur {
                    cands.push(d.join("vendor").join("rclone.exe"));
                    cur = d.parent();
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("vendor").join("rclone.exe"));
        cands.push(cwd.join("rclone.exe"));
    }
    cands.into_iter().find(|p| p.is_file())
}

fn winfsp_installed() -> bool {
    crate::fuse_fs::available()
}

/// Largest value Windows accepts for the WebDAV client per-file limit (4 GB - 1).
pub const WEBCLIENT_MAX_LIMIT: u32 = u32::MAX;

/// Per-file limit of the Windows WebDAV client (HKLM ...\WebClient\Parameters),
/// None when the value is absent or cannot be read.
pub fn webclient_limit() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    let sub: Vec<u16> = "SYSTEM\\CurrentControlSet\\Services\\WebClient\\Parameters"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let val: Vec<u16> = "FileSizeLimitInBytes".encode_utf16().chain(std::iter::once(0)).collect();
    let mut data: u32 = 0;
    let mut len: u32 = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut std::ffi::c_void,
            &mut len,
        )
    };
    if rc == 0 {
        Some(data)
    } else {
        None
    }
}

/// Direct upload streams through the Windows WebDAV client, which refuses files over
/// its machine-wide size limit (50 MB by default). Only used when WinFsp is missing
/// and direct mode has to fall back to the WebDAV client.
fn check_webclient_limit(s: &Shared) {
    if let Some(lim) = webclient_limit() {
        if lim < WEBCLIENT_MAX_LIMIT {
            s.log(format!(
                "Direct upload uses the Windows WebDAV client. Windows reports a WebDAV file-size limit of {} MB on this PC; if copying a large file fails in direct mode, raise the limit in Settings or use disk cache mode for large files.",
                lim / 1_000_000
            ));
        }
    }
}

/// Ask Windows (UAC) to raise the WebDAV client file-size limit to 4 GB - 1.
/// Returns true when the elevated reg.exe was started. A WebClient restart or
/// Windows restart is needed for the new limit to take effect.
pub fn raise_webclient_limit() -> bool {
    let op: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = "reg.exe".encode_utf16().chain(std::iter::once(0)).collect();
    let params: Vec<u16> = "add \"HKLM\\SYSTEM\\CurrentControlSet\\Services\\WebClient\\Parameters\" /v FileSizeLimitInBytes /t REG_DWORD /d 4294967295 /f"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            0,
        )
    };
    r as isize > 32
}

/// Ask Windows (UAC) to install the bundled WinFsp MSI. Used when WinFsp is
/// missing (portable build or a cancelled installer prompt) so direct mode can
/// mount a real local disk instead of the WebDAV fallback.
pub fn install_winfsp() -> bool {
    let mut cands: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("vendor").join("winfsp.msi"));
            cands.push(dir.join("winfsp.msi"));
            let mut cur = Some(dir);
            for _ in 0..3 {
                if let Some(d) = cur {
                    cands.push(d.join("vendor").join("winfsp.msi"));
                    cur = d.parent();
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        cands.push(cwd.join("vendor").join("winfsp.msi"));
        cands.push(cwd.join("winfsp.msi"));
    }
    let Some(msi) = cands.into_iter().find(|p| p.is_file()) else {
        return false;
    };
    let op: Vec<u16> = "runas".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = "msiexec.exe".encode_utf16().chain(std::iter::once(0)).collect();
    let params: Vec<u16> = format!("/i \"{}\" /qn /norestart", msi.display())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            1,
        )
    };
    r as isize > 32
}

/// Stop rclone at once: used when rclone failed to mount, so no upload is pending.
fn kill_rclone_now() {
    let mut g = RCLONE_CHILD.lock().unwrap();
    *RCLONE_RC_PORT.lock().unwrap() = None;
    let _ = g.take();
    let _ = native::run_hidden("taskkill /IM rclone.exe /T /F");
}

fn kill_rclone() {
    let mut g = RCLONE_CHILD.lock().unwrap();
    if let Some(mut c) = g.take() {
        let pid = c.id();
        let rc_port = RCLONE_RC_PORT.lock().unwrap().take();
        let mut rc_child: Option<Child> = None;
        if let Some(port) = rc_port {
            if let Some(rclone) = find_rclone() {
                // Ask rclone to flush pending uploads and stop cleanly before forcing it.
                let mut rc = Command::new(rclone);
                rc.args([
                    "rc",
                    &format!("--url=http://127.0.0.1:{port}"),
                    "core/quit",
                ]);
                rc.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                rc.creation_flags(CREATE_NO_WINDOW);
                rc_child = rc.spawn().ok();
            }
        }
        if rc_child.is_some() {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                if c.try_wait().ok().flatten().is_some() {
                    if let Some(mut rc) = rc_child.take() {
                        let _ = rc.kill();
                        let _ = rc.wait();
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if let Some(mut rc) = rc_child.take() {
            let _ = rc.kill();
            let _ = rc.wait();
        }
        let _ = native::run_hidden(&format!("taskkill /PID {pid} /T /F"));
        let _ = c.wait();
    }
}

/// Read the part of the rclone log written after byte offset `from` (this mount attempt only).
fn rclone_new_log(log_file: &Path, from: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(log_file) else { return String::new() };
    if f.seek(SeekFrom::Start(from)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = f.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).to_string()
}

fn rclone_log_tail(log_file: &Path, from: u64) -> String {
    rclone_new_log(log_file, from)
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" | ")
}

/// True when the current rclone run has already failed, with a short reason.
/// Lets the app switch to the native Windows mode at once instead of waiting ~10 s.
fn rclone_mount_error(log_file: &Path, from: u64) -> Option<String> {
    let log = rclone_new_log(log_file, from);
    if log.is_empty() {
        return None;
    }
    if log.contains("Cannot set WinFsp-FUSE") || log.contains("Cannot create WinFsp-FUSE") {
        if log.contains("c0000022") {
            return Some("WinFsp refused the drive letter (access denied, Windows status c0000022)".into());
        }
        return Some("WinFsp could not create the drive mount point".into());
    }
    if log.contains("Fatal error: failed to mount FUSE fs") || log.contains("ERROR : webdav root '': Mount failed") {
        let line = log
            .lines()
            .rev()
            .find(|l| l.contains("Cannot ") || l.contains("Fatal error") || l.contains("Mount failed"))
            .map(|l| l.trim().to_string())
            .unwrap_or_else(|| "rclone could not mount the drive".into());
        return Some(line);
    }
    None
}

/// (count, bytes) of files in the rclone VFS cache that are not in Telegram yet.
pub fn pending_cache_info(cache: &Path) -> (u64, u64) {
    let mut count = 0u64;
    let mut bytes = 0u64;
    let mut stack = vec![cache.join("vfsMeta").join("rustdrive")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(text) = std::fs::read_to_string(&p) {
                let t: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                if t.contains("\"Dirty\":true") {
                    count += 1;
                    if let Some(sz) = t
                        .split("\"Size\":")
                        .nth(1)
                        .and_then(|r| r.split(',').next())
                        .and_then(|n| n.parse::<u64>().ok())
                    {
                        bytes += sz;
                    }
                }
            }
        }
    }
    (count, bytes)
}

/// Delete temp parts left behind by uploads that were cut off when the app stopped.
/// Called once at startup, before any new upload can start.
pub fn clean_orphan_uploads(s: &Shared) {
    let tmp = s.dir.join("tmp");
    let Ok(rd) = std::fs::read_dir(&tmp) else { return };
    let mut n = 0u64;
    let mut bytes = 0u64;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with("upload-") && name.ends_with(".tmp") {
            if let Ok(m) = e.metadata() {
                bytes += m.len();
            }
            if std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
    }
    if n > 0 {
        s.log(format!(
            "Cleaned {n} temporary upload file(s) left by the last run ({} MB freed).",
            bytes / (1024 * 1024)
        ));
    }
}

/// Delete cached files that were not sent to Telegram yet. Only allowed when the drive
/// is not mounted in cache mode, so rclone is not using the cache folder.
pub fn discard_pending_cache(s: &Shared) -> Result<(), String> {
    let cache_mode = s
        .ui
        .lock()
        .map(|u| u.mounted && u.mount_mode.contains("disk cache"))
        .unwrap_or(false);
    if cache_mode {
        return Err("The drive is mounted in disk cache mode. Switch to direct upload first.".into());
    }
    let cache = s.dir.join("cache").join("rclone");
    let (n, bytes) = pending_cache_info(&cache);
    for sub in ["vfs/rustdrive", "vfsMeta/rustdrive"] {
        let p = cache.join(sub);
        if p.exists() {
            std::fs::remove_dir_all(&p).map_err(|e| format!("Could not remove {}: {e}", p.display()))?;
        }
        let _ = std::fs::create_dir_all(&p);
    }
    s.log(format!(
        "Removed {n} cached file(s) that were not in Telegram ({} MB).",
        bytes / (1024 * 1024)
    ));
    Ok(())
}

fn mount_rclone(s: &Shared, letter: char, port: u16, rclone: &Path) -> Result<(), String> {
    let cache = s.dir.join("cache").join("rclone");
    let tmp = cache.join("tmp");
    let logs_dir = s.dir.join("logs");
    std::fs::create_dir_all(&tmp).map_err(|e| format!("cache folder error: {e}"))?;
    let _ = std::fs::create_dir_all(&logs_dir);
    let url = format!("http://127.0.0.1:{port}/");
    // A named remote with a fixed name keeps one VFS cache folder across runs (the URL
    // port changes every run). Then rclone retries files not yet uploaded after a restart.
    let conf = cache.join("rclone.conf");
    let _ = std::fs::write(
        &conf,
        format!("[rustdrive]\ntype = webdav\nurl = {url}\nvendor = other\n"),
    );
    let conf_arg = format!("--config={}", conf.display());
    let tmp_arg = format!("--temp-dir={}", tmp.display());
    let cache_arg = format!("--cache-dir={}", cache.display());
    let vol = format!("--volname=RustDrive");
    // Upload mode "cache": rclone's VFS disk cache. The copy finishes at disk speed
    // and rclone uploads to the local WebDAV server (and so to Telegram) in the
    // background. Files left in the cache folder by an earlier run are retried.
    let (n, bytes) = pending_cache_info(&cache);
    if n > 0 {
        s.log(format!(
            "Disk cache mode: {n} cached file(s) not in Telegram yet ({} MB) will be sent again.",
            bytes / (1024 * 1024)
        ));
    }
    let cache_gb = {
        let gb = s.cfg.lock().unwrap().cache_size_gb;
        if gb > 0.0 { gb.clamp(2.0, 100.0) } else { 10.0 }
    };
    let cache_size_arg = format!("--vfs-cache-max-size={cache_gb:.0}G");
    let rc_port = free_local_port().unwrap_or(5580);
    let rc_addr_arg = format!("--rc-addr=127.0.0.1:{rc_port}");
    let log_file = logs_dir.join("rclone.log");
    if let Ok(m) = std::fs::metadata(&log_file) {
        if m.len() > 2 * 1024 * 1024 {
            let _ = std::fs::remove_file(&log_file);
        }
    }
    let log_arg = format!("--log-file={}", log_file.display());
    let mut cmd = Command::new(rclone);
    cmd.args([
        "mount",
        "rustdrive:",
        &format!("{letter}:"),
        &tmp_arg,
        "--vfs-cache-mode=full",
        "--vfs-write-back=5s",
        &cache_size_arg,
        "--vfs-cache-max-age=24h",
        "--vfs-cache-poll-interval=30s",
    ]);
    cmd.args([
        "--vfs-read-ahead=16M",
        "--vfs-read-chunk-size=16M",
        "--vfs-read-chunk-size-limit=256M",
        "--buffer-size=16M",
        "--dir-cache-time=15s",
        "--poll-interval=0",
        "--timeout=2h",
        "--contimeout=30s",
        "--low-level-retries=20",
        "--transfers=8",
        "--checkers=8",
        &cache_arg,
        &vol,
        "-o",
        "FileSystemName=RustDrive",
        "--log-level=NOTICE",
        &log_arg,
        "--no-checksum",
        "--rc",
        &rc_addr_arg,
        "--rc-no-auth",
        &conf_arg,
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.env("TMPDIR", &tmp).env("TEMP", &tmp).env("TMP", &tmp);
    let log_from = std::fs::metadata(&log_file).map(|m| m.len()).unwrap_or(0);
    let child = cmd.spawn().map_err(|e| format!("rclone start failed: {e}"))?;
    let _ = std::fs::write(s.dir.join("rclone-rc.port"), rc_port.to_string());
    *RCLONE_CHILD.lock().unwrap() = Some(child);
    *RCLONE_RC_PORT.lock().unwrap() = Some(rc_port);
    s.log(format!("Mounting {letter}: with rclone + WinFsp..."));
    for _ in 0..40 {
        if native::drive_exists(letter) {
            {
                let mut u = s.ui.lock().unwrap();
                u.mounted = true;
                u.mount_letter = letter.to_string();
                u.mount_mode = "Full mode (rclone + WinFsp, disk cache)".into();
                u.status = format!("Drive mounted at {letter}:");
                u.error.clear();
            }
            s.log(format!(
                "Drive mounted: {letter}: -> {url} (full mode: rclone + WinFsp, disk cache)"
            ));
            return Ok(());
        }
        let exited = {
            let mut g = RCLONE_CHILD.lock().unwrap();
            match g.as_mut() {
                Some(c) => c.try_wait().ok().flatten().is_some(),
                None => true,
            }
        };
        if exited {
            *RCLONE_CHILD.lock().unwrap() = None;
            *RCLONE_RC_PORT.lock().unwrap() = None;
            if let Some(reason) = rclone_mount_error(&log_file, log_from) {
                return Err(reason);
            }
            let tail = rclone_log_tail(&log_file, log_from);
            if tail.is_empty() {
                return Err("rclone exited before the drive appeared".into());
            } else {
                return Err(format!("rclone exited: {tail}"));
            }
        }
        // rclone keeps running ~10 s after a failed mount; stop it at once on a clear error.
        if let Some(reason) = rclone_mount_error(&log_file, log_from) {
            kill_rclone_now();
            return Err(reason);
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    kill_rclone();
    let tail = rclone_log_tail(&log_file, log_from);
    if tail.is_empty() {
        Err("Timed out waiting for the drive to appear".into())
    } else {
        Err(format!("Timed out waiting for drive ({tail})"))
    }
}

/// True when the letter is held by an old WebDAV mapping of this app (net use fallback).
pub fn is_stale_webdav(letter: char) -> bool {
    if RCLONE_CHILD.lock().map(|g| g.is_some()).unwrap_or(false) {
        return false;
    }
    let (_, out) = native::run_hidden(&format!("net use {letter}:"));
    out.to_lowercase().contains("127.0.0.1@") || out.contains("DavWWWRoot")
}

fn quit_stale_rclone(s: &Shared, letter: char) {
    let port_file = s.dir.join("rclone-rc.port");
    let Ok(txt) = std::fs::read_to_string(&port_file) else { return };
    let Ok(old_port) = txt.trim().parse::<u16>() else { return };
    if let Some(rclone) = find_rclone() {
        let mut rc = Command::new(rclone);
        rc.args([
            "rc",
            "--contimeout=2s",
            "--timeout=2s",
            &format!("--url=http://127.0.0.1:{old_port}"),
            "core/quit",
        ]);
        rc.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        rc.creation_flags(CREATE_NO_WINDOW);
        if let Ok(mut c) = rc.spawn() {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(3) {
                if c.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = c.kill();
            let _ = c.wait();
            for _ in 0..16 {
                if !native::drive_exists(letter) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
    let _ = std::fs::remove_file(port_file);
}

pub fn mount(s: &Shared, letter: char) -> Result<(), String> {
    let _op_lock = MOUNT_OP.lock().unwrap();
    let _guard = MountGuard::new(s);

    let port = s.port();
    if port == 0 {
        let msg = "The local WebDAV server is not ready yet. Wait a moment and try again.".to_string();
        let mut u = s.ui.lock().unwrap();
        u.error = msg.clone();
        return Err(msg);
    }
    quit_stale_rclone(s, letter);
    if native::drive_exists(letter) && is_stale_webdav(letter) {
        let _ = native::run_hidden(&format!("net use {letter}: /delete /y"));
        std::thread::sleep(Duration::from_millis(300));
    }
    if native::drive_exists(letter) {
        let msg = format!("Drive {letter}: is already in use. Pick another letter in Settings.");
        let mut u = s.ui.lock().unwrap();
        u.mounted = false;
        u.error = msg.clone();
        u.status = format!("Drive {letter}: is in use");
        return Err(msg);
    }
    {
        let mut u = s.ui.lock().unwrap();
        u.error.clear();
        u.status = format!("Mounting {letter}: ...");
    }
    let url = format!("http://127.0.0.1:{port}/");
    let cache_mode = s.cfg.lock().unwrap().modo_envio == "cache";

    if cache_mode {
        // Disk cache: rclone + WinFsp when available; the native Windows client
        // is only the fallback.
        if winfsp_installed() {
            if let Some(rclone) = find_rclone() {
                match mount_rclone(s, letter, port, &rclone) {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        s.log(format!("Full mode (rclone) failed: {e}. Trying the native Windows WebDAV client."));
                    }
                }
            } else {
                s.log("rclone.exe not found next to the app. Using the native Windows WebDAV client.");
            }
        } else {
            s.log("WinFsp not found. Using the native Windows WebDAV client. Install WinFsp for the full disk cache mode.");
        }
    } else {
        // Direct upload: never use rclone here. Its VFS cannot stream writes to a
        // WebDAV remote: with cache off rclone refuses to truncate/seek new files
        // (Explorer shows "The parameter is incorrect"), and with cache on it
        // spools the whole file and uploads only after the copy closes (so the
        // copy still runs at SSD speed).
        // Preferred: our WinFsp FUSE file system. It is a real local disk in
        // Explorer and streams each write to the local server while the copy
        // runs, so the copy moves at Telegram speed and blocks until uploaded.
        if winfsp_installed() {
            s.log(format!("Direct upload: mounting {letter}: with WinFsp (local disk, streaming upload)..."));
            match crate::fuse_fs::mount(letter, port) {
                Ok(()) => {
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_secs(10) {
                        if native::drive_exists(letter) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    if native::drive_exists(letter) {
                        {
                            let mut u = s.ui.lock().unwrap();
                            u.mounted = true;
                            u.mount_letter = letter.to_string();
                            u.mount_mode = "Direct upload (WinFsp local disk)".into();
                            u.status = format!("Drive mounted at {letter}:");
                            u.error.clear();
                        }
                        s.log(format!(
                            "Drive mounted: {letter}: -> {url} (direct upload: WinFsp local disk, copy waits for Telegram)"
                        ));
                        return Ok(());
                    }
                    s.log(format!("Direct WinFsp mount timed out waiting for {letter}:. Stopping it and falling back to Windows WebDAV."));
                    let _ = crate::fuse_fs::unmount();
                    std::thread::sleep(Duration::from_millis(400));
                }
                Err(e) => {
                    s.log(format!("Direct WinFsp mount failed: {e}. Falling back to Windows WebDAV mapping."));
                }
            }
        } else {
            s.log("WinFsp is not installed. Direct upload falls back to the Windows WebDAV client; install WinFsp for a real local disk.");
        }
        // Windows WebDAV fallback when WinFsp is unavailable.
        let cache = s.dir.join("cache").join("rclone");
        let (n, bytes) = pending_cache_info(&cache);
        if n > 0 {
            s.log(format!(
                "Direct upload mode. {n} cached file(s) not in Telegram yet ({} MB) stay in the cache folder. Choose disk cache mode to send them.",
                bytes / (1024 * 1024)
            ));
        }
        check_webclient_limit(s);
    }

    let _ = native::start_service("WebClient");
    let mut err = match map_net_use(s, letter, &url) {
        Ok(()) => String::new(),
        Err(first_err) => {
            // Some systems need the UNC form of the loopback WebDAV share.
            let unc = format!("\\\\127.0.0.1@{port}\\DavWWWRoot");
            match map_net_use(s, letter, &unc) {
                Ok(()) => String::new(),
                Err(second_err) => {
                    if second_err.is_empty() {
                        first_err
                    } else {
                        second_err
                    }
                }
            }
        }
    };
    if !native::drive_exists(letter) {
        // WebClient can still bring the letter up a moment after net.exe ends.
        for _ in 0..50 {
            if native::drive_exists(letter) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    if native::drive_exists(letter) {
        let mode_txt = if cache_mode {
            "Native mode (Windows WebDAV, background upload)"
        } else {
            "Direct upload (Windows WebDAV)"
        };
        {
            let mut u = s.ui.lock().unwrap();
            u.mounted = true;
            u.mount_letter = letter.to_string();
            u.mount_mode = mode_txt.into();
            u.status = format!("Drive mounted at {letter}:");
            u.error.clear();
        }
        s.log(format!(
            "Drive mounted: {letter}: -> {url} ({})",
            if cache_mode {
                "native mode: Windows WebDAV, upload in background"
            } else {
                "direct upload: Windows WebDAV, copy waits for Telegram"
            }
        ));
        Ok(())
    } else {
        if err.is_empty() {
            err = "Windows WebClient timed out mapping the drive".to_string();
        }
        {
            let mut u = s.ui.lock().unwrap();
            u.mounted = false;
            u.error = format!("Mount failed: {err}");
            u.status = format!("Could not mount {letter}:");
        }
        s.log(format!(
            "Mount failed for {letter}: ({err}). Make sure the WebClient service is running and that the letter is free."
        ));
        Err(err)
    }
}

/// Map the local WebDAV server with the Windows WebDAV client (net use).
/// Waits until the drive letter really exists: WebClient sometimes finishes after net.exe exits.
fn map_net_use(s: &Shared, letter: char, target: &str) -> Result<(), String> {
    s.log(format!("Native mode: net use {letter}: {target} /persistent:no"));
    let mut cmd = Command::new("net");
    cmd.args(["use", &format!("{letter}:"), target, "/persistent:no"]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.creation_flags(CREATE_NO_WINDOW);
    let mut child = cmd.spawn().map_err(|e| format!("Could not start net use: {e}"))?;
    let start = Instant::now();
    let mut exit_code: Option<i32> = None;
    loop {
        if native::drive_exists(letter) {
            // Let net.exe finish cleanly, but do not wait forever for it.
            for _ in 0..20 {
                match child.try_wait() {
                    Ok(Some(_)) => return Ok(()),
                    _ => {}
                }
                if !native::drive_exists(letter) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = child.kill();
            let _ = child.wait();
            return if native::drive_exists(letter) {
                Ok(())
            } else {
                Err("The drive letter appeared and then disappeared".into())
            };
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                exit_code = st.code();
                break;
            }
            _ => {}
        }
        if start.elapsed() > Duration::from_secs(25) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Windows WebClient timed out mapping the drive".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let out = child
        .wait_with_output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr))
        .unwrap_or_default();
    if native::drive_exists(letter) {
        return Ok(());
    }
    let text = out.trim().replace(['\r', '\n'], " ");
    s.log(format!("Native mode: net use ended with code {:?}: {text}", exit_code));
    if text.is_empty() {
        Err(match exit_code {
            Some(c) => format!("net use failed (code {c})"),
            None => "net use failed".to_string(),
        })
    } else {
        Err(text)
    }
}

pub fn unmount(s: &Shared, letter: char) {
    let _op_lock = MOUNT_OP.lock().unwrap();
    kill_rclone();
    let _ = std::fs::remove_file(s.dir.join("rclone-rc.port"));
    // Direct mode: stop our WinFsp file system (no-op when not mounted).
    let _ = crate::fuse_fs::unmount();
    for _ in 0..24 {
        if !native::drive_exists(letter) {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if native::drive_exists(letter) {
        let (code, out) = native::run_hidden(&format!("net use {letter}: /delete /y"));
        if code == 0 || !native::drive_exists(letter) {
            s.log(format!("Drive {letter}: unmounted."));
        } else {
            s.log(format!("Unmount reported: {}", out.trim().replace(['\r', '\n'], " ")));
        }
    } else {
        s.log(format!("Drive {letter}: unmounted."));
    }
    let still = native::drive_exists(letter);
    {
        let mut u = s.ui.lock().unwrap();
        u.mounted = still;
        if still {
            u.error = format!("Could not release drive {letter}: (it may be in use).");
        } else {
            u.mount_mode.clear();
            u.status = format!("Drive {letter}: unmounted");
            u.error.clear();
        }
    }
}
