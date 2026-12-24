//! Drive index: folder/file tree mapped to Telegram messages.
//! JSON layout is compatible with Tele2Drive (app 'xerife-teledisco', version 1).
use crate::crypto::now_ms;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const APP_ID: &str = "xerife-teledisco";

pub fn norm(p: &str) -> String {
    let replaced = p.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    format!("/{}", parts.join("/"))
}

pub fn key_of(p: &str) -> String {
    norm(p).to_lowercase()
}

pub fn parent_of(p: &str) -> String {
    let n = norm(p);
    match n.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => n[..i].to_string(),
    }
}

pub fn base_of(p: &str) -> String {
    let n = norm(p);
    match n.rfind('/') {
        Some(i) => n[i + 1..].to_string(),
        None => n,
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq, Hash)]
pub struct ChatRef {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

impl ChatRef {
    pub fn channel(id: &str, hash: &str) -> Self {
        ChatRef { kind: "channel".into(), id: Some(id.into()), hash: Some(hash.into()) }
    }
    #[allow(dead_code)]
    pub fn self_chat() -> Self {
        ChatRef { kind: "self".into(), id: None, hash: None }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
pub struct Part {
    #[serde(rename = "msgId")]
    pub msg_id: i32,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat: Option<ChatRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dono: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cx: Option<String>,
    /// HMAC-SHA256 (base64) over the encrypted part's ciphertext (v2 files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<Value>,
}

/// Message identity tag: "tdc:12" (main channel), "c123:45" (folder channel), "self:9".
pub fn tag_parte(pt: &Part) -> String {
    match &pt.chat {
        Some(c) => {
            let pre = match c.kind.as_str() {
                "self" => "self".to_string(),
                "channel" => format!("c{}", c.id.clone().unwrap_or_default()),
                "chat" => format!("g{}", c.id.clone().unwrap_or_default()),
                _ => format!("u{}", c.id.clone().unwrap_or_default()),
            };
            format!("{pre}:{}", pt.msg_id)
        }
        None => format!("tdc:{}", pt.msg_id),
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Node {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub mtime: i64,
    #[serde(default)]
    pub ctime: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<Part>>,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.kind == "dir"
    }
    pub fn size(&self) -> u64 {
        self.size.unwrap_or(0)
    }
    pub fn parts(&self) -> &[Part] {
        self.parts.as_deref().unwrap_or(&[])
    }
}

#[derive(Debug, PartialEq)]
pub enum IdxErr {
    NotFound,
    Exists,
    #[allow(dead_code)]
    Conflict,
    NotDir,
    IsDir,
    Invalid,
}

#[derive(Default)]
pub struct IndexStore {
    pub nodes: HashMap<String, Node>,
    pub children: HashMap<String, HashSet<String>>,
    pub rev: u64,
    pub meta: Map<String, Value>,
}

impl IndexStore {
    pub fn new() -> Self {
        let mut s = IndexStore::default();
        s.reset();
        s
    }

    fn reset(&mut self) {
        self.nodes.clear();
        self.children.clear();
        self.meta.clear();
        let now = now_ms();
        let root = Node { path: "/".into(), kind: "dir".into(), mtime: now, ctime: now, size: None, parts: None };
        self.nodes.insert("/".into(), root);
        self.children.insert("/".into(), HashSet::new());
    }

    pub fn load(path: &Path) -> Option<Self> {
        let raw = std::fs::read(path).ok()?;
        let data: Value = serde_json::from_slice(&raw).ok()?;
        Some(Self::from_json(&data))
    }

    pub fn from_json(data: &Value) -> Self {
        let mut s = IndexStore::new();
        s.rev = data.get("rev").and_then(|v| v.as_u64()).unwrap_or(0);
        if let Some(m) = data.get("meta").and_then(|v| v.as_object()) {
            s.meta = m.clone();
        }
        let mut list: Vec<Node> = data
            .get("nodes")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|n| serde_json::from_value::<Node>(n.clone()).ok()).collect())
            .unwrap_or_default();
        list.sort_by_key(|n| n.path.len());
        for n in list {
            if n.path == "/" {
                continue;
            }
            let key = key_of(&n.path);
            let pk = key_of(&parent_of(&n.path));
            if !s.nodes.contains_key(&pk) {
                let _ = s.mkdirp(&parent_of(&n.path), true);
            }
            if let Some(set) = s.children.get_mut(&pk) {
                set.insert(key.clone());
            }
            if n.is_dir() {
                s.children.entry(key.clone()).or_default();
            }
            s.nodes.insert(key, n);
        }
        s
    }

    pub fn to_json(&self) -> Value {
        let mut nodes: Vec<&Node> = self.nodes.values().collect();
        nodes.sort_by(|a, b| a.path.cmp(&b.path));
        json!({
            "app": APP_ID,
            "version": 1,
            "rev": self.rev,
            "savedAt": now_ms(),
            "nodes": nodes,
            "meta": Value::Object(self.meta.clone()),
        })
    }

    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.to_json()).unwrap_or_default())?;
        std::fs::rename(&tmp, file)
    }

    pub fn get(&self, p: &str) -> Option<&Node> {
        self.nodes.get(&key_of(p))
    }

    pub fn list(&self, p: &str) -> Vec<Node> {
        let k = key_of(p);
        let Some(set) = self.children.get(&k) else { return vec![] };
        let mut v: Vec<Node> = set.iter().filter_map(|c| self.nodes.get(c).cloned()).collect();
        v.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
        v
    }

    fn tomb(&mut self, k: &str, at: i64) {
        let tombstones = self
            .meta
            .entry("tombstones".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(obj) = tombstones.as_object_mut() {
            obj.insert(k.to_string(), json!(at));
        }
    }

    fn clear_tomb(&mut self, k: &str) {
        let mut empty = false;
        if let Some(obj) = self.meta.get_mut("tombstones").and_then(|v| v.as_object_mut()) {
            obj.remove(k);
            empty = obj.is_empty();
        }
        if empty {
            self.meta.remove("tombstones");
        }
    }

    pub fn clear_tombstones_prefix(&mut self, p: &str) {
        let k = key_of(p);
        let pre = if k == "/" { "/".to_string() } else { format!("{k}/") };
        let mut empty = false;
        if let Some(obj) = self.meta.get_mut("tombstones").and_then(|v| v.as_object_mut()) {
            obj.retain(|tk, _| !(tk == &k || tk.starts_with(&pre)));
            empty = obj.is_empty();
        }
        if empty {
            self.meta.remove("tombstones");
        }
    }

    fn insert(&mut self, node: Node) {
        let k = key_of(&node.path);
        let parent_path = parent_of(&node.path);
        let pk = key_of(&parent_path);
        if !self.nodes.contains_key(&pk) {
            let _ = self.mkdirp(&parent_path, true);
        }
        if let Some(set) = self.children.get_mut(&pk) {
            set.insert(k.clone());
        }
        if node.is_dir() {
            self.children.entry(k.clone()).or_default();
        }
        self.nodes.insert(k, node);
    }

    pub fn mkdirp(&mut self, p: &str, silent: bool) -> Result<Node, IdxErr> {
        let n = norm(p);
        if n == "/" {
            return Ok(self.nodes.get("/").cloned().unwrap());
        }
        if let Some(existing) = self.get(&n) {
            if !existing.is_dir() {
                return Err(IdxErr::NotDir);
            }
            return Ok(existing.clone());
        }
        let parent = parent_of(&n);
        self.mkdirp(&parent, true)?;
        let now = now_ms();
        let node = Node { path: n.clone(), kind: "dir".into(), mtime: now, ctime: now, size: None, parts: None };
        self.insert(node.clone());
        let k = key_of(&n);
        self.clear_tomb(&k);
        self.rev += if silent { 1 } else { 0 };
        Ok(node)
    }

    pub fn mkdir(&mut self, p: &str) -> Result<Node, IdxErr> {
        let n = norm(p);
        if self.get(&n).is_some() {
            return Err(IdxErr::Exists);
        }
        let parent = self.get(&parent_of(&n)).cloned();
        match parent {
            Some(par) if par.is_dir() => {}
            _ => return Err(IdxErr::NotFound),
        }
        let node = self.mkdirp(&n, true)?;
        self.rev += 1;
        Ok(node)
    }

    /// Store/update a file; returns the old parts (to delete from Telegram when no longer used).
    pub fn put_file(&mut self, p: &str, size: u64, parts: Vec<Part>, mtime: i64) -> Result<Vec<Part>, IdxErr> {
        let n = norm(p);
        let parent = self.get(&parent_of(&n)).cloned();
        match parent {
            Some(par) if par.is_dir() => {}
            _ => return Err(IdxErr::NotFound),
        }
        let old = self.get(&n).cloned();
        if let Some(o) = &old {
            if o.is_dir() {
                return Err(IdxErr::IsDir);
            }
        }
        let now = now_ms();
        let mt = if mtime > 0 { mtime } else { now };
        let node = Node {
            path: old.as_ref().map(|o| o.path.clone()).unwrap_or(n.clone()),
            kind: "file".into(),
            mtime: mt,
            ctime: old.as_ref().map(|o| o.ctime).unwrap_or(now),
            size: Some(size),
            parts: Some(parts),
        };
        if old.is_some() {
            self.nodes.insert(key_of(&n), node);
        } else {
            self.insert(node);
        }
        self.clear_tomb(&key_of(&n));
        self.rev += 1;
        Ok(old.map(|o| o.parts.unwrap_or_default()).unwrap_or_default())
    }

    /// Remove a file or folder recursively; returns all removed parts.
    pub fn remove(&mut self, p: &str) -> Result<Vec<Part>, IdxErr> {
        let k = key_of(p);
        if k == "/" {
            return Err(IdxErr::Invalid);
        }
        let node = self.nodes.get(&k).cloned().ok_or(IdxErr::NotFound)?;
        let mut removed = Vec::new();
        let now = now_ms();
        self.walk_remove(&k, now, &mut removed);
        let pk = key_of(&parent_of(&node.path));
        if let Some(set) = self.children.get_mut(&pk) {
            set.remove(&k);
        }
        self.rev += 1;
        Ok(removed)
    }

    fn walk_remove(&mut self, key: &str, now: i64, removed: &mut Vec<Part>) {
        let Some(nd) = self.nodes.get(key).cloned() else { return };
        if nd.is_dir() {
            let kids: Vec<String> = self.children.get(key).map(|s| s.iter().cloned().collect()).unwrap_or_default();
            for c in kids {
                self.walk_remove(&c, now, removed);
            }
        } else {
            removed.extend(nd.parts.unwrap_or_default());
        }
        self.nodes.remove(key);
        self.children.remove(key);
        self.tomb(key, now);
    }

    pub fn move_node(&mut self, from: &str, to: &str, overwrite: bool) -> Result<Vec<Part>, IdxErr> {
        let src = self.get(from).cloned().ok_or(IdxErr::NotFound)?;
        let dst = norm(to);
        if key_of(&dst) == key_of(from) && src.path == dst {
            return Ok(vec![]);
        }
        let fk = key_of(from);
        let dk = key_of(&dst);
        if format!("{dk}/").starts_with(&format!("{fk}/")) && dk != fk {
            return Err(IdxErr::Invalid);
        }
        match self.get(&parent_of(&dst)) {
            Some(par) if par.is_dir() => {}
            _ => return Err(IdxErr::NotFound),
        }
        let mut removed = Vec::new();
        if let Some(existing) = self.get(&dst).cloned() {
            if key_of(&dst) != fk {
                if !overwrite {
                    return Err(IdxErr::Exists);
                }
                let ek = key_of(&existing.path);
                let now = now_ms();
                self.walk_remove(&ek, now, &mut removed);
                let epk = key_of(&parent_of(&existing.path));
                if let Some(set) = self.children.get_mut(&epk) {
                    set.remove(&ek);
                }
            }
        }
        let mut items = Vec::new();
        self.collect(&fk, &mut items);
        let src_path = src.path.clone();
        let now = now_ms();
        for nd in &items {
            let k = key_of(&nd.path);
            self.nodes.remove(&k);
            self.children.remove(&k);
            self.tomb(&k, now);
        }
        let spk = key_of(&parent_of(&src_path));
        if let Some(set) = self.children.get_mut(&spk) {
            set.remove(&fk);
        }
        for mut nd in items {
            nd.path = format!("{dst}{}", &nd.path[src_path.len()..]);
            if nd.is_dir() {
                nd.mtime = now;
            }
            self.clear_tomb(&key_of(&nd.path));
            self.insert(nd);
        }
        self.rev += 1;
        Ok(removed)
    }

    fn collect(&self, key: &str, out: &mut Vec<Node>) {
        let Some(nd) = self.nodes.get(key) else { return };
        out.push(nd.clone());
        if nd.is_dir() {
            let kids: Vec<String> = self.children.get(key).map(|s| s.iter().cloned().collect()).unwrap_or_default();
            for c in kids {
                self.collect(&c, out);
            }
        }
    }

    pub fn copy_node(&mut self, from: &str, to: &str, overwrite: bool) -> Result<Vec<Part>, IdxErr> {
        let src = self.get(from).cloned().ok_or(IdxErr::NotFound)?;
        let dst = norm(to);
        let dk = key_of(&dst);
        let fk = key_of(from);
        if format!("{dk}/").starts_with(&format!("{fk}/")) && dk != fk {
            return Err(IdxErr::Invalid);
        }
        if self.get(&parent_of(&dst)).map(|p| !p.is_dir()).unwrap_or(true) {
            return Err(IdxErr::NotFound);
        }
        let mut removed = Vec::new();
        if let Some(existing) = self.get(&dst).cloned() {
            if dk != fk {
                if !overwrite {
                    return Err(IdxErr::Exists);
                }
                let now = now_ms();
                let ek = key_of(&existing.path);
                self.walk_remove(&ek, now, &mut removed);
                let epk = key_of(&parent_of(&existing.path));
                if let Some(set) = self.children.get_mut(&epk) {
                    set.remove(&ek);
                }
            }
        } else {
            // copy onto itself is a no-op
        }
        let mut items = Vec::new();
        self.collect(&fk, &mut items);
        let src_path = src.path.clone();
        for mut nd in items {
            nd.path = format!("{dst}{}", &nd.path[src_path.len()..]);
            self.clear_tomb(&key_of(&nd.path));
            self.nodes.insert(key_of(&nd.path), nd.clone());
            if nd.is_dir() {
                self.children.entry(key_of(&nd.path)).or_default();
            }
            let pk = key_of(&parent_of(&nd.path));
            self.children.entry(pk).or_default().insert(key_of(&nd.path));
        }
        self.rev += 1;
        Ok(removed)
    }

    pub fn used_tags(&self) -> HashSet<String> {
        let mut s = HashSet::new();
        for n in self.nodes.values() {
            if !n.is_dir() {
                for pt in n.parts() {
                    s.insert(tag_parte(pt));
                }
            }
        }
        s
    }

    pub fn stats(&self) -> (u64, u64, u64) {
        let mut files = 0;
        let mut dirs: i64 = -1;
        let mut bytes = 0u64;
        for n in self.nodes.values() {
            if n.is_dir() {
                dirs += 1;
            } else {
                files += 1;
                bytes += n.size();
            }
        }
        (files, dirs.max(0) as u64, bytes)
    }

    // ---------- folder channels (meta.pastas) ----------
    pub fn pasta(&self, top: &str) -> Option<&Value> {
        self.meta.get("pastas").and_then(|v| v.as_object()).and_then(|m| m.get(&key_of(top)))
    }

    pub fn pastas_mut(&mut self) -> &mut Map<String, Value> {
        let v = self.meta.entry("pastas".to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !v.is_object() {
            *v = Value::Object(Map::new());
        }
        v.as_object_mut().unwrap()
    }

    /// Folder for `meta.sync.chats` (chat selection and import checkpoints).
    pub fn sync_chats_mut(&mut self) -> &mut Map<String, Value> {
        let sync = self.meta.entry("sync".to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !sync.is_object() {
            *sync = Value::Object(Map::new());
        }
        let sync_obj = sync.as_object_mut().unwrap();
        let chats = sync_obj.entry("chats".to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !chats.is_object() {
            *chats = Value::Object(Map::new());
        }
        chats.as_object_mut().unwrap()
    }

    /// Tombstone time for a path key (0 when none).
    pub fn tombstone_at(&self, key: &str) -> i64 {
        self.meta
            .get("tombstones")
            .and_then(|v| v.as_object())
            .and_then(|m| m.get(key))
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
    }

    /// Remove folder-channel entries whose path is not a folder (old bug: one channel per root file).
    pub fn prune_pastas(&mut self) -> usize {
        let mut drop_keys: Vec<String> = Vec::new();
        if let Some(obj) = self.meta.get("pastas").and_then(|v| v.as_object()) {
            for (k, e) in obj {
                let path = e.get("path").and_then(|v| v.as_str()).unwrap_or(k);
                let is_dir = self.nodes.get(&key_of(path)).map(|n| n.is_dir()).unwrap_or(false);
                if !is_dir {
                    drop_keys.push(k.clone());
                }
            }
        }
        let n = drop_keys.len();
        if n > 0 {
            if let Some(obj) = self.meta.get_mut("pastas").and_then(|v| v.as_object_mut()) {
                for k in drop_keys {
                    obj.remove(&k);
                }
                if obj.is_empty() {
                    self.meta.remove("pastas");
                }
            }
            self.rev += 1;
        }
        n
    }

    /// Re-enable a folder-channel link after the same top folder was created again.
    pub fn pasta_clear_off(&mut self, top: &str) {
        let key = key_of(top);
        if let Some(obj) = self.meta.get_mut("pastas").and_then(|v| v.as_object_mut()) {
            if let Some(e) = obj.get_mut(&key).and_then(|v| v.as_object_mut()) {
                if e.remove("off").is_some() {
                    e.insert("at".into(), json!(now_ms()));
                    self.rev += 1;
                }
            }
        }
    }

    pub fn top_folder(p: &str) -> Option<String> {
        let n = norm(p);
        let seg = n.split('/').nth(1)?;
        if seg.is_empty() {
            return None;
        }
        let top = format!("/{seg}");
        if top.eq_ignore_ascii_case("/telegram") {
            return None;
        }
        Some(top)
    }
}

/// Safe file name for imports.
#[allow(dead_code)]
pub fn safe_name(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 32 { '_' } else { c })
        .collect();
    let t = cleaned.trim().trim_end_matches('.').to_string();
    if t.is_empty() { fallback.to_string() } else { t }
}
