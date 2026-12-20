//! Port of Tele2Drive's src/sync.js helpers:
//!  - category mapping and safe Windows names for imported Telegram media
//!  - migration of legacy Portuguese category folders to English names
//!  - three-way merge of the index between two computers (base / local / remote)
use crate::index::key_of;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub const PASTA_RAIZ: &str = "/Telegram";
const TOMBSTONE_TTL_MS: i64 = 30 * 24 * 3600 * 1000;

const CATEGORIAS: [(&str, &[&str]); 6] = [
    ("Photos", &["jpg", "jpeg", "png", "gif", "webp", "bmp", "heic", "heif", "tif", "tiff", "svg", "ico", "raw", "cr2", "nef", "dng", "psd"]),
    ("Videos", &["mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "3gp", "ts", "mts", "m2ts", "mpg", "mpeg", "vob"]),
    ("Music", &["mp3", "wav", "flac", "aac", "ogg", "oga", "opus", "m4a", "wma", "aif", "aiff", "mid", "midi"]),
    ("Documents", &["pdf", "doc", "docx", "xls", "xlsx", "xlsm", "ppt", "pptx", "txt", "rtf", "odt", "ods", "odp", "csv", "epub", "mobi", "azw", "azw3", "md", "json", "xml", "html", "htm", "srt", "ass"]),
    ("Programs", &["exe", "msi", "msix", "appx", "apk", "apks", "xapk", "apkm", "aab", "dmg", "pkg", "deb", "rpm", "appimage", "bat", "cmd", "ps1", "jar", "sh", "reg"]),
    ("Archives", &["zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "iso", "img", "cab"]),
];

const CATEGORIAS_ANTIGAS: [(&str, &str); 7] = [
    ("Fotos", "Photos"),
    ("Vídeos", "Videos"),
    ("Músicas", "Music"),
    ("Documentos", "Documents"),
    ("Programas", "Programs"),
    ("Compactados", "Archives"),
    ("Outros", "Other"),
];

/// Folder category for an imported file, by extension then by MIME type.
pub fn categoria(nome: &str, mime: &str) -> &'static str {
    let ext = nome.rsplit('.').next().unwrap_or("").to_lowercase();
    if nome.contains('.') {
        for (cat, exts) in CATEGORIAS {
            if exts.contains(&ext.as_str()) {
                return cat;
            }
        }
    }
    let m = mime.to_lowercase();
    if m.starts_with("image/") {
        return "Photos";
    }
    if m.starts_with("video/") {
        return "Videos";
    }
    if m.starts_with("audio/") {
        return "Music";
    }
    if m.contains("pdf") || m.contains("msword") || m.contains("officedocument") || m.starts_with("text/") {
        return "Documents";
    }
    if m.contains("android.package") || m.contains("msdownload") || m.contains("x-msi") {
        return "Programs";
    }
    if m.contains("zip") || m.contains("rar") || m.contains("7z") || m.contains("compressed") || m.contains("tar") {
        return "Archives";
    }
    "Other"
}

/// Windows-safe file name (same rules as Tele2Drive's nomeSeguro).
pub fn nome_seguro(s: &str, padrao: &str) -> String {
    let mut n: String = s
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    // collapse runs of whitespace to one space, then trim
    let mut collapsed = String::with_capacity(n.len());
    let mut last_space = false;
    for c in n.chars() {
        if c.is_whitespace() {
            if !last_space {
                collapsed.push(' ');
            }
            last_space = true;
        } else {
            collapsed.push(c);
            last_space = false;
        }
    }
    n = collapsed.trim().trim_end_matches(['.', ' ']).to_string();
    let lower = n.to_lowercase();
    let stem = lower.split('.').next().unwrap_or("");
    let reserved = matches!(stem, "con" | "prn" | "aux" | "nul") || (stem.starts_with("com") && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit())
        || (stem.starts_with("lpt") && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        n = format!("_{n}");
    }
    if n.is_empty() {
        n = if padrao.is_empty() { "unnamed".to_string() } else { padrao.to_string() };
    }
    if n.chars().count() > 150 {
        let ext: String = match n.rfind('.') {
            Some(i) => n[i..].chars().take(12).collect(),
            None => String::new(),
        };
        let keep = 150usize.saturating_sub(ext.chars().count());
        n = format!("{}{}", n.chars().take(keep).collect::<String>(), ext);
    }
    n
}

/// Rename legacy Portuguese category folders (/Telegram/<chat>/Fotos -> Photos).
/// Only the index paths change; no Telegram message is touched. Returns the count moved.
pub fn migrar_categorias(idx: &mut crate::index::IndexStore, log: &dyn Fn(&str)) -> usize {
    let mut alvos: Vec<String> = Vec::new();
    for n in idx.nodes.values() {
        if n.is_dir() {
            let segs: Vec<&str> = n.path.split('/').collect();
            // ["", "Telegram", chat, cat]
            if segs.len() == 4 && segs[1].eq_ignore_ascii_case("telegram") && CATEGORIAS_ANTIGAS.iter().any(|(pt, _)| *pt == segs[3]) {
                alvos.push(n.path.clone());
            }
        }
    }
    let mut movidos = 0;
    for p in alvos {
        let segs: Vec<&str> = p.split('/').collect();
        let (Some(chat), Some(cat)) = (segs.get(2), segs.get(3)) else { continue };
        let Some((_, novo)) = CATEGORIAS_ANTIGAS.iter().find(|(pt, _)| pt == cat) else { continue };
        let destino = format!("{PASTA_RAIZ}/{chat}/{novo}");
        if idx.get(&destino).is_some() {
            log(&format!("Category migration: kept {p} ({destino} already exists)."));
            continue;
        }
        match idx.move_node(&p, &destino, false) {
            Ok(_) => movidos += 1,
            Err(_) => log(&format!("Category migration failed for {p}.")),
        }
    }
    if movidos > 0 {
        log(&format!("Category migration: {movidos} folder(s) renamed to English."));
    }
    movidos
}

fn node_map(j: Option<&Value>) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    if let Some(arr) = j.and_then(|v| v.get("nodes")).and_then(|v| v.as_array()) {
        for n in arr {
            let path = n.get("path").and_then(|v| v.as_str()).unwrap_or("/");
            if path != "/" {
                m.insert(key_of(path), n.clone());
            }
        }
    }
    m
}

fn assinatura(n: Option<&Value>) -> Option<String> {
    let n = n?;
    let is_dir = n.get("type").and_then(|v| v.as_str()) == Some("dir");
    if is_dir {
        return Some("d".to_string());
    }
    let size = n.get("size").cloned().unwrap_or(Value::Null);
    let parts = n.get("parts").cloned().unwrap_or(Value::Null);
    let mtime = n.get("mtime").cloned().unwrap_or(Value::Null);
    Some(Value::Array(vec![size, parts, mtime]).to_string())
}

fn obj<'a>(v: Option<&'a Value>, key: &str) -> Map<String, Value> {
    v.and_then(|x| x.get(key)).and_then(|x| x.as_object()).cloned().unwrap_or_default()
}

fn merge_meta(base: Option<&Value>, local: Option<&Value>, remote: Option<&Value>) -> Value {
    let (bmeta, lmeta, rmeta) = (
        base.and_then(|v| v.get("meta")),
        local.and_then(|v| v.get("meta")),
        remote.and_then(|v| v.get("meta")),
    );
    let mut out: Map<String, Value> = Map::new();
    // start from remote meta, overlay local meta
    if let Some(r) = rmeta.and_then(|v| v.as_object()) {
        out = r.clone();
    }
    if let Some(l) = lmeta.and_then(|v| v.as_object()) {
        for (k, v) in l {
            out.insert(k.clone(), v.clone());
        }
    }
    // sync.chats: keep the newest entry per chat, lastId = max
    let cb = obj(bmeta.and_then(|m| m.get("sync")), "chats");
    let cl = obj(lmeta.and_then(|m| m.get("sync")), "chats");
    let cr = obj(rmeta.and_then(|m| m.get("sync")), "chats");
    let mut keys: HashSet<String> = HashSet::new();
    keys.extend(cl.keys().cloned());
    keys.extend(cr.keys().cloned());
    let mut chats = Map::new();
    for k in keys {
        let l = cl.get(&k);
        let r = cr.get(&k);
        let mut esc = match (l, r) {
            (None, Some(r)) => r.clone(),
            (Some(l), None) => l.clone(),
            (Some(l), Some(r)) => {
                let la = l.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
                let ra = r.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
                if la >= ra { l.clone() } else { r.clone() }
            }
            _ => continue,
        };
        if let Some(o) = esc.as_object_mut() {
            let last = [
                l.and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0),
                r.and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0),
                cb.get(&k).and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0),
            ]
            .into_iter()
            .max()
            .unwrap_or(0);
            o.insert("lastId".into(), json!(last));
        }
        chats.insert(k, esc);
    }
    let mut sync: Map<String, Value> = Map::new();
    if let Some(r) = rmeta.and_then(|m| m.get("sync")).and_then(|v| v.as_object()) {
        sync = r.clone();
    }
    if let Some(l) = lmeta.and_then(|m| m.get("sync")).and_then(|v| v.as_object()) {
        for (k, v) in l {
            sync.insert(k.clone(), v.clone());
        }
    }
    sync.insert("chats".into(), Value::Object(chats));
    out.insert("sync".into(), Value::Object(sync));
    // encryption vault: newest wins
    let lc = lmeta.and_then(|m| m.get("cifra"));
    let rc = rmeta.and_then(|m| m.get("cifra"));
    if lc.is_some() || rc.is_some() {
        let la = lc.and_then(|v| v.get("at")).and_then(|v| v.as_i64()).unwrap_or(0);
        let ra = rc.and_then(|v| v.get("at")).and_then(|v| v.as_i64()).unwrap_or(0);
        let chosen = if la >= ra { lc.or(rc) } else { rc.or(lc) };
        if let Some(c) = chosen {
            out.insert("cifra".into(), c.clone());
        } else {
            out.remove("cifra");
        }
    }
    // folders = channels: join by channel id, newest wins, lastId = max
    let mut por_canal: HashMap<String, Value> = HashMap::new();
    for lado in [bmeta.and_then(|m| m.get("pastas")), rmeta.and_then(|m| m.get("pastas")), lmeta.and_then(|m| m.get("pastas"))] {
        if let Some(map) = lado.and_then(|v| v.as_object()) {
            for e in map.values() {
                let Some(id) = e.get("ref").and_then(|r| r.get("id")).map(|v| v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string())) else { continue };
                let atual = por_canal.get(&id).cloned();
                let last = [
                    atual.as_ref().and_then(|v| v.get("lastId")).and_then(|v| v.as_i64()).unwrap_or(0),
                    e.get("lastId").and_then(|v| v.as_i64()).unwrap_or(0),
                ]
                .into_iter()
                .max()
                .unwrap_or(0);
                let ea = e.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
                let aa = atual.as_ref().and_then(|v| v.get("at")).and_then(|v| v.as_i64()).unwrap_or(0);
                let mut picked = if atual.is_none() || ea >= aa { e.clone() } else { atual.unwrap() };
                if let Some(o) = picked.as_object_mut() {
                    o.insert("lastId".into(), json!(last));
                }
                por_canal.insert(id, picked);
            }
        }
    }
    let mut ids: HashSet<String> = HashSet::new();
    for meta in [lmeta, rmeta] {
        if let Some(map) = meta.and_then(|m| m.get("pastas")).and_then(|v| v.as_object()) {
            for e in map.values() {
                if let Some(id) = e.get("ref").and_then(|r| r.get("id")).map(|v| v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string())) {
                    ids.insert(id);
                }
            }
        }
    }
    let mut pastas = Map::new();
    for id in ids {
        if let Some(e) = por_canal.get(&id) {
            if let Some(path) = e.get("path").and_then(|v| v.as_str()) {
                pastas.insert(key_of(path), e.clone());
            }
        }
    }
    out.insert("pastas".into(), Value::Object(pastas));
    Value::Object(out)
}

