<p align="center">
  <img src="site/assets/logo.png" width="128" alt="RustDrive logo">
</p>

<h1 align="center">RustDrive</h1>

<p align="center">
  <strong>Your Telegram channel, mounted as a real Windows drive.</strong><br>
  Copy files in Explorer. They live in your own Telegram channel. No server, no subscription, no extra account.
</p>

<p align="center">
  <a href="https://rustdriveapp.github.io/"><img src="https://img.shields.io/badge/Website-rustdriveapp.github.io-2f9bff?style=for-the-badge&logo=googlechrome&logoColor=white" alt="Open the RustDrive website"></a>
  &nbsp;
  <a href="https://github.com/RustDriveApp/RustDrive/releases/latest"><img src="https://img.shields.io/badge/Download-Latest_Release-1f9bff?style=for-the-badge&logo=windows&logoColor=white" alt="Download the latest RustDrive release"></a>
</p>

<p align="center">
  <a href="#-download"><img src="https://img.shields.io/badge/version-0.4.0-success?style=flat-square" alt="Version 0.4.0"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-blue?style=flat-square" alt="License Apache 2.0"></a>
  <a href="#-download"><img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011%20x64-0078D6?style=flat-square&logo=windows" alt="Windows 10 and 11 x64"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-orange?style=flat-square&logo=rust" alt="Built with Rust">
  <img src="https://img.shields.io/badge/storage-Telegram-26A5E4?style=flat-square&logo=telegram" alt="Telegram storage">
  <img src="https://img.shields.io/badge/PRs-welcome-brightgreen?style=flat-square" alt="PRs welcome">
</p>

<p align="center">
  <img src="site/assets/app-connect.png" alt="RustDrive desktop app — Telegram API keys and QR sign in on the Connect page" width="920">
</p>

---

## ✨ What is RustDrive?

**RustDrive turns your own Telegram channel into a real Windows drive letter.**

