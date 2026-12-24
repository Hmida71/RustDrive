//! Local WebDAV server (127.0.0.1) exposing the index + Telegram as a filesystem.
use crate::app::{Command, LiveProgress, Shared, UploadSource};
use crate::crypto::now_ms;
use crate::index::{base_of, norm, parent_of, tag_parte, ChatRef, IdxErr, IndexStore, Node, Part};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader, SeekFrom};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

pub const PART_SIZE: u64 = 1900 * 1024 * 1024;
const IN_MEM_PUT_LIMIT: usize = 4 * 1024 * 1024;
/// Direct upload mode: how far the copy may run ahead of Telegram before the WebDAV
/// reader pauses. Keeps the Windows copy window at the real upload speed.
const LIVE_WINDOW: u64 = 10 * 512 * 1024;
const FAKE_TOTAL: u64 = 1024u64.pow(5); // 1 PB

fn xml_esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

fn href_of(p: &str, is_dir: bool) -> String {
    let enc = norm(p)
        .split('/')
        .map(|seg| {
            let mut o = String::new();
            for b in seg.bytes() {
                if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                    o.push(b as char);
                } else {
                    o.push_str(&format!("%{b:02X}"));
                }
            }
            o
        })
        .collect::<Vec<_>>()
        .join("/");
    if is_dir && !enc.ends_with('/') {
        format!("{enc}/")
    } else {
        enc
    }
}

fn pct_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = (bytes[i + 1] as char).to_digit(16);
            let l = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (h, l) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn mime_of(p: &str) -> &'static str {
    let ext = p.rsplit('.').next().unwrap_or("").to_lowercase();
    match ext.as_str() {
        "txt" | "log" | "md" => "text/plain",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "rar" => "application/vnd.rar",
        "7z" => "application/x-7z-compressed",
        "exe" => "application/vnd.microsoft.portable-executable",
        _ => "application/octet-stream",
    }
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn date_parts(ms: i64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, mo, d) = civil_from_days(days);
    let wd = (days + 4).rem_euclid(7) as u32;
    ((y), mo, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32, wd)
}

fn http_date(ms: i64) -> String {
    const DOW: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (y, mo, d, h, mi, s, wd) = date_parts(ms);
    format!("{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT", DOW[wd as usize], d, MON[(mo - 1) as usize], y, h, mi, s)
}

fn iso_date(ms: i64) -> String {
    let (y, mo, d, h, mi, s, _) = date_parts(ms);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z", y, mo, d, h, mi, s)
}

fn prop_xml(node: &Node, idx: &IndexStore) -> String {
    let is_dir = node.is_dir();
    let mtime = if node.mtime > 0 { node.mtime } else { now_ms() };
    let ctime = if node.ctime > 0 { node.ctime } else { mtime };
    let name = if node.path == "/" { "RustDrive".to_string() } else { base_of(&node.path) };
    let mut props = format!(
        "<D:displayname>{}</D:displayname><D:getlastmodified>{}</D:getlastmodified><D:creationdate>{}</D:creationdate>",
        xml_esc(&name),
        http_date(mtime),
        iso_date(ctime)
    );
    if is_dir {
        props.push_str("<D:resourcetype><D:collection/></D:resourcetype>");
        if node.path == "/" {
            let used = idx.stats().2;
            props.push_str(&format!(
                "<D:quota-used-bytes>{used}</D:quota-used-bytes><D:quota-available-bytes>{}</D:quota-available-bytes>",
                FAKE_TOTAL.saturating_sub(used)
            ));
        }
    } else {
        let ext_etag = node.parts().iter().map(tag_parte).collect::<Vec<_>>().join("-");
        props.push_str(&format!(
            "<D:resourcetype/><D:getcontentlength>{}</D:getcontentlength><D:getcontenttype>{}</D:getcontenttype><D:getetag>\"{}-{}\"</D:getetag>",
            node.size(),
            mime_of(&node.path),
            ext_etag,
            node.size()
        ));
    }
    props.push_str("<D:supportedlock><D:lockentry><D:lockscope><D:exclusive/></D:lockscope><D:locktype><D:write/></D:locktype></D:lockentry></D:supportedlock>");
    format!(
        "<D:response><D:href>{}</D:href><D:propstat><D:prop>{}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>",
        xml_esc(&href_of(&node.path, is_dir)),
        props
    )
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
}

enum BodyKind {
    None,
    Length(u64),
    Chunked,
}

struct BodyReader<'a> {
    reader: &'a mut BufReader<TcpStream>,
    kind: BodyKind,
    left: u64,
    chunk_left: u64,
    done: bool,
}

impl<'a> BodyReader<'a> {
    fn new(reader: &'a mut BufReader<TcpStream>, headers: &HashMap<String, String>) -> Self {
        let te = headers.get("transfer-encoding").cloned().unwrap_or_default().to_lowercase();
        let kind = if te.contains("chunked") {
            BodyKind::Chunked
        } else if let Some(cl) = headers.get("content-length").and_then(|v| v.trim().parse::<u64>().ok()) {
            BodyKind::Length(cl)
        } else {
            BodyKind::None
        };
        let left = match &kind {
            BodyKind::Length(n) => *n,
            _ => 0,
        };
        BodyReader { reader, kind, left, chunk_left: 0, done: false }
    }

