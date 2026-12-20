<p align="center">
  <img src="site/assets/logo.png" width="128" alt="RustDrive logo">
</p>

<h1 align="center">RustDrive</h1>

<p align="center">
  <strong>Your Telegram channel, mounted as a real Windows drive.</strong><br>
  Copy files in Explorer. They live in your own Telegram channel. No server, no subscription, no extra account.
</p>

<p align="center">
  <a href="#-download"><img src="https://img.shields.io/badge/version-0.2.0-success?style=flat-square" alt="Version 0.2.0"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue?style=flat-square" alt="License Apache 2.0"></a>
  <a href="#-download"><img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011%20x64-0078D6?style=flat-square&logo=windows" alt="Windows 10 and 11 x64"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-orange?style=flat-square&logo=rust" alt="Built with Rust">
  <img src="https://img.shields.io/badge/storage-Telegram-26A5E4?style=flat-square&logo=telegram" alt="Telegram storage">
  <img src="https://img.shields.io/badge/PRs-welcome-brightgreen?style=flat-square" alt="PRs welcome">
</p>

<p align="center">
  <img src="site/assets/app-connect.png" alt="RustDrive desktop app â€” Telegram API keys and QR sign in on the Connect page" width="920">
</p>

---

## âœ¨ What is RustDrive?

**RustDrive turns your own Telegram channel into a real Windows drive letter.**

Mount it once and `W:\` (or any letter you pick) appears in Explorer as a local disk. Drag files in, organize folders, rename, delete, and open files from any Windows application â€” Word, a backup tool, a game save folder, or a media player.

Everything is stored as messages in **your** Telegram channel. RustDrive runs entirely on your PC: there is no cloud backend, no account to create and nothing to pay for.

> **Free Â· Native Â· Private Â· Open source (Apache-2.0)**

### Two ways to upload â€” pick what fits your workflow

| | âš¡ Direct upload | ðŸ—‚ï¸ Disk cache |
|---|---|---|
| **Mount** | WinFsp FUSE local disk (`c/wd_fuse.c`) | rclone + WinFsp (`--vfs-cache-mode=full`) |
| **Copy speed** | Streams at your real Telegram upload speed | Full disk speed |
| **When it finishes** | The copy window waits until Telegram has the file | Upload continues in the background |
| **Best for** | Knowing a file is safely in Telegram, large archives, slow connections | Fast saves, many small files, apps that expect instant writes |
| **File size** | Any size â€” large files are split automatically | Any size â€” large files are split automatically |

Both modes show up in Windows as a real local disk, not a network location.

---

## ðŸš€ Highlights

- **Real drive letter, real local disk** â€” Explorer sees a WinFsp filesystem (`DriveType = Local Disk`), with a 1 PB virtual capacity.
- **Live streaming writes** â€” in Direct upload mode, writes are streamed to the loopback server and to Telegram while the copy is still running, with backpressure so the copy never races ahead of your connection.
- **Overwrite without re-downloading** â€” editing or replacing an existing file uses a lazy spool: untouched blocks are fetched only when needed, fully rewritten blocks are never downloaded.
- **Fast reads with read-ahead** â€” a per-handle 8 MB read-ahead cache makes hashing, previews and media playback smooth, and handles reads that cross cache boundaries correctly.
- **Large files split automatically** â€” files larger than Telegram's per-file limit are cut into parts, uploaded one by one and rejoined when you open them.
- **Your index follows you** â€” the file list is backed up to your Telegram channel. Sign in on another PC and your folders come back; changes from two PCs are merged.
- **Optional AES-256 encryption** â€” choose a password and new files are encrypted before they leave your PC. The key never goes to Telegram. *(Do not lose the password â€” encrypted files cannot be recovered without it.)*
- **Works with what you already use** â€” folders, rename, delete, recursive delete, copy, move and any Windows app that uses normal file APIs.
- **Stays out of the way** â€” runs in the tray, can start with Windows, mount at launch, and keeps a plain activity log.
- **Telegram-native sign in** â€” scan a QR code or use your phone number. Two-step verification is asked only when enabled and is never stored.
- **Offline fallback** â€” if WinFsp is not installed, Direct mode falls back to the Windows WebDAV client automatically.

---

## ðŸ–¥ï¸ Download

> **Windows 10 / 11 Â· 64-bit**

**Latest release:** [**RustDrive v0.2.0 on GitHub Releases**](https://github.com/RustDriveApp/RustDrive/releases/latest)

| | Installer (recommended) | Portable |
|---|---|---|
| **File** | [`RustDrive-Setup.exe`](https://github.com/RustDriveApp/RustDrive/releases/download/v0.2.0/RustDrive-Setup.exe) | [`RustDrive-Portable.zip`](https://github.com/RustDriveApp/RustDrive/releases/download/v0.2.0/RustDrive-Portable.zip) |
| **Size** | 25.5 MB | 32.9 MB |
| **What it does** | Installs RustDrive for your user, adds a Start menu entry and tray icon. Bundles WinFsp and rclone. | Unzip and run `RustDrive.exe`. Settings, index and cache stay in the folder next to it. |

No administrator password is needed for the normal installer. Copies of the latest build are also in [`site/download/`](site/download/) and [`dist/RustDrive-Setup.exe`](dist/RustDrive-Setup.exe).

---

## âš¡ Quick start

1. **Get free Telegram API keys** â€” open [my.telegram.org](https://my.telegram.org), sign in with your phone number, go to **API development tools** and create an app. Copy the **API ID** and **API Hash**.
2. **Connect RustDrive** â€” paste both values into the Connect page, press **Save + Connect**, then sign in with **QR** (scan from Telegram on your phone) or your phone number.
3. **Mount your drive** â€” press **Mount drive**, open `W:\` in Explorer and start copying.

That's it. RustDrive creates its channel on first use and keeps the index backed up there.

---

## ðŸ§  How it works

```mermaid
flowchart LR
    APP["Windows Explorer<br/>and any app"] --> MODE{"Upload mode"}

    subgraph CLIENT["Your PC â€” RustDrive"]
        MODE -->|"Direct upload"| FUSE["WinFsp FUSE filesystem<br/>c/wd_fuse.c"]
        MODE -->|"Disk cache"| RCLONE["rclone VFS<br/>--vfs-cache-mode=full"]
        FUSE --> DAV["Loopback WebDAV server<br/>src/webdav.rs"]
        RCLONE --> DAV
        IDX["Local index + metadata<br/>src/index.rs"] --> FUSE
        DAV --> IDX
    end

    DAV <-->|"MTProto"| TG["Your Telegram channel"]
    TG -->|"Index backup"| IDX
