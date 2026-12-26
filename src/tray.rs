//! System tray icon and menu on a small hidden Win32 window thread.
use crate::app::Shared;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, OnceLock};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    NOTIFYICONDATAW_0,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, LoadImageW, PeekMessageW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, IMAGE_ICON, LR_LOADFROMFILE,
    MF_SEPARATOR, MF_STRING, MSG, PM_REMOVE, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_CONTEXTMENU,
    WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSEXW,
};

const TRAY_ID: u32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
const TRAY_SHOW: u32 = 1;
const TRAY_MOUNT: u32 = 2;
const TRAY_UNMOUNT: u32 = 3;
const TRAY_QUIT: u32 = 4;

pub struct Tray {
    pub show: Arc<AtomicBool>,
    pub quit: Arc<AtomicBool>,
}

static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
static TRAY_FLAGS: OnceLock<Tray> = OnceLock::new();

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn shared() -> Option<&'static Arc<Shared>> {
    TRAY_SHARED.get()
}
fn flags() -> Option<&'static Tray> {
    TRAY_FLAGS.get()
}

unsafe fn show_menu(hwnd: HWND) {
    let (Some(s), Some(f)) = (shared(), flags()) else { return };
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let add = |text: &str, id: u32| {
        let t = w(text);
        AppendMenuW(menu, MF_STRING, id as usize, t.as_ptr());
    };
    let lang = s.lang();
    add(crate::i18n::tr(lang, "Open RustDrive"), TRAY_SHOW);
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    let (mounted, mletter) = {
        let u = s.ui.lock().unwrap();
        (u.mounted, u.mount_letter.clone())
    };
    if mounted {
        add(&crate::i18n::fmt(lang, "Unmount {0}:", &[&mletter]), TRAY_UNMOUNT);
    } else {
        add(crate::i18n::tr(lang, "Mount drive"), TRAY_MOUNT);
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
    add(crate::i18n::tr(lang, "Quit"), TRAY_QUIT);
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD, pt.x, pt.y, 0, hwnd, std::ptr::null()) as u32;
    DestroyMenu(menu);
    match cmd {
        TRAY_SHOW => {
            f.show.store(true, Ordering::SeqCst);
        }
        TRAY_MOUNT | TRAY_UNMOUNT => {
            let s2 = s.clone();
            let mount_it = cmd == TRAY_MOUNT;
            std::thread::spawn(move || {
                let letter = crate::drive::current_letter(&s2);
                if mount_it {
                    if let Err(e) = crate::drive::mount(&s2, letter) {
                        s2.log(format!("Tray mount failed: {e}"));
                    }
                } else {
                    crate::drive::unmount(&s2, letter);
                }
            });
        }
        TRAY_QUIT => {
            f.quit.store(true, Ordering::SeqCst);
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                show_menu(hwnd);
            } else if (ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK) && flags().is_some() {
                if let Some(f) = flags() {
                    f.show.store(true, Ordering::SeqCst);
                }
            }
            0
        }
        WM_CLOSE => {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ID;
            Shell_NotifyIconW(NIM_DELETE, &nid);
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn update_tip(hwnd: HWND, hicon: isize, tip: &str) {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = hicon as _;
    nid.Anonymous = NOTIFYICONDATAW_0 { uVersion: 0 };
    let t = w(tip);
    let n = t.len().min(127);
    nid.szTip[..n].copy_from_slice(&t[..n]);
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

/// Start the tray thread. Returns flags the UI can poll.
pub fn spawn(shared: Arc<Shared>) -> Tray {
    let tray = Tray { show: Arc::new(AtomicBool::new(false)), quit: Arc::new(AtomicBool::new(false)) };
    let _ = TRAY_SHARED.set(shared.clone());
    let _ = TRAY_FLAGS.set(Tray { show: tray.show.clone(), quit: tray.quit.clone() });
    let icons_show = tray.show.clone();
    // Bring the window back when a second instance starts.
    std::thread::spawn(move || {
        let ev = crate::sig::open_wake();
        loop {
            if !crate::sig::wait_wake(ev) {
                std::thread::sleep(std::time::Duration::from_secs(1));
            } else {
                icons_show.store(true, Ordering::SeqCst);
            }
        }
    });
    std::thread::Builder::new()
        .name("rustdrive-tray".into())
        .spawn(move || unsafe {
            let assets = shared.dir.join("assets");
            let ico_path = crate::logo::ensure_logo(&assets).unwrap_or_else(|| assets.join("logo.ico"));
            let ico_w = w(&ico_path.display().to_string());
            let hicon = LoadImageW(std::ptr::null_mut(), ico_w.as_ptr(), IMAGE_ICON, 32, 32, LR_LOADFROMFILE) as isize;

            let hinst = GetModuleHandleW(std::ptr::null());
            let class = w("RustDriveTray");
            let mut wc: WNDCLASSEXW = std::mem::zeroed();
            wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(tray_wndproc);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            RegisterClassExW(&wc);
            let title = w("RustDrive Tray");
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            TRAY_HWND.store(hwnd as isize, Ordering::SeqCst);
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ID;
            nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = hicon as _;
            nid.Anonymous = NOTIFYICONDATAW_0 { uVersion: 0 };
            let tip0 = w("RustDrive");
            nid.szTip[..tip0.len()].copy_from_slice(&tip0);
            Shell_NotifyIconW(NIM_ADD, &nid);

            let mut last_tip = "RustDrive".to_string();
            loop {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if TRAY_HWND.load(Ordering::SeqCst) == 0 {
                    break;
                }
                let lang = shared.lang();
                let tip = {
                    let ui = shared.ui.lock().unwrap();
                    if ui.mounted {
                        crate::i18n::fmt(lang, "RustDrive · {0}: mounted", &[&ui.mount_letter])
                    } else if ui.logged_in {
                        let full = crate::i18n::dyn_tr(lang, &ui.status);
                        let st: String = full.chars().take(60).collect();
                        format!("RustDrive · {st}")
                    } else {
                        crate::i18n::tr(lang, "RustDrive · not signed in").to_string()
                    }
                };
                if tip != last_tip {
                    last_tip = tip.clone();
                    update_tip(hwnd, hicon, &tip);
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        })
        .ok();
    tray
}

/// Remove the tray icon and stop the tray loop before the process exits.
pub fn shutdown() {
    let h = TRAY_HWND.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            PostMessageW(h as HWND, WM_CLOSE, 0, 0);
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}
