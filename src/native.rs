//! Bindings to the pure-C native helper (c/wd_native.c).
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

extern "C" {
    fn wd_dpapi_protect(inp: *const u8, in_len: i32, out: *mut *mut u8, out_len: *mut i32) -> i32;
    fn wd_dpapi_unprotect(inp: *const u8, in_len: i32, out: *mut *mut u8, out_len: *mut i32) -> i32;
    fn wd_free(p: *mut u8);
    fn wd_start_service(name: *const u16) -> i32;
    fn wd_run_hidden(cmdline: *const u16, out: *mut u8, out_cap: i32) -> i32;
    fn wd_drive_exists(letter: u16) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn dpapi_protect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let mut out: *mut u8 = std::ptr::null_mut();
        let mut out_len: i32 = 0;
        if wd_dpapi_protect(data.as_ptr(), data.len() as i32, &mut out, &mut out_len) == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out, out_len as usize).to_vec();
        wd_free(out);
        Some(v)
    }
}

pub fn dpapi_unprotect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let mut out: *mut u8 = std::ptr::null_mut();
        let mut out_len: i32 = 0;
        if wd_dpapi_unprotect(data.as_ptr(), data.len() as i32, &mut out, &mut out_len) == 0 {
            return None;
        }
        let v = std::slice::from_raw_parts(out, out_len as usize).to_vec();
        wd_free(out);
        Some(v)
    }
}

pub fn write_protected(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let enc = dpapi_protect(data)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "DPAPI protect failed"))?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, &enc)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn read_protected(path: &Path) -> Option<Vec<u8>> {
    let raw = std::fs::read(path).ok()?;
    dpapi_unprotect(&raw)
}

/// Start a Windows service (e.g. "WebClient"). Returns true when running.
pub fn start_service(name: &str) -> bool {
    let w = wide(name);
    unsafe { wd_start_service(w.as_ptr()) != 0 }
}

/// Run a command line hidden, returning (exit_code, combined output).
pub fn run_hidden(cmdline: &str) -> (i32, String) {
    let w = wide(cmdline);
    let mut buf = vec![0u8; 8192];
    let code = unsafe { wd_run_hidden(w.as_ptr(), buf.as_mut_ptr(), buf.len() as i32) };
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let text = String::from_utf8_lossy(&buf[..end]).to_string();
    (code, text)
}

pub fn drive_exists(letter: char) -> bool {
    unsafe { wd_drive_exists(letter as u16) != 0 }
}

#[allow(dead_code)]
pub fn os_to_wide(s: &OsString) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[allow(dead_code)]
pub fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    OsString::from_wide(&w[..end]).to_string_lossy().to_string()
}
