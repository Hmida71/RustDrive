# Changelog

## v0.4.0 — 2026-12-26

### Languages
- Added interface languages: English (default), French, Arabic, Spanish,
  Chinese, Korean and Japanese.
- Pick the language in **Settings → Language**. The choice is saved in
  `config.json` (`"language": "en"` by default) and applies immediately to the
  window, notices, status messages and tray menu.
- Status messages and errors from the background worker are translated when
  shown; unknown text falls back to English.
- CJK and Arabic text is rendered with the system fonts already available on
  Windows. Arabic is shown right-to-left at the text level; full right-to-left
  layout mirroring is not implemented yet.

## v0.3.0 — 2026-12-24

### Security
- API credentials (`api_id`, `api_hash`) are now stored DPAPI-protected in
  `credentials.dat` instead of plaintext `config.json`. Existing configs migrate
  automatically.
- The local loopback WebDAV server now requires a random per-run bearer token
  (`X-RustDrive-Token` or `Authorization: Bearer ...`) and rejects non-loopback
  `Host` headers.
- New encrypted uploads store an HMAC-SHA256 over the ciphertext in the index.
  Encrypted parts are verified before being served; tampered files are rejected.
  Legacy CTR-only files remain readable with a logged warning.
- Removed the silent Windows WebDAV fallback. If WinFsp is missing or a mount
  fails, RustDrive reports an error and offers the Install WinFsp button instead of
  creating a `DavWWWRoot` network drive.
- Activity log is rotated at 2 MB (`activity.log.1`).

### Build and release
- Releases now include `SHA256SUMS.txt`.
- Added GitHub Actions CI (`cargo test`, release build).
- Added `SECURITY.md` with the threat model and reporting process.

### Tests
- Added crypto tests (CTR offsets, HMAC tamper detection, key wrap/unwrap),
  config credential migration test, and loopback auth tests.

## v0.2.0

- Initial public release: direct WinFsp FUSE drive, disk cache mode (rclone +
  WinFsp), 1 PB capacity, media playback fixes, optional encryption, installer
  installs and verifies WinFsp.
