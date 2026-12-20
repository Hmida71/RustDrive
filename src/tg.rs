//! Telegram worker: owns the grammers client and processes commands sequentially.
use crate::app::{make_pasta_entry, ChatRow, Command, FetchedRange, QrView, Shared, UploadSource};
use crate::config::MainChannel;
use crate::crypto::{self, Key};
use crate::index::{base_of, key_of, norm, parent_of, tag_parte, ChatRef, IndexStore, Part};
use crate::session::JsonSession;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use grammers_client::media::{Downloadable, Media, Uploaded};
use grammers_client::message::InputMessage;
use grammers_client::client::{LoginToken, PasswordToken};
use grammers_client::{tl, Client, SignInError, SenderPool};
use grammers_session::types::{PeerAuth, PeerId, PeerRef};
use grammers_session::Session;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use std::sync::Arc;
use std::time::{Duration, Instant};

// Primary channel title is RustDrive, while keeping the #teledisco-v1 marker
// and WebishouDrive/Tele2Drive compatibility so existing drives continue working seamlessly.
const MAIN_TITLE: &str = "RustDrive";
const ALT_MAIN_TITLES: &[&str] = &["WebishouDrive", "Tele2Drive"];
const MAIN_MARK: &str = "#teledisco-v1";
const OLD_MARK: &str = "#webishoudrive-v1";
const INDEX_NAME: &str = "teledisco-indice.json";
const OLD_INDEX_NAME: &str = "webishoudrive-index.json";

const FOLDER_ABOUT: &str = "RustDrive folder. Whatever you send here shows up in the folder on your computer. #teledisco-pasta";

fn md(mark: &str) -> String {
    format!("RustDrive storage. Do not delete the messages here. {mark}")
}

fn chat_key(chat: &ChatRef) -> String {
    match chat.kind.as_str() {
        "self" => "self".into(),
        "channel" => format!("c{}", chat.id.clone().unwrap_or_default()),
        "chat" => format!("g{}", chat.id.clone().unwrap_or_default()),
        _ => format!("u{}", chat.id.clone().unwrap_or_default()),
    }
}

fn message_time_ms(msg: &grammers_client::message::Message) -> i64 {
    match &msg.raw {
        tl::enums::Message::Message(m) => {
            let ms = m.date as i64 * 1000;
            if ms > 0 { ms } else { crypto::now_ms() }
        }
        _ => crypto::now_ms(),
    }
}

fn free_path(idx: &IndexStore, p: &str) -> String {
    if idx.get(p).is_none() {
        return p.to_string();
    }
    let slash = p.rfind('/').unwrap_or(0);
    let (base, ext) = match p.rfind('.') {
        Some(i) if i > slash => (&p[..i], &p[i..]),
        _ => (p, ""),
    };
    for i in 2..100000 {
        let c = format!("{base} ({i}){ext}");
        if idx.get(&c).is_none() {
            return c;
        }
    }
    p.to_string()
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/x-matroska" => ".mkv",
        "video/webm" => ".webm",
        "audio/mpeg" => ".mp3",
        "audio/ogg" => ".ogg",
        "audio/mp4" => ".m4a",
        "audio/flac" | "audio/x-flac" => ".flac",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        "application/pdf" => ".pdf",
        "application/zip" => ".zip",
        "application/vnd.android.package-archive" => ".apk",
        _ => "",
    }
}

/// Name, size and type of a media message; None for text, stickers, GIFs, voice notes and round videos.
fn media_file_info(msg: &grammers_client::message::Message) -> Option<(String, u64, String)> {
    let media = msg.media()?;
    match media {
        Media::Photo(p) => {
            let size = p.size().unwrap_or(0) as u64;
            if size == 0 {
                return None;
            }
            Some((format!("photo_{}.jpg", msg.id()), size, "image/jpeg".into()))
        }
        Media::Document(d) => {
            let mut skip = d.is_animated();
            if let tl::enums::Message::Message(m) = &msg.raw {
                if let Some(tl::enums::MessageMedia::Document(md)) = &m.media {
                    if md.voice || md.round {
                        skip = true;
                    }
                }
            }
            if skip {
                return None;
            }
            let mime = d.mime_type().unwrap_or("application/octet-stream").to_string();
            let mut name = d.name().map(|s| s.to_string());
            if name.is_none() {
                if let (Some(p), Some(t)) = (d.performer(), d.audio_title()) {
                    name = Some(format!("{p} - {t}"));
                }
            }
            let name = name.unwrap_or_else(|| format!("file_{}{}", msg.id(), ext_for_mime(&mime)));
            let size = d.size().unwrap_or(0) as u64;
            if size == 0 {
                return None;
            }
            Some((name, size, mime))
        }
        _ => None,
    }
}


/// Country calling codes (ITU). Used to find where the country code ends.
const COUNTRY_CODES: &[&str] = &[
    "1", "7", "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45", "46",
    "47", "48", "49", "51", "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63", "64", "65",
    "66", "81", "82", "84", "86", "90", "91", "92", "93", "94", "95", "98", "211", "212", "213", "216",
    "218", "220", "221", "222", "223", "224", "225", "226", "227", "228", "229", "230", "231", "232", "233",
    "234", "235", "236", "237", "238", "239", "240", "241", "242", "243", "244", "245", "246", "247", "248",
    "249", "250", "251", "252", "253", "254", "255", "256", "257", "258", "260", "261", "262", "263", "264",
    "265", "266", "267", "268", "269", "290", "291", "297", "298", "299", "350", "351", "352", "353", "354",
    "355", "356", "357", "358", "359", "370", "371", "372", "373", "374", "375", "376", "377", "378", "379",
    "380", "381", "382", "383", "385", "386", "387", "389", "420", "421", "423", "500", "501", "502", "503",
    "504", "505", "506", "507", "508", "509", "590", "591", "592", "593", "594", "595", "596", "597", "598",
    "599", "670", "672", "673", "674", "675", "676", "677", "678", "679", "680", "681", "682", "683", "685",
    "686", "687", "688", "689", "690", "691", "692", "850", "852", "853", "855", "856", "880", "886", "960",
    "961", "962", "963", "964", "965", "966", "967", "968", "970", "971", "972", "973", "974", "975", "976",
    "977", "992", "993", "994", "995", "996", "998",
];

/// Remove a trunk 0 typed after the country code (for example +213 0558...).
fn strip_trunk_zero(digits: &str) -> String {
    for len in [3usize, 2, 1] {
        if digits.len() > len + 1 && digits.as_bytes()[len] == b'0' {
            let cc = &digits[..len];
            if COUNTRY_CODES.contains(&cc) {
                let mut out = String::with_capacity(digits.len() - 1);
                out.push_str(cc);
                out.push_str(&digits[len + 1..]);
                return out;
            }
        }
    }
    digits.to_string()
}

/// Normalize a typed phone number to E.164 (+digits). Returns a clear error when invalid.
fn normalize_phone(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Enter your phone number with country code, for example +213 558 59 11 86.".into());
    }
    if trimmed.chars().any(|c| c.is_alphabetic()) {
        return Err("Use digits only in the phone number, for example +213 558 59 11 86.".into());
    }
    let mut digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if trimmed.starts_with("00") && digits.len() >= 2 {
        digits = digits[2..].to_string();
    }
    if digits.is_empty() {
        return Err("Enter your phone number with country code, for example +213 558 59 11 86.".into());
    }
    if !trimmed.starts_with('+') && !trimmed.starts_with("00") && digits.starts_with('0') {
        return Err("Start with the country code, not 0. For Algeria, type +213 and then the number without the first 0. Example: +213 558 59 11 86.".into());
    }
    if digits.starts_with('0') {
        return Err("Remove the 0 after the +. Example: +213 558 59 11 86.".into());
    }
    let digits = strip_trunk_zero(&digits);
    if digits.len() < 8 || digits.len() > 15 {
        return Err(format!(
            "This number has {} digits. A full international number has 8 to 15 digits. Example: +213 558 59 11 86.",
            digits.len()
        ));
    }
    Ok(format!("+{digits}"))
}

/// Turn a Telegram RPC error into a short, clear message for the user.
fn friendly_error(e: &str, phone: Option<&str>) -> String {
    let up = e.to_uppercase();
    if up.contains("PHONE_NUMBER_INVALID") {
        return match phone {
            Some(p) => format!(
                "Telegram rejected the phone number {p}. Check the country code and every digit. Example: +213 558 59 11 86."
            ),
            None => "Telegram rejected this phone number. Check the country code and every digit. Example: +213 558 59 11 86.".into(),
        };
    }
    if up.contains("PHONE_NUMBER_BANNED") {
        return "Telegram banned this phone number.".into();
    }
    if up.contains("PHONE_NUMBER_FLOOD") || up.contains("PHONE_PASSWORD_FLOOD") {
        return "Too many attempts. Wait some minutes, then try again.".into();
    }
    if up.contains("API_ID_PUBLISHED_FLOOD") {
        return "This API ID is blocked by Telegram. Create a new app at my.telegram.org and use its API ID and API Hash.".into();
    }
    if up.contains("API_ID_INVALID") {
        return "API ID or API Hash is wrong. Check both values from my.telegram.org.".into();
    }
    if up.contains("PHONE_CODE_INVALID") || up.contains("PHONE_CODE_EMPTY") {
        return "Wrong login code. Check the code in your Telegram app and try again.".into();
    }
    if up.contains("PHONE_CODE_EXPIRED") {
        return "This login code expired. Press Send login code to get a new one.".into();
    }
    if up.contains("PASSWORD_HASH_INVALID") {
        return "Wrong two-step password. Try again.".into();
    }
    if up.contains("SESSION_PASSWORD_NEEDED") {
        return "Telegram asks for your two-step verification password.".into();
    }
    if up.contains("FLOOD_WAIT") {
        let secs = up
            .split("FLOOD_WAIT_")
            .nth(1)
            .and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|s| s.parse::<u64>().ok());
        return match secs {
            Some(s) => format!("Telegram asked to wait {s} seconds. Try again after that."),
            None => "Telegram asked to wait a little. Try again soon.".into(),
        };
    }
    if up.contains("AUTH_RESTART") {
        return "Telegram asked to restart the login. Press the button again.".into();
    }
    if up.contains("UPDATE_APP_TO_LOGIN") {
        return "Telegram asks for an updated app to log in. Update RustDrive and try again.".into();
    }
    if up.contains("PHONE_PASSWORD_PROTECTED") {
        return "This phone is protected by a password. Sign in with the Telegram app first.".into();
    }
    if up.contains("AUTH_KEY_UNREGISTERED") || up.contains("SESSION_REVOKED") || up.contains("SESSION_EXPIRED") {
        return "The Telegram session expired. Sign in again.".into();
    }
    if up.contains("TIMEOUT") || up.contains("CONNECTION") || up.contains("IO") {
        return format!("Network problem. Check your internet connection and try again. ({e})");
    }
    format!("Telegram error: {e}")
}

pub fn peer_from_chat(chat: &ChatRef) -> Result<PeerRef, String> {
    match chat.kind.as_str() {
        "channel" => {
            let id: i64 = chat.id.clone().unwrap_or_default().parse().map_err(|_| "Invalid channel id".to_string())?;
            let hash: i64 = chat.hash.clone().unwrap_or_default().parse().map_err(|_| "Invalid channel hash".to_string())?;
            let pid = PeerId::channel(id).ok_or_else(|| "Channel id out of range".to_string())?;
            Ok(PeerRef { id: pid, auth: PeerAuth::from_hash(hash) })
        }
        "self" => Ok(PeerRef { id: PeerId::self_user(), auth: PeerAuth::default() }),
        "chat" => {
            let id: i64 = chat.id.clone().unwrap_or_default().parse().map_err(|_| "Invalid chat id".to_string())?;
            let pid = PeerId::chat(id).ok_or_else(|| "Chat id out of range".to_string())?;
            Ok(PeerRef { id: pid, auth: PeerAuth::default() })
        }
        _ => Err("Unsupported chat type".into()),
    }
}

fn peer_from_main(ch: &MainChannel) -> Result<PeerRef, String> {
    let id: i64 = ch.id.parse().map_err(|_| "Invalid saved channel id".to_string())?;
    let hash: i64 = ch.hash.parse().map_err(|_| "Invalid saved channel hash".to_string())?;
    let pid = PeerId::channel(id).ok_or_else(|| "Channel id out of range".to_string())?;
    Ok(PeerRef { id: pid, auth: PeerAuth::from_hash(hash) })
}

fn full_about(r: tl::enums::messages::ChatFull) -> String {
    match r {
        tl::enums::messages::ChatFull::Full(x) => match x.full_chat {
            tl::enums::ChatFull::ChannelFull(cf) => cf.about,
            tl::enums::ChatFull::Full(cf) => cf.about,
            _ => String::new(),
        },
    }
}

fn full_pinned(r: &tl::enums::messages::ChatFull) -> Option<i32> {
    match r {
        tl::enums::messages::ChatFull::Full(x) => match &x.full_chat {
            tl::enums::ChatFull::ChannelFull(cf) => cf.pinned_msg_id,
            _ => None,
        },
    }
}

fn updates_chats(u: &tl::enums::Updates) -> Vec<tl::enums::Chat> {
    match u {
        tl::enums::Updates::Updates(x) => x.chats.clone(),
        tl::enums::Updates::Combined(x) => x.chats.clone(),
        _ => vec![],
    }
}

fn make_qr(link: &str) -> Option<QrView> {
    let code = qrcode::QrCode::new(link.as_bytes()).ok()?;
    let size = code.width();
    let modules = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    Some(QrView { size, modules, link: link.to_string() })
}

// Telegram takes files in 512 KB parts. Sending 6 parts at the same time keeps the
// connection full, like Tele2Drive does. Small files are slower when sent one part at a time.
const UP_PART: usize = 512 * 1024;
const UP_WORKERS: usize = 6;
const UP_BIG: u64 = 10 * 1024 * 1024;

const MAX_FLOOD_WAIT_SECS: u64 = 300;
const MAX_FLOOD_RETRIES: u32 = 8;

fn flood_wait_secs(msg: &str) -> Option<u64> {
    let up = msg.to_uppercase();
    for tag in ["FLOOD_PREMIUM_WAIT_", "FLOOD_WAIT_", "SLOWMODE_WAIT_"] {
        if let Some(pos) = up.find(tag) {
            let start = pos + tag.len();
            let digits: String = up[start..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(secs) = digits.parse::<u64>() {
                return Some(secs);
            }
        }
    }
    None
}

fn is_transient_send_err(msg: &str) -> bool {
    let up = msg.to_uppercase();
    up.contains("TIMEOUT")
        || up.contains("TIMED OUT")
        || up.contains("CONNECTION")
        || up.contains("RESET")
        || up.contains("BROKEN PIPE")
        || up.contains("UNEXPECTED EOF")
        || up.contains("RPC_CALL_FAIL")
        || up.contains("MSG_WAIT_FAILED")
        || up.contains("INTERNAL")
        || up.contains("IO ERROR")
        || up.contains("IO(")
        || up.contains("STD::IO")
}

fn record_shared_cooldown(cd: &std::sync::Mutex<Option<Instant>>, secs: u64) {
    let until = Instant::now() + Duration::from_secs(secs);
    let mut guard = cd.lock().unwrap();
    if guard.map(|t| until > t).unwrap_or(true) {
        *guard = Some(until);
    }
}

async fn sleep_or_flag(stop: &std::sync::atomic::AtomicBool, dur: Duration) {
    use std::sync::atomic::Ordering;
    let end = Instant::now() + dur;
    while Instant::now() < end {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let rem = end.saturating_duration_since(Instant::now());
        tokio::time::sleep(rem.min(Duration::from_millis(200))).await;
    }
}

async fn wait_shared_cooldown(
    cd: &std::sync::Mutex<Option<Instant>>,
    stop: &std::sync::atomic::AtomicBool,
) {
    use std::sync::atomic::Ordering;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let until = *cd.lock().unwrap();
        let now = Instant::now();
        match until {
            Some(t) if t > now => {
                tokio::time::sleep((t - now).min(Duration::from_millis(250))).await;
            }
            _ => return,
        }
    }
}