    async fn read_some(&mut self, max: usize) -> std::io::Result<Option<Vec<u8>>> {
        if self.done || max == 0 {
            return Ok(None);
        }
        match &mut self.kind {
            BodyKind::None => {
                self.done = true;
                Ok(None)
            }
            BodyKind::Length(_) => {
                if self.left == 0 {
                    self.done = true;
                    return Ok(None);
                }
                let want = (self.left.min(max as u64)) as usize;
                let mut buf = vec![0u8; want];
                let n = self.reader.read(&mut buf).await?;
                if n == 0 {
                    self.done = true;
                    return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "upload truncated"));
                }
                buf.truncate(n);
                self.left -= n as u64;
                Ok(Some(buf))
            }
            BodyKind::Chunked => loop {
                if self.chunk_left == 0 {
                    let mut line = String::new();
                    let n = self.reader.read_line(&mut line).await?;
                    if n == 0 {
                        self.done = true;
                        return Ok(None);
                    }
                    let t = line.trim();
                    let hex = t.split(';').next().unwrap_or("").trim();
                    let size = u64::from_str_radix(hex, 16).unwrap_or(0);
                    if size == 0 {
                        // consume trailers until empty line
                        loop {
                            let mut l = String::new();
                            let n = self.reader.read_line(&mut l).await?;
                            if n == 0 || l.trim().is_empty() {
                                break;
                            }
                        }
                        self.done = true;
                        return Ok(None);
                    }
                    self.chunk_left = size;
                }
                let want = self.chunk_left.min(max as u64) as usize;
                let mut buf = vec![0u8; want];
                let n = self.reader.read(&mut buf).await?;
                if n == 0 {
                    self.done = true;
                    return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "chunked upload truncated"));
                }
                buf.truncate(n);
                self.chunk_left -= n as u64;
                if self.chunk_left == 0 {
                    let mut crlf = [0u8; 2];
                    let _ = self.reader.read_exact(&mut crlf).await;
                }
                return Ok(Some(buf));
            },
        }
    }

    async fn read_all(&mut self, cap: usize) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        while let Some(c) = self.read_some(65536).await? {
            out.extend_from_slice(&c);
            if out.len() > cap {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "body too large"));
            }
        }
        Ok(out)
    }
}

