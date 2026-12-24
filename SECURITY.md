# Security Policy

## Reporting a vulnerability

If you find a security issue in RustDrive, please **do not open a public issue first**.
Open a private report through GitHub Security Advisories on
`https://github.com/RustDriveApp/RustDrive/security/advisories/new` (or contact the
maintainer on GitHub) with:

- a short description of the issue,
- steps to reproduce or a proof of concept,
- the RustDrive version and Windows version.

We aim to acknowledge reports within a few days and to publish a fix and advisory
when the issue is confirmed.

## Supported versions

| Version | Supported |
|---------|-----------|
| 0.3.x   | Yes       |
| < 0.3   | No        |

## Threat model

RustDrive runs entirely on your PC. There is **no RustDrive server or account**: the
app talks directly to Telegram over MTProto (via the `grammers` library) using the API
ID/hash and session you create with `my.telegram.org`.

### What RustDrive protects

- **Telegram session** — stored DPAPI-protected (`session.dat`), bound to the current
  Windows user account.
- **API credentials** — `api_id` / `api_hash` are stored DPAPI-protected in
  `credentials.dat`, not in plaintext `config.json`.
- **Local server** — the loopback WebDAV server listens only on `127.0.0.1` on an
  ephemeral port. Every request must carry a random 256-bit token generated for the
  current run (`X-RustDrive-Token` or `Authorization: Bearer ...`); non-loopback
  `Host` headers and missing/wrong tokens get `401`. The token is in memory only
  (and in the rclone config inside your private data folder for disk cache mode).
- **Encrypted files (v0.3+)** — when file encryption is enabled, new uploads use
  AES-256-CTR per part plus an HMAC-SHA256 over the ciphertext (encrypt-then-MAC).
  The MAC is verified before an encrypted part is served; tampered files are rejected.
  The master key is wrapped with scrypt (N=32768, r=8, p=1) and AES-256-GCM using your
  password, and never leaves your PC.
- **Open source** — full source under Apache-2.0.

### What RustDrive does not protect against

- **A compromised Telegram account or channel.** Telegram is the storage root of
  trust. Enable Telegram two-step verification and keep your device/sessions secure.
  Anyone with access to the channel can read files unless file encryption is enabled.
- **Malware running as your Windows user.** DPAPI protects data at rest, but any
  program running as you can ask Windows to decrypt it or talk to the local server
  while RustDrive is running. Keep your PC clean and only run code you trust.
- **Without file encryption enabled (default off), files are stored as-is in
  Telegram.** File names, sizes and folder structure are visible in the channel and
  in the index backup for everyone who can access it.
- **Metadata of encrypted files.** Encryption hides contents, not file names, sizes
  or timestamps.
- **Legacy encrypted files** uploaded before v0.3 have no stored MAC. They remain
  readable, and RustDrive logs a warning that tampering cannot be detected for them.
- **Tampering of local cache/config files** by another process on the same Windows
  account.
- **Unsigned builds.** Release binaries are not Authenticode-signed unless a signing
  certificate is configured. Verify downloads with the published `SHA256SUMS.txt`
  and build from source if you prefer.

## Security best practices for users

1. Enable Telegram two-step verification.
2. Enable RustDrive file encryption if you want file contents protected from
   Telegram/channel members. Keep your password safe; there is no recovery.
3. Only download releases from `https://github.com/RustDriveApp/RustDrive/releases`
   or the official site `https://rustdriveapp.github.io/` and check `SHA256SUMS.txt`.
4. Only install WinFsp from the bundled `vendor\winfsp.msi` or `winfsp.dev`.
