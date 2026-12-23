//! User-scope configuration only. Never instantiate a client or resolve environment variables.
use super::*;
use providers::ProviderId::{Agy, Claude as Cc, Codex as Cx};
use serde_json::{Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use toml_edit::{DocumentMut, Item, Table};
use ui_theme as w;

pub(super) type Result<T> = std::result::Result<T, &'static str>;
pub(super) const BAD: &str = "mcp.broken";
pub(super) const CHANGED: &str = "mcp.changed";
pub(super) const WRITE: &str = "mcp.write";
const KEY: &str = "mcpServers";

// Keep raw members, including whitespace. Even JSON numbers inside a server can exceed u64.
pub(super) fn members(raw: &str) -> Result<Vec<(String, &str, &str)>> {
    let mut rest = raw
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or(BAD)?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    while !rest.trim().is_empty() {
        let mut keys = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let key = keys.next().ok_or(BAD)?.map_err(|_| BAD)?;
        if !seen.insert(key.clone()) {
            return Err(BAD);
        }
        let tail = rest[keys.byte_offset()..]
            .trim_start()
            .strip_prefix(':')
            .ok_or(BAD)?;
        let mut values = serde_json::Deserializer::from_str(tail).into_iter::<&RawValue>();
        let value = values.next().ok_or(BAD)?.map_err(|_| BAD)?.get();
        let next = tail[values.byte_offset()..].trim_start();
        out.push((key, &rest[..rest.len() - next.len()], value));
        if next.is_empty() {
            break;
        }
        rest = next.strip_prefix(',').ok_or(BAD)?;
    }
    Ok(out)
}

pub(super) fn replace(raw: &str, key: &str, value: Option<&str>) -> Result<String> {
    let fields = members(raw)?;
    if let Some((_, part, old)) = fields.iter().find(|m| m.0 == key) {
        let mut out = raw.to_owned();
        if let Some(v) = value {
            let start = old.as_ptr() as usize - raw.as_ptr() as usize;
            out.replace_range(start..start + old.len(), v);
        } else {
            let start = part.as_ptr() as usize - raw.as_ptr() as usize;
            let end = start + part.len();
            let range = if start > 1 {
                start - 1..end
            } else if fields.len() > 1 {
                start..end + 1
            } else {
                start..end
            };
            out.replace_range(range, "");
        }
        return Ok(out);
    }
    let mut out = raw.to_owned();
    if let Some(v) = value {
        let comma = if fields.is_empty() { "" } else { "," };
        out.insert_str(raw.len() - 1, &format!("{comma}{}:{v}", Value::from(key)));
    }
    Ok(out)
}

pub(super) fn toggle_member(
    raw: &str,
    hidden: &mut BTreeMap<String, (usize, String)>,
    name: &str,
    on: bool,
) -> Result<String> {
    let mut parts = members(raw)?
        .iter()
        .map(|x| x.1.to_string())
        .collect::<Vec<_>>();
    if on {
        let (index, part) = hidden.remove(name).ok_or(BAD)?;
        let earlier = hidden.values().filter(|(i, _)| *i < index).count();
        parts.insert(index.saturating_sub(earlier).min(parts.len()), part);
    } else {
        let i = members(raw)?
            .iter()
            .position(|x| x.0 == name)
            .ok_or(BAD)?;
        // Positions include hidden members so restoration order doesn't matter.
        let mut index = i;
        for pos in hidden.values().map(|x| x.0).collect::<BTreeSet<_>>() {
            if pos <= index {
                index += 1;
            }
        }
        hidden.insert(name.into(), (index, parts.remove(i)));
    }
    Ok(format!("{{{}}}", parts.join(",")))
}

pub(super) fn json_root(text: &str) -> Result<&str> {
    serde_json::from_str::<&RawValue>(text)
        .map(|v| v.get())
        .map_err(|_| BAD)
}

fn as_json(item: &Item) -> Value {
    if let Some(t) = item.as_table_like() {
        return Value::Object(t.iter().map(|(k, v)| (k.to_owned(), as_json(v))).collect());
    }
    if let Some(a) = item.as_array() {
        return Value::Array(a.iter().map(|v| as_json(&Item::Value(v.clone()))).collect());
    }
    if let Some(s) = item.as_str() {
        return s.into();
    }
    if let Some(b) = item.as_bool() {
        return b.into();
    }
    // Other TOML types are compared only, never converted.
    Value::String(item.to_string())
}

fn as_toml(v: &Value) -> Result<toml_edit::Value> {
    use toml_edit::{Array, InlineTable, Value as V};
    match v {
        Value::String(s) => Ok(V::from(s)),
        Value::Bool(b) => Ok(V::from(*b)),
        Value::Array(a) => {
            let mut array = Array::new();
            for v in a {
                array.push(as_toml(v)?);
            }
            Ok(V::Array(array))
        }
        Value::Object(m) => {
            let mut table = InlineTable::new();
            for (k, v) in m {
                table.insert(k, as_toml(v)?);
            }
            Ok(V::InlineTable(table))
        }
        _ => Err(BAD),
    }
}

#[derive(Clone, Default)]
struct Block {
    toml: Option<Item>,
    json: Option<String>,
    hidden: BTreeMap<String, (usize, String)>,
}
impl Block {
    fn same(&self, other: &Self) -> bool {
        // Table::fmt omits child tables. Compare as documents to include tools and env.
        self.json == other.json
            && self.hidden == other.hidden
            && (self.toml.is_none() && other.toml.is_none()
                || render(None, true, self) == render(None, true, other))
    }
    fn raw(&self) -> &str {
        self.json.as_deref().unwrap_or("{}")
    }
    fn entries(&self) -> Result<BTreeMap<String, Value>> {
        let mut entries = BTreeMap::new();
        if let Some(item) = &self.toml {
            for (k, v) in item.as_table_like().ok_or(BAD)?.iter() {
                entries.insert(k.to_owned(), as_json(v));
            }
        } else {
            for (k, _, v) in members(self.raw())? {
                entries.insert(k, serde_json::from_str(v).map_err(|_| BAD)?);
            }
            for (k, (_, part)) in &self.hidden {
                let obj: Value = serde_json::from_str(&format!("{{{part}}}")).map_err(|_| BAD)?;
                if entries.insert(k.clone(), obj[k].clone()).is_some() {
                    return Err("mcp.conflict");
                }
            }
        }
        if entries.values().any(|v| !v.is_object()) {
            return Err(BAD);
        }
        Ok(entries)
    }
    fn toggle(&mut self, id: ProviderId, name: &str, on: bool) -> Result<()> {
        match id {
            Cx => {
                let entry = self
                    .toml
                    .as_mut()
                    .and_then(|v| v.get_mut(name))
                    .ok_or(BAD)?;
                let mut flag = toml_edit::Value::from(on);
                if let Some(old) = entry.get("enabled").and_then(Item::as_value) {
                    *flag.decor_mut() = old.decor().clone();
                }
                entry["enabled"] = Item::Value(flag);
            }
            Agy => {
                let (_, _, v) = members(self.raw())?
                    .into_iter()
                    .find(|x| x.0 == name)
                    .ok_or(BAD)?;
                let next = replace(v, "disabled", Some(if on { "false" } else { "true" }))?;
                self.json = Some(replace(self.raw(), name, Some(&next))?);
            }
            Cc => {
                self.json = Some(toggle_member(self.json.as_deref().unwrap_or("{}"), &mut self.hidden, name, on)?);
            }
        }
        Ok(())
    }
    fn put(&mut self, id: ProviderId, name: &str, v: &Value, on: bool) -> Result<()> {
        if id == Cx {
            let root = self.toml.get_or_insert_with(|| {
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            });
            let mut item = Item::Value(as_toml(v)?);
            if root.is_table() {
                item = item.into_table().map(Item::Table).map_err(|_| BAD)?;
            }
            root[name] = item;
        } else {
            self.hidden.remove(name);
            self.json = Some(replace(self.raw(), name, Some(&v.to_string()))?);
        }
        if !on {
            self.toggle(id, name, false)?;
        }
        Ok(())
    }
}

pub(super) fn text_of(bytes: Option<&[u8]>, toml: bool) -> Result<&str> {
    let text =
        std::str::from_utf8(bytes.unwrap_or(if toml { b"" } else { b"{}" })).map_err(|_| BAD)?;
    Ok(text.trim_start_matches('\u{feff}'))
}

fn parse(bytes: Option<&[u8]>, toml: bool, stash: Option<&[u8]>) -> Result<Block> {
    let text = text_of(bytes, toml)?;
    let mut block = Block::default();
    if toml {
        block.toml = text
            .parse::<DocumentMut>()
            .map_err(|_| BAD)?
            .get("mcp_servers")
            .cloned();
    } else {
        block.json = members(json_root(text)?)?
            .into_iter()
            .find(|m| m.0 == KEY)
            .map(|m| m.2.to_owned());
        if let Some(sealed) = stash {
            block.hidden =
                serde_json::from_slice(&dpapi::open(sealed).map_err(|_| BAD)?).map_err(|_| BAD)?;
        }
    }
    Ok(block)
}

fn render(bytes: Option<&[u8]>, toml: bool, block: &Block) -> Result<Vec<u8>> {
    let text = text_of(bytes, toml)?;
    let mut out = if toml {
        let mut doc = text.parse::<DocumentMut>().map_err(|_| BAD)?;
        if let Some(item) = &block.toml {
            doc["mcp_servers"] = item.clone();
        } else {
            doc.remove("mcp_servers");
        }
        let mut out = doc.to_string();
        if !text.ends_with('\n') && !text.is_empty() && out.ends_with('\n') {
            out.pop();
        }
        if text.contains("\r\n") {
            out = out.replace("\r\n", "\n").replace('\n', "\r\n");
        }
        out
    } else {
        let root = json_root(text)?;
        text.replacen(root, &replace(root, KEY, block.json.as_deref())?, 1)
    };
    if bytes.is_some_and(|b| b.starts_with(b"\xef\xbb\xbf")) {
        out.insert(0, '\u{feff}');
    }
    Ok(out.into_bytes())
}

struct Config {
    id: ProviderId,
    path: PathBuf,
    stash: Option<PathBuf>,
    block: Block,
    entries: BTreeMap<String, Value>,
    error: Option<&'static str>,
}

pub(super) fn commit(vault: &Vault, folder: &str, tx: Transaction<'_>, verify: impl FnOnce() -> bool) -> Result<()> {
    vault.commit_named_backup(folder, tx).map_err(|_| WRITE)?;
    verify().then_some(()).ok_or("mcp.reverted")
}

impl Config {
    fn load(id: ProviderId, path: PathBuf, stash: Option<PathBuf>) -> Self {
        let mut file = Self {
            id,
            path,
            stash,
            block: Block::default(),
            entries: BTreeMap::new(),
            error: None,
        };
        file.error = (|| {
            file.block = file.current()?;
            file.entries = file.block.entries()?;
            for v in file.entries.values() {
                let flag = match id {
                    Cx => v.get("enabled"),
                    Agy => v.get("disabled"),
                    Cc => None,
                };
                if flag.is_some_and(|x| !x.is_boolean()) {
                    return Err(BAD);
                }
            }
            Ok(())
        })()
        .err();
        if file.error.is_some() {
            file.entries.clear();
        }
        file
    }
    fn hidden(&self) -> Result<Option<Vec<u8>>> {
        self.stash
            .as_ref()
            .map(|p| fsutil::read(p))
            .transpose()
            .map(Option::flatten)
            .map_err(|_| BAD)
    }
    fn current(&self) -> Result<Block> {
        parse(
            fsutil::read(&self.path).map_err(|_| BAD)?.as_deref(),
            self.id == Cx,
            self.hidden()?.as_deref(),
        )
    }
    fn on(&self, name: &str) -> bool {
        match self.id {
            Cx => self.entries[name]["enabled"] != false,
            Cc => !self.block.hidden.contains_key(name),
            Agy => self.entries[name]["disabled"] != true,
        }
    }
    fn save(&self, vault: &Vault, next: &Block, remove: bool) -> Result<Undo> {
        self.write_config(vault, next, remove, None)
    }
    fn write_config(
        &self,
        vault: &Vault,
        next: &Block,
        remove: bool,
        registration: Option<bool>,
    ) -> Result<Undo> {
        let old = fsutil::read(&self.path).map_err(|_| BAD)?;
        let hidden = self.hidden()?;
        if !parse(old.as_deref(), self.id == Cx, hidden.as_deref())?.same(&self.block) {
            return Err(CHANGED);
        }
        let bytes = render(old.as_deref(), self.id == Cx, next)?;
        let mut new = if remove && (bytes.is_empty() || bytes == b"{}") {
            None
        } else {
            Some(bytes)
        };
        let mut tx = Transaction::default();
        if let Some(add) = registration {
            // Preserve missing vs empty files, BOM, empty tables and original TOML formatting.
            // Restore only when the entire file is still the version we wrote.
            use sha2::{Digest, Sha256};
            let key = Sha256::digest(self.path.as_os_str().as_encoded_bytes());
            let receipt = vault.backup_root().join(format!("ai-center-{key:x}.dpapi"));
            let prior = fsutil::read(&receipt).map_err(|_| WRITE)?;
            let replacement = if add && !self.entries.contains_key(SERVER) {
                let hash = Sha256::digest(new.as_deref().ok_or(WRITE)?);
                let mut bytes = hash.to_vec();
                bytes.push(old.is_some() as u8);
                bytes.extend_from_slice(old.as_deref().unwrap_or_default());
                Some(dpapi::seal(&bytes).map_err(|_| WRITE)?)
            } else {
                if !add
                    && let (Some(sealed), Some(current)) = (&prior, &old)
                    && let Ok(data) = dpapi::open(sealed)
                    && data.len() >= 33
                    && data.starts_with(&Sha256::digest(current))
                {
                    new = (data[32] != 0).then(|| data[33..].to_vec());
                }
                None
            };
            tx.file_from(&receipt, prior, replacement);
        }
        if let Some(path) = &self.stash
            && self.block.hidden != next.hidden
        {
            let sealed = if next.hidden.is_empty() {
                None
            } else {
                Some(
                    dpapi::seal(&serde_json::to_vec(&next.hidden).map_err(|_| WRITE)?)
                        .map_err(|_| WRITE)?,
                )
            };
            tx.file_from(path, hidden, sealed);
        }
        let mut expected = parse(new.as_deref(), self.id == Cx, None)?;
        expected.hidden = next.hidden.clone();
        expected.entries()?;
        let missing = old.is_none();
        tx.file_from(&self.path, old, new);
        commit(vault, "mcp", tx, || self.current().is_ok_and(|b| b.same(&expected)))?;
        Ok(Undo {
            started: Instant::now(),
            flipped: None,
            id: self.id,
            path: self.path.clone(),
            before: self.block.clone(),
            after: expected,
            missing,
        })
    }
}

struct Undo {
    started: Instant,
    flipped: Option<String>,
    id: ProviderId,
    path: PathBuf,
    before: Block,
    after: Block,
    missing: bool,
}

fn managed(id: ProviderId, v: &Value) -> bool {
    id == Cx
        && v["env"].as_object().is_some_and(|m| {
            m.keys()
                .any(|k| k == "CODEX_HOME" || k.starts_with("NODE_REPL_"))
        })
}
fn kind(v: &Value) -> &'static str {
    if v["type"] == "sse" {
        "sse"
    } else if v["url"].is_string() || v["serverUrl"].is_string() {
        "http"
    } else {
        "stdio"
    }
}
fn normalized(id: ProviderId, v: &Value) -> Value {
    let mut out = v.clone();
    let m = out.as_object_mut().unwrap();
    match id {
        Cx => {
            m.shift_remove("enabled");
            if let Some(h) = m.shift_remove("http_headers") {
                m.insert("headers".into(), h);
            }
        }
        Agy => {
            m.shift_remove("disabled");
            if let Some(u) = m.shift_remove("serverUrl") {
                m.insert("url".into(), u);
            }
        }
        Cc => {}
    }
    m.entry("type").or_insert_with(|| kind(v).into());
    out
}