Mount it once and `W:\` (or any letter you pick) appears in Explorer as a local disk. Drag files in, organize folders, rename, delete, and open files from any Windows application — Word, a backup tool, a game save folder, or a media player.

Everything is stored as messages in **your** Telegram channel. RustDrive runs entirely on your PC: there is no cloud backend, no account to create and nothing to pay for.

> **Free · Native · Private · Open source (Apache-2.0)**

### Two ways to upload — pick what fits your workflow

| | ⚡ Direct upload | 🗂️ Disk cache |
|---|---|---|
| **Mount** | WinFsp FUSE local disk (`c/wd_fuse.c`) | rclone + WinFsp (`--vfs-cache-mode=full`) |
| **Copy speed** | Streams at your real Telegram upload speed | Full disk speed |
| **When it finishes** | The copy window waits until Telegram has the file | Upload continues in the background |
| **Best for** | Knowing a file is safely in Telegram, large archives, slow connections | Fast saves, many small files, apps that expect instant writes |
| **File size** | Any size — large files are split automatically | Any size — large files are split automatically |

Both modes show up in Windows as a real local disk, not a network location.

---

## 🚀 Highlights

- **Real drive letter, real local disk** — Explorer sees a WinFsp filesystem (`DriveType = Local Disk`), with a 1 PB virtual capacity.
- **Live streaming writes** — in Direct upload mode, writes are streamed to the loopback server and to Telegram while the copy is still running, with backpressure so the copy never races ahead of your connection.
- **Overwrite without re-downloading** — editing or replacing an existing file uses a lazy spool: untouched blocks are fetched only when needed, fully rewritten blocks are never downloaded.
- **Fast reads with read-ahead** — a per-handle 8 MB read-ahead cache makes hashing, previews and media playback smooth, and handles reads that cross cache boundaries correctly.
- **Large files split automatically** — files larger than Telegram's per-file limit are cut into parts, uploaded one by one and rejoined when you open them.
- **Your index follows you** — the file list is backed up to your Telegram channel. Sign in on another PC and your folders come back; changes from two PCs are merged.
- **Optional AES-256 encryption** — choose a password and new files are encrypted before they leave your PC. The key never goes to Telegram. New encrypted uploads also carry an HMAC-SHA256 verified on read, so tampering is detected. *(Do not lose the password — encrypted files cannot be recovered without it.)*
- **Works with what you already use** — folders, rename, delete, recursive delete, copy, move and any Windows app that uses normal file APIs.
- **Stays out of the way** — runs in the tray, can start with Windows, mount at launch, and keeps a plain activity log.
- **Telegram-native sign in** — scan a QR code or use your phone number. Two-step verification is asked only when enabled and is never stored.
- **Protected local state** — the Telegram session and API credentials are stored with Windows DPAPI (bound to your user account), and the loopback WebDAV server requires a random per-run token.
- **Never a surprise network drive** — WinFsp is installed by setup and required for both modes; if it is missing, RustDrive shows an Install WinFsp button instead of falling back to `DavWWWRoot`.
- **Verified downloads** — every release includes `SHA256SUMS.txt`; see [SECURITY.md](SECURITY.md) for the threat model.
- **Seven interface languages** — English, French, Arabic, Spanish, Chinese, Korean and Japanese. Pick one in **Settings → Language**; the choice applies immediately and is saved in `config.json`.

---

## 🖥️ Download

> **Windows 10 / 11 · 64-bit**

**Latest release:** [**RustDrive v0.4.0 on GitHub Releases**](https://github.com/RustDriveApp/RustDrive/releases/latest)

| | Installer (recommended) | Portable |
|---|---|---|
| **File** | [`RustDrive-Setup.exe`](https://github.com/RustDriveApp/RustDrive/releases/download/v0.4.0/RustDrive-Setup.exe) | [`RustDrive-Portable.zip`](https://github.com/RustDriveApp/RustDrive/releases/download/v0.4.0/RustDrive-Portable.zip) |
| **Size** | 25.5 MB | 33.0 MB |
| **What it does** | Installs RustDrive for all users, adds a Start menu entry and tray icon. Bundles WinFsp and rclone. | Unzip and run `RustDrive.exe`. Settings, index and cache stay in the folder next to it. |

Windows asks for administrator permission once, to install the WinFsp disk driver that gives RustDrive a real local disk. Downloads can be verified against [`SHA256SUMS.txt`](https://github.com/RustDriveApp/RustDrive/releases/download/v0.4.0/SHA256SUMS.txt). Copies of the latest build are also in [`site/download/`](site/download/) and [`dist/RustDrive-Setup.exe`](dist/RustDrive-Setup.exe).

---

## ⚡ Quick start

1. **Get free Telegram API keys** — open [my.telegram.org](https://my.telegram.org), sign in with your phone number, go to **API development tools** and create an app. Copy the **API ID** and **API Hash**.
2. **Connect RustDrive** — paste both values into the Connect page, press **Save + Connect**, then sign in with **QR** (scan from Telegram on your phone) or your phone number.
3. **Mount your drive** — press **Mount drive**, open `W:\` in Explorer and start copying.

That's it. RustDrive creates its channel on first use and keeps the index backed up there.

### Languages

The interface is available in **English** (default), **Français**, **العربية**, **Español**, **中文**, **한국어** and **日本語**. Open **Settings → Language** to switch; the window, notices, status messages and tray menu update right away. The setting is stored as `"language": "en"` (or `fr`, `ar`, `es`, `zh`, `ko`, `ja`) in `config.json`. Arabic text is right-to-left at the text level; full right-to-left layout mirroring is not implemented yet.

---

## 🧠 How it works

```mermaid
flowchart LR
    APP["Windows Explorer<br/>and any app"] --> MODE{"Upload mode"}

    subgraph CLIENT["Your PC — RustDrive"]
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

## 🧩 Project structure

