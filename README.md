# RustDrive

Turn a Telegram channel into a real Windows drive letter. Copy files in Explorer as usual; RustDrive stores them in your Telegram channel and streams them back on demand.

## Upload modes

- **Direct upload** – mounts a real local disk with WinFsp. Every write streams to Telegram while you copy, so the copy window moves at your real upload speed and finishes only when Telegram has the file. Works for files of any size.
- **Disk cache** – mounts with rclone + WinFsp (`--vfs-cache-mode=full`). Copies finish at disk speed and upload continues in the background. Works for files of any size.

## Download

- Installer: [`site/download/RustDrive-Setup.exe`](site/download/RustDrive-Setup.exe)
- Portable: [`site/download/RustDrive-Portable.zip`](site/download/RustDrive-Portable.zip)

The installer bundles WinFsp and rclone.

## Build

Requirements:
- Rust toolchain (MSVC target)
- MinGW-w64 `gcc` (default path: `%USERPROFILE%\.cargo\tools\mingw64\bin`, or on `PATH`)
- Inno Setup 6 (optional, for the installer)

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

Outputs:
- `build-out/` – staged app + vendor files
- `dist/` – installer and portable folder
- `site/download/` – website downloads

## Layout

- `src/` – Rust app (egui UI, Telegram client, index, local WebDAV server, drive mount/unmount)
  - `src/fuse_fs.rs` – FFI bridge to the WinFsp FUSE file system
  - `src/webdav.rs` – loopback WebDAV server with live streaming PUT and range GET
- `c/wd_fuse.c` – native WinFsp FUSE file system for direct upload mode
- `c/wd_native.c` – small Windows helpers
- `c/winfsp_fuse/` – vendored WinFsp FUSE headers
- `site/` – project website and latest downloads
- `installer/` – Inno Setup script
- `vendor/` – bundled rclone and WinFsp installer with licenses