fn reference(v: &Value) -> bool {
    match v {
        Value::String(s) => {
            s.split('$').skip(1).any(|tail| {
                tail.starts_with(|c: char| c == '{' || c == '_' || c.is_ascii_alphabetic())
            }) || s.match_indices('%').any(|(i, _)| {
                s[i + 1..].split_once('%').is_some_and(|(key, _)| {
                    key.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
                        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            })
        }
        Value::Array(a) => a.iter().any(reference),
        Value::Object(m) => m.values().any(reference),
        _ => false,
    }
}
struct CopyPlan {
    fields: Value,
    lost: Vec<String>,
    diff: Vec<String>,
    secrets: bool,
}
fn plan(
    from: ProviderId,
    to: ProviderId,
    name: &str,
    v: &Value,
    old: Option<&Value>,
) -> Result<CopyPlan> {
    if name.trim().is_empty()
        || name.chars().any(char::is_control)
        || (to == Cx
            && !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    {
        return Err("mcp.name");
    }
    if managed(from, v) || old.is_some_and(|o| managed(to, o)) {
        return Err("mcp.managed");
    }
    if ["env_vars", "env_http_headers", "bearer_token_env_var"]
        .iter()
        .any(|k| v.get(k).is_some())
    {
        return Err("mcp.env");
    }
    if kind(v) == "sse" {
        return Err("mcp.sse");
    }
    let http = kind(v) == "http";
    let mut fields = normalized(from, v);
    let m = fields.as_object_mut().unwrap();
    if m["type"] != kind(v)
        || !m
            .get(if http { "url" } else { "command" })
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        || (http && m.contains_key("command"))
        || (!http && m.contains_key("url"))
        || m.get("args")
            .is_some_and(|a| !a.as_array().is_some_and(|a| a.iter().all(Value::is_string)))
        || ["env", "headers"].iter().any(|k| {
            m.get(*k).is_some_and(|h| {
                !h.as_object()
                    .is_some_and(|h| h.values().all(Value::is_string))
            })
        })
    {
        return Err("mcp.invalid");
    }
    let mut lost = vec![];
    m.retain(|k, _| {
        let keep = k == "type"
            || if http {
                matches!(k.as_str(), "url" | "headers")
            } else {
                matches!(k.as_str(), "command" | "args" | "env")
            };
        if !keep {
            lost.push(k.clone());
        }
        keep
    });
    if to != Cc {
        m.shift_remove("type");
    }
    if to == Cx
        && let Some(h) = m.shift_remove("headers")
    {
        m.insert("http_headers".into(), h);
    }
    if to == Agy
        && let Some(u) = m.shift_remove("url")
    {
        m.insert("serverUrl".into(), u);
    }
    let secrets = http || m.contains_key("env") || m.contains_key("args");
    if reference(v) {
        return Err("mcp.ref");
    }
    let mut diff = vec![];
    if let Some(old) = old {
        let a = normalized(to, old);
        let b = normalized(to, &fields);
        for k in a
            .as_object()
            .unwrap()
            .keys()
            .chain(b.as_object().unwrap().keys())
            .collect::<BTreeSet<_>>()
        {
            if a.get(k) != b.get(k) {
                diff.push(
                    match (to, k.as_str()) {
                        (Cx, "headers") => "http_headers",
                        (Agy, "url") => "serverUrl",
                        _ => k,
                    }
                    .to_owned(),
                );
            }
        }
        if diff.is_empty() {
            return Err("mcp.same");
        }
    }
    Ok(CopyPlan {
        fields,
        lost,
        diff,
        secrets,
    })
}

#[derive(Clone)]
struct Change {
    name: String,
    from: ProviderId,
    to: ProviderId,
}
impl Change {
    fn toggle(&self) -> bool {
        self.from == self.to
    }
}

#[derive(Default)]
pub(super) struct Page {
    files: BTreeMap<ProviderId, Config>,
    older: Vec<Config>,
    picker: Option<Receiver<Option<String>>>,
    server_conflict: Option<ProviderId>,
    jobs: Vec<jobs::Record>,
    last_jobs: Option<Instant>,
    result: Option<Uuid>,
    query: String,
    selected: String,
    pending: Option<Change>,
    undo: Option<Undo>,
    message: Option<&'static str>,
}

fn details(v: &Value, private: bool) -> Vec<(&'static str, String)> {
    let mut parts = vec![(t("mcp.type"), kind(v).to_string())];
    if kind(v) == "stdio" {
        if let Some(cmd) = v["command"].as_str()
            && !cmd.contains(['\n', '\r', '@', '?', '='])
            && let Some(base) = cmd.rsplit(['\\', '/']).next()
            && !base.is_empty()
            && !cmd.contains("://")
            && base
                .chars()
                .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        {
            parts.push((t("mcp.program"), logs::mask_secrets(base)));
        }
    } else if !private {
        let url = v["url"]
            .as_str()
            .or_else(|| v["serverUrl"].as_str())
            .unwrap_or_default();
        if let Some((_, tail)) = url.split_once("://")
            && let Some(host) = tail
                .split(['/', '?', '#'])
                .next()
                .and_then(|s| s.rsplit('@').next())
                .and_then(|s| s.split(':').next())
            && let Some(first) = host.chars().next().filter(char::is_ascii_alphanumeric)
        {
            parts.push((t("mcp.host"), format!("{first}•••")));
        }
    }
    for key in ["env", "http_headers", "headers", "env_http_headers"] {
        if let Some(map) = v[key].as_object() {
            parts.push((key, map.keys().cloned().collect::<Vec<_>>().join(", ")));
        }
    }
    if let Some(vars) = v["env_vars"].as_array() {
        parts.push((
            "env_vars",
            vars.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    parts.retain(|p| !p.1.is_empty());
    parts
}
fn summary(v: &Value, private: bool) -> String {
    let parts: Vec<_> = details(v, private).into_iter().map(|p| p.1).collect();
    parts.join(" · ")
}

impl Page {
    pub(super) fn confirming(&self) -> bool {
        self.pending.is_some() || self.server_conflict.is_some()
    }
    fn refresh(&mut self, core: &AppCore) {
        self.pending = None;
        self.message = None;
        let gemini = &core.agy.gemini;
        self.files = [Cx, Cc, Agy]
            .map(|id| {
                (
                    id,
                    config(id, &core.vault_root, &core.codex.0, &core.claude, gemini),
                )
            })
            .into();
        self.older = ["antigravity/mcp_config.json", "settings.json"]
            .map(|s| Config::load(Agy, gemini.join(s), None))
            .into();
    }
    fn copy_plan(&self, c: &Change) -> Result<CopyPlan> {
        let src = &self.files[&c.from];
        let dest = &self.files[&c.to];
        if src.error.is_some() || dest.error.is_some() {
            return Err(BAD);
        }
        plan(
            c.from,
            c.to,
            &c.name,
            src.entries.get(&c.name).ok_or(CHANGED)?,
            dest.entries.get(&c.name),
        )
    }
    fn apply(&mut self, core: &AppCore, c: &Change, confirmed: bool) -> Result<()> {
        let dest = &self.files[&c.to];
        let src = &self.files[&c.from];
        let name = &c.name;
        if dest.error.is_some() || src.error.is_some() {
            return Err(BAD);
        }
        if (c.from == Cc || c.to == Cc)
            && core.claude.global().map_err(|_| BAD)? != self.files[&Cc].path
        {
            return Err(CHANGED);
        }
        let value = src.entries.get(name).ok_or(CHANGED)?;
        let mut next = dest.block.clone();
        if c.toggle() {
            if managed(c.to, value) && !confirmed {
                return Err("mcp.confirm");
            }
            next.toggle(c.to, name, !dest.on(name))?;
            // A second flip restores even an omitted default flag.
            if let Some(u) = &self.undo
                && u.path == dest.path
                && u.after.same(&dest.block)
                && u.flipped.as_ref() == Some(name)
            {
                next = u.before.clone();
            }
        } else {
            let plan = self.copy_plan(c)?;
            if !confirmed {
                return Err("mcp.confirm");
            }
            if !src.current()?.same(&src.block) {
                return Err(CHANGED);
            }
            let on = if dest.entries.contains_key(name) {
                dest.on(name)
            } else {
                src.on(name)
            };
            next.put(c.to, name, &plan.fields, on)?;
        }
        let mut undo = dest.save(&core.vault, &next, false)?;
        if c.toggle() {
            undo.flipped = Some(name.clone());
        }
        self.undo = Some(undo);
        self.refresh(core);
        Ok(())
    }
    fn revert(&mut self, core: &AppCore) -> Result<()> {
        let u = self.undo.as_ref().ok_or(CHANGED)?;
        let file = &self.files[&u.id];
        if u.started.elapsed() >= switching::UNDO_WINDOW
            || file.path != u.path
            || !file.block.same(&u.after)
            || file.error.is_some()
            || (u.id == Cc && core.claude.global().map_err(|_| BAD)? != file.path)
        {
            return Err(CHANGED);
        }
        file.save(&core.vault, &u.before, u.missing)?;
        self.undo = None;
        self.refresh(core);
        Ok(())
    }
    fn dialog(&mut self, ctx: &egui::Context, core: &AppCore, c: Change) {
        let plan = if c.toggle() {
            None
        } else {
            match self.copy_plan(&c) {
                Ok(p) => Some(p),
                Err(e) => {
                    self.message = Some(e);
                    self.pending = None;
                    return;
                }
            }
        };
        let mut ok = false;
        let mut cancel = false;
        let dest = &self.files[&c.to];
        let r = w::dialog(
            ctx,
            "mcp-confirm".into(),
            t(if c.toggle() { "mcp.toggle" } else { "mcp.copy" }),
            |ui| {
                ui.label(w::semibold(logs::mask_secrets(&c.name)));
                if c.toggle() {
                    ui.label(c.to.display_name());
                } else {
                    ui.label(format!(
                        "{} → {}",
                        c.from.display_name(),
                        c.to.display_name()
                    ));
                }
                if core.settings.privacy {
                    if let Some(file) = dest.path.file_name() {
                        ui.label(file.to_string_lossy());
                    }
                } else {
                    ui.label(dest.path.display().to_string());
                }
                if let Some(p) = plan {
                    if !p.lost.is_empty() {
                        ui.label(format!("{} {}", t("mcp.lost"), p.lost.join(", ")));
                    }
                    if !p.diff.is_empty() {
                        ui.label(format!("{} {}", t("mcp.overwrite"), p.diff.join(", ")));
                    }
                    if p.secrets {
                        ui.label(t("mcp.secret"));
                    }
                } else {
                    ui.label(t("mcp.managed"));
                }
            },
            |ui| {
                ok = w::enabled_primary(ui, true, t("mcp.confirm")).clicked();
                cancel = w::quiet_button(ui, t("ui.cancel")).clicked();
            },
        );
        if ok || cancel || r.cancelled {
            self.pending = None;
        }
        if ok {
            self.message = self.apply(core, &c, true).err();
        }
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, core: &AppCore, handoff: &mut jobs::Settings) {
        if self.files.is_empty() {
            self.refresh(core);
        }
        let private = core.settings.privacy;
        self.server(ui, core, handoff);
        ui.label(t("mcp.sessions"));
        ui.horizontal(|ui| {
            let width = ui.available_width() - 130.;
            ui.allocate_ui(egui::vec2(width, 44.), |ui| {
                w::search_input(ui, &mut self.query, t("mcp.search"));
            });
            if w::quiet_button(ui, t("stats.refresh")).clicked() {
                self.refresh(core);
            }
        });
        if let Some(u) = &self.undo {
            let left = switching::UNDO_WINDOW.saturating_sub(u.started.elapsed());
            if left.is_zero() {
                self.undo = None;
            } else {
                ui.ctx().request_repaint_after(left);
                let (undo, close) = w::notice(
                    ui,
                    w::Tone::Success,
                    &format!("{}: {}", u.id.display_name(), t("mcp.saved")),
                    Some(t("switch.undo")),
                );
                if close {
                    self.undo = None;
                }
                if undo {
                    self.message = self.revert(core).err();
                }
            }
        }
        if let Some(msg) = self.message
            && w::notice(ui, w::Tone::Info, t(msg), None).1
        {
            self.message = None;
        }
        for f in self.files.values().chain(&self.older) {
            if let Some(e) = f.error {
                let file = if private {
                    String::new()
                } else {
                    f.path.display().to_string()
                };
                ui.colored_label(
                    w::palette(ui).tone(w::Tone::Danger).2,
                    format!("{} · {} {file}", f.id.display_name(), t(e)),
                );
            }
        }
        let q = self.query.trim().to_lowercase();
        let names = self
            .files
            .values()
            .flat_map(|f| f.entries.keys())
            .filter(|s| s.to_lowercase().contains(&q))
            .collect::<BTreeSet<_>>();
        let mut action = None;
        if names.is_empty() {
            w::empty_state(ui, t("mcp.empty"), "", |_| {});
        } else {
            let col = (ui.available_width() * 0.205).min(128.);
            let first = ui.available_width() - 3. * (col + ui.spacing().item_spacing.x);
            ui.horizontal(|ui| {
                ui.allocate_ui(egui::vec2(first, 24.), |ui| {
                    ui.set_min_width(first);
                    ui.label(t("mcp.server"));
                });
                for id in ALL_PROVIDERS {
                    ui.allocate_ui(egui::vec2(col, 24.), |ui| {
                        ui.set_min_width(col);
                        ui.label(id.display_name());
                    });
                }
            });
            for name in names {
                let mut sources = self.files.values().filter(|f| f.entries.contains_key(name));
                let source = sources.next().unwrap();
                let base = normalized(source.id, &source.entries[name]);
                let differs = sources.any(|f| normalized(f.id, &f.entries[name]) != base);
                let owner = self.files[&Cx]
                    .entries
                    .get(name)
                    .is_some_and(|v| managed(Cx, v));
                ui.separator();
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(first, 44.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            if w::nav_row(ui, self.selected == *name, &logs::mask_secrets(name))
                                .clicked()
                            {
                                if self.selected == *name {
                                    self.selected.clear();
                                } else {
                                    self.selected = name.clone();
                                }
                            }
                            if differs {
                                w::status_pill(ui, w::Tone::Warning, t("mcp.diff"));
                            }
                            if owner {
                                ui.label(t("mcp.managed"));
                            }
                        },
                    );
                    for id in ALL_PROVIDERS {
                        let file = &self.files[&id];
                        ui.allocate_ui(egui::vec2(col, 44.), |ui| {
                            ui.set_min_width(col);
                            if file.error.is_some() {
                                ui.label("—");
                            } else if file.entries.contains_key(name) {
                                if w::switch(
                                    ui,
                                    &mut file.on(name),
                                    &format!(
                                        "{} · {}",
                                        logs::mask_secrets(name),
                                        id.display_name()
                                    ),
                                )
                                .changed()
                                {
                                    action = Some(Change {
                                        name: name.clone(),
                                        from: id,
                                        to: id,
                                    });
                                }
                            } else if w::quiet_button(ui, t("mcp.add")).clicked() {
                                self.selected = name.clone();
                                let from = self
                                    .files
                                    .values()
                                    .find(|f| {
                                        f.entries.get(name).is_some_and(|v| !managed(f.id, v))
                                    })
                                    .unwrap_or(source)
                                    .id;
                                action = Some(Change {
                                    name: name.clone(),
                                    from,
                                    to: id,
                                });
                            }
                        });
                    }
                });
                if self.selected == *name {
                    for f in self.files.values() {
                        if let Some(v) = f.entries.get(name) {
                            let state = t(if f.on(name) { "mcp.on" } else { "mcp.off" });
                            w::section(
                                ui,
                                ("mcp", name, f.id),
                                f.id.display_name(),
                                state,
                                true,
                                |ui| {
                                    for (label, value) in details(v, private) {
                                        w::key_value(ui, label, &value);
                                    }
                                    if !private && let Some(file) = f.path.file_name() {
                                        w::key_value(ui, t("mcp.file"), &file.to_string_lossy());
                                    }
                                    if managed(f.id, v) {
                                        ui.label(t("mcp.managed"));
                                    } else {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(t("mcp.to"));
                                            for to in ALL_PROVIDERS {
                                                if to != f.id
                                                    && self.files[&to].error.is_none()
                                                    && w::quiet_button(ui, to.display_name())
                                                        .clicked()
                                                {
                                                    action = Some(Change {
                                                        name: name.clone(),
                                                        from: f.id,
                                                        to,
                                                    });
                                                }
                                            }
                                        });
                                    }
                                },
                            );
                        }
                    }
                }
            }
        }
        for f in &self.older {
            if !f.entries.is_empty() {
                w::section_label(ui, t("mcp.older"));
                if !private {
                    ui.label(f.path.display().to_string());
                }
                for (name, v) in &f.entries {
                    if name.to_lowercase().contains(&q) {
                        ui.label(format!(
                            "{} · {}",
                            logs::mask_secrets(name),
                            summary(v, private)
                        ));
                    }
                }
            }
        }
        if let Some(c) = action {
            self.message = None;
            if c.toggle() && !managed(c.from, &self.files[&c.from].entries[&c.name]) {
                self.message = self.apply(core, &c, false).err();
            } else {
                self.pending = Some(c);
            }
        }
        if let Some(c) = self.pending.clone() {
            self.dialog(ui.ctx(), core, c);
        }
    }
}
#[cfg(test)]
impl Page {
    pub(super) fn seed_jobs(&mut self, server: bool) {
        self.jobs = if server { jobs::samples() } else { Vec::new() };
        self.last_jobs = Some(Instant::now() + Duration::from_secs(60));
    }
    pub(super) fn seed(&mut self, core: &AppCore, copy: bool) {
        if self.files.is_empty() {
            fsutil::atomic_write(&core.codex.0.join("config.toml"),b"[mcp_servers.docs]\nurl='https://example.test'\nhttp_headers={Authorization='MCP_CANARY'}\n[mcp_servers.local]\ncommand='node'\nenabled=false\n").unwrap();
            fsutil::atomic_write(
                &core.claude.global().unwrap(),
                br#"{"mcpServers":{"docs":{"url":"https://other.test","type":"http"}}}"#,
            )
            .unwrap();
            fsutil::atomic_write(
                &core.agy.gemini.join("config/mcp_config.json"),
                br#"{"mcpServers":{"local":{"command":"node"}}}"#,
            )
            .unwrap();
            self.refresh(core);
        }
        self.pending = None;
        self.selected = "docs".into();
        if copy {
            self.pending = Some(Change {
                name: "docs".into(),
                from: Cx,
                to: Cc,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    fn fixture() -> (fsutil::TestDir, AppCore, Page) {
        let dir = fsutil::TestDir::new();
        let (paths, _) = shots::fixture(&dir);
        let core = AppCore::new(paths, Ok(Default::default()));
        let mut page = Page::default();
        page.seed(&core, false);
        (dir, core, page)
    }
    fn change(from: ProviderId, to: ProviderId) -> Change {
        Change {
            name: "docs".into(),
            from,
            to,
        }
    }

    #[test]
    fn toggle_round_trips_bom_crlf_comments_and_precision() {
        let (_dir, core, mut p) = fixture();
        for (id, text) in [
            (
                Cx,
                "# head\r\n[mcp_servers.docs]\r\ncommand='node' # keep\r\ncustom=7\r\n[mcp_servers.docs.tools.find]\r\napproval_mode='ask'\r\n",
            ),
            (
                Cx,
                "[mcp_servers.docs]\r\ncommand='node'\r\nenabled = true # keep\r\n",
            ),
            (
                Cc,
                "{\r\n \"z\":123456789012345678901234567890, \"mcpServers\": { \"docs\" : {\"command\":\"node\",\"custom\":123456789012345678901234567890}, \"a\":{} }, \"a\": 1.0000 }\r\n",
            ),
            (
                Agy,
                "{\r\n \"mcpServers\":{\"docs\":{\"command\":\"node\",\"unknown\":42}}, \"n\":42\r\n}",
            ),
            (
                Agy,
                "{\"mcpServers\":{\"docs\":{\"command\":\"node\",\"disabled\":false}}}",
            ),
        ] {
            let file = p.files[&id].path.clone();
            let original = format!("\u{feff}{text}");
            fs::write(&file, &original).unwrap();
            p.refresh(&core);
            p.apply(&core, &change(id, id), false).unwrap();
            assert!(!p.files[&id].on("docs"));
            let edited = fs::read_to_string(&file).unwrap();
            assert!(edited.starts_with('\u{feff}'));
            if id == Cx {
                assert!(edited.contains("# keep"));
            }
            if id == Cc {
                assert!(edited.contains("123456789012345678901234567890"));
            }
            p.apply(&core, &change(id, id), false).unwrap();
            assert_eq!(fs::read_to_string(file).unwrap(), original);
        }
    }
    #[test]
    fn stash_reload_merge_and_rollback() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_dir, core, mut p) = fixture();
        let file = core.claude.global().unwrap();
        let stash = p.files[&Cc].stash.clone().unwrap();
        let text =
            r#"{"mcpServers":{"docs":{"command":"node","args":["MCP_CANARY"]}},"account":1}"#;
        fs::write(&file, text).unwrap();
        p.refresh(&core);
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&file)
            .unwrap();
        assert!(p.apply(&core, &change(Cc, Cc), false).is_err());
        assert!(!stash.exists());
        drop(lock);
        fs::write(&file, text.replace(":1}", ":2}")).unwrap();
        p.apply(&core, &change(Cc, Cc), false).unwrap();
        assert!(!fs::read_to_string(&file).unwrap().contains("docs"));
        let sealed = fs::read(&stash).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("MCP_CANARY"));
        assert!(dpapi::open(&sealed).is_ok());
        let mut p = Page::default();
        p.refresh(&core);
        assert!(!p.files[&Cc].on("docs"));
        p.apply(&core, &change(Cc, Cc), false).unwrap();
        assert!(fs::read_to_string(file).unwrap() == text.replace(":1}", ":2}"));
        assert!(!stash.exists());
    }
    #[test]
    fn conversion_and_refusals() {
        for from in ALL_PROVIDERS {
            for to in ALL_PROVIDERS {
                if from == to {
                    continue;
                }
                for v in [
                    json!({"type":"http","url":"https://user:MCP_CANARY@host.test/path","headers":{"Auth":"MCP_CANARY"}}),
                    json!({"type":"stdio","command":"node","args":["MCP_CANARY"],"env":{"KEY":"MCP_CANARY"}}),
                ] {
                    let src = if from == Cc {
                        v.clone()
                    } else {
                        plan(Cc, from, "docs", &v, None).unwrap().fields
                    };
                    let copy = plan(from, to, "docs", &src, None).unwrap();
                    assert!(copy.secrets && copy.lost.is_empty());
                    assert!(normalized(to, &copy.fields) == v);
                    assert!(
                        plan(from, to, "docs", &src, Some(&copy.fields)).err() == Some("mcp.same")
                    );
                    for private in [false, true] {
                        assert!(!summary(&src, private).contains("MCP_CANARY"));
                    }
                }
            }
        }
        for v in [
            json!({"env_vars":["KEY"]}),
            json!({"bearer_token_env_var":"KEY"}),
            json!({"env_http_headers":{"A":"KEY"}}),
            json!({"command":"a","env":{"NODE_REPL_HOME":"MCP_CANARY"}}),
            json!({"command":"a","args":["$VAR"]}),
        ] {
            assert!(plan(Cx, Agy, "x", &v, None).is_err());
        }
        assert!(plan(Cc, Cx, "x", &json!({"type":"sse","url":"MCP_CANARY"}), None).is_err());
        assert!(plan(Cc, Cx, "bad.name", &json!({"command":"node"}), None).is_err());
        let c = plan(
            Cx,
            Cc,
            "x",
            &json!({"command":"node","tools":{},"cwd":"MCP_CANARY","tool_timeout_sec":1}),
            None,
        )
        .unwrap();
        assert_eq!(c.lost, ["tools", "cwd", "tool_timeout_sec"]);
        assert!(!c.fields.to_string().contains("MCP_CANARY"));
    }
    #[test]
    fn codex_missing_file_creation_and_concurrent_edit() {
        let (_dir, core, mut p) = fixture();
        let file = p.files[&Cx].path.clone();
        fs::remove_file(&file).unwrap();
        p.refresh(&core);
        p.apply(&core, &change(Cc, Cx), true).unwrap();
        assert_eq!(p.files[&Cx].entries["docs"]["url"], "https://other.test");
        p.revert(&core).unwrap();
        assert!(!file.exists());
        fs::write(
            &file,
            "[mcp_servers.docs]\ncommand='a'\n[mcp_servers.docs.tools.x]\ncustom='b'\n",
        )
        .unwrap();
        p.refresh(&core);
        fs::write(
            &file,
            "[mcp_servers.docs]\ncommand='a'\n[mcp_servers.docs.tools.x]\ncustom='c'\n",
        )
        .unwrap();
        assert_eq!(p.apply(&core, &change(Cx, Cx), false), Err(CHANGED));
        fs::write(
            &file,
            "[mcp_servers.docs]\ncommand='a'\nenv={CODEX_HOME='MCP_CANARY'}\n",
        )
        .unwrap();
        p.refresh(&core);
        assert_eq!(p.apply(&core, &change(Cx, Cx), false), Err("mcp.confirm"));
        assert_eq!(p.apply(&core, &change(Cx, Cc), true), Err("mcp.managed"));
        p.apply(&core, &change(Cx, Cx), true).unwrap();
        assert!(!p.files[&Cx].on("docs"));
    }
    #[test]
    fn older_files_inventory_and_multiple_hidden_members() {
        let (dir, core, mut p) = fixture();
        let legacy = core.agy.gemini.join("antigravity/mcp_config.json");
        let data = br#"{"mcpServers":{"legacy":{"command":"node"}}}"#;
        fsutil::atomic_write(&legacy, data).unwrap();
        let original = r#"{"mcpServers":{ "one":{"command":"x"}, "two":{"command":"y"}, "three":{"command":"z"} }}"#;
        let local = core.claude.config.join(".config.json");
        fsutil::atomic_write(&local, original.as_bytes()).unwrap();
        p.refresh(&core);
        assert_eq!(p.files[&Cc].path, local);
        assert!(p.older[0].entries.contains_key("legacy"));
        assert!(!p.files[&Agy].entries.contains_key("legacy"));
        for name in ["two", "one", "two", "one"] {
            p.apply(
                &core,
                &Change {
                    name: name.into(),
                    from: Cc,
                    to: Cc,
                },
                false,
            )
            .unwrap();
        }
        assert_eq!(fs::read_to_string(local).unwrap(), original);
        assert_eq!(fs::read(legacy).unwrap(), data);
        let (paths, _) = shots::fixture(&dir);
        fsutil::atomic_write(
            &paths.gemini_dir.join("config/mcp_config.json"),
            br#"{"mcpServers":{"new":{"command":"node"}}}"#,
        )
        .unwrap();
        assert_eq!(inventory::Inventory::scan(&paths).summary()["mcp"], 7);
    }
    #[test]
    fn confirmation_undo_concurrent_and_broken() {
        let (_dir, core, mut p) = fixture();
        let c = change(Cx, Cc);
        let file = core.claude.global().unwrap();
        let old = fs::read(&file).unwrap();
        assert_eq!(p.apply(&core, &c, false), Err("mcp.confirm"));
        assert!(fs::read(&file).unwrap() == old);
        assert_eq!(p.copy_plan(&c).unwrap().diff, ["headers", "url"]);
        p.apply(&core, &c, true).unwrap();
        assert!(p.files[&Cc].entries["docs"]["headers"]["Authorization"] == "MCP_CANARY");
        p.revert(&core).unwrap();
        assert!(fs::read(&file).unwrap() == old);
        p.apply(&core, &c, true).unwrap();
        fs::write(&file, &old).unwrap();
        assert_eq!(p.revert(&core), Err(CHANGED));
        assert_eq!(p.apply(&core, &change(Cc, Cc), false), Err(CHANGED));
        fs::write(&file, b"{MCP_CANARY").unwrap();
        p.refresh(&core);
        assert_eq!(p.files[&Cc].error, Some(BAD));
        assert!(!format!("{:?}", p.files[&Cc].error).contains("MCP_CANARY"));
        p.apply(&core, &change(Cx, Agy), true).unwrap();
        let c = Change {
            name: "local".into(),
            from: Agy,
            to: Cx,
        };
        assert_eq!(p.apply(&core, &c, true), Err("mcp.same"));
    }
}

const SERVER: &str = "ai-center";
fn binary(home: &Path) -> PathBuf {
    home.join(".ai-center/bin/ai-center.exe")
}
fn entry(home: &Path) -> Value {
    serde_json::json!({"command":binary(home),"args":["mcp"]})
}

fn version(path: &Path) -> Option<(u32, u32)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::*;
    let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let n = GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        let mut ptr = std::ptr::null_mut();
        let mut len = 0;
        if GetFileVersionInfoW(name.as_ptr(), 0, n, buf.as_mut_ptr().cast()) == 0
            || VerQueryValueW(buf.as_ptr().cast(), [92, 0].as_ptr(), &mut ptr, &mut len) == 0
            || len < std::mem::size_of::<VS_FIXEDFILEINFO>() as u32
        {
            return None;
        }
        let info = ptr.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        Some((info.dwFileVersionMS, info.dwFileVersionLS))
    }
}
fn install(home: &Path) -> anyhow::Result<()> {
    use std::fs;
    use std::io::Read;
    let src = env::current_exe()?;
    let dest = binary(home);
    let bin = dest.parent().unwrap();
    fs::create_dir_all(bin)?;
    let guard = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(bin.join(".lock"))?;
    guard.lock()?;
    for old in fs::read_dir(bin)?.flatten() {
        let name = old.file_name();
        if name
            .to_str()
            .and_then(|n| n.strip_prefix("old-"))
            .and_then(|s| s.strip_suffix(".exe"))
            .is_some_and(|s| Uuid::parse_str(s).is_ok())
        {
            let _ = fs::remove_file(old.path());
        }
    }
    let identical = || -> std::io::Result<bool> {
        let mut a = fs::File::open(&src)?;
        let mut b = fs::File::open(&dest)?;
        if a.metadata()?.len() != b.metadata()?.len() {
            return Ok(false);
        }
        let mut x = vec![0; 128 * 1024];
        let mut y = vec![0; x.len()];
        loop {
            let n = a.read(&mut x)?;
            if n == 0 {
                return Ok(true);
            }
            b.read_exact(&mut y[..n])?;
            if x[..n] != y[..n] {
                return Ok(false);
            }
        }
    };
    let existing = dest.try_exists()?;
    if existing && (src == dest || version(&dest) > version(&src) || identical()?) {
        return Ok(());
    }
    let tmp = bin.join(format!("new-{}.exe", Uuid::new_v4()));
    let old = bin.join(format!("old-{}.exe", Uuid::new_v4()));
    fs::copy(src, &tmp)?;
    if existing {
        fs::rename(&dest, &old)?
    }
    if let Err(e) = fs::rename(&tmp, &dest) {
        if existing {
            let _ = fs::rename(&old, dest);
        }
        return Err(e.into());
    }
    Ok(())
}