fn trace(msg: &str) {
    if std::env::var_os("RUSTDRIVE_TRACE").is_some() || std::env::var_os("WEBISHOUDRIVE_TRACE").is_some() {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::temp_dir().join("rustdrive-dav-trace.log"))
        {
            use std::io::Write;
            let _ = writeln!(f, "{msg}");
        }
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    extra: &[(&str, String)],
    body: &[u8],
    keep_alive: bool,
) -> std::io::Result<()> {
    trace(format!("-> {status} {reason} len={} ka={keep_alive} extra={:?}", body.len(), extra).as_str());
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    let mut has_len = false;
    for (k, v) in extra {
        if k.eq_ignore_ascii_case("content-length") {
            has_len = true;
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if !has_len {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    let conn_hdr = if keep_alive { "keep-alive" } else { "close" };
    head.push_str(&format!("DAV: 1,2\r\nMS-Author-Via: DAV\r\nConnection: {conn_hdr}\r\n\r\n"));
    stream.write_all(head.as_bytes()).await?;
    if !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        416 => "Range Not Satisfiable",
        423 => "Locked",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

fn parse_target(target: &str) -> String {
    let mut t = target.to_string();
    if let Some(idx) = t.find("://") {
        let rest = &t[idx + 3..];
        t = match rest.find('/') {
            Some(i) => rest[i..].to_string(),
            None => "/".to_string(),
        };
    }
    if let Some(i) = t.find(|c| c == '?' || c == '#') {
        t.truncate(i);
    }
    norm(&pct_decode(&t))
}

fn parse_dest_path(dest: &str) -> Option<String> {
    let idx = dest.find("://")?;
    let rest = &dest[idx + 3..];
    let slash = rest.find('/')?;
    let mut p = rest[slash..].to_string();
    if let Some(i) = p.find(|c| c == '?' || c == '#') {
        p.truncate(i);
    }
    Some(norm(&pct_decode(&p)))
}

fn idx_status(e: &IdxErr) -> u16 {
    match e {
        IdxErr::NotFound => 404,
        IdxErr::Exists => 405,
        IdxErr::Conflict => 409,
        IdxErr::NotDir | IdxErr::IsDir => 409,
        IdxErr::Invalid => 403,
    }
}

async fn delete_orphans(shared: &Arc<Shared>, parts: Vec<Part>, delay: Duration) {
    if parts.is_empty() {
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let used = shared.index.lock().unwrap().used_tags();
        let mut groups: HashMap<Option<ChatRef>, Vec<i32>> = HashMap::new();
        for p in parts {
            // Imported Telegram messages (not owned by the drive) are never deleted.
            if p.chat.is_some() && p.dono != Some(true) {
                continue;
            }
            if used.contains(&tag_parte(&p)) {
                continue;
            }
            groups.entry(p.chat.clone()).or_default().push(p.msg_id);
        }
        for (chat, ids) in groups {
            let _ = shared.cmd_tx.send(Command::DeleteMsgs { chat, ids });
        }
    });
}

async fn handle_get(
    reader: &mut BufReader<TcpStream>,
    shared: &Arc<Shared>,
    path: &str,
    head_only: bool,
    range: Option<&str>,
    keep_alive: bool,
) -> std::io::Result<bool> {
    let node_opt = { shared.index.lock().unwrap().get(path).cloned() };
    let Some(node) = node_opt else {
        let s = reader.get_mut();
        write_response(s, 404, reason(404), &[], b"", keep_alive).await?;
        return Ok(keep_alive);
    };
    let s = reader.get_mut();
    if node.is_dir() {
        let items: String = {
            let idx = shared.index.lock().unwrap();
            idx.list(path)
                .iter()
                .map(|c| format!("<li><a href=\"{}\">{}{}</a></li>", xml_esc(&href_of(&c.path, c.is_dir())), xml_esc(&base_of(&c.path)), if c.is_dir() { "/" } else { "" }))
                .collect()
        };
        let html = format!("<!doctype html><meta charset=\"utf-8\"><title>{}</title><h3>{}</h3><ul>{items}</ul>", xml_esc(&node.path), xml_esc(&node.path));
        write_response(s, 200, reason(200), &[("Content-Type", "text/html; charset=utf-8".to_string())], if head_only { b"" } else { html.as_bytes() }, keep_alive).await?;
        return Ok(keep_alive);
    }

    let size = node.size();
    let parts = node.parts().to_vec();
    let encrypted = parts.iter().any(|p| p.cx.is_some());
    if encrypted && shared.key().is_none() {
        write_response(s, 403, reason(403), &[("Content-Type", "text/plain".to_string())], b"Encrypted file: the encryption password is missing on this PC", keep_alive).await?;
        return Ok(keep_alive);
    }
    if parts.iter().any(|p| p.cx.is_some() && p.mac.is_none()) {
        note_legacy_encrypted(shared, path);
    }

    // Range parsing
    let mut start: u64 = 0;
    let mut end: u64 = if size > 0 { size - 1 } else { 0 };
    let mut status = 200u16;
    if let Some(range) = range {
        if size > 0 {
            if let Some((a, b)) = parse_range(range, size) {
                start = a;
                end = b;
                status = 206;
            } else {
                let s = reader.get_mut();
                write_response(s, 416, reason(416), &[("Content-Range", format!("bytes */{size}"))], b"", keep_alive).await?;
                return Ok(keep_alive);
            }
        }
    }
    let content_len = if size == 0 { 0 } else { end - start + 1 };
    let etag = format!("\"{}-{}\"", parts.iter().map(tag_parte).collect::<Vec<_>>().join("-"), size);
    let conn_hdr = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    head.push_str(&format!("Content-Type: {}\r\n", mime_of(&node.path)));
    head.push_str(&format!("Content-Length: {content_len}\r\n"));
    head.push_str("Accept-Ranges: bytes\r\n");
    head.push_str(&format!("Last-Modified: {}\r\n", http_date(if node.mtime > 0 { node.mtime } else { now_ms() })));
    head.push_str(&format!("ETag: {etag}\r\n"));
    if status == 206 {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{size}\r\n"));
    }
    head.push_str(&format!("DAV: 1,2\r\nMS-Author-Via: DAV\r\nConnection: {conn_hdr}\r\n\r\n"));

    trace(format!("-> GET/HEAD {status} {path} cl={content_len}").as_str());
    let stream = reader.get_mut();
    stream.write_all(head.as_bytes()).await?;
    if head_only || size == 0 {
        let _ = stream.flush().await;
        return Ok(keep_alive);
    }
    shared.busy_download(1);
    let result = stream_range(stream, shared, &parts, start, end).await;
    shared.busy_download(-1);
    match result {
        Ok(()) => {
            let _ = stream.flush().await;
            Ok(keep_alive)
        }
        Err(e) => Err(e),
    }
}

fn parse_range(range: &str, size: u64) -> Option<(u64, u64)> {
    let r = range.trim();
    let idx = r.find("bytes=")?;
    let spec = &r[idx + 6..];
    let first = spec.split(',').next()?;
    let mut it = first.splitn(2, '-');
    let a = it.next()?.trim();
    let b = it.next()?.trim();
    let (start, end): (u64, u64);
    if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        start = size.saturating_sub(n);
        end = size - 1;
    } else {
        start = a.parse().ok()?;
        if b.is_empty() {
            end = size - 1;
        } else {
            end = b.parse::<u64>().ok()?.min(size - 1);
        }
    }
    if start >= size || start > end {
        return None;
    }
    Some((start, end))
}

async fn stream_range(stream: &mut TcpStream, shared: &Arc<Shared>, parts: &[Part], start: u64, end: u64) -> std::io::Result<()> {
    let key = shared.key();
    let mut part_start: u64 = 0;
    for part in parts {
        let part_end = part_start + part.size.saturating_sub(1);
        if part.size > 0 && part_end >= start && part_start <= end {
            let local_s = start.max(part_start) - part_start;
            let local_e = end.min(part_end) - part_start;
            // A part with an HMAC is always fetched whole and verified before any
            // plaintext is served. Legacy CTR-only parts still stream by range.
            let (req_start, req_end) = if part.mac.is_some() {
                (0u64, part.size.saturating_sub(1))
            } else {
                (local_s, local_e)
            };
            let (tx, rx) = oneshot::channel();
            let _ = shared.cmd_tx.send(Command::FetchRange {
                part: part.clone(),
                start: req_start,
                end: req_end,
                reply: tx,
            });
            let fetched = match rx.await {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => {
                    shared.log(format!("Download failed: {e}"));
                    return Err(std::io::Error::new(std::io::ErrorKind::Other, e));
                }
                Err(_) => return Err(std::io::Error::new(std::io::ErrorKind::Other, "worker stopped")),
            };
            let res: std::io::Result<()> = async {
                let mut f = File::open(&fetched.path).await?;
                let seek_to = local_s.saturating_sub(fetched.base);
                f.seek(SeekFrom::Start(seek_to)).await?;
                let mut pos = local_s;
                let mut remaining = local_e - local_s + 1;
                let mut buf = vec![0u8; 262144];
                while remaining > 0 {
                    let want = remaining.min(buf.len() as u64) as usize;
                    let n = f.read(&mut buf[..want]).await?;
                    if n == 0 {
                        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "cached part shorter than expected"));
                    }
                    if let Some(iv) = &part.cx {
                        let Some(k) = key else {
                            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "missing encryption key"));
                        };
                        crate::crypto::apply_ctr(&k, iv, pos, &mut buf[..n]).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
                    }
                    stream.write_all(&buf[..n]).await?;
                    pos += n as u64;
                    remaining -= n as u64;
                }
                Ok(())
            }
            .await;
            if fetched.temp {
                let _ = tokio::fs::remove_file(&fetched.path).await;
            }
            res?;
        }
        part_start += part.size;
        if part_start > end {
            break;
        }
    }
    Ok(())
}