/// Upload an in-memory buffer in parallel 512 KB parts.
async fn upload_bytes_parallel(
    client: &Client,
    data: Vec<u8>,
    name: &str,
    enc: Option<(Key, String)>,
) -> Result<Uploaded, String> {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let size = data.len() as u64;
    let file_id: i64 = (rand::random::<u64>() & 0x7FFF_FFFF_FFFF_FFFF).max(1) as i64;
    if size <= UP_PART as u64 {
        let mut buf = data;
        if let Some((k, iv)) = &enc {
            crypto::apply_ctr(k, iv, 0, &mut buf)?;
        }
        let mut attempt = 0u32;
        let mut flood_attempts = 0u32;
        loop {
            let res = client
                .invoke(&tl::functions::upload::SaveFilePart {
                    file_id,
                    file_part: 0,
                    bytes: buf.clone(),
                })
                .await
                .map_err(|e| e.to_string());
            match res {
                Ok(true) => break,
                Ok(false) => {
                    attempt += 1;
                    if attempt > 6 {
                        return Err("Telegram did not keep the file part".into());
                    }
                    tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
                }
                Err(e) => {
                    if let Some(wait) = flood_wait_secs(&e) {
                        if wait > MAX_FLOOD_WAIT_SECS {
                            return Err(format!("Telegram rate limit active ({wait}s). Pausing upload to protect your account."));
                        }
                        flood_attempts += 1;
                        if flood_attempts > MAX_FLOOD_RETRIES {
                            return Err("Telegram rate limit persisted after repeated waits. Pausing upload to protect your account.".into());
                        }
                        tokio::time::sleep(Duration::from_secs(wait.saturating_add(1))).await;
                    } else {
                        attempt += 1;
                        if attempt > 6 {
                            return Err(format!("Upload failed: {e}"));
                        }
                        tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
                    }
                }
            }
        }
        let raw = tl::enums::InputFile::File(tl::types::InputFile {
            id: file_id,
            parts: 1,
            name: name.to_string(),
            md5_checksum: String::new(),
        });
        return Ok(Uploaded::from_raw(raw));
    }

    let total_parts = ((size + UP_PART as u64 - 1) / UP_PART as u64).max(1) as i32;
    let big = size > UP_BIG;
    let data = Arc::new(data);
    let next = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let cooldown: Arc<std::sync::Mutex<Option<Instant>>> = Arc::new(std::sync::Mutex::new(None));
    let err: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let mut tasks = Vec::new();
    let workers = UP_WORKERS.min(total_parts.max(1) as usize);
    for _ in 0..workers {
        let client = client.clone();
        let data = data.clone();
        let next = next.clone();
        let stop = stop.clone();
        let cooldown = cooldown.clone();
        let err = err.clone();
        let enc = enc.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= total_parts as u64 {
                    return;
                }
                let offset = (i as usize) * UP_PART;
                let end = (offset + UP_PART).min(data.len());
                let mut buf = data[offset..end].to_vec();
                if let Some((k, iv)) = &enc {
                    if let Err(e) = crypto::apply_ctr(k, iv, offset as u64, &mut buf) {
                        stop.store(true, Ordering::SeqCst);
                        *err.lock().unwrap() = Some(e);
                        return;
                    }
                }
                let mut attempt = 0u32;
                let mut flood_attempts = 0u32;
                loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    wait_shared_cooldown(&cooldown, &stop).await;
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let res: Result<bool, String> = if big {
                        client
                            .invoke(&tl::functions::upload::SaveBigFilePart {
                                file_id,
                                file_part: i as i32,
                                file_total_parts: total_parts,
                                bytes: buf.clone(),
                            })
                            .await
                            .map_err(|e| e.to_string())
                    } else {
                        client
                            .invoke(&tl::functions::upload::SaveFilePart {
                                file_id,
                                file_part: i as i32,
                                bytes: buf.clone(),
                            })
                            .await
                            .map_err(|e| e.to_string())
                    };
                    match res {
                        Ok(true) => break,
                        Ok(false) => {
                            attempt += 1;
                            if attempt > 6 {
                                stop.store(true, Ordering::SeqCst);
                                *err.lock().unwrap() = Some("Telegram did not keep the file part".into());
                                return;
                            }
                            sleep_or_flag(&stop, Duration::from_secs(attempt as u64)).await;
                        }
                        Err(e) => {
                            if let Some(wait) = flood_wait_secs(&e) {
                                if wait > MAX_FLOOD_WAIT_SECS {
                                    stop.store(true, Ordering::SeqCst);
                                    *err.lock().unwrap() = Some(format!("Telegram rate limit active ({wait}s). Pausing upload to protect your account."));
                                    return;
                                }
                                flood_attempts += 1;
                                if flood_attempts > MAX_FLOOD_RETRIES {
                                    stop.store(true, Ordering::SeqCst);
                                    *err.lock().unwrap() = Some("Telegram rate limit persisted after repeated waits. Pausing upload to protect your account.".into());
                                    return;
                                }
                                record_shared_cooldown(&cooldown, wait.saturating_add(1));
                                wait_shared_cooldown(&cooldown, &stop).await;
                            } else {
                                attempt += 1;
                                if attempt > 6 {
                                    stop.store(true, Ordering::SeqCst);
                                    *err.lock().unwrap() = Some(format!("Upload failed: {e}"));
                                    return;
                                }
                                sleep_or_flag(&stop, Duration::from_secs(attempt as u64)).await;
                            }
                        }
                    }
                }
            }
        }));
    }
    for t in tasks {
        let _ = t.await;
    }
    if let Some(e) = err.lock().unwrap().take() {
        return Err(e);
    }
    let raw = if big {
        tl::enums::InputFile::Big(tl::types::InputFileBig {
            id: file_id,
            parts: total_parts,
            name: name.to_string(),
        })
    } else {
        tl::enums::InputFile::File(tl::types::InputFile {
            id: file_id,
            parts: total_parts,
            name: name.to_string(),
            md5_checksum: String::new(),
        })
    };
    Ok(Uploaded::from_raw(raw))
}

/// Upload a local file in parallel 512 KB parts. Returns the uploaded handle.
/// With `live`, the file is still being written by the WebDAV reader: workers wait for
/// each 512 KB part to arrive and report how much Telegram has taken.
async fn upload_parallel(
    client: &Client,
    file: &std::fs::File,
    size: u64,
    name: &str,
    enc: Option<(Key, String)>,
    live: Option<Arc<crate::app::LiveProgress>>,
) -> Result<Uploaded, String> {
    use std::os::windows::fs::FileExt;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    let total_parts = ((size + UP_PART as u64 - 1) / UP_PART as u64).max(1) as i32;
    let big = size > UP_BIG;
    let file_id: i64 = (rand::random::<u64>() & 0x7FFF_FFFF_FFFF_FFFF).max(1) as i64;
    let next = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let cooldown: Arc<std::sync::Mutex<Option<Instant>>> = Arc::new(std::sync::Mutex::new(None));
    let err: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
    let mut tasks = Vec::new();
    let workers = UP_WORKERS.min(total_parts.max(1) as usize);
    for _ in 0..workers {
        let client = client.clone();
        let f = file.try_clone().map_err(|e| format!("open error: {e}"))?;
        let next = next.clone();
        let stop = stop.clone();
        let cooldown = cooldown.clone();
        let err = err.clone();
        let enc = enc.clone();
        let live = live.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= total_parts as u64 {
                    return;
                }
                let offset = i * UP_PART as u64;
                let len = ((size - offset) as usize).min(UP_PART);
                if let Some(lv) = &live {
                    let mut rx_in = lv.tx_in.subscribe();
                    let need = offset + len as u64;
                    loop {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        if *rx_in.borrow_and_update() >= need {
                            break;
                        }
                        if lv.failed.load(Ordering::SeqCst) {
                            stop.store(true, Ordering::SeqCst);
                            *err.lock().unwrap() = Some("upload interrupted".into());
                            return;
                        }
                        if lv.done.load(Ordering::SeqCst) {
                            // finish_reading publishes the final amount before (and
                            // after) `done`; re-check it so the last part is not
                            // mistaken for a truncated copy.
                            if *rx_in.borrow_and_update() >= need {
                                break;
                            }
                            stop.store(true, Ordering::SeqCst);
                            *err.lock().unwrap() = Some("upload interrupted: the copy stopped early".into());
                            return;
                        }
                        match tokio::time::timeout(Duration::from_millis(250), rx_in.changed()).await {
                            Ok(Ok(())) => {}
                            Ok(Err(_)) => {
                                stop.store(true, Ordering::SeqCst);
                                *err.lock().unwrap() = Some("upload interrupted".into());
                                return;
                            }
                            Err(_) => continue,
                        }
                    }
                }
                let mut buf = vec![0u8; len];
                let mut got = 0usize;
                while got < len {
                    match f.seek_read(&mut buf[got..], offset + got as u64) {
                        Ok(0) => break,
                        Ok(n) => got += n,
                        Err(e) => {
                            stop.store(true, Ordering::SeqCst);
                            *err.lock().unwrap() = Some(format!("read error: {e}"));
                            return;
                        }
                    }
                }
                if got < len {
                    stop.store(true, Ordering::SeqCst);
                    *err.lock().unwrap() = Some("file is shorter than expected".into());
                    return;
                }
                if let Some((k, iv)) = &enc {
                    if let Err(e) = crypto::apply_ctr(k, iv, offset, &mut buf) {
                        stop.store(true, Ordering::SeqCst);
                        *err.lock().unwrap() = Some(e);
                        return;
                    }
                }
                let mut attempt = 0u32;
                let mut flood_attempts = 0u32;
                loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    wait_shared_cooldown(&cooldown, &stop).await;
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let res: Result<bool, String> = if big {
                        client
                            .invoke(&tl::functions::upload::SaveBigFilePart {
                                file_id,
                                file_part: i as i32,
                                file_total_parts: total_parts,
                                bytes: buf.clone(),
                            })
                            .await
                            .map_err(|e| e.to_string())
                    } else {
                        client
                            .invoke(&tl::functions::upload::SaveFilePart {
                                file_id,
                                file_part: i as i32,
                                bytes: buf.clone(),
                            })
                            .await
                            .map_err(|e| e.to_string())
                    };
                    match res {
                        Ok(true) => {
                            if let Some(lv) = &live {
                                let up = lv.uploaded.fetch_add(len as u64, Ordering::SeqCst) + len as u64;
                                lv.tx_out.send_replace(up);
                            }
                            break;
                        }
                        Ok(false) => {
                            attempt += 1;
                            if attempt > 6 {
                                stop.store(true, Ordering::SeqCst);
                                *err.lock().unwrap() = Some("Telegram did not keep the file part".into());
                                return;
                            }
                            sleep_or_flag(&stop, Duration::from_secs(attempt as u64)).await;
                        }
                        Err(e) => {
                            if let Some(wait) = flood_wait_secs(&e) {
                                if wait > MAX_FLOOD_WAIT_SECS {
                                    stop.store(true, Ordering::SeqCst);
                                    *err.lock().unwrap() = Some(format!("Telegram rate limit active ({wait}s). Pausing upload to protect your account."));
                                    return;
                                }
                                flood_attempts += 1;
                                if flood_attempts > MAX_FLOOD_RETRIES {
                                    stop.store(true, Ordering::SeqCst);
                                    *err.lock().unwrap() = Some("Telegram rate limit persisted after repeated waits. Pausing upload to protect your account.".into());
                                    return;
                                }
                                record_shared_cooldown(&cooldown, wait.saturating_add(1));
                                wait_shared_cooldown(&cooldown, &stop).await;
                            } else {
                                attempt += 1;
                                if attempt > 6 {
                                    stop.store(true, Ordering::SeqCst);
                                    *err.lock().unwrap() = Some(format!("Upload failed: {e}"));
                                    return;
                                }
                                sleep_or_flag(&stop, Duration::from_secs(attempt as u64)).await;
                            }
                        }
                    }
                }
            }
        }));
    }
    for t in tasks {
        let _ = t.await;
    }
    if let Some(e) = err.lock().unwrap().take() {
        if let Some(lv) = &live {
            lv.up_failed.store(true, Ordering::SeqCst);
            lv.tx_out.send_replace(lv.uploaded.load(Ordering::SeqCst));
        }
        return Err(e);
    }
    let raw = if big {
        tl::enums::InputFile::Big(tl::types::InputFileBig {
            id: file_id,
            parts: total_parts,
            name: name.to_string(),
        })
    } else {
        tl::enums::InputFile::File(tl::types::InputFile {
            id: file_id,
            parts: total_parts,
            name: name.to_string(),
            md5_checksum: String::new(),
        })
    };
    Ok(Uploaded::from_raw(raw))
}

// Downloads use 512 KB chunks (the largest Telegram accepts here). The number of
// streams grows while speed keeps rising, and all streams pause together when Telegram
// asks to wait. A slow line and a fast line both work without any setting.
const DL_CHUNK: usize = 512 * 1024;
const DL_START_WORKERS: usize = 6;
const DL_MAX_WORKERS: usize = 32;

struct DlShared {
    client: Client,
    media: Media,
    location: tl::enums::InputFileLocation,
    dc: std::sync::atomic::AtomicI32,
    auth_ready: std::sync::atomic::AtomicBool,
    auth_lock: tokio::sync::Mutex<()>,
    cooldown: std::sync::Mutex<Option<Instant>>,
    /// Absolute byte offset in the Telegram file where this download starts.
    base_offset: u64,
    /// Number of bytes to download (from base_offset).
    size: u64,
    dest: PathBuf,
    total_chunks: usize,
    next_chunk: std::sync::atomic::AtomicUsize,
    target: std::sync::atomic::AtomicUsize,
    alive: std::sync::atomic::AtomicUsize,
    done_chunks: std::sync::atomic::AtomicUsize,
    bytes: std::sync::atomic::AtomicU64,
    floods: std::sync::atomic::AtomicU64,
    stop: std::sync::atomic::AtomicBool,
    err: std::sync::Mutex<Option<String>>,
}

fn spawn_dl_worker(sh: &Arc<DlShared>) -> tokio::task::JoinHandle<()> {
    use std::sync::atomic::Ordering;
    sh.alive.fetch_add(1, Ordering::SeqCst);
    let sh2 = sh.clone();
    tokio::spawn(async move {
        dl_worker(sh2.clone()).await;
        sh2.alive.fetch_sub(1, Ordering::SeqCst);
    })
}

