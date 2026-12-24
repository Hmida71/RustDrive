//! WinFsp FUSE callbacks for the direct-upload drive (see c/wd_fuse.c).
//! Metadata comes from the Rust index; file data goes through the local server.
use crate::app::Shared;
use crate::index;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::{Arc, OnceLock};

#[repr(C)]
pub struct WdFuseStat {
    pub exists: i32,
    pub is_dir: i32,
    pub size: i64,
    pub mtime_ms: i64,
    pub ctime_ms: i64,
}

type NameCb = Option<unsafe extern "C" fn(*const c_char, *mut c_void)>;

extern "C" {
    fn wd_fuse_available() -> i32;
    fn wd_fuse_mount(letter: *const u16, port: i32, token: *const c_char, errbuf: *mut c_char, errcap: i32) -> i32;
    fn wd_fuse_unmount() -> i32;
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

pub fn attach(shared: &Arc<Shared>) {
    let _ = SHARED.set(shared.clone());
}

pub fn available() -> bool {
    unsafe { wd_fuse_available() != 0 }
}

pub fn mount(letter: char, port: u16, token: &str) -> Result<(), String> {
    let mut w: Vec<u16> = format!("{letter}:").encode_utf16().chain(std::iter::once(0)).collect();
    let t = CString::new(token).map_err(|_| "Invalid server token".to_string())?;
    let mut buf = [0i8; 512];
    let rc = unsafe { wd_fuse_mount(w.as_mut_ptr(), port as i32, t.as_ptr(), buf.as_mut_ptr(), buf.len() as i32) };
    if rc == 0 {
        Ok(())
    } else {
        let bytes: Vec<u8> = buf.iter().take_while(|&&b| b != 0).map(|&b| b as u8).collect();
        let text = String::from_utf8_lossy(&bytes).to_string();
        Err(if text.is_empty() { "WinFsp mount failed".to_string() } else { text })
    }
}

pub fn unmount() -> i32 {
    unsafe { wd_fuse_unmount() }
}

#[no_mangle]
pub extern "C" fn rd_fuse_stat(path: *const c_char, out: *mut WdFuseStat) -> i32 {
    if path.is_null() || out.is_null() {
        return -22;
    }
    let p = unsafe { CStr::from_ptr(path) }.to_string_lossy().into_owned();
    let Some(sh) = SHARED.get() else { return -5 };
    let idx = sh.index.lock().unwrap();
    let Some(n) = idx.get(&p) else { return -2 };
    let st = WdFuseStat {
        exists: 1,
        is_dir: if n.is_dir() { 1 } else { 0 },
        size: n.size() as i64,
        mtime_ms: n.mtime,
        ctime_ms: n.ctime,
    };
    unsafe { *out = st };
    0
}

#[no_mangle]
pub extern "C" fn rd_fuse_list(path: *const c_char, cb: NameCb, ctx: *mut c_void) -> i32 {
    if path.is_null() {
        return -22;
    }
    let p = unsafe { CStr::from_ptr(path) }.to_string_lossy().into_owned();
    let Some(sh) = SHARED.get() else { return -5 };
    let names: Vec<String> = {
        let idx = sh.index.lock().unwrap();
        match idx.get(&p) {
            Some(n) if n.is_dir() => {
                let base = n.path.clone();
                idx.list(&base).iter().map(|c| index::base_of(&c.path)).collect()
            }
            Some(_) => return -20,
            None => return -2,
        }
    };
    if let Some(cb) = cb {
        for name in names {
            if let Ok(c) = CString::new(name) {
                unsafe { cb(c.as_ptr(), ctx) };
            }
        }
    }
    0
}

#[no_mangle]
pub extern "C" fn rd_fuse_log(msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned();
    if let Some(sh) = SHARED.get() {
        sh.log(format!("FUSE: {text}"));
    }
}