```

### Direct upload path

- `c/wd_fuse.c` is a custom WinFsp FUSE filesystem mounted as a drive letter.
- Metadata (`stat`, `readdir`, existence) comes from the Rust index through FFI (`src/fuse_fs.rs`).
- Reads use HTTP Range requests against the local WebDAV server, backed by an 8 MB read-ahead cache per handle.
- Writes start a live streaming `PUT` with a known `Content-Length`. The server pauses reading when Telegram falls behind (`LIVE_WINDOW` backpressure), so the copy moves at real upload speed.
- Overwriting an existing file uses a lazy spool file with a 256 KB block bitmap: only partially overwritten or untouched blocks are fetched from Telegram.
- `FlushOnCleanup` makes Windows wait for the upload commit when a file is closed, so the copy window genuinely finishes when Telegram has the file.

### Disk cache path

- `rclone mount` with `--vfs-cache-mode=full` and WinFsp gives a real local disk.
- Copies complete at disk speed; rclone uploads to the loopback WebDAV server and Telegram in the background.
- Files not yet uploaded stay in the cache folder and are retried after a restart.

### Why a loopback WebDAV server?

Keeping a local WebDAV server as the single data plane means both mount modes share the same upload, range-read, split, encryption and index code. It binds only to `127.0.0.1` on an ephemeral port and is never exposed to your network.

---

## ðŸ§© Project structure

```text
RustDrive/
â”œâ”€â”€ src/
â”‚   â”œâ”€â”€ main.rs          entry point and core worker wiring
â”‚   â”œâ”€â”€ ui.rs            egui desktop UI (Connect, Drive, Schedule, Encryption, Settings, Activity)
â”‚   â”œâ”€â”€ drive.rs         mount / unmount, direct WinFsp and rclone cache modes
â”‚   â”œâ”€â”€ fuse_fs.rs       Rust FFI bridge to the WinFsp FUSE filesystem
â”‚   â”œâ”€â”€ webdav.rs        loopback WebDAV server (streaming PUT, Range GET, MKCOL/DELETE/MOVE)
â”‚   â”œâ”€â”€ tg.rs            Telegram client (grammers): upload, download, index backup
â”‚   â”œâ”€â”€ index.rs         virtual filesystem index
â”‚   â”œâ”€â”€ sync.rs          folder sync and remote index merge
â”‚   â”œâ”€â”€ crypto.rs        optional AES-256 encryption
â”‚   â”œâ”€â”€ config.rs        local configuration
â”‚   â”œâ”€â”€ session.rs       Telegram session storage
â”‚   â”œâ”€â”€ native.rs        Windows helpers (services, drives, registry)
â”‚   â”œâ”€â”€ tray.rs          system tray integration
â”‚   â”œâ”€â”€ autostart.rs     Start with Windows
â”‚   â””â”€â”€ logo.rs          icon generation
â”œâ”€â”€ c/
â”‚   â”œâ”€â”€ wd_fuse.c        WinFsp FUSE filesystem for direct upload mode
â”‚   â”œâ”€â”€ wd_native.c      native Windows helpers
â”‚   â””â”€â”€ winfsp_fuse/     vendored WinFsp FUSE headers
â”œâ”€â”€ site/                project website + latest downloads
â”œâ”€â”€ installer/           Inno Setup script
â”œâ”€â”€ vendor/              bundled rclone, WinFsp installer and licenses
â”œâ”€â”€ assets/              app icons and resources
â”œâ”€â”€ build.rs             compiles the C sources and links ws2_32
â””â”€â”€ build.ps1            release + portable + installer + website downloads
```

---

## ðŸ› ï¸ Build from source

### Requirements

- Windows 10 or 11 (x64)
- Rust toolchain (MSVC target)
- MinGW-w64 `gcc` â€” either on `PATH` or in `%USERPROFILE%\.cargo\tools\mingw64\bin`
- [Inno Setup 6](https://jrsoftware.org/isdl.php) *(optional, only for building the installer)*

### Build everything

```powershell
powershell -ExecutionPolicy Bypass -File build.ps1
```

Outputs:

| Path | Contents |
|---|---|
| `build-out/` | Staged `RustDrive.exe`, logo and vendor files |
| `dist/` | `RustDrive-Setup.exe` and `RustDrive-Portable/` |
| `site/download/` | Website downloads (`RustDrive-Setup.exe`, `RustDrive-Portable.zip`) |

### Just the executable

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\tools\mingw64\bin;$env:PATH"
cargo build --release --bin rustdrive
```