fn config(id: ProviderId, root: &Path, codex: &Path, claude: &Claude, gemini: &Path) -> Config {
    use sha2::{Digest, Sha256};
    match id {
        Cx => Config::load(id, codex.join("config.toml"), None),
        Agy => Config::load(id, gemini.join("config/mcp_config.json"), None),
        Cc => match claude.global() {
            Ok(path) => {
                let hash = Sha256::digest(path.as_os_str().as_encoded_bytes());
                Config::load(id, path, Some(root.join(format!("mcp-{hash:x}.dpapi"))))
            }
            Err(_) => {
                let mut file = Config::load(id, PathBuf::new(), None);
                file.error = Some(BAD);
                file
            }
        },
    }
}
fn from_paths(id: ProviderId, p: &AppPaths) -> Config {
    config(
        id,
        &p.vault_root,
        &p.codex_home,
        &Claude {
            config: p.claude_config.clone(),
            home: p.user_home.clone(),
        },
        &p.gemini_dir,
    )
}
pub fn refresh_bin(p: &AppPaths) {
    if ALL_PROVIDERS
        .iter()
        .any(|id| from_paths(*id, p).added(&p.user_home))
    {
        let _ = install(&p.user_home);
    }
}
impl Config {
    fn added(&self, home: &Path) -> bool {
        self.entries.get(SERVER) == Some(&entry(home)) && self.on(SERVER)
    }
    fn register(
        &self,
        vault: &Vault,
        home: &Path,
        add: bool,
        confirmed: bool,
    ) -> Result<Option<Undo>> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let exists = self.entries.contains_key(SERVER);
        let added = self.added(home);
        if exists && !added && !confirmed {
            return Err("mcp.server_conflict");
        }
        let mut next = self.block.clone();
        if add {
            install(home).map_err(|_| WRITE)?;
            if added {
                return Ok(None);
            }
            next.put(self.id, SERVER, &entry(home), true)?;
        } else {
            if !exists {
                return Ok(None);
            }
            if let Some(item) = next.toml.as_mut() {
                let table = item.as_table_like_mut().ok_or(BAD)?;
                table.remove(SERVER);
                if table.is_empty() {
                    next.toml = None
                }
            } else {
                next.json = Some(replace(next.raw(), SERVER, None)?);
                if members(next.raw())?.is_empty() {
                    next.json = None
                }
            }
        }
        self.write_config(vault, &next, false, Some(add)).map(Some)
    }
}
pub fn setup() {
    diagnose::attach_console();
    let args: Vec<_> = env::args_os().skip(2).collect();
    let result = (|| {
        let id = match args.first().and_then(|a| a.to_str()) {
            Some("claude") => Cc,
            Some("agy") => Agy,
            Some("codex") => Cx,
            _ => return Err("mcp.usage"),
        };
        if args.len() > 2 || args.get(1).is_some_and(|a| a != "--remove") {
            return Err("mcp.usage");
        }
        let p = AppPaths::from_env();
        let file = from_paths(id, &p);
        let vault = Vault::metadata(p.vault_root).map_err(|_| BAD)?;
        file.register(&vault, &p.user_home, args.len() == 1, false)?;
        Ok(())
    })();
    println!("{}", t(result.err().unwrap_or("mcp.saved")));
    if result.is_err() {
        std::process::exit(1)
    }
}
impl Page {
    fn register(&mut self, core: &AppCore, id: ProviderId, add: bool, confirmed: bool) {
        let file = &self.files[&id];
        if id == Cc && core.claude.global().ok().as_ref() != Some(&file.path) {
            self.message = Some(CHANGED);
            return;
        }
        match file.register(&core.vault, &core.claude.home, add, confirmed) {
            Ok(undo) => {
                self.undo = undo;
                self.refresh(core)
            }
            Err("mcp.server_conflict") => self.server_conflict = Some(id),
            Err(e) => self.message = Some(e),
        }
    }
    fn server(&mut self, ui: &mut egui::Ui, core: &AppCore, s: &mut jobs::Settings) {
        let home = &core.claude.home;
        let private = core.settings.privacy;
        w::section_label(ui, t("mcp.host_title"));
        ui.label(t("mcp.added"));
        for id in [Cc, Cx, Agy] {
            let before = self.files[&id].added(home);
            let mut added = before;
            w::toggle_row(ui, &mut added, id.display_name(), None);
            if before != added {
                self.register(core, id, added, false)
            }
        }
        if let Some(id) = self.server_conflict {
            let (mut ok, mut cancel) = (false, false);
            let response = w::dialog(
                ui.ctx(),
                "register".into(),
                t("mcp.confirm"),
                |ui| {
                    ui.label(id.display_name());
                    ui.label(t("mcp.server_conflict"));
                },
                |ui| {
                    ok = w::enabled_primary(ui, true, t("mcp.confirm")).clicked();
                    cancel = w::quiet_button(ui, t("ui.cancel")).clicked();
                },
            );
            if ok || cancel || response.cancelled {
                self.server_conflict = None
            }
            if ok {
                self.register(core, id, true, true)
            }
        }
        w::toggle_row(ui, &mut s.enabled, t("mcp.handoff"), Some(t("mcp.warning")));
        ui_theme::setting_row(ui, t("mcp.limit"), None, |ui| {
            // The control area lays out from the right.
            for n in (1..=4).rev() {
                w::segment(ui, &mut s.limit, n, &n.to_string());
            }
        });
        ui_theme::setting_row(ui, t("mcp.folders"), None, |ui| {
            if w::quiet_button(ui, t("desktop.browse")).clicked() && self.picker.is_none() {
                self.picker = Some(session_ui::pick_folder(ui.ctx().clone()));
            }
        });
        if let Some(rx) = &self.picker
            && let Ok(picked) = rx.try_recv()
        {
            self.picker = None;
            if let Some(path) = picked {
                match jobs::folder(&AppPaths::from_env(), Path::new(&path)) {
                    Ok(p) => {
                        let value = p.to_string_lossy().to_string();
                        if !s.folders.contains(&value) {
                            s.folders.push(value)
                        }
                    }
                    Err(_) => self.message = Some("mcp.invalid_folder"),
                }
            }
        }
        s.folders.retain(|p| {
            ui.push_id(p, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(if private {
                        "•••"
                    } else {
                        p.trim_start_matches(r"\\?\")
                    });
                    !w::quiet_button(ui, t("mcp.remove")).clicked()
                })
                .inner
            })
            .inner
        });
        w::section_label(ui, t("mcp.jobs"));
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        if self
            .last_jobs
            .is_none_or(|time| time.elapsed() >= Duration::from_secs(1))
        {
            self.jobs = jobs::recent(home);
            self.last_jobs = Some(Instant::now());
        }
        if self.jobs.is_empty() {
            ui.label(t("mcp.no_jobs"));
        }
        for job in &self.jobs {
            ui.push_id(job.id, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let (tone, state) = match job.state.as_str() {
                        "queued" => (w::Tone::Neutral, "mcp.state.queued"),
                        "running" => (w::Tone::Info, "mcp.state.running"),
                        "done" => (w::Tone::Success, "mcp.state.done"),
                        "failed" => (w::Tone::Danger, "mcp.state.failed"),
                        "stopped" => (w::Tone::Neutral, "mcp.state.stopped"),
                        "timed_out" => (w::Tone::Warning, "mcp.state.timed_out"),
                        "stalled" => (w::Tone::Warning, "mcp.state.stalled"),
                        "no_quota" => (w::Tone::Warning, "mcp.state.no_quota"),
                        "login_needed" => (w::Tone::Warning, "mcp.state.login_needed"),
                        _ => (w::Tone::Danger, "mcp.state.lost"),
                    };
                    w::status_pill(ui, tone, t(state));
                    let mut parts = vec![job.agent.display_name().to_owned()];
                    if !private {
                        parts.extend((!job.label.is_empty()).then(|| job.label.clone()));
                        parts.extend(job.folder.file_name().map(|n| n.to_string_lossy().into()));
                    }
                    let secs = job.elapsed();
                    parts.push(if secs < 60 {
                        format!("{secs}s")
                    } else {
                        format!("{}m {}s", crate::numbers::integer(secs / 60), secs % 60)
                    });
                    ui.label(parts.join(" · "));
                    if job.active() {
                        if w::quiet_button(ui, t("desktop.stop")).clicked()
                            && jobs::stop(home, job.id).is_err()
                        {
                            self.message = Some(WRITE)
                        }
                    } else if !private && w::quiet_button(ui, t("mcp.result")).clicked() {
                        self.result = if self.result == Some(job.id) {
                            None
                        } else {
                            Some(job.id)
                        }
                    }
                });
                if !private && self.result == Some(job.id) {
                    ui.label(logs::mask_secrets(job.result()));
                }
            });
        }
        ui.separator();
    }
}