async fn handle_put(
    reader: &mut BufReader<TcpStream>,
    shared: &Arc<Shared>,
    path: &str,
    headers: &HashMap<String, String>,
    keep_alive: bool,
) -> std::io::Result<bool> {
    let total: Option<u64> = headers.get("content-length").and_then(|v| v.trim().parse::<u64>().ok());
    let chunked = headers.get("transfer-encoding").map(|v| v.to_lowercase().contains("chunked")).unwrap_or(false);
    if path == "/" {
        let s = reader.get_mut();
        write_response(s, 405, reason(405), &[], b"Cannot write the root", false).await?;
        return Ok(false);
    }
    let existing_dir = shared.index.lock().unwrap().get(path).map(|n| n.is_dir()).unwrap_or(false);
    if existing_dir {
        let s = reader.get_mut();
        write_response(s, 405, reason(405), &[], b"Is a folder", false).await?;
        return Ok(false);
    }
    if headers.get("expect").map(|v| v.to_ascii_lowercase().contains("100-continue")).unwrap_or(false) {
        reader.get_mut().write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
        reader.get_mut().flush().await?;
    }
    // Some clients send the file before the folder's MKCOL lands: create missing parents.
    {
        let mut idx = shared.index.lock().unwrap();
        let parent = idx.get(&parent_of(path)).cloned();
        if parent.map(|p| !p.is_dir()).unwrap_or(true) {
            let _ = idx.mkdirp(&parent_of(path), true);
            shared.log(format!("Created missing folder for upload: {}", parent_of(path)));
        }
    }
    let existed = shared.index.lock().unwrap().get(path).is_some();
    let name = base_of(path);
    let n_parts: Option<u64> = match (total, chunked) {
        (Some(t), false) => Some(std::cmp::max(1, (t + PART_SIZE - 1) / PART_SIZE)),
        _ => None,
    };
    let encrypting = shared.is_encrypting();
    // Direct upload mode ("direto"): the body goes to Telegram while the copy is still
    // running. The reader pauses when the data gets ahead of Telegram, so the Windows
    // copy moves at the real upload speed. Cache mode ("cache") receives the whole part
    // first and uploads afterwards, so the copy ends at disk speed.
    let live_mode = !chunked && total.is_some() && shared.cfg.lock().unwrap().modo_envio != "cache";
    let meta_for = |part_index: usize| -> (String, String) {
        let multi = n_parts.map(|n| n > 1).unwrap_or(part_index > 0);
        let tg_name = if encrypting {
            format!("{}.tdc", crate::crypto::hex(&crate::crypto::random_bytes(8)))
        } else if multi {
            format!("{name}.parte{:03}", part_index + 1)
        } else {
            name.clone()
        };
        let suffix = if multi {
            match n_parts {
                Some(n) => format!(" (part {}/{})", part_index + 1, n),
                None => format!(" (part {})", part_index + 1),
            }
        } else {
            String::new()
        };
        let caption = if encrypting {
            "\u{1F512} RustDrive (encrypted file)".to_string()
        } else {
            format!("\u{1F4C1} {path}{suffix}")
        };
        (tg_name, caption)
    };
    shared.busy_upload(1);
    let mut parts: Vec<Part> = Vec::new();
    let mut received: u64 = 0;
    let mut failed: Option<String> = None;
    let mut body_drained = true;

    {
        let mut body = BodyReader::new(reader, headers);
        loop {
            let part_index = parts.len();
            let planned: Option<u64> = if live_mode {
                total.map(|t| t.saturating_sub(received).min(PART_SIZE))
            } else {
                None
            };
            let streaming = planned.map(|p| p > IN_MEM_PUT_LIMIT as u64).unwrap_or(false);
            let mut live_prog: Option<(Arc<LiveProgress>, oneshot::Receiver<Result<Part, String>>)> = None;
            let mut mem_buf: Vec<u8> = Vec::new();
            let mut tmp_path: Option<PathBuf> = None;
            let mut file: Option<File> = None;
            let mut part_bytes: u64 = 0;
            if streaming {
                let psize = planned.unwrap_or(0);
                let (tg_name, caption) = meta_for(part_index);
                let tmp = shared.dir.join("tmp").join(format!(
                    "upload-{}-{}.tmp",
                    crate::crypto::hex(&crate::crypto::random_bytes(6)),
                    part_index
                ));
                match File::create(&tmp).await {
                    Ok(f) => {
                        tmp_path = Some(tmp.clone());
                        file = Some(f);
                    }
                    Err(e) => {
                        failed = Some(format!("temp file error: {e}"));
                        body_drained = false;
                    }
                }
                if failed.is_none() {
                    let prog = Arc::new(LiveProgress::new());
                    let src = UploadSource::Live { path: tmp.clone(), size: psize, live: prog.clone() };
                    let (res_tx, res_rx) = oneshot::channel::<Result<Part, String>>();
                    let cmd_tx = shared.cmd_tx.clone();
                    let dest = path.to_string();
                    tokio::spawn(async move {
                        let (tx, rx) = oneshot::channel();
                        if cmd_tx.send(Command::UploadFile { src, dest, tg_name, caption, reply: tx }).is_err() {
                            let _ = res_tx.send(Err("Telegram worker stopped".to_string()));
                            return;
                        }
                        let res = match rx.await {
                            Ok(r) => r,
                            Err(_) => Err("Telegram worker stopped".to_string()),
                        };
                        let _ = res_tx.send(res);
                    });
                    live_prog = Some((prog, res_rx));
                }
            }
            loop {
                if part_bytes >= PART_SIZE || failed.is_some() {
                    break;
                }
                if streaming && planned.map(|p| part_bytes >= p).unwrap_or(false) {
                    break;
                }
                let want = (PART_SIZE - part_bytes).min(1024 * 1024) as usize;
                match body.read_some(want).await {
                    Ok(Some(chunk)) => {
                        part_bytes += chunk.len() as u64;
                        received += chunk.len() as u64;
                        if let (Some(f), Some((prog, _))) = (file.as_mut(), live_prog.as_ref()) {
                            if let Err(e) = f.write_all(&chunk).await {
                                failed = Some(format!("temp write error: {e}"));
                                body_drained = false;
                                break;
                            }
                            prog.add_written(part_bytes);
                            // Do not read faster than Telegram takes the data.
                            let mut rx_out = prog.tx_out.subscribe();
                            loop {
                                let up = *rx_out.borrow_and_update();
                                if part_bytes.saturating_sub(up) < LIVE_WINDOW {
                                    break;
                                }
                                if prog.up_failed.load(std::sync::atomic::Ordering::SeqCst) {
                                    failed = Some("upload interrupted".into());
                                    body_drained = false;
                                    break;
                                }
                                if rx_out.changed().await.is_err() {
                                    failed = Some("upload interrupted".into());
                                    body_drained = false;
                                    break;
                                }
                            }
                            if failed.is_some() {
                                break;
                            }
                        } else if file.is_none() && mem_buf.len() + chunk.len() <= IN_MEM_PUT_LIMIT {
                            mem_buf.extend_from_slice(&chunk);
                        } else {
                            if file.is_none() {
                                let tmp = shared.dir.join("tmp").join(format!(
                                    "upload-{}-{}.tmp",
                                    crate::crypto::hex(&crate::crypto::random_bytes(6)),
                                    part_index
                                ));
                                match File::create(&tmp).await {
                                    Ok(mut f) => {
                                        if !mem_buf.is_empty() {
                                            if let Err(e) = f.write_all(&mem_buf).await {
                                                failed = Some(format!("temp write error: {e}"));
                                                let _ = tokio::fs::remove_file(&tmp).await;
                                                body_drained = false;
                                                break;
                                            }
                                            mem_buf.clear();
                                            mem_buf.shrink_to_fit();
                                        }
                                        tmp_path = Some(tmp);
                                        file = Some(f);
                                    }
                                    Err(e) => {
                                        failed = Some(format!("temp file error: {e}"));
                                        body_drained = false;
                                        break;
                                    }
                                }
                            }
                            if let Some(f) = file.as_mut() {
                                if let Err(e) = f.write_all(&chunk).await {
                                    failed = Some(format!("temp write error: {e}"));
                                    body_drained = false;
                                    break;
                                }
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        failed = Some(format!("upload interrupted: {e}"));
                        body_drained = false;
                        break;
                    }
                }
            }
            if let Some(mut f) = file.take() {
                let _ = f.flush().await;
            }
            if failed.is_some() {
                if let Some((prog, _)) = live_prog.take() {
                    prog.finish_reading(false);
                }
                if let Some(p) = tmp_path.take() {
                    let _ = tokio::fs::remove_file(&p).await;
                }
                break;
            }
            if let Some((prog, res_rx)) = live_prog.take() {
                if let Some(p) = planned {
                    if part_bytes < p {
                        prog.finish_reading(false);
                        failed = Some(format!("upload interrupted: the copy stopped early ({part_bytes} of {p} bytes)"));
                        body_drained = false;
                        if let Some(pt) = tmp_path.take() {
                            let _ = tokio::fs::remove_file(&pt).await;
                        }
                        break;
                    }
                }
                prog.finish_reading(true);
                match res_rx.await {
                    Ok(Ok(part)) => {
                        parts.push(part);
                    }
                    Ok(Err(e)) => {
                        failed = Some(e);
                        body_drained = false;
                        break;
                    }
                    Err(_) => {
                        failed = Some("Telegram worker stopped".into());
                        body_drained = false;
                        break;
                    }
                }
                if part_bytes < PART_SIZE {
                    break;
                }
                continue;
            }
            if part_bytes == 0 {
                if let Some(p) = tmp_path.take() {
                    let _ = tokio::fs::remove_file(&p).await;
                }
                break;
            }
            let (tg_name, caption) = meta_for(part_index);
            let src = match tmp_path {
                Some(p) => UploadSource::File(p),
                None => UploadSource::Bytes(mem_buf),
            };
            let (tx, rx) = oneshot::channel();
            let _ = shared.cmd_tx.send(Command::UploadFile { src, dest: path.to_string(), tg_name, caption, reply: tx });
            match rx.await {
                Ok(Ok(part)) => {
                    parts.push(part);
                }
                Ok(Err(e)) => {
                    failed = Some(e);
                    body_drained = part_bytes < PART_SIZE && body.done;
                    break;
                }
                Err(_) => {
                    failed = Some("Telegram worker stopped".into());
                    body_drained = false;
                    break;
                }
            }
            if part_bytes < PART_SIZE {
                break;
            }
        }
    }

    if let Some(err) = failed {
        shared.busy_upload(-1);
        for (chat, ids) in group_ids(&parts) {
            let _ = shared.cmd_tx.send(Command::DeleteMsgs { chat, ids });
        }
        shared.log(format!("Upload failed for {path}: {err}"));
        let s = reader.get_mut();
        let ka = keep_alive && body_drained;
        write_response(s, 500, reason(500), &[("Content-Type", "text/plain".to_string())], err.as_bytes(), ka).await?;
        return Ok(ka);
    }
    if let Some(t) = total {
        if !chunked && received != t {
            shared.busy_upload(-1);
            let err = format!("Incomplete upload ({received} of {t} bytes)");
            for (chat, ids) in group_ids(&parts) {
                let _ = shared.cmd_tx.send(Command::DeleteMsgs { chat, ids });
            }
            let s = reader.get_mut();
            write_response(s, 400, reason(400), &[], err.as_bytes(), false).await?;
            return Ok(false);
        }
    }
    shared.busy_upload(-1);
    let size: u64 = parts.iter().map(|p| p.size).sum();
    let etag = format!("\"{}-{}\"", parts.iter().map(tag_parte).collect::<Vec<_>>().join("-"), size);
    let put_res = {
        let mut idx = shared.index.lock().unwrap();
        let r = idx.put_file(path, size, parts, now_ms());
        if r.is_ok() {
            let _ = idx.save(&shared.index_path());
        }
        r
    };
    let old = match put_res {
        Ok(old) => old,
        Err(e) => {
            let s = reader.get_mut();
            let code = idx_status(&e);
            write_response(s, code, reason(code), &[], b"Could not update the index", keep_alive).await?;
            return Ok(keep_alive);
        }
    };
    shared.touch_index();
    if size == 0 {
        shared.log(format!("Created empty file: {path}"));
    } else if encrypting {
        shared.log(format!("Sent to Telegram: {path} ({:.1} MB, encrypted)", size as f64 / 1048576.0));
    } else {
        shared.log(format!("Sent to Telegram: {path} ({:.1} MB)", size as f64 / 1048576.0));
    }
    delete_orphans(shared, old, Duration::from_secs(120)).await;
    let s = reader.get_mut();
    let code = if existed { 200 } else { 201 };
    write_response(s, code, reason(code), &[("ETag", etag), ("Content-Length", "0".to_string())], b"", keep_alive).await?;
    Ok(keep_alive)
}

fn group_ids(parts: &[Part]) -> Vec<(Option<ChatRef>, Vec<i32>)> {
    let mut m: HashMap<Option<String>, (Option<ChatRef>, Vec<i32>)> = HashMap::new();
    for p in parts {
        let k = p.chat.as_ref().map(|c| format!("{}:{}", c.kind, c.id.clone().unwrap_or_default()));
        m.entry(k).or_insert_with(|| (p.chat.clone(), Vec::new())).1.push(p.msg_id);
    }
    m.into_values().collect()
}

/// Start the WebDAV server on 127.0.0.1 with an ephemeral port.
pub async fn serve(shared: Arc<Shared>) {
    let port_pref: u16 = std::env::var("RUSTDRIVE_PORT")
        .or_else(|_| std::env::var("WEBISHOUDRIVE_PORT"))
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let listener = match TcpListener::bind(("127.0.0.1", port_pref)).await {
        Ok(l) => l,
        Err(e) => {
            shared.log(format!("WebDAV server could not bind: {e}"));
            return;
        }
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    shared.port.store(port, std::sync::atomic::Ordering::Relaxed);
    let _ = std::fs::write(shared.dir.join("port.txt"), port.to_string());
    shared.log(format!("WebDAV server listening on http://127.0.0.1:{port}/"));
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let sh = shared.clone();
                tokio::spawn(async move {
                    handle_conn_with_range(stream, sh).await;
                });
            }
            Err(e) => {
                shared.log(format!("WebDAV accept error: {e}"));
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

fn request_authorized(headers: &HashMap<String, String>, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if let Some(v) = headers.get("x-rustdrive-token") {
        if v.trim() == token {
            return true;
        }
    }
    if let Some(v) = headers.get("authorization") {
        let v = v.trim();
        if v.len() > 7 && v[..7].eq_ignore_ascii_case("Bearer ") && v[7..].trim() == token {
            return true;
        }
    }
    false
}

fn host_is_loopback(headers: &HashMap<String, String>) -> bool {
    match headers.get("host") {
        None => true,
        Some(h) => {
            let h = h.trim().to_ascii_lowercase();
            let name = h.split(':').next().unwrap_or("");
            name == "127.0.0.1" || name == "localhost" || name == "[::1]"
        }
    }
}

fn note_legacy_encrypted(shared: &Arc<Shared>, path: &str) {
    use std::collections::HashSet;
    use std::sync::OnceLock;
    static WARNED: OnceLock<std::sync::Mutex<HashSet<String>>> = OnceLock::new();
    let set = WARNED.get_or_init(|| std::sync::Mutex::new(HashSet::new()));
    if let Ok(mut s) = set.lock() {
        if s.insert(path.to_string()) {
            shared.log(format!(
                "Warning: {path} is a legacy encrypted file without integrity data. It can be read, but tampering cannot be detected."
            ));
        }
    }
}

async fn handle_conn_with_range(stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.trim().split_whitespace().collect();
        if parts.len() < 2 {
            let s = reader.get_mut();
            let _ = write_response(s, 400, reason(400), &[], b"Bad request", false).await;
            return;
        }
        let method = parts[0].to_ascii_uppercase();
        let path = parse_target(parts[1]);
        let http_10 = parts.get(2).map(|v| v.eq_ignore_ascii_case("HTTP/1.0")).unwrap_or(false);
        let mut headers: HashMap<String, String> = HashMap::new();
        loop {
            let mut h = String::new();
            let n = reader.read_line(&mut h).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            if h == "\r\n" || h == "\n" {
                break;
            }
            if let Some(idx) = h.find(':') {
                let k = h[..idx].trim().to_ascii_lowercase();
                let v = h[idx + 1..].trim().to_string();
                headers.entry(k).or_insert(v);
            }
        }
        if !request_authorized(&headers, &shared.token) || !host_is_loopback(&headers) {
            let s = reader.get_mut();
            let _ = write_response(
                s,
                401,
                reason(401),
                &[("WWW-Authenticate", "Bearer".to_string()), ("Content-Length", "0".to_string())],
                b"",
                false,
            )
            .await;
            return;
        }
        let conn_hdr = headers.get("connection").map(|v| v.to_ascii_lowercase()).unwrap_or_default();
        let keep_alive = if http_10 {
            conn_hdr.contains("keep-alive")
        } else {
            !conn_hdr.contains("close")
        };
        if std::env::var_os("RUSTDRIVE_TRACE").is_some() || std::env::var_os("WEBISHOUDRIVE_TRACE").is_some() {
            shared.log(format!("DAV {method} {path}"));
        }
        trace(format!("REQ {method} {path} {:?}", headers).as_str());
        let stay_open = if method == "GET" || method == "HEAD" {
            let range = headers.get("range").cloned();
            handle_get(&mut reader, &shared, &path, method == "HEAD", range.as_deref(), keep_alive).await.unwrap_or(false)
        } else {
            let req = Request { method, path, headers };
            dispatch_non_get(&mut reader, &shared, req, keep_alive).await.unwrap_or(false)
        };
        if !stay_open {
            return;
        }
    }
}

async fn dispatch_non_get(reader: &mut BufReader<TcpStream>, shared: &Arc<Shared>, req: Request, keep_alive: bool) -> std::io::Result<bool> {
    let path = req.path.clone();
    match req.method.as_str() {
        "OPTIONS" => {
            let s = reader.get_mut();
            write_response(
                s,
                200,
                reason(200),
                &[
                    ("Allow", "OPTIONS, GET, HEAD, PUT, DELETE, PROPFIND, PROPPATCH, MKCOL, MOVE, COPY, LOCK, UNLOCK".to_string()),
                    ("Content-Length", "0".to_string()),
                ],
                b"",
                keep_alive,
            )
            .await?;
            Ok(keep_alive)
        }
        "PROPFIND" => {
            {
                let mut body = BodyReader::new(reader, &req.headers);
                let _ = body.read_all(256 * 1024).await;
            }
            let (status, xml) = {
                let idx = shared.index.lock().unwrap();
                match idx.get(&path) {
                    None => (404u16, String::new()),
                    Some(node) => {
                        let only_self = req.headers.get("depth").map(|d| d.trim() == "0").unwrap_or(false);
                        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">");
                        xml.push_str(&prop_xml(node, &idx));
                        if !only_self && node.is_dir() {
                            for c in idx.list(&path) {
                                xml.push_str(&prop_xml(&c, &idx));
                            }
                        }
                        xml.push_str("</D:multistatus>");
                        (207u16, xml)
                    }
                }
            };
            let s = reader.get_mut();
            if status == 404 {
                write_response(s, 404, reason(404), &[], b"", keep_alive).await?;
            } else {
                write_response(s, 207, reason(207), &[("Content-Type", "application/xml; charset=utf-8".to_string())], xml.as_bytes(), keep_alive).await?;
            }
            Ok(keep_alive)
        }
        "PROPPATCH" => {
            let body = {
                let mut b = BodyReader::new(reader, &req.headers);
                b.read_all(1024 * 1024).await.unwrap_or_default()
            };
            let text = String::from_utf8_lossy(&body);
            let mut names: Vec<String> = Vec::new();
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'<' {
                    let start = i + 1;
                    let mut j = start;
                    while j < bytes.len() && !matches!(bytes[j], b'>' | b' ' | b'\n' | b'\r' | b'\t' | b'/') {
                        j += 1;
                    }
                    let decl_or_close = start < bytes.len() && matches!(bytes[start], b'?' | b'!' | b'/');
                    if j > start && !decl_or_close {
                        let tag = &text[start..j];
                        let local = tag.rsplit(':').next().unwrap_or(tag);
                        let skip = ["propertyupdate", "set", "remove", "prop", "multistatus", "response", "propstat", "status"];
                        if !local.is_empty() && !skip.contains(&local.to_ascii_lowercase().as_str()) && !names.contains(&local.to_string()) {
                            names.push(local.to_string());
                        }
                    }
                    i = j.max(i + 1);
                } else {
                    i += 1;
                }
            }
            let (status, href) = {
                let idx = shared.index.lock().unwrap();
                match idx.get(&path) {
                    Some(n) => (207u16, href_of(&n.path, n.is_dir())),
                    None => (404, String::new()),
                }
            };
            let s = reader.get_mut();
            if status == 404 {
                write_response(s, 404, reason(404), &[], b"", keep_alive).await?;
            } else {
                let props: String = names.iter().map(|n| format!("<Z:{n} xmlns:Z=\"urn:schemas-microsoft-com:\"/>")).collect();
                let xml = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>{}</D:href><D:propstat><D:prop>{}</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response></D:multistatus>", xml_esc(&href), props);
                write_response(s, 207, reason(207), &[("Content-Type", "application/xml; charset=utf-8".to_string())], xml.as_bytes(), keep_alive).await?;
            }
            Ok(keep_alive)
        }
        "PUT" => handle_put(reader, shared, &path, &req.headers, keep_alive).await,
        "DELETE" => {
            {
                let mut b = BodyReader::new(reader, &req.headers);
                let _ = b.read_all(64 * 1024).await;
            }
            let res = {
                let mut idx = shared.index.lock().unwrap();
                let r = idx.remove(&path);
                if r.is_ok() {
                    let _ = idx.save(&shared.index_path());
                }
                r
            };
            match res {
                Ok(parts) => {
                    shared.note_folder_removed(&path);
                    shared.touch_index();
                    delete_orphans(shared, parts, Duration::from_secs(2)).await;
                    let s = reader.get_mut();
                    write_response(s, 204, reason(204), &[("Content-Length", "0".to_string())], b"", keep_alive).await?;
                }
                Err(e) => {
                    let s = reader.get_mut();
                    let code = idx_status(&e);
                    write_response(s, code, reason(code), &[], b"", keep_alive).await?;
                }
            }
            Ok(keep_alive)
        }
        "MKCOL" => {
            {
                let mut b = BodyReader::new(reader, &req.headers);
                let _ = b.read_all(1024 * 1024).await;
            }
            let res = {
                let mut idx = shared.index.lock().unwrap();
                let r = idx.mkdir(&path);
                if r.is_ok() {
                    let _ = idx.save(&shared.index_path());
                }
                r
            };
            let s = reader.get_mut();
            match res {
                Ok(_) => {
                    shared.touch_index();
                    write_response(s, 201, reason(201), &[("Content-Length", "0".to_string())], b"", keep_alive).await?;
                }
                Err(IdxErr::Exists) => write_response(s, 405, reason(405), &[], b"Already exists", keep_alive).await?,
                Err(_) => write_response(s, 409, reason(409), &[], b"Parent folder does not exist", keep_alive).await?,
            }
            Ok(keep_alive)
        }
        "MOVE" | "COPY" => {
            {
                let mut b = BodyReader::new(reader, &req.headers);
                let _ = b.read_all(64 * 1024).await;
            }
            let Some(dest_hdr) = req.headers.get("destination") else {
                let s = reader.get_mut();
                write_response(s, 400, reason(400), &[], b"Missing Destination", keep_alive).await?;
                return Ok(keep_alive);
            };
            let Some(dest) = parse_dest_path(dest_hdr) else {
                let s = reader.get_mut();
                write_response(s, 400, reason(400), &[], b"Invalid Destination", keep_alive).await?;
                return Ok(keep_alive);
            };
            let overwrite = req.headers.get("overwrite").map(|v| !v.eq_ignore_ascii_case("F")).unwrap_or(true);
            let existed = shared.index.lock().unwrap().get(&dest).is_some();
            let res = {
                let mut idx = shared.index.lock().unwrap();
                let r = if req.method == "MOVE" {
                    idx.move_node(&path, &dest, overwrite)
                } else {
                    idx.copy_node(&path, &dest, overwrite)
                };
                if r.is_ok() {
                    let _ = idx.save(&shared.index_path());
                }
                r
            };
            match res {
                Ok(removed) => {
                    if req.method == "MOVE" {
                        shared.note_folder_move(&path, &dest, false);
                        shared.note_folder_removed(&path);
                    }
                    shared.touch_index();
                    delete_orphans(shared, removed, Duration::from_secs(2)).await;
                    let s = reader.get_mut();
                    let code = if existed { 204 } else { 201 };
                    write_response(s, code, reason(code), &[("Content-Length", "0".to_string())], b"", keep_alive).await?;
                }
                Err(e) => {
                    let s = reader.get_mut();
                    let code = idx_status(&e);
                    write_response(s, code, reason(code), &[], b"", keep_alive).await?;
                }
            }
            Ok(keep_alive)
        }
        "LOCK" => {
            {
                let mut b = BodyReader::new(reader, &req.headers);
                let _ = b.read_all(1024 * 1024).await;
            }
            {
                let mut idx = shared.index.lock().unwrap();
                if idx.get(&path).is_none() {
                    let parent_dir = idx.get(&parent_of(&path)).map(|p| p.is_dir()).unwrap_or(false);
                    if parent_dir {
                        let _ = idx.put_file(&path, 0, vec![], now_ms());
                        let _ = idx.save(&shared.index_path());
                        drop(idx);
                        shared.touch_index();
                    }
                }
            }
            let token = format!(
                "opaquelocktoken:{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
                rand::random::<u32>(),
                rand::random::<u16>(),
                rand::random::<u16>() & 0xfff,
                rand::random::<u16>() & 0xfff,
                rand::random::<u64>() & 0xffffffffffff
            );
            let xml = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope><D:depth>0</D:depth><D:timeout>Second-3600</D:timeout><D:locktoken><D:href>{token}</D:href></D:locktoken></D:activelock></D:lockdiscovery></D:prop>");
            let s = reader.get_mut();
            write_response(s, 200, reason(200), &[("Content-Type", "application/xml; charset=utf-8".to_string()), ("Lock-Token", format!("<{token}>"))], xml.as_bytes(), keep_alive).await?;
            Ok(keep_alive)
        }
        "UNLOCK" => {
            {
                let mut b = BodyReader::new(reader, &req.headers);
                let _ = b.read_all(64 * 1024).await;
            }
            let s = reader.get_mut();
            write_response(s, 204, reason(204), &[("Content-Length", "0".to_string())], b"", keep_alive).await?;
            Ok(keep_alive)
        }
        _ => {
            let s = reader.get_mut();
            write_response(s, 405, reason(405), &[], b"", false).await?;
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{UiState, UploadSource};
    use crate::config::Config;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU16};
    use std::sync::Mutex;

    #[tokio::test]
    async fn webdav_keepalive_100_continue_and_folder_put() {
        let dir = std::env::temp_dir().join(format!("wsd-dav-test-{}", crate::crypto::hex(&crate::crypto::random_bytes(4))));
        let _ = std::fs::create_dir_all(dir.join("logs"));
        let _ = std::fs::create_dir_all(dir.join("tmp"));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let shared = Arc::new(Shared {
            dir: dir.clone(),
            cfg: Mutex::new(Config::default()),
            ui: Mutex::new(UiState::default()),
            logs: Mutex::new(VecDeque::new()),
            index: Mutex::new(IndexStore::new()),
            key: Mutex::new(None),
            qr: Mutex::new(None),
            chats: Mutex::new(Vec::new()),
            port: AtomicU16::new(0),
            mounting: AtomicBool::new(false),
            token: "test-token".into(),
            cmd_tx: tx,
        });

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_shared = shared.clone();
        let srv = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_conn_with_range(stream, srv_shared).await;
        });

        let worker = tokio::spawn(async move {
            let mut next_id = 1i32;
            while let Some(cmd) = rx.recv().await {
                if let Command::UploadFile { src, reply, .. } = cmd {
                    let size = match &src {
                        UploadSource::Bytes(b) => b.len() as u64,
                        UploadSource::File(p) => std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
                        UploadSource::Live { size, .. } => *size,
                    };
                    let id = next_id;
                    next_id += 1;
                    let _ = reply.send(Ok(Part { msg_id: id, size, ..Default::default() }));
                }
            }
        });

        let mut stream = TcpStream::connect(addr).await.unwrap();
        // 1. MKCOL on keep-alive connection
        stream.write_all(b"MKCOL /site HTTP/1.1\r\nHost: 127.0.0.1\r\nX-RustDrive-Token: test-token\r\nContent-Length: 0\r\n\r\n").await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = stream.read(&mut buf).await.unwrap();
        let resp1 = String::from_utf8_lossy(&buf[..n]);
        assert!(resp1.starts_with("HTTP/1.1 201 Created"), "{resp1}");
        assert!(resp1.contains("Connection: keep-alive"), "{resp1}");

        // 2. PUT with Expect: 100-continue on the SAME TCP connection
        let payload = b"body { color: #8db8ff; }";
        let req2 = format!(
            "PUT /site/styles.css HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer test-token\r\nExpect: 100-continue\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        );
        stream.write_all(req2.as_bytes()).await.unwrap();
        let n = stream.read(&mut buf).await.unwrap();
        let cont = String::from_utf8_lossy(&buf[..n]);
        assert!(cont.starts_with("HTTP/1.1 100 Continue"), "{cont}");
        stream.write_all(payload).await.unwrap();
        let n = stream.read(&mut buf).await.unwrap();
        let resp2 = String::from_utf8_lossy(&buf[..n]);
        assert!(resp2.starts_with("HTTP/1.1 201 Created"), "{resp2}");
        assert!(resp2.contains("ETag: "), "{resp2}");

        // 3. PROPFIND on the SAME TCP connection (verify folder + file exist)
        stream.write_all(b"PROPFIND /site HTTP/1.1\r\nHost: 127.0.0.1\r\nX-RustDrive-Token: test-token\r\nDepth: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut all = Vec::new();
        loop {
            let n = stream.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
        }
        let resp3 = String::from_utf8_lossy(&all);
        assert!(resp3.starts_with("HTTP/1.1 207 Multi-Status"), "{resp3}");
        assert!(resp3.contains("/site/styles.css"), "{resp3}");

        srv.abort();
        worker.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loopback_auth_headers() {
        let mut h = HashMap::new();
        assert!(!request_authorized(&h, "tok"));
        h.insert("x-rustdrive-token".into(), "tok".into());
        assert!(request_authorized(&h, "tok"));
        assert!(!request_authorized(&h, "other"));
        let mut h2 = HashMap::new();
        h2.insert("authorization".into(), "Bearer tok".into());
        assert!(request_authorized(&h2, "tok"));
        assert!(host_is_loopback(&h2));
        assert!(!host_is_loopback(&{
            let mut h3 = HashMap::new();
            h3.insert("host".into(), "evil.example:8080".into());
            h3
        }));
    }
}