The app is built with Rust, `egui`/`eframe` for the UI and `grammers` for Telegram MTProto.

---

## ðŸ” Security & privacy

- **No RustDrive servers.** Files travel directly between your PC and Telegram using the official MTProto protocol.
- **Your keys stay local.** API credentials, the Telegram session and the index live only in your local data folder (or next to the portable executable).
- **Loopback only.** The WebDAV server listens on `127.0.0.1` with a random port and is not reachable from other machines.
- **Optional encryption.** New files can be encrypted with AES-256 using a key derived from your password; the password itself is never stored or sent.
- **Your responsibility.** Use RustDrive with your own Telegram account and follow Telegram's terms of service and limits.

---

## ðŸ¤ Contributing

RustDrive is open source and contributions are welcome â€” code, bug reports, docs, website polish, translations or testing on different Windows setups.

1. **Open an issue** to report a bug or propose a feature (include Windows version, upload mode and steps to reproduce).
2. **Fork the repo** and create a branch: `git checkout -b feat/your-feature`.
3. **Make your change** and test both Direct upload and Disk cache modes if relevant.
4. **Open a pull request** with a clear description of what changed and how you tested it.

Please keep changes focused, match the existing style, and do not commit `target/`, personal config, Telegram session files or API keys.

If RustDrive saves you a subscription, a â­ goes a long way â€” and helps more people find it.

---

## ðŸ“„ License

RustDrive is released under the **Apache License 2.0**. See [`LICENSE`](LICENSE) for the full text.

You are free to use, modify, distribute and build on it â€” including commercially â€” with attribution and without warranty. Contributions are accepted under the same license.

### Third-party components

RustDrive uses and/or bundles open-source software; their licenses remain with their respective projects:

- **WinFsp** â€” GPLv3 with FLOSS exception; see [`vendor/LICENSE-winfsp.txt`](vendor/LICENSE-winfsp.txt)
- **rclone** â€” MIT; see [`vendor/LICENSE-rclone.txt`](vendor/LICENSE-rclone.txt)
- **Rust crates** (grammers, egui/eframe, tokio, serde, windows-sys and others) â€” listed in `Cargo.toml` / `Cargo.lock`

RustDrive is an independent project, not affiliated with or endorsed by Telegram, WinFsp or rclone.

---

<p align="center">
  <strong>Your files, in your chat. No server. No subscription.</strong><br>
  <sub>Made with â¤ï¸ and Rust for people who want their data close.</sub>
</p>