```text
RustDrive/
├── src/
│   ├── main.rs          entry point and core worker wiring
│   ├── ui.rs            egui desktop UI (Connect, Drive, Schedule, Encryption, Settings, Activity)
│   ├── drive.rs         mount / unmount, direct WinFsp and rclone cache modes
│   ├── fuse_fs.rs       Rust FFI bridge to the WinFsp FUSE filesystem
│   ├── webdav.rs        loopback WebDAV server (streaming PUT, Range GET, MKCOL/DELETE/MOVE)
│   ├── tg.rs            Telegram client (grammers): upload, download, index backup
│   ├── index.rs         virtual filesystem index
│   ├── sync.rs          folder sync and remote index merge
│   ├── crypto.rs        optional AES-256 encryption
│   ├── config.rs        local configuration
│   ├── session.rs       Telegram session storage
│   ├── native.rs        Windows helpers (services, drives, registry)
│   ├── tray.rs          system tray integration
│   ├── autostart.rs     Start with Windows
│   └── logo.rs          icon generation
├── c/
│   ├── wd_fuse.c        WinFsp FUSE filesystem for direct upload mode
│   ├── wd_native.c      native Windows helpers
│   └── winfsp_fuse/     vendored WinFsp FUSE headers
├── site/                project website + latest downloads
├── installer/           Inno Setup script
├── vendor/              bundled rclone, WinFsp installer and licenses
├── assets/              app icons and resources
├── build.rs             compiles the C sources and links ws2_32
└── build.ps1            release + portable + installer + website downloads
```

---

## 🛠️ Build from source

### Requirements

- Windows 10 or 11 (x64)
- Rust toolchain (MSVC target)
- MinGW-w64 `gcc` — either on `PATH` or in `%USERPROFILE%\.cargo\tools\mingw64\bin`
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

## 🔐 Security & privacy

- **No RustDrive servers.** Files travel directly between your PC and Telegram using the official MTProto protocol.
- **Your keys stay local.** API credentials, the Telegram session and the index live only in your local data folder (or next to the portable executable).
- **Loopback only.** The WebDAV server listens on `127.0.0.1` with a random port and is not reachable from other machines.
- **Optional encryption.** New files can be encrypted with AES-256 using a key derived from your password; the password itself is never stored or sent.
- **Your responsibility.** Use RustDrive with your own Telegram account and follow Telegram's terms of service and limits.

---

## 🤝 Contributing

RustDrive is open source and contributions are welcome — code, bug reports, docs, website polish, translations or testing on different Windows setups.

1. **Open an issue** to report a bug or propose a feature (include Windows version, upload mode and steps to reproduce).
2. **Fork the repo** and create a branch: `git checkout -b feat/your-feature`.
3. **Make your change** and test both Direct upload and Disk cache modes if relevant.
4. **Open a pull request** with a clear description of what changed and how you tested it.

Please keep changes focused, match the existing style, and do not commit `target/`, personal config, Telegram session files or API keys.

If RustDrive saves you a subscription, a ⭐ goes a long way — and helps more people find it.

---

## 📄 License

RustDrive is released under the **Apache License 2.0**. See [`LICENSE`](LICENSE) for the full text.

You are free to use, modify, distribute and build on it — including commercially — with attribution and without warranty. Contributions are accepted under the same license.

### Third-party components

RustDrive uses and/or bundles open-source software; their licenses remain with their respective projects:

- **WinFsp** — GPLv3 with FLOSS exception; see [`vendor/LICENSE-winfsp.txt`](vendor/LICENSE-winfsp.txt)
- **rclone** — MIT; see [`vendor/LICENSE-rclone.txt`](vendor/LICENSE-rclone.txt)
- **Rust crates** (grammers, egui/eframe, tokio, serde, windows-sys and others) — listed in `Cargo.toml` / `Cargo.lock`

RustDrive is an independent project, not affiliated with or endorsed by Telegram, WinFsp or rclone.

---

<p align="center">
  <strong>Your files, in your chat. No server. No subscription.</strong><br>
  <sub>Made with ❤️ and Rust for people who want their data close.</sub>
</p>