/// Three-way merge of two index JSON documents (same algorithm as Tele2Drive's mesclarIndices).
/// Returns (merged JSON, is_equal_to_remote).
pub fn mesclar_indices(base: Option<&Value>, local: &Value, remote: &Value) -> (Value, bool) {
    let b = node_map(base);
    let l = node_map(Some(local));
    let r = node_map(Some(remote));
    let now = crate::crypto::now_ms();
    let tl = obj(local.get("meta"), "tombstones");
    let tr = obj(remote.get("meta"), "tombstones");
    let mut keys: HashSet<String> = HashSet::new();
    keys.extend(tl.keys().cloned());
    keys.extend(tr.keys().cloned());
    let mut tombstones = Map::new();
    for k in keys {
        let at = tl.get(&k).and_then(|v| v.as_i64()).unwrap_or(0).max(tr.get(&k).and_then(|v| v.as_i64()).unwrap_or(0));
        if at > 0 && !(at > 1_000_000_000_000 && now - at > TOMBSTONE_TTL_MS) {
            tombstones.insert(k, json!(at));
        }
    }
    let mut lr_keys: HashSet<String> = HashSet::new();
    lr_keys.extend(l.keys().cloned());
    lr_keys.extend(r.keys().cloned());
    let mut out: HashMap<String, Value> = HashMap::new();
    for k in lr_keys {
        let bv = b.get(&k);
        let lv = l.get(&k);
        let rv = r.get(&k);
        let sb = assinatura(bv);
        let sl = assinatura(lv);
        let sr = assinatura(rv);
        let mut pega: Option<Value> = match (lv, rv) {
            (Some(lv), Some(rv)) => {
                if sl == sr {
                    Some(lv.clone())
                } else if sl == sb {
                    Some(rv.clone())
                } else if sr == sb {
                    Some(lv.clone())
                } else {
                    let lm = lv.get("mtime").and_then(|v| v.as_i64()).unwrap_or(0);
                    let rm = rv.get("mtime").and_then(|v| v.as_i64()).unwrap_or(0);
                    Some(if rm > lm { rv.clone() } else { lv.clone() })
                }
            }
            (Some(lv), None) => {
                if bv.is_some() && sl == sb { None } else { Some(lv.clone()) }
            }
            (None, Some(rv)) => {
                if bv.is_some() && sr == sb { None } else { Some(rv.clone()) }
            }
            (None, None) => None,
        };
        let tomb_at = tombstones.get(&k).and_then(|v| v.as_i64()).unwrap_or(0);
        if let Some(p) = &pega {
            if tomb_at > 0 {
                let node_time = p.get("mtime").and_then(|v| v.as_i64()).unwrap_or(0).max(p.get("ctime").and_then(|v| v.as_i64()).unwrap_or(0));
                if tomb_at >= node_time {
                    pega = None;
                } else {
                    tombstones.remove(&k);
                }
            }
        }
        if let Some(p) = pega {
            out.insert(k, p);
        }
    }
    let mut meta = match merge_meta(base, Some(local), Some(remote)) {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    if !tombstones.is_empty() {
        meta.insert("tombstones".into(), Value::Object(tombstones));
    } else {
        meta.remove("tombstones");
    }
    let nodes: Vec<Value> = out.into_values().collect();
    let r_keys: HashSet<String> = r.keys().cloned().collect();
    let mut igual = nodes.len() == r_keys.len()
        && nodes.iter().all(|n| {
            let path = n.get("path").and_then(|v| v.as_str()).unwrap_or("/");
            assinatura(r.get(&key_of(path))) == assinatura(Some(n))
        });
    if igual {
        let eq = |a: Option<&Value>, b: Option<&Value>| a.cloned().unwrap_or(Value::Null) == b.cloned().unwrap_or(Value::Null);
        let meta_v = Value::Object(meta.clone());
        let rm = remote.get("meta").unwrap_or(&Value::Null);
        igual = eq(meta_v.pointer("/sync/chats"), rm.pointer("/sync/chats"))
            && eq(meta_v.get("pastas"), rm.get("pastas"))
            && eq(meta_v.get("cifra"), rm.get("cifra"))
            && eq(meta_v.get("tombstones"), rm.get("tombstones"));
    }
    let rev = local.get("rev").and_then(|v| v.as_u64()).unwrap_or(0).max(remote.get("rev").and_then(|v| v.as_u64()).unwrap_or(0))
        + if igual { 0 } else { 1 };
    (
        json!({
            "app": crate::index::APP_ID,
            "version": 1,
            "rev": rev,
            "savedAt": now,
            "nodes": nodes,
            "meta": Value::Object(meta),
        }),
        igual,
    )
}