async fn sleep_or_stop(sh: &DlShared, secs: u64) {
    use std::sync::atomic::Ordering;
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// All streams wait for the same cooldown after Telegram sends FLOOD_WAIT.
async fn wait_cooldown(sh: &DlShared) {
    use std::sync::atomic::Ordering;
    loop {
        let until = *sh.cooldown.lock().unwrap();
        let now = Instant::now();
        match until {
            Some(t) if t > now => {
                if sh.stop.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep((t - now).min(Duration::from_millis(250))).await;
            }
            _ => return,
        }
    }
}

/// Align `offset` and `limit` for Telegram `upload.getFile` so it never crosses a 1 MB boundary
/// and always satisfies 4 KB alignment and power-of-2 chunk rules (avoiding `LIMIT_INVALID`).
fn dl_aligned_step(off: u64) -> (u64, usize) {
    let aligned_off = (off / 4096) * 4096;
    let rem_in_mb = (1_048_576 - (aligned_off % 1_048_576)) as usize;
    let mut limit = DL_CHUNK;
    while limit > 4096 && limit > rem_in_mb {
        limit /= 2;
    }
    (aligned_off, limit.max(4096))
}

async fn dl_worker(sh: Arc<DlShared>) {
    use std::os::windows::fs::FileExt;
    use std::sync::atomic::Ordering;
    let Ok(file) = std::fs::OpenOptions::new().write(true).open(&sh.dest) else {
        sh.err.lock().unwrap().get_or_insert_with(|| "cache file can not be opened".to_string());
        sh.stop.store(true, Ordering::SeqCst);
        return;
    };
    loop {
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        let i = sh.next_chunk.fetch_add(1, Ordering::SeqCst);
        if i >= sh.total_chunks {
            return;
        }
        let offset = (i * DL_CHUNK) as u64;
        let want = ((sh.size - offset) as usize).min(DL_CHUNK);
        let mut attempt = 0u32;
        let mut got: Vec<u8> = Vec::with_capacity(want);
        // Fill the whole chunk. Telegram can return less than asked; ask again for the rest.
        while got.len() < want {
            if sh.stop.load(Ordering::SeqCst) {
                return;
            }
            wait_cooldown(&sh).await;
            if sh.stop.load(Ordering::SeqCst) {
                return;
            }
            let off = sh.base_offset + offset + got.len() as u64;
            let (req_off, limit) = dl_aligned_step(off);
            let skip = (off - req_off) as usize;
            let req = tl::functions::upload::GetFile {
                precise: true,
                cdn_supported: false,
                location: sh.location.clone(),
                offset: req_off as i64,
                limit: limit as i32,
            };
            let dc = sh.dc.load(Ordering::SeqCst);
            match sh.client.invoke_in_dc(dc, &req).await {
                Ok(tl::enums::upload::File::File(f)) => {
                    if f.bytes.len() <= skip {
                        sh.err.lock().unwrap().get_or_insert_with(|| "Download stopped early".to_string());
                        sh.stop.store(true, Ordering::SeqCst);
                        return;
                    }
                    got.extend_from_slice(&f.bytes[skip..]);
                    attempt = 0;
                }
                Ok(tl::enums::upload::File::CdnRedirect(_)) => {
                    sh.err.lock().unwrap().get_or_insert_with(|| "Download failed: server asked for CDN".to_string());
                    sh.stop.store(true, Ordering::SeqCst);
                    return;
                }
                Err(grammers_client::InvocationError::Rpc(err)) if &err.name == "AUTH_KEY_UNREGISTERED" => {
                    // Let grammers copy the login key to the file's data center once.
                    let _g = sh.auth_lock.lock().await;
                    if !sh.auth_ready.load(Ordering::SeqCst) {
                        let mut it = sh.client.iter_download(&sh.media);
                        match it.next().await {
                            Ok(_) => { sh.auth_ready.store(true, Ordering::SeqCst); }
                            Err(e) => {
                                sh.err.lock().unwrap().get_or_insert_with(|| format!("Download failed: {e}"));
                                sh.stop.store(true, Ordering::SeqCst);
                                return;
                            }
                        }
                    }
                }
                Err(grammers_client::InvocationError::Rpc(err)) if err.code == 303 => {
                    if let Some(new_dc) = err.value {
                        sh.dc.store(new_dc as i32, Ordering::SeqCst);
                        sh.auth_ready.store(false, Ordering::SeqCst);
                    }
                }
                Err(e) => {
                    let es = e.to_string();
                    let parsed_flood = flood_wait_secs(&es);
                    if parsed_flood.is_some() || es.to_uppercase().contains("FLOOD_WAIT") {
                        if let Some(secs) = parsed_flood {
                            if secs > MAX_FLOOD_WAIT_SECS {
                                sh.err.lock().unwrap().get_or_insert_with(|| {
                                    format!("Telegram rate limit active ({secs}s). Pausing download to protect your account.")
                                });
                                sh.stop.store(true, Ordering::SeqCst);
                                return;
                            }
                        }
                        if sh.floods.fetch_add(1, Ordering::SeqCst) > 60 {
                            sh.err.lock().unwrap().get_or_insert_with(|| format!("Download failed: {es}"));
                            sh.stop.store(true, Ordering::SeqCst);
                            return;
                        }
                        let secs = parsed_flood.map(|s| s.saturating_add(1)).unwrap_or(2);
                        record_shared_cooldown(&sh.cooldown, secs);
                        wait_cooldown(&sh).await;
                    } else {
                        attempt += 1;
                        if attempt > 12 {
                            sh.err.lock().unwrap().get_or_insert_with(|| format!("Download failed: {es}"));
                            sh.stop.store(true, Ordering::SeqCst);
                            return;
                        }
                        sleep_or_stop(&sh, std::cmp::min(attempt as u64, 4)).await;
                    }
                }
            }
        }
        // Write only the bytes that fit in the file. The last chunk can be shorter.
        let data = &got[..got.len().min(want)];
        let mut written = 0usize;
        while written < data.len() {
            match file.seek_write(&data[written..], offset + written as u64) {
                Ok(0) => break,
                Ok(n) => written += n,
                Err(e) => {
                    sh.err.lock().unwrap().get_or_insert_with(|| format!("cache write error: {e}"));
                    sh.stop.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
        sh.bytes.fetch_add(written as u64, Ordering::Relaxed);
        sh.done_chunks.fetch_add(1, Ordering::SeqCst);
    }
}

/// Download `media` into `dest` with an adaptive number of parallel streams.
async fn download_parallel(client: &Client, media: &Media, size: u64, dest: &Path) -> Result<(), String> {
    download_parallel_range(client, media, 0, size, dest).await
}

/// Download `len` bytes starting at `base_offset` of `media` into `dest`.
async fn download_parallel_range(client: &Client, media: &Media, base_offset: u64, len: u64, dest: &Path) -> Result<(), String> {
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    let total_chunks = ((len as usize + DL_CHUNK - 1) / DL_CHUNK).max(1);
    {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(dest)
            .map_err(|e| format!("cache error: {e}"))?;
        f.set_len(len).map_err(|e| format!("cache error: {e}"))?;
    }
    let location = media.to_raw_input_location().ok_or_else(|| "Download failed: media not downloadable".to_string())?;
    let dc_id = media.dc_id().ok_or_else(|| "Download failed: unknown data center".to_string())?;
    let sh = Arc::new(DlShared {
        client: client.clone(),
        media: media.clone(),
        location,
        dc: std::sync::atomic::AtomicI32::new(dc_id),
        auth_ready: AtomicBool::new(false),
        auth_lock: tokio::sync::Mutex::new(()),
        cooldown: std::sync::Mutex::new(None),
        base_offset,
        size: len,
        dest: dest.to_path_buf(),
        total_chunks,
        next_chunk: AtomicUsize::new(0),
        target: AtomicUsize::new(DL_START_WORKERS.min(total_chunks)),
        alive: AtomicUsize::new(0),
        done_chunks: AtomicUsize::new(0),
        bytes: AtomicU64::new(0),
        floods: AtomicU64::new(0),
        stop: AtomicBool::new(false),
        err: std::sync::Mutex::new(None),
    });
    let start = sh.target.load(Ordering::SeqCst);
    let mut handles = Vec::new();
    for _ in 0..start {
        handles.push(spawn_dl_worker(&sh));
    }
    let window = Duration::from_millis(350);
    let mut last_bytes = 0u64;
    let mut best = 0f64;
    let mut last_floods = 0u64;
    let mut last_t = Instant::now();
    while !sh.stop.load(Ordering::SeqCst) && sh.done_chunks.load(Ordering::SeqCst) < total_chunks {
        tokio::time::sleep(window).await;
        if sh.stop.load(Ordering::SeqCst) || sh.done_chunks.load(Ordering::SeqCst) >= total_chunks {
            break;
        }
        let now_bytes = sh.bytes.load(Ordering::Relaxed);
        let elapsed = last_t.elapsed().as_secs_f64().max(0.001);
        let speed = (now_bytes.saturating_sub(last_bytes)) as f64 / elapsed;
        let fl = sh.floods.load(Ordering::SeqCst);
        if fl != last_floods {
            // The streams paused together for the flood wait. Measure again after it.
            last_floods = fl;
            best = 0.0;
        } else if speed > 1000.0 {
            let t = sh.target.load(Ordering::SeqCst);
            if t < DL_MAX_WORKERS && speed > best * 1.05 {
                // Still getting faster: add more streams.
                best = speed;
                let nt = std::cmp::min(DL_MAX_WORKERS, t + std::cmp::max(t / 3, 2));
                sh.target.store(nt, Ordering::SeqCst);
                let alive = sh.alive.load(Ordering::SeqCst);
                for _ in alive..nt {
                    handles.push(spawn_dl_worker(&sh));
                }
            } else if speed > best {
                best = speed;
            }
        }
        last_bytes = now_bytes;
        last_t = Instant::now();
    }
    for h in handles {
        let _ = h.await;
    }
    if let Some(e) = sh.err.lock().unwrap().take() {
        return Err(e);
    }
    if sh.done_chunks.load(Ordering::SeqCst) < total_chunks {
        return Err("Download stopped early".into());
    }
    Ok(())
}

struct BackupTimes {
    dirty_since: Option<Instant>,
    last_backup_at: Option<Instant>,
}

struct SyncTimes {
    last_auto_sync: Option<Instant>,
    last_folders: Option<Instant>,
}

struct TransferCtx {
    shared: Arc<Shared>,
    upload_sem: Arc<Semaphore>,
    download_sem: Arc<Semaphore>,
    folder_chan_lock: Arc<AsyncMutex<()>>,
    dl_inflight: Arc<AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    backup_lock: Arc<AsyncMutex<()>>,
    sync_lock: Arc<AsyncMutex<()>>,
    backup_times: std::sync::Mutex<BackupTimes>,
    sync_times: std::sync::Mutex<SyncTimes>,
}

impl TransferCtx {
    fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            upload_sem: Arc::new(Semaphore::new(6)),
            download_sem: Arc::new(Semaphore::new(4)),
            folder_chan_lock: Arc::new(AsyncMutex::new(())),
            dl_inflight: Arc::new(AsyncMutex::new(HashMap::new())),
            backup_lock: Arc::new(AsyncMutex::new(())),
            sync_lock: Arc::new(AsyncMutex::new(())),
            backup_times: std::sync::Mutex::new(BackupTimes { dirty_since: None, last_backup_at: None }),
            sync_times: std::sync::Mutex::new(SyncTimes { last_auto_sync: None, last_folders: None }),
        }
    }

    fn main_peer(&self) -> Result<PeerRef, String> {
        let cfg = self.shared.cfg.lock().unwrap();
        let ch = cfg.channel.as_ref().ok_or_else(|| "Main channel is not ready".to_string())?;
        peer_from_main(ch)
    }

    fn cache_path(&self, part: &Part) -> PathBuf {
        let tag = tag_parte(part).replace(':', "_");
        self.shared.dir.join("cache").join(format!("{tag}_{}.bin", part.size))
    }

    fn write_base(&self, json: &Value) {
        if let Ok(bytes) = serde_json::to_vec(json) {
            let _ = std::fs::write(self.shared.dir.join("indice-base.json"), bytes);
        }
    }
}

pub struct Worker {
    ctx: Arc<TransferCtx>,
    shared: Arc<Shared>,
    rx: UnboundedReceiver<Command>,
    client: Option<Client>,
    session: Option<Arc<JsonSession>>,
    session_file: PathBuf,
    login_token: Option<LoginToken>,
    password_token: Option<PasswordToken>,
    qr_next: Option<Instant>,
    backup_due: Option<Instant>,
    api_ready_for: Option<i64>,
    retry_due: Option<Instant>,
    sync_due: Option<Instant>,
    tick_due: Option<Instant>,
    retry_first: Instant,
}

impl Worker {
    pub fn new(shared: Arc<Shared>, rx: UnboundedReceiver<Command>) -> Self {
        let session_file = shared.dir.join("session.dat");
        let ctx = Arc::new(TransferCtx::new(shared.clone()));
        Worker {
            ctx,
            shared,
            rx,
            client: None,
            session: None,
            session_file,
            login_token: None,
            password_token: None,
            qr_next: None,
            backup_due: None,
            api_ready_for: None,
            retry_due: None,
            sync_due: None,
            tick_due: None,
            retry_first: Instant::now(),
        }
    }

    /// Debounce index backups: 20s after the last change, at most every 30s, and
    /// flush at least every 2 minutes while changes keep coming.
    fn schedule_backup(&mut self) {
        let now = Instant::now();
        let mut bt = self.ctx.backup_times.lock().unwrap();
        if bt.dirty_since.is_none() {
            bt.dirty_since = Some(now);
        }
        let mut due = now + Duration::from_secs(20);
        if let Some(first) = bt.dirty_since {
            let max_due = first + Duration::from_secs(120);
            if due > max_due {
                due = max_due;
            }
        }
        if let Some(last) = bt.last_backup_at {
            let min_due = last + Duration::from_secs(30);
            if due < min_due {
                due = min_due;
            }
        }
        self.backup_due = Some(due);
    }

    fn creds(&self) -> Option<(i64, String)> {
        let c = self.shared.cfg.lock().unwrap();
        match (c.api_id, c.api_hash.trim().to_string()) {
            (Some(id), hash) if id > 0 && !hash.is_empty() => Some((id, hash)),
            _ => None,
        }
    }

    /// Baseline index JSON: the last remote backup merged into this PC (indice-base.json).
    fn read_base(&self) -> Option<Value> {
        let raw = std::fs::read(self.shared.dir.join("indice-base.json")).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    fn write_base(&self, json: &Value) {
        self.ctx.write_base(json);
    }

    fn init_client(&mut self, api_id: i64) -> Result<(), String> {
        if self.api_ready_for == Some(api_id) && self.client.is_some() {
            return Ok(());
        }
        let session = Arc::new(JsonSession::load(&self.session_file));
        let SenderPool { runner, updates, handle } = SenderPool::new(session.clone(), api_id as i32);
        let client = Client::new(handle);
        tokio::spawn(runner.run());
        drop(updates);
        self.session = Some(session);
        self.client = Some(client);
        self.api_ready_for = Some(api_id);
        Ok(())
    }

    pub async fn run(mut self) {
        // Try to resume an existing session.
        self.retry_first = Instant::now();
        if self.creds().is_some() && crate::config::has_session(&self.shared.dir) {
            if let Err(e) = self.try_resume().await {
                self.shared.log(format!("Could not resume session: {e} - retrying in the background"));
                self.schedule_retry();
            }
        } else {
            self.shared.set_status("Sign in with Telegram to continue");
        }
        loop {
            let qr_deadline = self.qr_next.map(tokio::time::Instant::from_std);
            let retry_deadline = self.retry_due.map(tokio::time::Instant::from_std);
            let sync_deadline = self.sync_due.map(tokio::time::Instant::from_std);
            tokio::select! {
                // I/O commands (uploads, downloads) always come before background work.
                biased;
                cmd = self.rx.recv() => {
                    match cmd {
                        Some(c) => self.handle(c).await,
                        None => break,
                    }
                }
                _ = async {
                    match qr_deadline { Some(d) => tokio::time::sleep_until(d).await, None => std::future::pending::<()>().await }
                }, if qr_deadline.is_some() => {
                    self.qr_tick().await;
                }
                _ = async {
                    match retry_deadline { Some(d) => tokio::time::sleep_until(d).await, None => std::future::pending::<()>().await }
                }, if retry_deadline.is_some() => {
                    self.retry_tick().await;
                }
                _ = async {
                    match sync_deadline { Some(d) => tokio::time::sleep_until(d).await, None => std::future::pending::<()>().await }
                }, if sync_deadline.is_some() => {
                    self.sync_due = None;
                    if let Some(client) = self.client.clone() {
                        let ctx = self.ctx.clone();
                        tokio::spawn(async move {
                            let _g = ctx.sync_lock.lock().await;
                            folders_cycle_ctx(&ctx, &client).await;
                        });
                    }
                }
                _ = async {
                    match self.tick_due.map(tokio::time::Instant::from_std) {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending::<()>().await,
                    }
                }, if self.tick_due.is_some() => {
                    self.tick().await;
                }
                _ = async {
                    match self.backup_due.map(tokio::time::Instant::from_std) {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending::<()>().await,
                    }
                }, if self.backup_due.is_some() => {
                    self.backup_due = None;
                    if let Some(client) = self.client.clone() {
                        let ctx = self.ctx.clone();
                        tokio::spawn(async move {
                            if let Err(e) = backup_now_ctx(&ctx, &client).await {
                                ctx.shared.log(format!("Index backup failed: {e}"));
                            }
                        });
                    }
                }
            }
        }
    }

    fn logged_in(&self) -> bool {
        self.shared.ui.lock().map(|u| u.logged_in).unwrap_or(false)
    }

    /// Schedule a background reconnect attempt: 10s, 20s, 40s ... up to 2 minutes.
    fn schedule_retry(&mut self) {
        let now = Instant::now();
        let tries = ((now - self.retry_first).as_secs_f64() / 10.0) as u32 + 1;
        let secs = (10u64 << tries.min(4)).min(120);
        self.retry_due = Some(now + Duration::from_secs(secs));
    }

    /// Retry resuming the saved session while the network/Telegram was unreachable.
    async fn retry_tick(&mut self) {
        self.retry_due = None;
        if self.logged_in() || self.creds().is_none() {
            return;
        }
        self.shared.set_status("Reconnecting to Telegram...");
        match self.try_resume().await {
            Ok(()) => {
                if self.logged_in() {
                    self.shared.log("Reconnected to Telegram.");
                } else {
                    self.schedule_retry();
                }
            }
            Err(e) => {
                self.shared.log(format!("Still offline ({e}); retrying in the background"));
                self.schedule_retry();
            }
        }
    }

    async fn try_resume(&mut self) -> Result<(), String> {
        let (api_id, _) = self.creds().ok_or("no api credentials")?;
        self.init_client(api_id)?;
        let client = self.client.clone().unwrap();
        match client.is_authorized().await {
            Ok(true) => self.finish_login().await?,
            _ => {
                self.shared.set_status("Sign in with Telegram to continue");
            }
        }
        Ok(())
    }

    /// Called after a successful login: load account, ensure channel, restore index backup.
    async fn finish_login(&mut self) -> Result<(), String> {
        let client = self.client.clone().ok_or("Client not connected")?;
        let me = client.get_me().await.map_err(|e| format!("get_me failed: {e}"))?;
        let name = {
            let u = &me;
            let mut n = u.first_name().unwrap_or("").to_string();
            if let Some(last) = u.last_name() {
                if !last.is_empty() {
                    n.push(' ');
                    n.push_str(last);
                }
            }
            if let Some(un) = u.username() {
                n.push_str(&format!(" (@{un})"));
            }
            if n.trim().is_empty() { "Telegram account".into() } else { n }
        };
        self.shared.ui.lock().unwrap().account = name.clone();
        self.shared.log(format!("Signed in as {name}"));

        // Drop folder-channel entries that point to files (old bug: one channel per root file).
        {
            let mut idx = self.shared.index.lock().unwrap();
            if idx.prune_pastas() > 0 {
                let _ = idx.save(&self.shared.index_path());
                self.shared.log("Removed old folder-channel links that pointed to files.");
            }
        }

        // Ensure the main storage channel.
        let saved = self.shared.cfg.lock().unwrap().channel.clone();
        let ch = self.ensure_channel(&client, saved).await?;
        self.shared.cfg.lock().unwrap().channel = Some(ch.clone());
        self.shared.save_cfg();
        self.shared.log(format!("Storage channel: {}", ch.title));

        // Load the index backup: restore on a new PC, or merge with this PC's index (3-way).
        if let Ok(peer) = peer_from_main(&ch) {
            match self.find_latest_index(&client, peer).await {
                Ok(Some((msg_id, data))) => {
                    let has_local = self.shared.index.lock().unwrap().nodes.len() > 1;
                    let last_backup = self.shared.cfg.lock().unwrap().last_backup_msg_id;
                    let mut applied = false;
                    if !has_local {
                        let new_idx = IndexStore::from_json(&data);
                        *self.shared.index.lock().unwrap() = new_idx;
                        self.write_base(&data);
                        self.shared.cfg.lock().unwrap().last_backup_msg_id = Some(msg_id);
                        self.shared.save_cfg();
                        self.shared.log(format!("Index restored from channel backup (message {msg_id})."));
                        applied = true;
                    } else if last_backup.map(|last| msg_id > last).unwrap_or(true) {
                        let base = self.read_base();
                        let local_json = self.shared.index.lock().unwrap().to_json();
                        let (merged, igual) = crate::sync::mesclar_indices(base.as_ref(), &local_json, &data);
                        let new_idx = IndexStore::from_json(&merged);
                        *self.shared.index.lock().unwrap() = new_idx;
                        self.write_base(&data);
                        self.shared.cfg.lock().unwrap().last_backup_msg_id = Some(msg_id);
                        self.shared.save_cfg();
                        self.shared.log(format!("Changes from another computer merged (backup message {msg_id})."));
                        if !igual {
                            self.shared.touch_index();
                        }
                        applied = true;
                    }
                    if applied {
                        self.shared.save_index();
                        let has_vault = self.shared.index.lock().unwrap().meta.get("cifra").is_some();
                        if has_vault && self.shared.key().is_none() {
                            self.shared.log("This drive is encrypted: enter the encryption password and press Unlock.");
                        }
                    }
                    let sh = self.shared.clone();
                    let moved = {
                        let mut idx = self.shared.index.lock().unwrap();
                        crate::sync::migrar_categorias(&mut idx, &|m| sh.log(m))
                    };
                    if moved > 0 {
                        self.shared.save_index();
                        self.shared.touch_index();
                    }
                }
                Ok(None) => {}
                Err(e) => self.shared.log(format!("Could not read index backup: {e}")),
            }
        }

        self.repair_file_channels(&client).await;
        let main_opt = self.shared.cfg.lock().unwrap().channel.clone();
        if let Some(main) = main_opt {
            self.cleanup_legacy_channels(&client, &main).await;
        }

        if let Some(s) = &self.session {
            s.persist();
        }
        {
            let mut u = self.shared.ui.lock().unwrap();
            u.logged_in = true;
            u.qr_active = false;
            u.waiting_code = false;
            u.waiting_password = false;
            u.status = "Connected to Telegram".into();
            u.error.clear();
            u.chats_loaded = false;
        }
        self.shared.chats.lock().unwrap().clear();
        *self.shared.qr.lock().unwrap() = None;
        self.qr_next = None;
        self.login_token = None;
        self.password_token = None;
        self.retry_due = None;
        // Pull any private channels created on the phone into the drive.
        self.sync_due = Some(Instant::now() + Duration::from_secs(6));
        self.tick_due = Some(Instant::now() + Duration::from_secs(25));
        {
            let mut st = self.ctx.sync_times.lock().unwrap();
            st.last_auto_sync = None;
            st.last_folders = None;
        }
        // Auto-mount in the background so --tray startup mounts without needing the GUI window.
        let (auto_mount, letter) = {
            let c = self.shared.cfg.lock().unwrap();
            (
                c.auto_mount,
                c.letter.chars().next().map(|ch| ch.to_ascii_uppercase()).unwrap_or('T'),
            )
        };
        if auto_mount && !self.shared.is_mounting() {
            let sh = self.shared.clone();
            std::thread::spawn(move || {
                for _ in 0..100 {
                    if sh.port() != 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if sh.port() != 0 && !sh.ui.lock().map(|u| u.mounted).unwrap_or(false) && !sh.is_mounting() {
                    if !crate::native::drive_exists(letter) || crate::drive::is_stale_webdav(letter) {
                        let _ = crate::drive::mount(&sh, letter);
                    }
                }
            });
        }
        Ok(())
    }

    async fn ensure_channel(&self, client: &Client, saved: Option<MainChannel>) -> Result<MainChannel, String> {
        // Use the saved channel when reachable, and rename legacy titles ("WebishouDrive" / "Tele2Drive") -> "RustDrive".
        if let Some(mut ch) = saved {
            if let Ok(peer) = peer_from_main(&ch) {
                let ic: tl::enums::InputChannel = peer.into();
                if let Ok(full) = client
                    .invoke(&tl::functions::channels::GetFullChannel { channel: ic.clone() })
                    .await
                {
                    let about = full_about(full);
                    if ALT_MAIN_TITLES.contains(&ch.title.as_str()) && (about.contains(MAIN_MARK) || about.contains(OLD_MARK)) {
                        if client
                            .invoke(&tl::functions::channels::EditTitle { channel: ic, title: MAIN_TITLE.to_string() })
                            .await
                            .is_ok()
                        {
                            ch.title = MAIN_TITLE.to_string();
                            self.shared.log("Renamed storage channel to RustDrive.");
                        }
                    }
                    return Ok(ch);
                }
                self.shared.log("Saved channel is no longer reachable, searching dialogs...");
            }
        }
        // Find an existing RustDrive / WebishouDrive / Tele2Drive storage channel.
        let mut candidates: Vec<(MainChannel, PeerRef)> = Vec::new();
        let mut dialogs = client.iter_dialogs();
        while let Ok(Some(d)) = dialogs.next().await {
            if let grammers_client::peer::Peer::Channel(ch) = &d.peer {
                let raw = &ch.raw;
                if raw.creator && raw.broadcast && (raw.title == MAIN_TITLE || ALT_MAIN_TITLES.contains(&raw.title.as_str())) {
                    if let Some(pid) = PeerId::channel(raw.id) {
                        let peer = PeerRef { id: pid, auth: PeerAuth::from_hash(raw.access_hash.unwrap_or(0)) };
                        let ic: tl::enums::InputChannel = peer.into();
                        if let Ok(full) = client
                            .invoke(&tl::functions::channels::GetFullChannel { channel: ic })
                            .await
                        {
                            let about = full_about(full);
                            if about.contains(MAIN_MARK) || about.contains(OLD_MARK) {
                                candidates.push((
                                    MainChannel {
                                        id: raw.id.to_string(),
                                        hash: raw.access_hash.unwrap_or(0).to_string(),
                                        title: raw.title.clone(),
                                    },
                                    peer,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if !candidates.is_empty() {
            // Prefer a channel that already holds an index backup, then prefer MAIN_TITLE.
            let mut chosen_idx = 0usize;
            for (idx, (_, peer)) in candidates.iter().enumerate() {
                if let Ok(Some(_)) = self.find_latest_index(client, *peer).await {
                    chosen_idx = idx;
                    break;
                }
                if candidates[idx].0.title == MAIN_TITLE && candidates[chosen_idx].0.title != MAIN_TITLE {
                    chosen_idx = idx;
                }
            }
            let (mut chosen, peer) = candidates.swap_remove(chosen_idx);
            if ALT_MAIN_TITLES.contains(&chosen.title.as_str()) {
                let ic: tl::enums::InputChannel = peer.into();
                if client
                    .invoke(&tl::functions::channels::EditTitle { channel: ic, title: MAIN_TITLE.to_string() })
                    .await
                    .is_ok()
                {
                    chosen.title = MAIN_TITLE.to_string();
                }
            }
            return Ok(chosen);
        }
        let res = client
            .invoke(&tl::functions::channels::CreateChannel {
                broadcast: true,
                megagroup: false,
                for_import: false,
                forum: false,
                title: MAIN_TITLE.to_string(),
                about: md(MAIN_MARK),
                geo_point: None,
                address: None,
                ttl_period: None,
            })
            .await
            .map_err(|e| format!("Could not create the storage channel: {e}"))?;
        for c in updates_chats(&res) {
            if let tl::enums::Chat::Channel(ch) = c {
                return Ok(MainChannel { id: ch.id.to_string(), hash: ch.access_hash.unwrap_or(0).to_string(), title: ch.title });
            }
        }
        Err("Telegram did not return the created channel".into())
    }

    async fn find_latest_index(&self, client: &Client, peer: PeerRef) -> Result<Option<(i32, Value)>, String> {
        find_latest_index_with(client, peer).await
    }

    /// Old versions made one private channel per root file. Move those files into the
    /// main channel and delete the extra channels, so Telegram has one storage channel.
    async fn repair_file_channels(&mut self, client: &Client) {
        use std::collections::HashMap;
        let Ok(main_peer) = self.ctx.main_peer() else { return };
        let main_id = self.shared.cfg.lock().unwrap().channel.as_ref().map(|c| c.id.clone()).unwrap_or_default();
        let folder_paths: HashMap<String, String> = {
            let idx = self.shared.index.lock().unwrap();
            idx.meta
                .get("pastas")
                .and_then(|v| v.as_object())
                .map(|m| {
                    m.values()
                        .filter_map(|e| {
                            let id = e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str())?;
                            let path = e.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            Some((id.to_string(), path))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut fixes: Vec<(String, usize, ChatRef, i32)> = Vec::new();
        {
            let idx = self.shared.index.lock().unwrap();
            for n in idx.nodes.values() {
                if n.is_dir() {
                    continue;
                }
                for (i, p) in n.parts().iter().enumerate() {
                    if p.chat.is_some() && p.dono != Some(true) {
                        continue;
                    }
                    if let Some(c) = &p.chat {
                        if c.kind == "channel" {
                            let id = c.id.clone().unwrap_or_default();
                            let legit_folder = folder_paths
                                .get(&id)
                                .map(|fp| {
                                    let base = format!("{}/", fp.to_lowercase());
                                    n.path.to_lowercase().starts_with(&base)
                                })
                                .unwrap_or(false);
                            if id != main_id && !legit_folder {
                                fixes.push((n.path.clone(), i, c.clone(), p.msg_id));
                            }
                        }
                    }
                }
            }
        }
        if fixes.is_empty() {
            return;
        }
        self.shared.log(format!(
            "Moving {} file part(s) from extra channels into the main channel...",
            fixes.len()
        ));
        let mut by_chat: HashMap<String, (ChatRef, Vec<(String, usize, i32)>)> = HashMap::new();
        for (path, i, chat, msg) in fixes {
            let id = chat.id.clone().unwrap_or_default();
            by_chat.entry(id).or_insert_with(|| (chat, Vec::new())).1.push((path, i, msg));
        }
        let mut moved_any = false;
        for (_id, (chat, items)) in by_chat {
            let Ok(from_peer) = peer_from_chat(&chat) else { continue };
            let ids: Vec<i32> = items.iter().map(|x| x.2).collect();
            let rnds: Vec<i64> = ids.iter().map(|_| rand::random::<i64>()).collect();
            let res = client
                .invoke(&tl::functions::messages::ForwardMessages {
                    silent: true,
                    background: false,
                    with_my_score: false,
                    drop_author: true,
                    drop_media_captions: false,
                    noforwards: false,
                    allow_paid_floodskip: false,
                    from_ephemeral: false,
                    from_peer: from_peer.into(),
                    id: ids.clone(),
                    random_id: rnds.clone(),
                    to_peer: main_peer.into(),
                    top_msg_id: None,
                    reply_to: None,
                    schedule_date: None,
                    schedule_repeat_period: None,
                    send_as: None,
                    quick_reply_shortcut: None,
                    effect: None,
                    video_timestamp: None,
                    allow_paid_stars: None,
                    suggested_post: None,
                })
                .await;
            let Ok(upd) = res else {
                self.shared.log("Could not move old file messages into the main channel.");
                continue;
            };
            let mut new_ids: HashMap<i64, i32> = HashMap::new();
            let updates = match &upd {
                tl::enums::Updates::Updates(u) => u.updates.clone(),
                tl::enums::Updates::Combined(u) => u.updates.clone(),
                _ => vec![],
            };
            for u in updates {
                if let tl::enums::Update::MessageId(m) = u {
                    new_ids.insert(m.random_id, m.id);
                }
            }
            let mut ok_all = true;
            for (j, (path, pi, old_msg)) in items.iter().enumerate() {
                let Some(new_id) = new_ids.get(&rnds[j]).copied() else {
                    ok_all = false;
                    continue;
                };
                {
                    let mut idx = self.shared.index.lock().unwrap();
                    if let Some(node) = idx.nodes.get_mut(&key_of(path)) {
                        if let Some(parts) = node.parts.as_mut() {
                            if let Some(p) = parts.get_mut(*pi) {
                                if p.msg_id == *old_msg {
                                    p.msg_id = new_id;
                                    p.chat = None;
                                    p.dono = None;
                                    p.thumb = None;
                                }
                            }
                        }
                    }
                    idx.rev += 1;
                }
                moved_any = true;
            }
            if moved_any {
                self.shared.save_index();
            }
            if ok_all {
                let ic: tl::enums::InputChannel = from_peer.into();
                let _ = client
                    .invoke(&tl::functions::channels::DeleteMessages { channel: ic.clone(), id: ids })
                    .await;
                let _ = client.invoke(&tl::functions::channels::DeleteChannel { channel: ic }).await;
                let cid = chat.id.clone().unwrap_or_default();
                let stale_paths: Vec<String> = {
                    let idx = self.shared.index.lock().unwrap();
                    idx.meta
                        .get("pastas")
                        .and_then(|v| v.as_object())
                        .map(|m| {
                            m.values()
                                .filter(|e| e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str()) == Some(cid.as_str()))
                                .filter_map(|e| e.get("path").and_then(|v| v.as_str()).map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                if !stale_paths.is_empty() {
                    let mut idx = self.shared.index.lock().unwrap();
                    for sp in stale_paths {
                        let _ = idx.remove(&sp);
                    }
                    let keys: Vec<String> = idx
                        .meta
                        .get("pastas")
                        .and_then(|v| v.as_object())
                        .map(|m| {
                            m.iter()
                                .filter(|(_, e)| e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str()) == Some(cid.as_str()))
                                .map(|(k, _)| k.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(obj) = idx.meta.get_mut("pastas").and_then(|v| v.as_object_mut()) {
                        for k in keys {
                            obj.remove(&k);
                        }
                    }
                    idx.rev += 1;
                    drop(idx);
                    self.shared.save_index();
                }
            }
        }
        if moved_any {
            self.shared.touch_index();
            self.shared.log("Extra file channels cleaned up. All files now live in the main channel.");
        }
    }

    /// Remove empty legacy duplicate channels ("RustDrive" / "WebishouDrive" / "Tele2Drive") left by old versions,
    /// ONLY if they are not the active main channel, not referenced in the index, and contain no user media.
    async fn cleanup_legacy_channels(&mut self, client: &Client, main: &MainChannel) {
        let main_id = main.id.clone();
        let (used_ids, known_ids): (std::collections::HashSet<String>, std::collections::HashSet<String>) = {
            let idx = self.shared.index.lock().unwrap();
            let mut used = std::collections::HashSet::new();
            for n in idx.nodes.values() {
                for p in n.parts() {
                    if let Some(c) = &p.chat {
                        if c.kind == "channel" {
                            if let Some(id) = &c.id {
                                used.insert(id.clone());
                            }
                        }
                    }
                }
            }
            let mut known = std::collections::HashSet::new();
            if let Some(map) = idx.meta.get("pastas").and_then(|v| v.as_object()) {
                for e in map.values() {
                    if let Some(id) = e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str()) {
                        known.insert(id.to_string());
                    }
                }
            }
            (used, known)
        };
        let mut targets: Vec<(String, PeerRef, String)> = Vec::new();
        {
            let mut dialogs = client.iter_dialogs();
            let mut checked = 0u32;
            while checked < 400 {
                let d = match dialogs.next().await {
                    Ok(Some(d)) => d,
                    Ok(None) => break,
                    Err(_) => break,
                };
                checked += 1;
                let grammers_client::peer::Peer::Channel(ch) = &d.peer else { continue };
                let raw = &ch.raw;
                if !raw.creator || !raw.broadcast || raw.id.to_string() == main_id {
                    continue;
                }
                if (raw.title != MAIN_TITLE && !ALT_MAIN_TITLES.contains(&raw.title.as_str())) || used_ids.contains(&raw.id.to_string()) {
                    continue;
                }
                if let Some(pid) = PeerId::channel(raw.id) {
                    let peer = PeerRef { id: pid, auth: PeerAuth::from_hash(raw.access_hash.unwrap_or(0)) };
                    targets.push((raw.id.to_string(), peer, raw.title.clone()));
                }
            }
        }
        for (id_s, peer, title) in targets {
            let ic: tl::enums::InputChannel = peer.into();
            let mut is_ours = known_ids.contains(&id_s);
            if let Ok(full) = client
                .invoke(&tl::functions::channels::GetFullChannel { channel: ic.clone() })
                .await
            {
                let about = full_about(full).to_lowercase();
                if about.contains("rustdrive") || about.contains("webishoudrive") || about.contains("teledisco") || about.contains("tele2drive") || about.is_empty() {
                    is_ours = true;
                }
            }
            if !is_ours {
                continue;
            }
            // Safety check: only delete if the channel has zero user media files (only service msgs or old index files).
            let mut has_user_files = false;
            let mut it = client.iter_messages(peer).limit(30);
            while let Ok(Some(m)) = it.next().await {
                if let Some(media) = m.media() {
                    let is_idx = match &media {
                        Media::Document(doc) => doc
                            .name()
                            .map(|n| n == INDEX_NAME || n == OLD_INDEX_NAME)
                            .unwrap_or(false),
                        _ => false,
                    };
                    if !is_idx {
                        has_user_files = true;
                        break;
                    }
                }
            }
            if has_user_files {
                continue;
            }
            match client.invoke(&tl::functions::channels::DeleteChannel { channel: ic }).await {
                Ok(_) => {
                    self.shared.log(format!("Removed empty duplicate channel \"{title}\"."));
                    let mut changed = false;
                    {
                        let mut idx = self.shared.index.lock().unwrap();
                        let mut empty = false;
                        if let Some(obj) = idx.meta.get_mut("pastas").and_then(|v| v.as_object_mut()) {
                            let before = obj.len();
                            obj.retain(|_, e| {
                                e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str()) != Some(id_s.as_str())
                            });
                            changed = obj.len() != before;
                            empty = obj.is_empty();
                        }
                        if empty {
                            idx.meta.remove("pastas");
                        }
                        if changed {
                            idx.rev += 1;
                        }
                    }
                    if changed {
                        self.shared.save_index();
                        self.shared.touch_index();
                    }
                }
                Err(e) => self.shared.log(format!("Could not remove old channel \"{title}\": {e}")),
            }
        }
    }

    // ---------- commands ----------
    async fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::SetApi { id, hash } => {
                let changed = {
                    let mut c = self.shared.cfg.lock().unwrap();
                    let changed = c.api_id != Some(id) || !c.api_hash.eq_ignore_ascii_case(&hash);
                    c.api_id = Some(id);
                    c.api_hash = hash;
                    changed
                };
                self.shared.save_cfg();
                if changed && crate::config::has_session(&self.shared.dir) {
                    self.logout().await;
                    self.shared.log("API key changed: signed out. Sign in again with the new key.");
                } else {
                    self.shared.log("API credentials saved.");
                }
                self.client = None;
                self.session = None;
                self.api_ready_for = None;
                if let Err(e) = self.try_resume().await {
                    self.shared.log(format!("Connection error: {e}"));
                }
            }
            Command::StartQr => self.start_qr().await,
            Command::CancelQr => {
                self.qr_next = None;
                self.login_token = None;
                self.password_token = None;
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.qr_active = false;
                    u.waiting_password = false;
                    u.waiting_code = false;
                    u.error.clear();
                    u.status = "Sign in with Telegram to continue".into();
                }
                *self.shared.qr.lock().unwrap() = None;
            }
            Command::SendCode { phone } => self.send_code(phone).await,
            Command::SubmitCode { code } => self.submit_code(code).await,
            Command::SubmitPassword { password } => self.submit_password(password).await,
            Command::Logout => self.logout().await,
            Command::UploadFile { src, dest, tg_name, caption, reply } => {
                let Some(client) = self.client.clone() else {
                    if let Some(p) = upload_src_path(&src) {
                        let _ = std::fs::remove_file(p);
                    }
                    let _ = reply.send(Err("Sign in to Telegram first".into()));
                    return;
                };
                let ctx = self.ctx.clone();
                tokio::spawn(async move {
                    let _permit = ctx.upload_sem.acquire().await;
                    let res = upload_file_ctx(&ctx, &client, &src, &dest, &tg_name, &caption).await;
                    if let Some(p) = upload_src_path(&src) {
                        let _ = std::fs::remove_file(p);
                    }
                    let _ = reply.send(res);
                });
            }
            Command::FetchRange { part, start, end, reply } => {
                let Some(client) = self.client.clone() else {
                    let _ = reply.send(Err("Sign in to Telegram first".into()));
                    return;
                };
                let ctx = self.ctx.clone();
                tokio::spawn(async move {
                    let _permit = ctx.download_sem.acquire().await;
                    let res = fetch_range_ctx(&ctx, &client, &part, start, end).await;
                    let _ = reply.send(res);
                });
            }
            Command::DeleteMsgs { chat, ids } => {
                if let Some(client) = self.client.clone() {
                    let ctx = self.ctx.clone();
                    tokio::spawn(async move {
                        delete_msgs_ctx(&ctx, &client, chat, ids).await;
                    });
                }
            }
            Command::TouchIndex => {
                self.schedule_backup();
            }
            Command::BackupNow => {
                if let Some(client) = self.client.clone() {
                    let ctx = self.ctx.clone();
                    tokio::spawn(async move {
                        if let Err(e) = backup_now_ctx(&ctx, &client).await {
                            ctx.shared.log(format!("Index backup failed: {e}"));
                        }
                    });
                }
            }
            Command::FolderMoved { from, to, copy } => self.folder_moved(&from, &to, copy).await,
            Command::FolderRemoved { top } => self.folder_removed(&top),
            Command::ListChats => {
                if let Some(client) = self.client.clone() {
                    let ctx = self.ctx.clone();
                    tokio::spawn(async move {
                        let _g = ctx.sync_lock.lock().await;
                        list_chats_ctx(&ctx, &client).await;
                    });
                }
            }
            Command::SaveChats { on } => self.save_chats(on),
            Command::SyncNow => {
                if let Some(client) = self.client.clone() {
                    let ctx = self.ctx.clone();
                    tokio::spawn(async move {
                        let _g = ctx.sync_lock.lock().await;
                        sync_now_ctx(&ctx, &client).await;
                    });
                }
            }
            Command::CheckChanges => {
                if let Some(client) = self.client.clone() {
                    let ctx = self.ctx.clone();
                    tokio::spawn(async move {
                        let _g = ctx.sync_lock.lock().await;
                        let msg = match check_changes_ctx(&ctx, &client).await {
                            Ok(m) => m,
                            Err(e) => format!("Could not check changes: {e}"),
                        };
                        ctx.shared.ui.lock().unwrap().sync_status = msg.clone();
                        ctx.shared.log(msg);
                    });
                }
            }
            Command::ReactivateFolder { key } => {
                if let Some(client) = self.client.clone() {
                    let ctx = self.ctx.clone();
                    tokio::spawn(async move {
                        let _g = ctx.sync_lock.lock().await;
                        reactivate_folder_ctx(&ctx, &client, &key).await;
                    });
                }
            }
        }
    }

    async fn tick(&mut self) {
        self.tick_due = Some(Instant::now() + Duration::from_secs(60));
        if !self.logged_in() {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        let ctx = self.ctx.clone();
        tokio::spawn(async move {
            let Ok(_g) = ctx.sync_lock.try_lock() else { return };
            let folders_due = {
                let st = ctx.sync_times.lock().unwrap();
                st.last_folders.map(|t| t.elapsed() >= Duration::from_secs(120)).unwrap_or(true)
            };
            if folders_due {
                ctx.sync_times.lock().unwrap().last_folders = Some(Instant::now());
                folders_cycle_ctx(&ctx, &client).await;
            }
            let (auto, interval) = {
                let c = ctx.shared.cfg.lock().unwrap();
                (c.sync_auto, c.sync_interval_min.max(1) as u64)
            };
            if auto {
                let due = {
                    let st = ctx.sync_times.lock().unwrap();
                    st.last_auto_sync.map(|t| t.elapsed() >= Duration::from_secs(interval * 60)).unwrap_or(true)
                };
                if due {
                    ctx.sync_times.lock().unwrap().last_auto_sync = Some(Instant::now());
                    let n = import_chats_ctx(&ctx, &client).await;
                    if n > 0 {
                        ctx.shared.log(format!("Automatic sync: {n} new file(s)."));
                        ctx.shared.touch_index();
                    }
                }
            }
        });
    }

    async fn ensure_client_for_login(&mut self) -> Result<(Client, i64, String), String> {
        let (id, hash) = self.creds().ok_or_else(|| "Enter your Telegram API ID and API hash first (from my.telegram.org).".to_string())?;
        self.init_client(id)?;
        let client = self.client.clone().unwrap();
        Ok((client, id, hash))
    }

    async fn start_qr(&mut self) {
        self.login_token = None;
        self.password_token = None;
        {
            let mut u = self.shared.ui.lock().unwrap();
            u.error.clear();
            u.waiting_code = false;
            u.waiting_password = false;
            u.qr_hint = "Scan the QR code with Telegram (Settings > Devices > Link Desktop Device).".into();
        }
        match self.ensure_client_for_login().await {
            Ok((client, _, _)) => {
                if let Ok(true) = client.is_authorized().await {
                    if let Err(e) = self.finish_login().await {
                        self.shared.ui.lock().unwrap().error = e.clone();
                        self.shared.log(format!("Login error: {e}"));
                        if !self.logged_in() {
                            self.schedule_retry();
                        }
                    }
                    return;
                }
                self.shared.ui.lock().unwrap().qr_active = true;
                self.qr_next = Some(Instant::now());
                self.qr_tick().await;
            }
            Err(e) => {
                self.qr_next = None;
                *self.shared.qr.lock().unwrap() = None;
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.qr_active = false;
                    u.error = e.clone();
                }
                self.shared.set_status(e);
            }
        }
    }

    /// After the QR code is accepted, Telegram may ask for the two-step password.
    /// Fetch the password info from the current home data center and show the password field.
    async fn ask_password_after_qr(&mut self, client: &grammers_client::Client) {
        self.qr_next = None;
        *self.shared.qr.lock().unwrap() = None;
        self.shared.ui.lock().unwrap().qr_active = false;
        match client.invoke(&tl::functions::account::GetPassword {}).await {
            Ok(p) => {
                let pw: tl::types::account::Password = p.into();
                let hint = pw.hint.clone().unwrap_or_default();
                self.password_token = Some(PasswordToken::new(pw));
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.qr_active = false;
                    u.waiting_code = false;
                    u.waiting_password = true;
                    u.error.clear();
                    u.status = if hint.is_empty() {
                        "QR accepted! Enter your Telegram 2FA password.".into()
                    } else {
                        format!("QR accepted! Enter your Telegram 2FA password (hint: {hint})")
                    };
                }
                self.shared.log("Two-step verification password required (QR login).");
            }
            Err(e) => {
                let raw = e.to_string();
                let msg = friendly_error(&raw, None);
                self.shared.log(format!("GetPassword error: {raw}"));
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.qr_active = false;
                    u.waiting_password = false;
                    u.error = msg.clone();
                }
                self.shared.set_status(msg);
            }
        }
    }

    async fn qr_tick(&mut self) {
        let Some(client) = self.client.clone() else {
            self.qr_next = None;
            return;
        };
        let Some((api_id, api_hash)) = self.creds() else {
            self.qr_next = None;
            return;
        };
        match client
            .invoke(&tl::functions::auth::ExportLoginToken { api_id: api_id as i32, api_hash, except_ids: vec![] })
            .await
        {
            Ok(tl::enums::auth::LoginToken::Token(t)) => {
                let link = format!("tg://login?token={}", URL_SAFE_NO_PAD.encode(&t.token));
                if let Some(view) = make_qr(&link) {
                    *self.shared.qr.lock().unwrap() = Some(view);
                }
                self.shared.set_status("Waiting for QR code confirmation...");
                self.qr_next = Some(Instant::now() + Duration::from_secs(2));
            }
            Ok(tl::enums::auth::LoginToken::Success(_)) => {
                self.qr_next = None;
                self.shared.log("QR login confirmed.");
                if let Err(e) = self.finish_login().await {
                    *self.shared.qr.lock().unwrap() = None;
                    {
                        let mut u = self.shared.ui.lock().unwrap();
                        u.qr_active = false;
                        u.error = e.clone();
                    }
                    self.shared.log(format!("Login error: {e}"));
                    if !self.logged_in() {
                        self.schedule_retry();
                    }
                }
            }
            Ok(tl::enums::auth::LoginToken::MigrateTo(m)) => {
                // Telegram wants this login token on another data center. Import it there,
                // then make that data center the home of this session.
                let target = m.dc_id;
                self.shared.set_status("Switching to your Telegram data center...");
                let res = client
                    .invoke_in_dc(target, &tl::functions::auth::ImportLoginToken { token: m.token })
                    .await;
                match res {
                    Ok(tl::enums::auth::LoginToken::Success(_)) => {
                        if let Some(sess) = &self.session {
                            let _ = sess.set_home_dc_id(target).await;
                            sess.persist();
                        }
                        self.qr_next = None;
                        self.shared.log(format!("QR login confirmed on data center {target}."));
                        if let Err(e) = self.finish_login().await {
                            *self.shared.qr.lock().unwrap() = None;
                            {
                                let mut u = self.shared.ui.lock().unwrap();
                                u.qr_active = false;
                                u.error = e.clone();
                            }
                            self.shared.log(format!("Login error: {e}"));
                            if !self.logged_in() {
                                self.schedule_retry();
                            }
                        }
                    }
                    Ok(tl::enums::auth::LoginToken::Token(t)) => {
                        // Continue polling on the new data center.
                        if let Some(sess) = &self.session {
                            let _ = sess.set_home_dc_id(target).await;
                            sess.persist();
                        }
                        let link = format!("tg://login?token={}", URL_SAFE_NO_PAD.encode(&t.token));
                        if let Some(view) = make_qr(&link) {
                            *self.shared.qr.lock().unwrap() = Some(view);
                        }
                        self.shared.set_status("Waiting for QR code confirmation...");
                        self.qr_next = Some(Instant::now() + Duration::from_secs(2));
                    }
                    Ok(tl::enums::auth::LoginToken::MigrateTo(m2)) => {
                        if let Some(sess) = &self.session {
                            let _ = sess.set_home_dc_id(m2.dc_id).await;
                            sess.persist();
                        }
                        self.qr_next = Some(Instant::now() + Duration::from_secs(1));
                    }
                    Err(e) if e.is("SESSION_PASSWORD_NEEDED") => {
                        // Two-step verification is on. Keep the new data center as home and ask for the password.
                        if let Some(sess) = &self.session {
                            let _ = sess.set_home_dc_id(target).await;
                            sess.persist();
                        }
                        self.shared.log("QR login needs two-step verification.");
                        self.ask_password_after_qr(&client).await;
                    }
                    Err(e) => {
                        let raw = e.to_string();
                        let msg = friendly_error(&raw, None);
                        self.shared.log(format!("QR login import error: {raw}"));
                        self.qr_next = None;
                        *self.shared.qr.lock().unwrap() = None;
                        {
                            let mut u = self.shared.ui.lock().unwrap();
                            u.qr_active = false;
                            u.error = msg.clone();
                        }
                        self.shared.set_status(msg);
                    }
                }
            }
            Err(e) if e.is("SESSION_PASSWORD_NEEDED") => {
                self.shared.log("QR login needs two-step verification.");
                self.ask_password_after_qr(&client).await;
            }
            Err(e) => {
                let raw = e.to_string();
                let msg = friendly_error(&raw, None);
                self.shared.log(format!("QR login error: {raw}"));
                let up = raw.to_uppercase();
                let fatal = up.contains("API_ID")
                    || up.contains("AUTH_KEY")
                    || up.contains("FLOOD")
                    || up.contains("AUTH_RESTART")
                    || up.contains("UPDATE_APP_TO_LOGIN");
                if fatal {
                    self.qr_next = None;
                    *self.shared.qr.lock().unwrap() = None;
                    {
                        let mut u = self.shared.ui.lock().unwrap();
                        u.qr_active = false;
                        u.error = msg.clone();
                    }
                    self.shared.set_status(msg);
                } else {
                    self.shared.ui.lock().unwrap().error = msg.clone();
                    self.shared.set_status(msg);
                    self.qr_next = Some(Instant::now() + Duration::from_secs(4));
                }
            }
        }
    }

    async fn send_code(&mut self, phone: String) {
        self.qr_next = None;
        *self.shared.qr.lock().unwrap() = None;
        self.login_token = None;
        self.password_token = None;
        {
            let mut u = self.shared.ui.lock().unwrap();
            u.qr_active = false;
            u.waiting_code = false;
            u.waiting_password = false;
            u.error.clear();
        }
        let phone = match normalize_phone(&phone) {
            Ok(p) => p,
            Err(msg) => {
                self.shared.ui.lock().unwrap().error = msg.clone();
                self.shared.set_status(msg);
                return;
            }
        };
        self.shared.set_status(format!("Sending login code to {phone}..."));
        self.shared.log(format!("Requesting login code for {phone}..."));
        let (client, _, api_hash) = match self.ensure_client_for_login().await {
            Ok(v) => v,
            Err(e) => {
                self.shared.ui.lock().unwrap().error = e.clone();
                self.shared.set_status(e);
                return;
            }
        };
        if let Ok(true) = client.is_authorized().await {
            if let Err(e) = self.finish_login().await {
                self.shared.ui.lock().unwrap().error = e.clone();
                self.shared.log(format!("Login error: {e}"));
                if !self.logged_in() {
                    self.schedule_retry();
                }
            }
            return;
        }
        match client.request_login_code(&phone, &api_hash).await {
            Ok(token) => {
                self.login_token = Some(token);
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.waiting_code = true;
                    u.waiting_password = false;
                    u.qr_active = false;
                }
                self.shared.set_status(format!("Login code sent to {phone}. Enter the code Telegram sent you."));
                self.shared.log(format!("Login code requested for {phone}."));
            }
            Err(e) => {
                let raw = e.to_string();
                let msg = friendly_error(&raw, Some(&phone));
                self.shared.log(format!("Send code failed for {phone}: {raw}"));
                self.login_token = None;
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.waiting_code = false;
                    u.error = msg.clone();
                }
                self.shared.set_status(msg);
            }
        }
    }

    async fn submit_code(&mut self, code: String) {
        let code = code.trim().to_string();
        let Some(client) = self.client.clone() else { return };
        if code.is_empty() {
            self.shared.ui.lock().unwrap().error = "Enter the login code from your Telegram app.".into();
            return;
        }
        let Some(token) = self.login_token.take() else {
            self.shared.ui.lock().unwrap().error = "Press Send login code first.".into();
            return;
        };
        self.shared.ui.lock().unwrap().error.clear();
        self.shared.set_status("Signing in...");
        match client.sign_in(&token, &code).await {
            Ok(_user) => {
                if let Err(e) = self.finish_login().await {
                    self.shared.ui.lock().unwrap().error = e.clone();
                    self.shared.log(format!("Login error: {e}"));
                    if !self.logged_in() {
                        self.schedule_retry();
                    }
                }
            }
            Err(SignInError::PasswordRequired(pt)) => {
                let hint = pt.hint().unwrap_or("").to_string();
                self.password_token = Some(pt);
                {
                    let mut u = self.shared.ui.lock().unwrap();
                    u.waiting_password = true;
                    u.waiting_code = true;
                    u.status = if hint.is_empty() {
                        "QR accepted! Enter your Telegram 2FA password.".into()
                    } else {
                        format!("QR accepted! Enter your Telegram 2FA password (hint: {hint})")
                    };
                }
                self.shared.log("Two-step verification password required.");
            }
            Err(SignInError::SignUpRequired) => {
                let msg = "This phone number has no Telegram account. Create one in an official app first.";
                self.shared.ui.lock().unwrap().error = msg.into();
                self.shared.set_status(msg);
            }
            Err(SignInError::InvalidCode) => {
                // Keep the token so the user can type the code again without asking for a new one.
                self.login_token = Some(token);
                let msg = "Wrong or expired login code. Check the code in your Telegram app, or press Send login code to get a new one.";
                self.shared.log("Sign in failed: invalid login code.");
                self.shared.ui.lock().unwrap().error = msg.into();
                self.shared.set_status(msg);
            }
            Err(e) => {
                let raw = e.to_string();
                let msg = friendly_error(&raw, None);
                self.shared.log(format!("Sign in failed: {raw}"));
                let up = raw.to_uppercase();
                if !up.contains("PHONE_CODE_EXPIRED") && !up.contains("AUTH_RESTART") {
                    self.login_token = Some(token);
                } else {
                    self.shared.ui.lock().unwrap().waiting_code = false;
                }
                self.shared.ui.lock().unwrap().error = msg.clone();
                self.shared.set_status(msg);
            }
        }
    }

    async fn submit_password(&mut self, password: String) {
        let Some(client) = self.client.clone() else { return };
        let Some(pt) = self.password_token.take() else {
            self.shared.ui.lock().unwrap().error = "No password was requested.".into();
            return;
        };
        self.shared.ui.lock().unwrap().error.clear();
        self.shared.set_status("Checking password...");
        match client.check_password(pt, password).await {
            Ok(_user) => {
                if let Err(e) = self.finish_login().await {
                    self.shared.ui.lock().unwrap().error = e.clone();
                    self.shared.log(format!("Login error: {e}"));
                    if !self.logged_in() {
                        self.schedule_retry();
                    }
                }
            }
            Err(e) => {
                let raw = e.to_string();
                let msg = friendly_error(&raw, None);
                self.shared.log(format!("Two-step password failed: {raw}"));
                // Get a fresh password token so the user can try again without restarting the login.
                match client.invoke(&tl::functions::account::GetPassword {}).await {
                    Ok(p) => {
                        let pw: tl::types::account::Password = p.into();
                        self.password_token = Some(PasswordToken::new(pw));
                        self.shared.ui.lock().unwrap().waiting_password = true;
                    }
                    Err(_) => {
                        self.password_token = None;
                        self.shared.ui.lock().unwrap().waiting_password = false;
                    }
                }
                self.shared.ui.lock().unwrap().error = msg.clone();
                self.shared.set_status(msg);
            }
        }
    }

    async fn logout(&mut self) {
        if let Some(client) = self.client.clone() {
            let _ = client.sign_out().await;
            client.disconnect();
        }
        if let Some(s) = &self.session {
            s.wipe(&self.session_file);
        } else {
            let _ = std::fs::remove_file(&self.session_file);
        }
        self.client = None;
        self.session = None;
        self.api_ready_for = None;
        self.qr_next = None;
        self.backup_due = None;
        {
            let mut c = self.shared.cfg.lock().unwrap();
            c.channel = None;
            c.last_backup_msg_id = None;
        }
        self.retry_due = None;
        self.sync_due = None;
        self.tick_due = None;
        self.login_token = None;
        self.password_token = None;
        self.shared.save_cfg();
        {
            let mut u = self.shared.ui.lock().unwrap();
            u.logged_in = false;
            u.account.clear();
            u.waiting_code = false;
            u.waiting_password = false;
            u.qr_active = false;
            u.error.clear();
            u.status = "Signed out".into();
            u.chats_loaded = false;
            u.sync_running = false;
            u.sync_status.clear();
        }
        self.shared.chats.lock().unwrap().clear();
        *self.shared.qr.lock().unwrap() = None;
        self.shared.log("Logged out and local session erased.");
    }

    fn folder_removed(&mut self, top: &str) {
        let key = key_of(top);
        let mut had_entry = false;
        {
            let mut idx = self.shared.index.lock().unwrap();
            if let Some(obj) = idx.meta.get_mut("pastas").and_then(|v| v.as_object_mut()) {
                if let Some(e) = obj.get_mut(&key).and_then(|v| v.as_object_mut()) {
                    e.insert("off".into(), Value::Bool(true));
                    e.insert("at".into(), Value::from(crypto::now_ms()));
                    had_entry = true;
                }
            }
            if had_entry {
                idx.rev += 1;
            }
        }
        if !had_entry {
            return;
        }
        self.shared.save_index();
        self.shared.log(format!("Folder {top} removed from the drive. Its channel and files stay on Telegram."));
    }

    async fn folder_moved(&mut self, from: &str, to: &str, copy: bool) {
        let from_top = IndexStore::top_folder(from);
        let to_top = IndexStore::top_folder(to);
        let is_top_move = from_top.as_deref().map(|t| key_of(t) == key_of(from)).unwrap_or(false);
        if !is_top_move || copy {
            if from_top != to_top {
                if let Some(top) = &to_top {
                    self.shared.log(format!("Folder {top} is now inside a channel-backed folder; new uploads there use the top folder channel."));
                }
            }
            return;
        }
        let fk = key_of(from);
        if let Some(tt) = &to_top {
            let is_root_dest = parent_of(to) == "/";
            if is_root_dest {
                let tk = key_of(tt);
                let moved = {
                    let mut idx = self.shared.index.lock().unwrap();
                    let entry = idx.pastas_mut().remove(&fk);
                    if let Some(mut e) = entry {
                        let title = base_of(to);
                        if let Some(o) = e.as_object_mut() {
                            o.insert("path".into(), Value::from(to.to_string()));
                            o.insert("title".into(), Value::from(title.clone()));
                            o.insert("at".into(), Value::from(crypto::now_ms()));
                        }
                        idx.pastas_mut().insert(tk, e);
                        Some(title)
                    } else {
                        None
                    }
                };
                if let Some(title) = moved {
                    self.shared.save_index();
                    if let Ok(Some(c)) = Ok::<_, ()>(self.shared.index.lock().unwrap().pasta(tt).cloned()) {
                        let refv = c.get("ref");
                        let id = refv.and_then(|r| r.get("id")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let hash = refv.and_then(|r| r.get("hash")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        if let (Some(client), Ok(chat)) = (self.client.clone(), if id.is_empty() { Err(()) } else { Ok(ChatRef::channel(&id, &hash)) }) {
                            if let Ok(peer) = peer_from_chat(&chat) {
                                let ic: tl::enums::InputChannel = peer.into();
                                match client.invoke(&tl::functions::channels::EditTitle { channel: ic, title: title.clone() }).await {
                                    Ok(_) => self.shared.log(format!("Channel renamed to \"{title}\".")),
                                    Err(e) => self.shared.log(format!("Could not rename channel: {e}")),
                                }
                            }
                        }
                    }
                    return;
                }
            }
        }
        // Folder left the root: keep the channel entry, marked off.
        let mut idx = self.shared.index.lock().unwrap();
        if let Some(obj) = idx.meta.get_mut("pastas").and_then(|v| v.as_object_mut()) {
            if let Some(e) = obj.get_mut(&fk).and_then(|v| v.as_object_mut()) {
                e.insert("off".into(), Value::Bool(true));
                e.insert("at".into(), Value::from(crypto::now_ms()));
                idx.rev += 1;
            }
        }
        drop(idx);
        self.shared.save_index();
    }

    fn save_chats(&self, on: Vec<(String, bool)>) {
        let mut rows = self.shared.chats.lock().unwrap().clone();
        for r in rows.iter_mut() {
            if let Some((_, v)) = on.iter().find(|(k, _)| *k == r.key) {
                r.on = *v;
            }
        }
        persist_chat_rows_ctx(&self.ctx, &rows);
        {
            let mut idx = self.shared.index.lock().unwrap();
            idx.rev += 1;
            let _ = idx.save(&self.shared.index_path());
        }
        let selected = rows.iter().filter(|r| r.on).count();
        *self.shared.chats.lock().unwrap() = rows;
        self.shared.ui.lock().unwrap().sync_status = format!("Selection saved: {selected} chat(s) selected.");
        self.shared.log(format!("Sync selection saved ({selected} chat(s))."));
        self.shared.touch_index();
    }
}

async fn create_channel_with(client: &Client, title: &str, about: &str) -> Result<(String, String), String> {
    let res = client
        .invoke(&tl::functions::channels::CreateChannel {
            broadcast: true,
            megagroup: false,
            for_import: false,
            forum: false,
            title: title.chars().take(128).collect(),
            about: about.to_string(),
            geo_point: None,
            address: None,
            ttl_period: None,
        })
        .await
        .map_err(|e| format!("Could not create private channel: {e}"))?;
    for c in updates_chats(&res) {
        if let tl::enums::Chat::Channel(ch) = c {
            return Ok((ch.id.to_string(), ch.access_hash.unwrap_or(0).to_string()));
        }
    }
    Err("Telegram did not return the created channel".into())
}

async fn find_latest_index_with(client: &Client, peer: PeerRef) -> Result<Option<(i32, Value)>, String> {
    let mut it = client.iter_messages(peer).limit(200);
    let mut best: Option<(i32, grammers_client::media::Document)> = None;
    loop {
        match it.next().await {
            Ok(Some(m)) => {
                if let Some(Media::Document(doc)) = m.media() {
                    if let Some(name) = doc.name() {
                        if name == INDEX_NAME || name == OLD_INDEX_NAME {
                            if best.as_ref().map(|b| m.id() > b.0).unwrap_or(true) {
                                best = Some((m.id(), doc));
                            }
                            break;
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    let Some((id, doc)) = best else { return Ok(None) };
    let mut buf = Vec::new();
    let mut dl = client.iter_download(&doc);
    loop {
        match dl.next().await {
            Ok(Some(chunk)) => buf.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(e) => return Err(e.to_string()),
        }
    }
    let data: Value = serde_json::from_slice(&buf).map_err(|e| format!("Invalid index backup JSON: {e}"))?;
    Ok(Some((id, data)))
}

async fn send_document_with_retry(
    client: &Client,
    peer: PeerRef,
    uploaded: Uploaded,
    caption: &str,
) -> Result<grammers_client::message::Message, String> {
    let text: String = caption.chars().take(1000).collect();
    let mut attempt = 0u32;
    let mut flood_attempts = 0u32;
    loop {
        match client
            .send_message(peer, InputMessage::new().document(uploaded.clone()).text(text.clone()))
            .await
        {
            Ok(msg) => return Ok(msg),
            Err(e) => {
                let s = e.to_string();
                if let Some(wait) = flood_wait_secs(&s) {
                    if wait > MAX_FLOOD_WAIT_SECS {
                        return Err(format!("Telegram rate limit active ({wait}s). Pausing upload to protect your account."));
                    }
                    flood_attempts += 1;
                    if flood_attempts > MAX_FLOOD_RETRIES {
                        return Err("Telegram rate limit persisted after repeated waits. Pausing upload to protect your account.".into());
                    }
                    tokio::time::sleep(Duration::from_secs(wait.saturating_add(1))).await;
                } else if is_transient_send_err(&s) {
                    attempt += 1;
                    if attempt > 6 {
                        return Err(format!("Telegram refused the file: {s}"));
                    }
                    tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
                } else {
                    return Err(format!("Telegram refused the file: {s}"));
                }
            }
        }
    }
}

async fn channel_for_dest_ctx(ctx: &TransferCtx, client: &Client, dest: &str) -> Result<Option<ChatRef>, String> {
    if !ctx.shared.cfg.lock().unwrap().folder_channels {
        return Ok(None);
    }
    let Some(top) = IndexStore::top_folder(dest) else { return Ok(None) };
    if norm(dest) == top {
        return Ok(None);
    }
    let _guard = ctx.folder_chan_lock.lock().await;
    {
        let idx = ctx.shared.index.lock().unwrap();
        match idx.get(&top) {
            Some(n) if n.is_dir() => {}
            _ => return Ok(None),
        }
    }
    let key = key_of(&top);
    let existing = { ctx.shared.index.lock().unwrap().pasta(&top).cloned() };
    if let Some(e) = &existing {
        let off = e.get("off").and_then(|v| v.as_bool()).unwrap_or(false);
        let refv = e.get("ref");
        let id = refv.and_then(|r| r.get("id")).and_then(|v| v.as_str()).map(|s| s.to_string());
        let hash = refv.and_then(|r| r.get("hash")).and_then(|v| v.as_str()).map(|s| s.to_string());
        if let (Some(id), Some(hash)) = (id, hash) {
            if !off {
                return Ok(Some(ChatRef::channel(&id, &hash)));
            }
            {
                let mut idx = ctx.shared.index.lock().unwrap();
                idx.pasta_clear_off(&top);
            }
            ctx.shared.save_index();
            ctx.shared.log(format!("Folder {top} linked to its existing private channel again."));
            return Ok(Some(ChatRef::channel(&id, &hash)));
        }
    }
    let title = base_of(&top);
    let (id, hash) = if let Some(e) = existing {
        let refv = e.get("ref");
        let id = refv.and_then(|r| r.get("id")).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let hash = refv.and_then(|r| r.get("hash")).and_then(|v| v.as_str()).unwrap_or("").to_string();
        if id.is_empty() || hash.is_empty() {
            create_channel_with(client, &title, FOLDER_ABOUT).await?
        } else {
            (id, hash)
        }
    } else {
        create_channel_with(client, &title, FOLDER_ABOUT).await?
    };
    {
        let mut idx = ctx.shared.index.lock().unwrap();
        let entry = make_pasta_entry(&top, &title, &id, &hash);
        idx.pastas_mut().insert(key, entry);
        idx.rev += 1;
    }
    ctx.shared.save_index();
    ctx.shared.log(format!("Private channel \"{title}\" linked to folder {top}."));
    Ok(Some(ChatRef::channel(&id, &hash)))
}

/// Temp file behind an upload source, removed after the upload ends.
fn upload_src_path(src: &UploadSource) -> Option<&PathBuf> {
    match src {
        UploadSource::File(p) => Some(p),
        UploadSource::Live { path, .. } => Some(path),
        UploadSource::Bytes(_) => None,
    }
}

async fn upload_file_ctx(
    ctx: &TransferCtx,
    client: &Client,
    src: &UploadSource,
    dest: &str,
    tg_name: &str,
    caption: &str,
) -> Result<Part, String> {
    let size = match src {
        UploadSource::Bytes(b) => b.len() as u64,
        UploadSource::File(p) => tokio::fs::metadata(p).await.map_err(|e| format!("temp file error: {e}"))?.len(),
        UploadSource::Live { size, .. } => *size,
    };
    if size == 0 {
        return Err("Empty files are not sent to Telegram".into());
    }
    let chat_ref = channel_for_dest_ctx(ctx, client, dest).await?;
    let peer = match &chat_ref {
        Some(c) => peer_from_chat(c)?,
        None => ctx.main_peer()?,
    };
    let key: Option<Key> = if ctx.shared.is_encrypting() { ctx.shared.key() } else { None };
    let (cx, enc): (Option<String>, Option<(Key, String)>) = match key {
        Some(k) => {
            let (iv, _state) = crypto::new_ctr(&k);
            (Some(iv.clone()), Some((k, iv)))
        }
        None => (None, None),
    };
    let uploaded = match src {
        UploadSource::Bytes(b) => upload_bytes_parallel(client, b.clone(), tg_name, enc).await?,
        UploadSource::File(tmp) => {
            let std_file = std::fs::File::open(tmp).map_err(|e| format!("open error: {e}"))?;
            upload_parallel(client, &std_file, size, tg_name, enc, None).await?
        }
        UploadSource::Live { path, size, live } => {
            let std_file = std::fs::File::open(path).map_err(|e| format!("open error: {e}"))?;
            let res = upload_parallel(client, &std_file, *size, tg_name, enc, Some(live.clone())).await;
            if res.is_err() {
                use std::sync::atomic::Ordering;
                live.up_failed.store(true, Ordering::SeqCst);
                live.tx_out.send_replace(live.uploaded.load(Ordering::SeqCst));
            }
            res?
        }
    };

    let msg = send_document_with_retry(client, peer, uploaded, caption).await?;

    Ok(Part {
        msg_id: msg.id(),
        size,
        dono: chat_ref.as_ref().map(|_| true),
        chat: chat_ref,
        cx,
        thumb: None,
    })
}

async fn part_media_ctx(ctx: &TransferCtx, client: &Client, part: &Part) -> Result<Media, String> {
    let peer = match &part.chat {
        Some(c) if c.kind == "self" => {
            let me = client.get_me().await.map_err(|e| format!("get_me failed: {e}"))?;
            PeerRef { id: me.id(), auth: PeerAuth::default() }
        }
        Some(c) => peer_from_chat(c)?,
        None => ctx.main_peer()?,
    };
    let msgs = client
        .get_messages_by_id(peer, &[part.msg_id])
        .await
        .map_err(|e| format!("Could not fetch message {}: {e}", part.msg_id))?;
    let msg = msgs.into_iter().flatten().next().ok_or_else(|| "File message was deleted on Telegram".to_string())?;
    msg.media().ok_or_else(|| "Message has no file".to_string())
}

async fn fetch_range_ctx(ctx: &TransferCtx, client: &Client, part: &Part, start: u64, end: u64) -> Result<FetchedRange, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let cache = ctx.cache_path(part);
    if let Ok(m) = std::fs::metadata(&cache) {
        if part.size > 0 && m.len() == part.size {
            return Ok(FetchedRange { path: cache, base: 0, temp: false });
        }
    }
    if part.size == 0 || (start == 0 && end + 1 >= part.size) {
        let path = fetch_part_ctx(ctx, client, part).await?;
        return Ok(FetchedRange { path, base: 0, temp: false });
    }
    let media = part_media_ctx(ctx, client, part).await?;
    if media.dc_id().is_none() || media.to_raw_input_location().is_none() {
        let path = fetch_part_ctx(ctx, client, part).await?;
        return Ok(FetchedRange { path, base: 0, temp: false });
    }
    // Align range start to DL_CHUNK (512 KB) so upload.getFile satisfies Telegram's alignment rules.
    let aligned_start = (start / DL_CHUNK as u64) * DL_CHUNK as u64;
    let clamped_end = end.min(part.size - 1);
    let len = (clamped_end - aligned_start + 1).min(part.size - aligned_start);
    let tmp = cache.with_extension(format!("r{}_{}_{}.dl", aligned_start, clamped_end, SEQ.fetch_add(1, Ordering::Relaxed)));
    let _ = tokio::fs::remove_file(&tmp).await;
    if let Err(e) = download_parallel_range(client, &media, aligned_start, len, &tmp).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    Ok(FetchedRange { path: tmp, base: aligned_start, temp: true })
}

async fn fetch_part_ctx(ctx: &TransferCtx, client: &Client, part: &Part) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static DL_SEQ: AtomicU64 = AtomicU64::new(0);
    let cache = ctx.cache_path(part);
    let key = cache.to_string_lossy().to_string();
    let lock = {
        let mut map = ctx.dl_inflight.lock().await;
        map.entry(key.clone()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
    };
    let _guard = lock.lock().await;
    if let Ok(m) = std::fs::metadata(&cache) {
        if (part.size > 0 && m.len() == part.size) || (part.size == 0 && m.len() > 0) {
            return Ok(cache);
        }
    }
    let media = part_media_ctx(ctx, client, part).await?;
    let tmp = cache.with_extension(format!("dl.{}", DL_SEQ.fetch_add(1, Ordering::Relaxed)));
    let _ = tokio::fs::remove_file(&tmp).await;
    let dl: Result<(), String> = if part.size > 0 && media.dc_id().is_some() && media.to_raw_input_location().is_some() {
        download_parallel(client, &media, part.size, &tmp).await
    } else {
        let mut out: Vec<u8> = Vec::new();
        let mut it = client.iter_download(&media);
        let mut res: Result<(), String> = Ok(());
        loop {
            match it.next().await {
                Ok(Some(chunk)) => out.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(e) => {
                    res = Err(format!("Download failed: {e}"));
                    break;
                }
            }
        }
        if res.is_ok() {
            res = tokio::fs::write(&tmp, &out).await.map_err(|e| format!("cache write error: {e}"));
        }
        res
    };
    if let Err(e) = dl {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    tokio::fs::rename(&tmp, &cache).await.map_err(|e| format!("cache rename error: {e}"))?;
    let _ = trim_cache_ctx(ctx, &cache).await;
    Ok(cache)
}

async fn trim_cache_ctx(ctx: &TransferCtx, keep: &Path) -> std::io::Result<()> {
    let limit_gb = ctx.shared.cfg.lock().unwrap().cache_size_gb;
    if limit_gb <= 0.0 {
        return Ok(());
    }
    let limit = (limit_gb * 1024.0 * 1024.0 * 1024.0) as u64;
    let dir = ctx.shared.dir.join("cache");
    let mut entries: Vec<(u64, std::time::SystemTime, PathBuf)> = Vec::new();
    let mut total: u64 = 0;
    if let Ok(mut rd) = tokio::fs::read_dir(&dir).await {
        while let Ok(Some(de)) = rd.next_entry().await {
            let p = de.path();
            let is_cache_file = p.extension().map(|e| e == "bin").unwrap_or(false);
            if !is_cache_file || p == keep {
                continue;
            }
            if let Ok(md) = de.metadata().await {
                if md.is_file() {
                    total += md.len();
                    let t = md.modified().unwrap_or(std::time::UNIX_EPOCH);
                    entries.push((md.len(), t, p));
                }
            }
        }
    }
    if total <= limit {
        return Ok(());
    }
    entries.sort_by_key(|(_, t, _)| *t);
    for (len, _, p) in entries {
        if total <= limit {
            break;
        }
        if tokio::fs::remove_file(&p).await.is_ok() {
            total = total.saturating_sub(len);
        }
    }
    Ok(())
}

async fn delete_msgs_ctx(ctx: &TransferCtx, client: &Client, chat: Option<ChatRef>, mut ids: Vec<i32>) {
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return;
    }
    let peer = match &chat {
        Some(c) => match peer_from_chat(c) {
            Ok(p) => p,
            Err(_) => return,
        },
        None => match ctx.main_peer() {
            Ok(p) => p,
            Err(_) => return,
        },
    };
    let channel: tl::enums::InputChannel = peer.into();
    for chunk in ids.chunks(100) {
        if let Err(e) = client
            .invoke(&tl::functions::channels::DeleteMessages { channel: channel.clone(), id: chunk.to_vec() })
            .await
        {
            ctx.shared.log(format!("Could not delete old message(s): {e}"));
        }
    }
}

async fn backup_now_ctx(ctx: &TransferCtx, client: &Client) -> Result<(), String> {
    let _guard = ctx.backup_lock.lock().await;
    let peer = ctx.main_peer()?;
    let (idx_val, json, rev) = {
        let idx = ctx.shared.index.lock().unwrap();
        let val = idx.to_json();
        (val.clone(), serde_json::to_vec(&val).unwrap_or_default(), idx.rev)
    };
    if json.is_empty() {
        return Ok(());
    }
    let mut cursor: &[u8] = &json;
    let uploaded = client
        .upload_stream(&mut cursor, json.len(), INDEX_NAME.to_string())
        .await
        .map_err(|e| format!("upload error: {e}"))?;
    let caption = format!("{MAIN_MARK} index rev {rev}");
    let msg = send_document_with_retry(client, peer, uploaded, &caption).await?;
    let id = msg.id();
    ctx.shared.cfg.lock().unwrap().last_backup_msg_id = Some(id);
    ctx.shared.save_cfg();
    ctx.write_base(&idx_val);
    ctx.shared.log(format!("Index backup saved to channel (rev {rev}, {} bytes).", json.len()));
    cleanup_index_backups_ctx(client, peer, id).await;
    let mut bt = ctx.backup_times.lock().unwrap();
    bt.dirty_since = None;
    bt.last_backup_at = Some(Instant::now());
    Ok(())
}

async fn cleanup_index_backups_ctx(client: &Client, peer: PeerRef, keep_id: i32) {
    let ic: tl::enums::InputChannel = peer.into();
    let pinned_id = match client
        .invoke(&tl::functions::channels::GetFullChannel { channel: ic.clone() })
        .await
    {
        Ok(full) => full_pinned(&full),
        Err(_) => None,
    };
    let mut index_ids: Vec<i32> = Vec::new();
    let mut it = client.iter_messages(peer).limit(80);
    while let Ok(Some(m)) = it.next().await {
        if let Some(Media::Document(doc)) = m.media() {
            if let Some(name) = doc.name() {
                if name == INDEX_NAME || name == OLD_INDEX_NAME {
                    index_ids.push(m.id());
                }
            }
        }
    }
    let newest = index_ids.iter().copied().max();
    let mut delete_ids: Vec<i32> = Vec::new();
    for id in index_ids {
        if id == keep_id || Some(id) == pinned_id || Some(id) == newest {
            continue;
        }
        delete_ids.push(id);
    }
    for chunk in delete_ids.chunks(100) {
        let _ = client
            .invoke(&tl::functions::channels::DeleteMessages { channel: ic.clone(), id: chunk.to_vec() })
            .await;
    }
}

fn persist_chat_rows_ctx(ctx: &TransferCtx, rows: &[ChatRow]) {
    let now = crypto::now_ms();
    let mut idx = ctx.shared.index.lock().unwrap();
    let map = idx.sync_chats_mut();
    for r in rows {
        let entry = map.entry(r.key.clone()).or_insert_with(|| Value::Object(serde_json::Map::new()));
        if let Some(o) = entry.as_object_mut() {
            o.insert("title".into(), Value::from(r.title.clone()));
            let mut rf = serde_json::Map::new();
            rf.insert("type".into(), Value::from(r.ref_type.clone()));
            if !r.id.is_empty() {
                rf.insert("id".into(), Value::from(r.id.clone()));
            }
            if !r.hash.is_empty() {
                rf.insert("hash".into(), Value::from(r.hash.clone()));
            }
            o.insert("ref".into(), Value::Object(rf));
            o.insert("on".into(), Value::Bool(r.on));
            o.insert("lastId".into(), Value::from(r.last_id));
            o.insert("sinc".into(), Value::from(r.synced_at));
            o.insert("at".into(), Value::from(now));
        }
    }
}

async fn list_chats_ctx(ctx: &TransferCtx, client: &Client) {
    use std::collections::{HashMap, HashSet};
    if !ctx.shared.ui.lock().map(|u| u.logged_in).unwrap_or(false) {
        ctx.shared.log("Sign in before loading chats.");
        return;
    }
    let (main_id, folder_ids, stored): (String, HashSet<String>, HashMap<String, Value>) = {
        let idx = ctx.shared.index.lock().unwrap();
        let main_id = ctx.shared.cfg.lock().unwrap().channel.as_ref().map(|c| c.id.clone()).unwrap_or_default();
        let folder_ids = idx
            .meta
            .get("pastas")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.values()
                    .filter_map(|e| e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str()).map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let stored = idx
            .meta
            .get("sync")
            .and_then(|v| v.get("chats"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        (main_id, folder_ids, stored)
    };
    let mut rows: Vec<ChatRow> = Vec::new();
    {
        let st = stored.get("self");
        rows.push(ChatRow {
            key: "self".into(),
            title: "Saved Messages".into(),
            kind: "Saved Messages".into(),
            mine: true,
            ref_type: "self".into(),
            id: String::new(),
            hash: String::new(),
            on: st.and_then(|v| v.get("on")).and_then(|v| v.as_bool()).unwrap_or(true),
            last_id: st.and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0) as i32,
            synced_at: st.and_then(|v| v.get("sinc")).and_then(|v| v.as_i64()).unwrap_or(0),
        });
    }
    let mut dialogs = client.iter_dialogs();
    let mut checked = 0u32;
    while checked < 2000 {
        let d = match dialogs.next().await {
            Ok(Some(d)) => d,
            Ok(None) => break,
            Err(e) => {
                ctx.shared.log(format!("Chat list failed: {e}"));
                break;
            }
        };
        checked += 1;
        match &d.peer {
            grammers_client::peer::Peer::Channel(ch) => {
                let raw = &ch.raw;
                if raw.left {
                    continue;
                }
                let id_s = raw.id.to_string();
                if main_id == id_s || folder_ids.contains(&id_s) {
                    continue;
                }
                if raw.creator && raw.broadcast && raw.username.is_none() {
                    continue;
                }
                let key = format!("c{}", raw.id);
                let st = stored.get(&key);
                let mine = raw.creator;
                rows.push(ChatRow {
                    key,
                    title: raw.title.clone(),
                    kind: if raw.megagroup { "Group".into() } else { "Channel".into() },
                    mine,
                    ref_type: "channel".into(),
                    id: id_s,
                    hash: raw.access_hash.unwrap_or(0).to_string(),
                    on: st.and_then(|v| v.get("on")).and_then(|v| v.as_bool()).unwrap_or(mine),
                    last_id: st.and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    synced_at: st.and_then(|v| v.get("sinc")).and_then(|v| v.as_i64()).unwrap_or(0),
                });
            }
            grammers_client::peer::Peer::Group(g) => {
                let tl::enums::Chat::Chat(raw) = &g.raw else { continue };
                if raw.left {
                    continue;
                }
                let key = format!("g{}", raw.id);
                let st = stored.get(&key);
                let mine = raw.creator;
                rows.push(ChatRow {
                    key,
                    title: raw.title.clone(),
                    kind: "Group".into(),
                    mine,
                    ref_type: "chat".into(),
                    id: raw.id.to_string(),
                    hash: String::new(),
                    on: st.and_then(|v| v.get("on")).and_then(|v| v.as_bool()).unwrap_or(mine),
                    last_id: st.and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    synced_at: st.and_then(|v| v.get("sinc")).and_then(|v| v.as_i64()).unwrap_or(0),
                });
            }
            _ => {}
        }
    }
    persist_chat_rows_ctx(ctx, &rows);
    let n = rows.len();
    *ctx.shared.chats.lock().unwrap() = rows;
    {
        let mut u = ctx.shared.ui.lock().unwrap();
        u.chats_loaded = true;
        u.sync_status = format!("{n} chat(s) loaded.");
    }
    ctx.shared.log(format!("Loaded {n} chat(s) for sync."));
}

fn chat_ref_of_entry(v: &Value) -> Option<(String, ChatRef)> {
    let title = v.get("title").and_then(|t| t.as_str()).unwrap_or("Chat").to_string();
    let rf = v.get("ref")?;
    let kind = rf.get("type").and_then(|t| t.as_str()).unwrap_or("channel").to_string();
    let id = rf.get("id").and_then(|i| i.as_str()).map(|s| s.to_string());
    let hash = rf.get("hash").and_then(|i| i.as_str()).map(|s| s.to_string());
    Some((title, ChatRef { kind, id, hash }))
}

async fn import_chats_ctx(ctx: &TransferCtx, client: &Client) -> usize {
    use std::collections::HashSet;
    let entries: Vec<(String, Value)> = {
        let idx = ctx.shared.index.lock().unwrap();
        idx.meta
            .get("sync")
            .and_then(|v| v.get("chats"))
            .and_then(|v| v.as_object())
            .map(|m| m.iter().filter(|(_, v)| v.get("on").and_then(|b| b.as_bool()).unwrap_or(false)).map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    };
    if entries.is_empty() {
        ctx.shared.ui.lock().unwrap().sync_status = "Select at least one chat, then click Save selection.".into();
        return 0;
    }
    let mut known: HashSet<String> = {
        let idx = ctx.shared.index.lock().unwrap();
        let mut s = HashSet::new();
        for n in idx.nodes.values() {
            if !n.is_dir() {
                for pt in n.parts() {
                    s.insert(tag_parte(pt));
                }
            }
        }
        s
    };
    let mut total = 0usize;
    for (key, v) in entries {
        let Some((title, chat)) = chat_ref_of_entry(&v) else { continue };
        let Ok(peer) = peer_from_chat(&chat) else { continue };
        let key_pre = chat_key(&chat);
        let folder = format!("{}/{}", crate::sync::PASTA_RAIZ, crate::sync::nome_seguro(&title, "Chat"));
        let last_id = v.get("lastId").and_then(|x| x.as_i64()).unwrap_or(0) as i32;
        let mut maior = last_id;
        let mut novos = 0usize;
        let mut it = client.iter_messages(peer);
        loop {
            let msg = match it.next().await {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(e) => {
                    ctx.shared.log(format!("Sync error in \"{title}\": {e}"));
                    break;
                }
            };
            let id = msg.id();
            if id <= last_id {
                break;
            }
            if id > maior {
                maior = id;
            }
            let Some((name, size, mime)) = media_file_info(&msg) else { continue };
            let tag = format!("{key_pre}:{id}");
            if known.contains(&tag) {
                continue;
            }
            let mtime = message_time_ms(&msg);
            let dir = format!("{folder}/{}", crate::sync::categoria(&name, &mime));
            let added = {
                let mut idx = ctx.shared.index.lock().unwrap();
                let _ = idx.mkdirp(&dir, true);
                let p = free_path(&idx, &format!("{dir}/{}", crate::sync::nome_seguro(&name, &format!("file_{id}"))));
                if idx.tombstone_at(&key_of(&p)) >= mtime {
                    None
                } else {
                    let part = Part {
                        msg_id: id,
                        size,
                        chat: Some(chat.clone()),
                        dono: None,
                        cx: None,
                        thumb: None,
                    };
                    match idx.put_file(&p, size, vec![part], mtime) {
                        Ok(_) => Some(p),
                        Err(_) => None,
                    }
                }
            };
            if let Some(_p) = added {
                known.insert(tag);
                novos += 1;
                total += 1;
                if novos % 10 == 0 {
                    ctx.shared.ui.lock().unwrap().sync_status = format!("Syncing: {title} -> {novos} new file(s)...");
                }
            }
        }
        {
            let mut idx = ctx.shared.index.lock().unwrap();
            let now = crypto::now_ms();
            let map = idx.sync_chats_mut();
            if let Some(e) = map.get_mut(&key).and_then(|x| x.as_object_mut()) {
                e.insert("lastId".into(), Value::from(maior));
                e.insert("sinc".into(), Value::from(now));
                e.insert("at".into(), Value::from(now));
            }
            idx.rev += 1;
        }
        ctx.shared.save_index();
        if novos > 0 {
            ctx.shared.log(format!("Sync: {title} -> {novos} new file(s)."));
        }
    }
    if total > 0 {
        ctx.shared.touch_index();
    }
    total
}

async fn sync_channels_ctx(ctx: &TransferCtx, client: &Client) {
    if !ctx.shared.ui.lock().map(|u| u.logged_in).unwrap_or(false) {
        return;
    }
    if !ctx.shared.cfg.lock().unwrap().folder_channels {
        return;
    }
    let main_channel = {
        let cfg = ctx.shared.cfg.lock().unwrap();
        cfg.channel.as_ref().and_then(|c| c.id.parse::<i64>().ok())
    };
    let mut existing: Vec<(String, String)> = {
        let idx = ctx.shared.index.lock().unwrap();
        idx.meta
            .get("pastas")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.iter()
                    .map(|(k, e)| {
                        let id = e.get("ref").and_then(|r| r.get("id")).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let path = e.get("path").and_then(|v| v.as_str()).unwrap_or(k).to_string();
                        (id, path)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut candidates: Vec<(String, String, String)> = Vec::new();
    let mut dialogs = client.iter_dialogs();
    let mut checked = 0u32;
    while checked < 400 {
        let d = match dialogs.next().await {
            Ok(Some(d)) => d,
            Ok(None) => break,
            Err(e) => {
                ctx.shared.log(format!("Channel sync failed: {e}"));
                return;
            }
        };
        checked += 1;
        let grammers_client::peer::Peer::Channel(ch) = &d.peer else { continue };
        let raw = &ch.raw;
        if main_channel == Some(raw.id as i64) || !raw.creator || !raw.broadcast || raw.username.is_some() {
            continue;
        }
        let title = raw.title.clone();
        if title == MAIN_TITLE || ALT_MAIN_TITLES.contains(&title.as_str()) {
            continue;
        }
        let id_s = raw.id.to_string();
        let hash_s = raw.access_hash.unwrap_or(0).to_string();
        if let Some(pos) = existing.iter().position(|(i, _)| *i == id_s) {
            let (_, path) = existing.remove(pos);
            let missing = !path.starts_with('/') || ctx.shared.index.lock().unwrap().get(&path).is_none();
            if missing {
                candidates.push((id_s, hash_s, title));
            }
            continue;
        }
        candidates.push((id_s, hash_s, title));
    }
    let mut changed = false;
    for (id_s, hash_s, title) in candidates {
        let base = crate::index::safe_name(&title, "Folder");
        if ctx.shared.index.lock().unwrap().get(&format!("/{base}")).map(|n| !n.is_dir()).unwrap_or(false) {
            continue;
        }
        let added = {
            let mut idx = ctx.shared.index.lock().unwrap();
            let mut path = format!("/{base}");
            let mut n = 2;
            while idx.get(&path).is_some() {
                path = format!("/{base} ({n})");
                n += 1;
            }
            if idx.mkdirp(&path, true).is_ok() {
                let entry = make_pasta_entry(&path, &title, &id_s, &hash_s);
                idx.pastas_mut().insert(key_of(&path), entry);
                idx.rev += 1;
                Some(path)
            } else {
                None
            }
        };
        if let Some(path) = added {
            changed = true;
            ctx.shared.save_index();
            ctx.shared.log(format!("Folder {path} created from Telegram channel \"{title}\"."));
        }
    }
    if changed {
        ctx.shared.touch_index();
    }
}

async fn folders_cycle_ctx(ctx: &TransferCtx, client: &Client) {
    if !ctx.shared.ui.lock().map(|u| u.logged_in).unwrap_or(false) {
        return;
    }
    if !ctx.shared.cfg.lock().unwrap().folder_channels {
        ctx.sync_times.lock().unwrap().last_folders = Some(Instant::now());
        return;
    }
    sync_channels_ctx(ctx, client).await;
    let entries: Vec<(String, String, ChatRef, i32)> = {
        let idx = ctx.shared.index.lock().unwrap();
        idx.meta
            .get("pastas")
            .and_then(|v| v.as_object())
            .map(|m| {
                m.iter()
                    .filter_map(|(k, e)| {
                        if e.get("off").and_then(|o| o.as_bool()).unwrap_or(false) {
                            return None;
                        }
                        let path = e.get("path").and_then(|p| p.as_str())?.to_string();
                        let rf = e.get("ref")?;
                        let id = rf.get("id").and_then(|v| v.as_str())?.to_string();
                        let hash = rf.get("hash").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let last = e.get("lastId").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
                        Some((k.clone(), path, ChatRef::channel(&id, &hash), last))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    for (k, path, chat, last_id) in entries {
        let Ok(peer) = peer_from_chat(&chat) else { continue };
        let key_pre = chat_key(&chat);
        let mut maior = last_id;
        let mut novos = 0usize;
        let mut it = client.iter_messages(peer);
        loop {
            let msg = match it.next().await {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(_) => break,
            };
            let id = msg.id();
            if id <= last_id {
                break;
            }
            if id > maior {
                maior = id;
            }
            let text = msg.text();
            if text.starts_with("🔒 ") || text.starts_with("📁 ") {
                continue;
            }
            let Some((name, size, _mime)) = media_file_info(&msg) else { continue };
            let tag = format!("{key_pre}:{id}");
            let known = {
                let idx = ctx.shared.index.lock().unwrap();
                idx.used_tags().contains(&tag)
            };
            if known {
                continue;
            }
            let mtime = message_time_ms(&msg);
            let added = {
                let mut idx = ctx.shared.index.lock().unwrap();
                let p = free_path(&idx, &format!("{}/{}", path, crate::sync::nome_seguro(&name, &format!("file_{id}"))));
                if idx.get(&parent_of(&p)).map(|n| !n.is_dir()).unwrap_or(true) {
                    let _ = idx.mkdirp(&parent_of(&p), true);
                }
                let part = Part {
                    msg_id: id,
                    size,
                    chat: Some(chat.clone()),
                    dono: Some(true),
                    cx: None,
                    thumb: None,
                };
                idx.put_file(&p, size, vec![part], mtime).is_ok()
            };
            if added {
                novos += 1;
            }
        }
        if maior != last_id {
            {
                let mut idx = ctx.shared.index.lock().unwrap();
                let now = crypto::now_ms();
                let map = idx.pastas_mut();
                if let Some(e) = map.get_mut(&k).and_then(|v| v.as_object_mut()) {
                    e.insert("lastId".into(), Value::from(maior));
                    e.insert("at".into(), Value::from(now));
                }
                idx.rev += 1;
            }
            ctx.shared.save_index();
            if novos > 0 {
                ctx.shared.log(format!("Folder {path}: {novos} new file(s) from its channel."));
                ctx.shared.touch_index();
            }
        }
    }
}

async fn sync_now_ctx(ctx: &TransferCtx, client: &Client) {
    if !ctx.shared.ui.lock().map(|u| u.logged_in).unwrap_or(false) {
        return;
    }
    {
        let mut u = ctx.shared.ui.lock().unwrap();
        u.sync_running = true;
        u.sync_status = "Syncing...".into();
    }
    let total = import_chats_ctx(ctx, client).await;
    folders_cycle_ctx(ctx, client).await;
    let msg = format!("Sync finished: {total} new file(s) in the drive.");
    {
        let mut u = ctx.shared.ui.lock().unwrap();
        u.sync_running = false;
        u.sync_status = msg.clone();
    }
    ctx.shared.log(msg);
    ctx.sync_times.lock().unwrap().last_auto_sync = Some(Instant::now());
}

async fn reactivate_folder_ctx(ctx: &TransferCtx, client: &Client, key: &str) {
    let path = {
        let mut idx = ctx.shared.index.lock().unwrap();
        let map = idx.pastas_mut();
        let Some(e) = map.get_mut(key).and_then(|v| v.as_object_mut()) else { return };
        let path = e.get("path").and_then(|p| p.as_str()).unwrap_or("/").to_string();
        e.insert("off".into(), Value::Bool(false));
        e.insert("lastId".into(), Value::from(0));
        e.insert("at".into(), Value::from(crypto::now_ms()));
        let _ = idx.mkdirp(&path, true);
        idx.clear_tombstones_prefix(&path);
        idx.rev += 1;
        let _ = idx.save(&ctx.shared.index_path());
        path
    };
    ctx.shared.log(format!("Folder {path} is back in the drive."));
    ctx.shared.touch_index();
    folders_cycle_ctx(ctx, client).await;
}

async fn check_changes_ctx(ctx: &TransferCtx, client: &Client) -> Result<String, String> {
    let peer = ctx.main_peer()?;
    let Some((msg_id, data)) = find_latest_index_with(client, peer).await? else {
        return Ok("No index backup in the channel yet.".into());
    };
    let last_backup = ctx.shared.cfg.lock().unwrap().last_backup_msg_id;
    if last_backup.map(|last| msg_id <= last).unwrap_or(false) {
        return Ok("The drive is up to date.".into());
    }
    let base = std::fs::read(ctx.shared.dir.join("indice-base.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
    let local_json = ctx.shared.index.lock().unwrap().to_json();
    let (merged, igual) = crate::sync::mesclar_indices(base.as_ref(), &local_json, &data);
    let new_idx = IndexStore::from_json(&merged);
    *ctx.shared.index.lock().unwrap() = new_idx;
    ctx.write_base(&data);
    ctx.shared.cfg.lock().unwrap().last_backup_msg_id = Some(msg_id);
    ctx.shared.save_cfg();
    ctx.shared.save_index();
    if !igual {
        ctx.shared.touch_index();
    }
    Ok(format!("Changes checked: index from message {msg_id} applied."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_normalization() {
        assert_eq!(normalize_phone("+213 558 59 11 86").unwrap(), "+213558591186");
        assert_eq!(normalize_phone("00213 558 59 11 86").unwrap(), "+213558591186");
        assert_eq!(normalize_phone("213558591186").unwrap(), "+213558591186");
        assert_eq!(normalize_phone("+213-558-59-11-86").unwrap(), "+213558591186");
        assert!(normalize_phone("").is_err());
        assert!(normalize_phone("abc").is_err());
        assert!(normalize_phone("0558591186").is_err());
        assert_eq!(normalize_phone("+213 0558 59 11 86").unwrap(), "+213558591186");
        assert_eq!(normalize_phone("0033 06 12 34 56 78").unwrap(), "+33612345678");
        assert_eq!(normalize_phone("+1 555 123 4567").unwrap(), "+15551234567");
        assert!(normalize_phone("+1234567").is_err());
        assert!(normalize_phone("+1234567890123456").is_err());
    }

    #[test]
    fn friendly_messages() {
        let e = "request error: rpc error 400: PHONE_NUMBER_INVALID caused by auth.sendCode";
        let m = friendly_error(e, Some("+21355591186"));
        assert!(m.contains("+21355591186"), "{m}");
        assert!(m.contains("Example"), "{m}");
        assert!(friendly_error("rpc error 420: FLOOD_WAIT_37", None).contains("37"));
        assert!(friendly_error("rpc error 400: API_ID_INVALID", None).contains("API ID"));
        assert!(friendly_error("rpc error 400: PASSWORD_HASH_INVALID", None).contains("password"));
    }

    #[test]
    fn download_step_alignment() {
        assert_eq!(dl_aligned_step(0), (0, DL_CHUNK));
        assert_eq!(dl_aligned_step(524_288), (524_288, DL_CHUNK));
        assert_eq!(dl_aligned_step(786_432), (786_432, 262_144));
        assert_eq!(dl_aligned_step(1_044_480), (1_044_480, 4096));
        assert_eq!(dl_aligned_step(1_048_576), (1_048_576, DL_CHUNK));
        assert_eq!(dl_aligned_step(123), (0, DL_CHUNK));
        assert_eq!(dl_aligned_step(786_500), (786_432, 262_144));
        for off in [0u64, 1, 4096, 131_072, 524_288, 786_432, 1_044_480, 1_048_575, 1_048_576] {
            let (a, lim) = dl_aligned_step(off);
            assert_eq!(a % 4096, 0);
            assert!(lim >= 4096 && lim <= DL_CHUNK && lim.is_power_of_two());
            assert!((a % 1_048_576) + lim as u64 <= 1_048_576);
        }
    }

    #[test]
    fn flood_wait_parsing() {
        assert_eq!(flood_wait_secs("rpc error 420: FLOOD_WAIT_37"), Some(37));
        assert_eq!(flood_wait_secs("rpc error 420: FLOOD_PREMIUM_WAIT_120"), Some(120));
        assert_eq!(flood_wait_secs("rpc error 420: SLOWMODE_WAIT_15"), Some(15));
        assert_eq!(flood_wait_secs("flood_wait_9"), Some(9));
        assert_eq!(flood_wait_secs("rpc error 400: API_ID_INVALID"), None);
    }

    #[test]
    fn transient_send_errors() {
        assert!(is_transient_send_err("request timed out"));
        assert!(is_transient_send_err("rpc error 500: INTERNAL"));
        assert!(is_transient_send_err("rpc error 500: RPC_CALL_FAIL"));
        assert!(is_transient_send_err("io error: connection reset"));
        assert!(is_transient_send_err("Io(UnexpectedEof)"));
        assert!(!is_transient_send_err("rpc error 401: SESSION_EXPIRED"));
        assert!(!is_transient_send_err("rpc error 403: PERMISSION_DENIED"));
        assert!(!is_transient_send_err("rpc error 303: MIGRATION"));
        assert!(!is_transient_send_err("rpc error 400: MEDIA_CAPTION_TOO_LONG"));
    }
}
