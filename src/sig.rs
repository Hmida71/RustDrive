//! Windows named-object helpers: single-instance mutex and a wake event
//! so a second launch can bring the running window back instead of opening a duplicate.
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, SetEvent, WaitForSingleObject};

const MUTEX_NAME: &str = "Local\\RustDrive.SingleInstance";
const WAKE_NAME: &str = "Local\\RustDrive.WakeEvent";

fn wid(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Try to become the single running instance.
/// Returns `Some(mutex)` when we are the first instance, `None` when another is running.
/// Either way the wake event is signaled so an existing window comes to the front.
pub fn claim() -> Option<HANDLE> {
    unsafe {
        let name = wid(MUTEX_NAME);
        let m = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        if already {
            if !m.is_null() {
                CloseHandle(m);
            }
            signal_wake();
            return None;
        }
        Some(m)
    }
}

pub fn signal_wake() {
    unsafe {
        let name = wid(WAKE_NAME);
        let ev = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if !ev.is_null() {
            SetEvent(ev);
            CloseHandle(ev);
        }
    }
}

/// Open the wake event created by the first instance.
pub fn open_wake() -> HANDLE {
    unsafe {
        let name = wid(WAKE_NAME);
        CreateEventW(std::ptr::null(), 0, 0, name.as_ptr())
    }
}

/// Block until another launch requests the window. Returns when signaled once.
pub fn wait_wake(ev: HANDLE) -> bool {
    if ev.is_null() {
        return false;
    }
    unsafe { WaitForSingleObject(ev, u32::MAX) == WAIT_OBJECT_0 }
}
