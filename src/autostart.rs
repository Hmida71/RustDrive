//! "Start with Windows" via the per-user Run key (no admin rights needed).
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "RustDrive";
const LEGACY_VALUE_NAME: &str = "WebishouDrive";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn set(enabled: bool) -> bool {
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide(RUN_KEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) != ERROR_SUCCESS {
            return false;
        }
        let legacy = wide(LEGACY_VALUE_NAME);
        let _ = RegDeleteValueW(key, legacy.as_ptr());

        let name = wide(VALUE_NAME);
        let ok;
        if enabled {
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(_) => {
                    RegCloseKey(key);
                    return false;
                }
            };
            let cmd = format!("\"{}\" --tray", exe.display());
            let cmd_w = wide(&cmd);
            let bytes = cmd_w.len() * std::mem::size_of::<u16>();
            ok = RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, cmd_w.as_ptr() as *const u8, bytes as u32) == ERROR_SUCCESS;
        } else {
            let res = RegDeleteValueW(key, name.as_ptr());
            ok = res == ERROR_SUCCESS || res == 2; // ERROR_FILE_NOT_FOUND
        }
        RegCloseKey(key);
        ok
    }
}

/// Keep the Run registry entry synced to the current RustDrive.exe path and remove any legacy WebishouDrive entry.
pub fn sync_if_enabled(enabled: bool) {
    if enabled {
        let _ = set(true);
    }
}
