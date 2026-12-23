//! User-scope configuration only. Never instantiate a client or resolve environment variables.
use super::*;
use providers::ProviderId::{Agy, Claude as Cc, Codex as Cx};
use serde_json::{Value, value::RawValue};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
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

#[derive(Clone)]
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

#[derive(Clone)]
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

/// A copy of one server into another tool.
#[derive(Clone)]
struct Change {
    name: String,
    from: ProviderId,
    to: ProviderId,
}
/// Switches a server in these tools; tools without it are left alone.
#[derive(Clone)]
struct Set {
    name: String,
    ids: Vec<ProviderId>,
    on: bool,
}
// The bools say the user already confirmed.
#[derive(Clone)]
enum Action {
    Refresh,
    Set(Set, bool),
    Copy(Change),
    Register(ProviderId, bool, bool),
    Undo,
}
/// Everything a worker thread reads and writes.
#[derive(Clone, Default)]
struct State {
    files: BTreeMap<ProviderId, Config>,
    older: Vec<Config>,
    undo: Vec<Undo>,
}
struct Job {
    rx: Receiver<(State, Result<()>)>,
    since: Instant,
    action: Action,
}
#[derive(Default)]
pub(super) struct Page {
    state: State,
    loaded: bool,
    job: Option<Job>,
    queue: VecDeque<Action>,
    // The undo toast the user closed.
    dismissed: Option<Instant>,
    picker: Option<Receiver<session_ui::Picked>>,
    server_conflict: Option<ProviderId>,
    jobs: Vec<jobs::Record>,
    last_jobs: Option<Instant>,
    // The listed folders and what their rows say, checked with the jobs.
    places: (Vec<String>, Vec<Place>),
    added: Option<std::result::Result<Added, ()>>,
    result: Option<Uuid>,
    query: String,
    selected: String,
    pending: Option<Action>,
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

impl State {
    fn refresh(&mut self, p: &AppPaths) {
        self.files = [Cx, Cc, Agy].map(|id| (id, from_paths(id, p))).into();
        self.older = ["antigravity/mcp_config.json", "settings.json"]
            .map(|s| Config::load(Agy, p.gemini_dir.join(s), None))
            .into();
    }
    fn run(mut self, p: &AppPaths, a: &Action) -> (Self, Result<()>) {
        let result = match a {
            Action::Refresh => Ok(()),
            Action::Set(set, confirmed) => self.set(p, set, *confirmed),
            Action::Copy(c) => self.apply(p, c, true),
            Action::Register(id, add, confirmed) => self.register(p, *id, *add, *confirmed),
            Action::Undo => self.revert(p),
        };
        // Success has already read the files again.
        if matches!(a, Action::Refresh) || result.is_err() {
            self.refresh(p);
        }
        (self, result)
    }
    fn same_claude(&self, p: &AppPaths) -> Result<()> {
        let claude = Claude {
            config: p.claude_config.clone(),
            home: p.user_home.clone(),
        };
        if claude.global().map_err(|_| BAD)? != self.files[&Cc].path {
            return Err(CHANGED);
        }
        Ok(())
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
    /// Writes every file or none of them.
    fn write(&mut self, p: &AppPaths, list: Vec<(ProviderId, Block, bool)>) -> Result<Vec<Undo>> {
        let vault = Vault::load(p.vault_root.clone()).map_err(|_| BAD)?;
        let mut done: Vec<Undo> = Vec::new();
        for (id, next, remove) in list {
            match self.files[&id].save(&vault, &next, remove) {
                Ok(u) => {
                    done.push(u);
                    self.files.insert(id, from_paths(id, p));
                }
                Err(e) => {
                    for u in done.iter().rev() {
                        let _ = self.files[&u.id].save(&vault, &u.before, u.missing);
                    }
                    return Err(e);
                }
            }
        }
        Ok(done)
    }
    fn set(&mut self, p: &AppPaths, set: &Set, confirmed: bool) -> Result<()> {
        let name = &set.name;
        let targets: Vec<_> = set
            .ids
            .iter()
            .filter_map(|id| self.files.get(id))
            .filter(|f| f.entries.contains_key(name) && f.on(name) != set.on)
            .collect();
        // Nothing to write keeps the earlier undo.
        if targets.is_empty() {
            return Ok(());
        }
        if targets.iter().any(|f| f.id == Cc) {
            self.same_claude(p)?;
        }
        if !confirmed && targets.iter().any(|f| managed(f.id, &f.entries[name])) {
            return Err("mcp.confirm");
        }
        let mut list = Vec::new();
        for file in targets {
            let mut next = file.block.clone();
            next.toggle(file.id, name, set.on)?;
            // A second flip restores even an omitted default flag.
            if let Some(u) = self.undo.iter().find(|u| {
                u.path == file.path
                    && u.after.same(&file.block)
                    && u.flipped.as_ref() == Some(name)
            }) {
                next = u.before.clone();
            }
            list.push((file.id, next, false));
        }
        let mut undo = self.write(p, list)?;
        for u in &mut undo {
            u.flipped = Some(name.clone());
        }
        self.undo = undo;
        self.refresh(p);
        Ok(())
    }
    fn apply(&mut self, p: &AppPaths, c: &Change, confirmed: bool) -> Result<()> {
        let dest = &self.files[&c.to];
        let src = &self.files[&c.from];
        let name = &c.name;
        if dest.error.is_some() || src.error.is_some() {
            return Err(BAD);
        }
        if c.from == Cc || c.to == Cc {
            self.same_claude(p)?;
        }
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
        let mut next = dest.block.clone();
        next.put(c.to, name, &plan.fields, on)?;
        self.undo = self.write(p, vec![(c.to, next, false)])?;
        self.refresh(p);
        Ok(())
    }
    fn revert(&mut self, p: &AppPaths) -> Result<()> {
        if self.undo.is_empty() {
            return Err(CHANGED);
        }
        // All of them are still ours, or none is touched.
        for u in &self.undo {
            let file = &self.files[&u.id];
            if u.started.elapsed() >= switching::UNDO_WINDOW
                || file.path != u.path
                || file.error.is_some()
                || !file.current()?.same(&u.after)
            {
                return Err(CHANGED);
            }
            if u.id == Cc {
                self.same_claude(p)?;
            }
        }
        let list = self
            .undo
            .iter()
            .rev()
            .map(|u| (u.id, u.before.clone(), u.missing))
            .collect();
        self.write(p, list)?;
        self.undo.clear();
        self.refresh(p);
        Ok(())
    }
}

impl Page {
    pub(super) fn confirming(&self) -> bool {
        self.pending.is_some() || self.server_conflict.is_some()
    }
    /// Clicks waiting for the running job; they must move on while another page is shown.
    pub(super) fn queued(&self) -> bool {
        !self.queue.is_empty()
    }
    pub(super) fn advance(&mut self, ctx: &egui::Context, core: &AppCore) {
        self.receive();
        if self.job.is_some() {
            return;
        }
        let Some(action) = self.queue.pop_front() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.job = Some(Job {
            rx,
            since: Instant::now(),
            action: action.clone(),
        });
        let p = skills::paths(core);
        let state = self.state.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(state.run(&p, &action));
            repaint.request_repaint();
        });
        ctx.request_repaint();
    }
    fn receive(&mut self) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok((state, result)) => {
                self.state = state;
                match (result, &job.action) {
                    (Err("mcp.server_conflict"), Action::Register(id, ..)) => {
                        self.server_conflict = Some(*id)
                    }
                    (result, _) => self.message = result.err().or(self.message),
                }
            }
            Err(_) => self.message = Some(WRITE),
        }
        self.loaded = true;
        self.job = None;
    }
    /// The running and waiting actions, oldest first.
    fn actions(&self) -> impl Iterator<Item = &Action> {
        self.job.iter().map(|j| &j.action).chain(&self.queue)
    }
    /// The state a server switch shows, and since when a change to it is running.
    fn wished(&self, name: &str, file: &Config) -> (bool, Option<Instant>) {
        let wish = self
            .actions()
            .filter_map(|a| match a {
                Action::Set(set, _) if set.name == name && set.ids.contains(&file.id) => {
                    Some(set.on)
                }
                _ => None,
            })
            .last();
        match wish {
            Some(on) => (on, self.job.as_ref().map(|j| j.since)),
            None => (file.on(name), None),
        }
    }
    /// The files a Set will change, going by what the switches show.
    fn targets<'a>(&'a self, set: &'a Set) -> impl Iterator<Item = &'a Config> {
        set.ids
            .iter()
            .filter_map(|id| self.state.files.get(id))
            .filter(|f| f.entries.contains_key(&set.name) && self.wished(&set.name, f).0 != set.on)
    }
    /// One switch for every tool that has the server: on if any of them is.
    fn column(
        &self,
        ui: &mut egui::Ui,
        name: &str,
        ids: &[ProviderId],
        label: &str,
        action: &mut Option<Action>,
    ) -> Option<egui::Response> {
        let copies: Vec<_> = ids
            .iter()
            .filter_map(|id| self.state.files.get(id))
            .filter(|f| f.entries.contains_key(name))
            .map(|f| self.wished(name, f))
            .collect();
        if copies.is_empty() {
            return None;
        }
        let mut on = copies.iter().any(|c| c.0);
        let response = w::switch(ui, &mut on, label);
        if response.changed() {
            *action = Some(Action::Set(
                Set {
                    name: name.into(),
                    ids: ids.to_vec(),
                    on,
                },
                false,
            ));
        }
        w::busy(ui, copies.iter().find_map(|c| c.1));
        Some(response)
    }
    fn dialog(&mut self, ctx: &egui::Context, private: bool) -> Option<Action> {
        let action = self.pending.as_ref()?;
        let (title, name, files, plan) = match action {
            Action::Copy(c) => match self.state.copy_plan(c) {
                Ok(p) => (
                    "mcp.copy",
                    &c.name,
                    vec![&self.state.files[&c.to]],
                    Some((c, p)),
                ),
                Err(e) => {
                    self.message = Some(e);
                    self.pending = None;
                    return None;
                }
            },
            Action::Set(set, _) => ("mcp.toggle", &set.name, self.targets(set).collect(), None),
            _ => return None,
        };
        let mut ok = false;
        let mut cancel = false;
        let r = w::dialog(
            ctx,
            "mcp-confirm".into(),
            t(title),
            |ui| {
                ui.label(w::semibold(logs::mask_secrets(name)));
                if let Some((c, _)) = &plan {
                    ui.label(format!(
                        "{} → {}",
                        c.from.display_name(),
                        c.to.display_name()
                    ));
                }
                for file in &files {
                    if plan.is_none() {
                        ui.label(file.id.display_name());
                    }
                    if private {
                        if let Some(file) = file.path.file_name() {
                            ui.label(file.to_string_lossy());
                        }
                    } else {
                        ui.label(file.path.display().to_string());
                    }
                }
                if let Some((_, p)) = &plan {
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
        if ok {
            self.pending.take()
        } else {
            if cancel || r.cancelled {
                self.pending = None;
            }
            None
        }
    }
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        core: &AppCore,
        handoff: &mut jobs::Settings,
        owner: isize,
    ) {
        self.receive();
        if !self.loaded && self.job.is_none() && self.queue.is_empty() {
            self.queue.push_back(Action::Refresh);
        }
        let private = core.settings.privacy;
        let mut action = None;
        self.server(ui, core, handoff, owner, &mut action);
        ui.label(t("mcp.sessions"));
        ui.horizontal(|ui| {
            let width = ui.available_width() - 130.;
            ui.allocate_ui(egui::vec2(width, 44.), |ui| {
                w::search_input(ui, &mut self.query, t("mcp.search"));
            });
            if w::quiet_button(ui, t("stats.refresh")).clicked() {
                action = Some(Action::Refresh);
            }
            let slow = self.job.as_ref().filter(|j| {
                matches!(j.action, Action::Refresh | Action::Copy(_) | Action::Undo)
            });
            w::busy(ui, slow.map(|j| j.since));
        });
        // Undoing under a running change would only report that the files moved on.
        if self.actions().all(|a| matches!(a, Action::Refresh))
            && let Some(first) = self.state.undo.first()
            && self.dismissed != Some(first.started)
        {
            let started = first.started;
            let left = switching::UNDO_WINDOW.saturating_sub(started.elapsed());
            if !left.is_zero() {
                ui.ctx().request_repaint_after(left);
                let tools: Vec<_> = self
                    .state
                    .undo
                    .iter()
                    .map(|u| u.id.display_name())
                    .collect();
                let (undo, close) = w::toast(
                    ui,
                    "mcp-undo",
                    w::Tone::Success,
                    &format!("{}: {}", tools.join(", "), t("mcp.saved")),
                    Some(t("switch.undo")),
                );
                if close {
                    self.dismissed = Some(started);
                }
                if undo {
                    action = Some(Action::Undo);
                }
            }
        }
        if let Some(msg) = self.message
            && w::notice(ui, w::Tone::Info, t(msg), None).1
        {
            self.message = None;
        }
        for f in self.state.files.values().chain(&self.state.older) {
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
            .state
            .files
            .values()
            .flat_map(|f| f.entries.keys())
            .filter(|s| s.to_lowercase().contains(&q))
            .collect::<BTreeSet<_>>();
        // A switch and its spinner need 72 px; tool names need the rest.
        let col = (ui.available_width() * 0.175).min(120.);
        let all = 72.;
        let first = ui.available_width() - all - 3. * col - 4. * ui.spacing().item_spacing.x;
        if !self.loaded || !names.is_empty() {
            ui.horizontal(|ui| {
                ui.allocate_ui(egui::vec2(first, 24.), |ui| {
                    ui.set_min_width(first);
                    ui.label(t("mcp.server"));
                });
                ui.allocate_ui(egui::vec2(all, 24.), |ui| {
                    ui.set_min_width(all);
                    ui.label(t("mcp.all")).on_hover_text(t("mcp.all_hint"));
                });
                for id in ALL_PROVIDERS {
                    ui.allocate_ui(egui::vec2(col, 24.), |ui| {
                        ui.set_min_width(col);
                        ui.label(id.display_name());
                    });
                }
            });
        }
        let mut clicked = None;
        if !self.loaded {
            w::loading_state(ui);
        } else if names.is_empty() {
            w::empty_state(ui, t("mcp.empty"), "", |_| {});
        } else {
            for name in names {
                let mut sources = self
                    .state
                    .files
                    .values()
                    .filter(|f| f.entries.contains_key(name));
                let source = sources.next().unwrap();
                let base = normalized(source.id, &source.entries[name]);
                let differs = sources.any(|f| normalized(f.id, &f.entries[name]) != base);
                let owned = self.state.files[&Cx]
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
                                clicked = Some(if self.selected == *name {
                                    String::new()
                                } else {
                                    name.clone()
                                });
                            }
                            if differs {
                                w::status_pill(ui, w::Tone::Warning, t("mcp.diff"));
                            }
                            if owned {
                                ui.label(t("mcp.managed"));
                            }
                        },
                    );
                    ui.allocate_ui(egui::vec2(all, 44.), |ui| {
                        ui.set_min_width(all);
                        let hint = format!("{} · {}", logs::mask_secrets(name), t("mcp.all"));
                        match self.column(ui, name, &ALL_PROVIDERS, &hint, &mut action) {
                            Some(r) => {
                                r.on_hover_text(t("mcp.all_hint"));
                            }
                            None => {
                                ui.label("—");
                            }
                        }
                    });
                    for id in ALL_PROVIDERS {
                        ui.allocate_ui(egui::vec2(col, 44.), |ui| {
                            ui.set_min_width(col);
                            let hint =
                                format!("{} · {}", logs::mask_secrets(name), id.display_name());
                            if self.state.files[&id].error.is_some() {
                                ui.label("—");
                            } else if self.column(ui, name, &[id], &hint, &mut action).is_none()
                                && w::quiet_button(ui, t("mcp.add")).clicked()
                            {
                                clicked = Some(name.clone());
                                let from = self
                                    .state
                                    .files
                                    .values()
                                    .find(|f| {
                                        f.entries.get(name).is_some_and(|v| !managed(f.id, v))
                                    })
                                    .unwrap_or(source)
                                    .id;
                                action = Some(Action::Copy(Change {
                                    name: name.clone(),
                                    from,
                                    to: id,
                                }));
                            }
                        });
                    }
                });
                if self.selected == *name {
                    for f in self.state.files.values() {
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
                                                    && self.state.files[&to].error.is_none()
                                                    && w::quiet_button(ui, to.display_name())
                                                        .clicked()
                                                {
                                                    action = Some(Action::Copy(Change {
                                                        name: name.clone(),
                                                        from: f.id,
                                                        to,
                                                    }));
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
        for f in &self.state.older {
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
        if let Some(name) = clicked {
            self.selected = name;
        }
        if let Some(a) = self.dialog(ui.ctx(), private) {
            action = Some(a);
        } else if let Some(a) = action.take() {
            // A copy, and a switch of a managed server, ask first.
            let ask = match &a {
                Action::Copy(_) => true,
                Action::Set(set, _) => self
                    .targets(set)
                    .any(|f| managed(f.id, &f.entries[&set.name])),
                _ => false,
            };
            if ask {
                self.message = None;
                self.pending = Some(match a {
                    Action::Set(set, _) => Action::Set(set, true),
                    other => other,
                });
                ui.ctx().request_repaint();
            } else {
                action = Some(a);
            }
        }
        if let Some(a) = action {
            self.message = None;
            self.queue.push_back(a);
            ui.ctx().request_repaint();
        }
        self.advance(ui.ctx(), core);
    }
}
#[cfg(test)]
impl Page {
    /// Made-up folders with the last one missing; the third lies in the first.
    pub(super) fn seed_folders(&mut self, folders: &[String], notice: bool) {
        let state = [Place::Fine, Place::Fine, Place::In(0), Place::Missing];
        self.places = (folders.to_vec(), state[..folders.len()].to_vec());
        self.added = notice.then(|| {
            Ok(Added {
                new: 3,
                known: 1,
                rejected: vec![".git".into(), "Windows".into()],
            })
        });
    }
    pub(super) fn seed_jobs(&mut self, server: bool) {
        self.jobs = if server { jobs::samples() } else { Vec::new() };
        self.last_jobs = Some(Instant::now() + Duration::from_secs(60));
    }
    pub(super) fn seed(&mut self, core: &AppCore, copy: bool) {
        if !self.loaded {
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
            self.state.refresh(&skills::paths(core));
            self.loaded = true;
        }
        self.selected = "docs".into();
        self.pending = copy.then(|| {
            Action::Copy(Change {
                name: "docs".into(),
                from: Cx,
                to: Cc,
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    fn fixture() -> (fsutil::TestDir, AppPaths, State) {
        let dir = fsutil::TestDir::new();
        let (paths, _) = shots::fixture(&dir);
        let core = AppCore::new(paths.clone(), Ok(Default::default()));
        let mut page = Page::default();
        page.seed(&core, false);
        (dir, paths, page.state)
    }
    fn change(from: ProviderId, to: ProviderId) -> Change {
        Change {
            name: "docs".into(),
            from,
            to,
        }
    }
    fn set(name: &str, ids: &[ProviderId], on: bool) -> Set {
        Set {
            name: name.into(),
            ids: ids.to_vec(),
            on,
        }
    }
    fn flip(s: &mut State, p: &AppPaths, id: ProviderId, name: &str) -> Result<()> {
        let on = !s.files[&id].on(name);
        s.set(p, &set(name, &[id], on), false)
    }
    #[test]
    fn toggle_round_trips_bom_crlf_comments_and_precision() {
        let (_dir, paths, mut p) = fixture();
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
            p.refresh(&paths);
            flip(&mut p, &paths, id, "docs").unwrap();
            assert!(!p.files[&id].on("docs"));
            let edited = fs::read_to_string(&file).unwrap();
            assert!(edited.starts_with('\u{feff}'));
            if id == Cx {
                assert!(edited.contains("# keep"));
            }
            if id == Cc {
                assert!(edited.contains("123456789012345678901234567890"));
            }
            flip(&mut p, &paths, id, "docs").unwrap();
            assert_eq!(fs::read_to_string(file).unwrap(), original);
        }
    }
    #[test]
    fn stash_reload_merge_and_rollback() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_dir, paths, mut p) = fixture();
        let file = p.files[&Cc].path.clone();
        let stash = p.files[&Cc].stash.clone().unwrap();
        let text =
            r#"{"mcpServers":{"docs":{"command":"node","args":["MCP_CANARY"]}},"account":1}"#;
        fs::write(&file, text).unwrap();
        p.refresh(&paths);
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&file)
            .unwrap();
        assert!(flip(&mut p, &paths, Cc, "docs").is_err());
        assert!(!stash.exists());
        drop(lock);
        fs::write(&file, text.replace(":1}", ":2}")).unwrap();
        flip(&mut p, &paths, Cc, "docs").unwrap();
        assert!(!fs::read_to_string(&file).unwrap().contains("docs"));
        let sealed = fs::read(&stash).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("MCP_CANARY"));
        assert!(dpapi::open(&sealed).is_ok());
        let mut p = State::default();
        p.refresh(&paths);
        assert!(!p.files[&Cc].on("docs"));
        flip(&mut p, &paths, Cc, "docs").unwrap();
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
        let (_dir, paths, mut p) = fixture();
        let file = p.files[&Cx].path.clone();
        fs::remove_file(&file).unwrap();
        p.refresh(&paths);
        p.apply(&paths, &change(Cc, Cx), true).unwrap();
        assert_eq!(p.files[&Cx].entries["docs"]["url"], "https://other.test");
        p.revert(&paths).unwrap();
        assert!(!file.exists());
        fs::write(
            &file,
            "[mcp_servers.docs]\ncommand='a'\n[mcp_servers.docs.tools.x]\ncustom='b'\n",
        )
        .unwrap();
        p.refresh(&paths);
        fs::write(
            &file,
            "[mcp_servers.docs]\ncommand='a'\n[mcp_servers.docs.tools.x]\ncustom='c'\n",
        )
        .unwrap();
        assert_eq!(flip(&mut p, &paths, Cx, "docs"), Err(CHANGED));
        fs::write(
            &file,
            "[mcp_servers.docs]\ncommand='a'\nenv={CODEX_HOME='MCP_CANARY'}\n",
        )
        .unwrap();
        p.refresh(&paths);
        assert_eq!(flip(&mut p, &paths, Cx, "docs"), Err("mcp.confirm"));
        assert_eq!(p.apply(&paths, &change(Cx, Cc), true), Err("mcp.managed"));
        p.set(&paths, &set("docs", &[Cx], false), true).unwrap();
        assert!(!p.files[&Cx].on("docs"));
    }
    #[test]
    fn older_files_inventory_and_multiple_hidden_members() {
        let (dir, paths, mut p) = fixture();
        let legacy = paths.gemini_dir.join("antigravity/mcp_config.json");
        let data = br#"{"mcpServers":{"legacy":{"command":"node"}}}"#;
        fsutil::atomic_write(&legacy, data).unwrap();
        let original = r#"{"mcpServers":{ "one":{"command":"x"}, "two":{"command":"y"}, "three":{"command":"z"} }}"#;
        let local = paths.claude_config.join(".config.json");
        fsutil::atomic_write(&local, original.as_bytes()).unwrap();
        p.refresh(&paths);
        assert_eq!(p.files[&Cc].path, local);
        assert!(p.older[0].entries.contains_key("legacy"));
        assert!(!p.files[&Agy].entries.contains_key("legacy"));
        for name in ["two", "one", "two", "one"] {
            flip(&mut p, &paths, Cc, name).unwrap();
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
        let (_dir, paths, mut p) = fixture();
        let c = change(Cx, Cc);
        let file = p.files[&Cc].path.clone();
        let old = fs::read(&file).unwrap();
        assert_eq!(p.apply(&paths, &c, false), Err("mcp.confirm"));
        assert!(fs::read(&file).unwrap() == old);
        assert_eq!(p.copy_plan(&c).unwrap().diff, ["headers", "url"]);
        p.apply(&paths, &c, true).unwrap();
        assert!(p.files[&Cc].entries["docs"]["headers"]["Authorization"] == "MCP_CANARY");
        p.revert(&paths).unwrap();
        assert!(fs::read(&file).unwrap() == old);
        p.apply(&paths, &c, true).unwrap();
        fs::write(&file, &old).unwrap();
        assert_eq!(p.revert(&paths), Err(CHANGED));
        assert_eq!(flip(&mut p, &paths, Cc, "docs"), Err(CHANGED));
        fs::write(&file, b"{MCP_CANARY").unwrap();
        p.refresh(&paths);
        assert_eq!(p.files[&Cc].error, Some(BAD));
        assert!(!format!("{:?}", p.files[&Cc].error).contains("MCP_CANARY"));
        p.apply(&paths, &change(Cx, Agy), true).unwrap();
        let c = Change {
            name: "local".into(),
            from: Agy,
            to: Cx,
        };
        assert_eq!(p.apply(&paths, &c, true), Err("mcp.same"));
    }
    // "docs" in all three tools, with flags left at their defaults.
    fn three() -> (fsutil::TestDir, AppPaths, State, [PathBuf; 3]) {
        let (dir, paths, mut p) = fixture();
        let files = [Cx, Cc, Agy].map(|id| p.files[&id].path.clone());
        let json = "{ \"mcpServers\": { \"docs\": {\"command\":\"node\"}, \"z\": {} } }\r\n";
        fs::write(&files[0], "# head\r\n[mcp_servers.docs]\r\ncommand='node'\r\n").unwrap();
        fs::write(&files[1], json).unwrap();
        fs::write(&files[2], json).unwrap();
        p.refresh(&paths);
        (dir, paths, p, files)
    }
    fn read(files: &[PathBuf]) -> Vec<Vec<u8>> {
        files.iter().map(|f| fs::read(f).unwrap()).collect()
    }
    fn on(p: &State) -> [bool; 3] {
        [Cx, Cc, Agy].map(|id| p.files[&id].on("docs"))
    }

    #[test]
    fn set_three_tools_off_on_and_undo() {
        let (_dir, paths, mut p, files) = three();
        let before = read(&files);
        p.set(&paths, &set("docs", &ALL_PROVIDERS, false), false).unwrap();
        assert_eq!(on(&p), [false; 3]);
        assert_eq!(p.undo.len(), 3);
        p.set(&paths, &set("docs", &ALL_PROVIDERS, true), false).unwrap();
        assert_eq!(read(&files), before);
        p.set(&paths, &set("docs", &ALL_PROVIDERS, false), false).unwrap();
        p.revert(&paths).unwrap();
        assert_eq!(read(&files), before);
        assert!(p.undo.is_empty());
        // One file edited elsewhere: nothing is undone.
        p.set(&paths, &set("docs", &ALL_PROVIDERS, false), false).unwrap();
        fs::write(&files[2], &before[2]).unwrap();
        let now = read(&files);
        assert_eq!(p.revert(&paths), Err(CHANGED));
        assert_eq!(read(&files), now);
    }
    #[test]
    fn second_file_failing_restores_the_first() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_dir, paths, mut p, files) = three();
        let before = read(&files);
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&files[1])
            .unwrap();
        assert!(p.set(&paths, &set("docs", &[Cx, Cc, Agy], false), false).is_err());
        assert_eq!(read(&files), before);
        assert!(p.undo.is_empty());
    }
    #[test]
    fn managed_set_needs_one_confirm() {
        let (_dir, paths, mut p, files) = three();
        fs::write(
            &files[0],
            "[mcp_servers.docs]\ncommand='node'\nenv={CODEX_HOME='x'}\n",
        )
        .unwrap();
        p.refresh(&paths);
        let before = read(&files);
        let off = set("docs", &ALL_PROVIDERS, false);
        assert_eq!(p.set(&paths, &off, false), Err("mcp.confirm"));
        assert_eq!(read(&files), before);
        p.set(&paths, &off, true).unwrap();
        assert_eq!(on(&p), [false; 3]);
    }
    fn draw(ctx: &egui::Context, page: &mut Page, core: &AppCore) -> String {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    page.show(ui, core, &mut Default::default(), 0)
                });
            });
        });
        let texts = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        });
        texts.collect::<Vec<_>>().join("\n")
    }
    fn made(paths: &AppPaths, name: &str) -> String {
        let dir = paths.user_home.join("work").join(name);
        fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().into()
    }
    fn names(folders: &[String]) -> Vec<&str> {
        folders.iter().map(|p| folder_name(p)).collect()
    }
    #[test]
    fn adds_batches_without_covered_or_private_folders() {
        let (_dir, paths, _) = fixture();
        let [atlas, child, twin, bolt] =
            ["Atlas", "Atlas/api", "Atlasshop", "Bolt"].map(|n| made(&paths, n));
        let git = made(&paths, "Bolt/.git");
        let home = paths.user_home.to_string_lossy().to_string();
        let add = |folders: &mut Vec<String>, picked: &[&String]| {
            let picked: Vec<_> = picked.iter().map(|p| p.to_string()).collect();
            let out = add_folders(&paths, folders, &picked);
            (out.new, out.known, out.rejected)
        };
        let mut list = vec![];
        let picked = [&git, &atlas, &twin, &home, &bolt];
        let bad = vec![".git".to_string(), folder_name(&home).into()];
        assert_eq!(add(&mut list, &picked), (3, 0, bad));
        assert_eq!(names(&list), ["Atlas", "Atlasshop", "Bolt"]);
        // Again, in another case, and a folder inside an allowed one.
        let upper = atlas.to_uppercase();
        assert_eq!(add(&mut list, &[&upper, &atlas, &child]), (0, 3, vec![]));
        assert_eq!(list.len(), 3);
        for picked in [[&atlas, &child], [&child, &atlas]] {
            let mut list = vec![];
            assert_eq!(add(&mut list, &picked), (1, 1, vec![]));
            assert_eq!(names(&list), ["Atlas"]);
        }
        // A parent added later keeps the child the user listed.
        let mut list = vec![];
        add(&mut list, &[&child]);
        assert_eq!(add(&mut list, &[&atlas]), (1, 0, vec![]));
        assert_eq!(names(&list), ["api", "Atlas"]);
        assert_eq!(places(&paths, &list), [Place::In(1), Place::Fine]);
        let gone = paths.user_home.join("gone").to_string_lossy().into();
        let list = [atlas.clone(), atlas.to_uppercase(), gone, twin];
        let expected = [Place::Fine, Place::In(0), Place::Missing, Place::Fine];
        assert_eq!(places(&paths, &list), expected);
        assert_eq!(folder_name(r"\\?\C:\"), r"C:\");
        assert_eq!(folder_name(""), "");
    }
    #[test]
    fn added_notice_reads_right() {
        let notice = |new, known, rejected: &[&str], private| {
            let rejected = rejected.iter().map(|s| s.to_string()).collect();
            Added { new, known, rejected }.notice(private).1
        };
        assert_eq!(notice(1, 0, &[], false), "Added 1 folder.");
        assert_eq!(notice(3, 1, &[], false), "Added 3 folders. 1 already allowed.");
        assert!(notice(0, 0, &["a", "b"], false).contains(": a, b. Choose"));
        assert!(notice(0, 0, &["a", "b"], true).contains(": •••, •••. Choose"));
    }
    #[test]
    fn folder_rows_hide_names_and_remove_the_right_one() {
        let (_dir, paths, state) = fixture();
        let mut folders: Vec<_> = ["Zebra", "Zebra/Quokka", "Walrus"]
            .map(|n| made(&paths, n))
            .into();
        folders.push(r"C:\Missing\Yak".into());
        let mut core = AppCore::new(paths, Ok(Default::default()));
        core.settings.privacy = true;
        let mut page = Page { state, loaded: true, ..Default::default() };
        let ctx = egui::Context::default();
        configure_fonts_and_theme(&ctx);
        let run = |page: &mut Page, core: &AppCore, folders: &mut Vec<String>, events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500., 2000.),
                )),
                events,
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                // Tooltips show at once.
                ctx.style_mut(|s| s.interaction.tooltip_delay = 0.);
                egui::CentralPanel::default().show(ctx, |ui| page.folders(ui, core, folders, 0));
            });
            let mut seen: String = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(text) => Some(format!("{}\n", text.galley.text())),
                    _ => None,
                })
                .collect();
            // A focused button reports its accessible label.
            seen += &format!("{:?}", out.platform_output.events);
            let rows = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(text)
                    if text.galley.text().starts_with(HIDDEN)
                        || names(folders).contains(&text.galley.text()) =>
                {
                    Some(egui::pos2(460., text.pos.y))
                }
                _ => None,
            });
            let buttons: Vec<_> = rows.collect();
            (seen, buttons)
        };
        let secret = ["Zebra", "Quokka", "Walrus", "Yak", "Missing", "work"];
        page.added = Some(Ok(Added { new: 1, known: 0, rejected: vec!["Yak".into()] }));
        let (_, buttons) = run(&mut page, &core, &mut folders, vec![]);
        assert_eq!(buttons.len(), 4);
        for at in &buttons {
            for x in [at.x, at.x - 60., 100.] {
                let moved = egui::Event::PointerMoved(egui::pos2(x, at.y));
                let mut seen = String::new();
                for events in [vec![moved], vec![], vec![]] {
                    seen += &run(&mut page, &core, &mut folders, events).0;
                }
                assert!(seen.contains("In ••• 1") && seen.contains("Not found"), "{seen}");
                for name in secret {
                    assert!(!seen.contains(name), "{name}: {seen}");
                }
            }
        }
        let tab = |pressed| egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        let mut focused = |core: &AppCore| {
            let step = |_| run(&mut page, core, &mut folders, vec![tab(true), tab(false)]).0;
            (0..8).map(step).collect::<String>()
        };
        let seen = focused(&core);
        for i in 1..=4 {
            assert!(seen.contains(&format!("Remove ••• {i}")), "{seen}");
        }
        assert!(!secret.iter().any(|name| seen.contains(name)), "{seen}");
        core.settings.privacy = false;
        assert!(focused(&core).contains("Remove Quokka"));
        let (seen, buttons) = run(&mut page, &core, &mut folders, vec![]);
        for name in ["Quokka", "In Zebra", r"C:\Missing\Yak"] {
            assert!(seen.contains(name), "{name}: {seen}");
        }
        let click = |pressed| egui::Event::PointerButton {
            pos: buttons[1],
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(buttons[1])],
            vec![click(true)],
            vec![click(false)],
        ] {
            run(&mut page, &core, &mut folders, events);
        }
        assert_eq!(names(&folders), ["Zebra", "Walrus", "Yak"]);
        assert!(page.added.is_none());
        let (seen, _) = run(&mut page, &core, &mut vec![], vec![]);
        assert!(seen.contains(t("mcp.folders_empty_hint")));
    }
    #[test]
    fn page_keeps_rows_and_runs_queued_sets_in_order() {
        let (_dir, paths, state, files) = three();
        let core = AppCore::new(paths, Ok(Default::default()));
        let ctx = egui::Context::default();
        configure_fonts_and_theme(&ctx);
        let mut page = Page {
            state,
            loaded: true,
            ..Default::default()
        };
        let before = read(&files);
        let (_tx, rx) = mpsc::channel();
        page.job = Some(Job {
            rx,
            since: Instant::now(),
            action: Action::Set(set("docs", &ALL_PROVIDERS, false), false),
        });
        draw(&ctx, &mut page, &core);
        assert!(draw(&ctx, &mut page, &core).contains("docs"));
        assert!(!page.wished("docs", &page.state.files[&Cc]).0);
        page.job = None;
        assert!(page.wished("docs", &page.state.files[&Cc]).0);
        page.queue.extend(
            [false, true].map(|on| Action::Set(set("docs", &ALL_PROVIDERS, on), false)),
        );
        let started = Instant::now();
        while page.job.is_some() || page.queued() {
            // As the app does while another page is shown.
            page.advance(&ctx, &core);
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(page.message, None);
        assert_eq!(read(&files), before);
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
impl State {
    fn register(&mut self, p: &AppPaths, id: ProviderId, add: bool, confirmed: bool) -> Result<()> {
        if id == Cc {
            self.same_claude(p)?;
        }
        let vault = Vault::load(p.vault_root.clone()).map_err(|_| BAD)?;
        let undo = self.files[&id].register(&vault, &p.user_home, add, confirmed)?;
        self.undo = undo.into_iter().collect();
        self.refresh(p);
        Ok(())
    }
}
/// What a listed folder's row has to say about it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Fine,
    Missing,
    /// Covered by the folder at this index.
    In(usize),
}
fn places(paths: &AppPaths, folders: &[String]) -> Vec<Place> {
    let real: Vec<_> = folders
        .iter()
        .map(|p| jobs::folder(paths, Path::new(p)).ok())
        .collect();
    let covers = |i: usize, j: usize| match (&real[i], &real[j]) {
        // Of two spellings of one folder, only the later is covered.
        (Some(a), Some(b)) => i != j && jobs::within(b, a) && (i < j || !jobs::within(a, b)),
        _ => false,
    };
    (0..real.len())
        .map(|j| match &real[j] {
            None => Place::Missing,
            Some(_) => (0..real.len())
                .filter(|&i| covers(i, j))
                .max_by_key(|&i| real[i].iter().flat_map(|p| p.iter()).count())
                .map_or(Place::Fine, Place::In),
        })
        .collect()
}

#[derive(Debug, Default, PartialEq)]
struct Added {
    new: usize,
    known: usize,
    rejected: Vec<String>,
}
/// Allows the picked folders that pass `jobs::folder` and are not covered yet.
fn add_folders(paths: &AppPaths, folders: &mut Vec<String>, picked: &[String]) -> Added {
    let mut out = Added::default();
    let check = |p: &String| jobs::folder(paths, Path::new(p));
    let mut allowed: Vec<_> = folders.iter().filter_map(|p| check(p).ok()).collect();
    let mut valid = Vec::new();
    for p in picked {
        match check(p) {
            Ok(p) => valid.push(p),
            Err(_) => out.rejected.push(folder_name(p).into()),
        }
    }
    // Parents first, so they cover their children in the same batch.
    valid.sort_by_key(|p| p.components().count());
    for p in valid {
        if allowed.iter().any(|a| jobs::within(&p, a)) {
            out.known += 1;
        } else {
            folders.push(p.to_string_lossy().into());
            allowed.push(p);
            out.new += 1;
        }
    }
    out
}
fn folder_path(p: &str) -> &str {
    p.trim_start_matches(r"\\?\")
}
impl Added {
    fn notice(&self, private: bool) -> (w::Tone, String) {
        let mut parts = Vec::new();
        match self.new {
            0 => (),
            1 => parts.push(t("mcp.folders_added_one").into()),
            n => parts.push(tr!("mcp.folders_added", count = n)),
        }
        if self.known > 0 {
            parts.push(tr!("mcp.folders_known", count = self.known));
        }
        if !self.rejected.is_empty() {
            let names: Vec<_> = self
                .rejected
                .iter()
                .map(|name| if private { HIDDEN } else { name })
                .collect();
            parts.push(tr!("mcp.folders_rejected", names = names.join(", ")));
            parts.push(t("mcp.invalid_folder").into());
        }
        let tone = if !self.rejected.is_empty() {
            w::Tone::Warning
        } else if self.new > 0 {
            w::Tone::Success
        } else {
            w::Tone::Info
        };
        (tone, parts.join(" "))
    }
}
const HIDDEN: &str = "•••";
/// The last part of a path, or all of a drive root.
fn folder_name(p: &str) -> &str {
    let p = folder_path(p);
    Path::new(p)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(p)
}
/// Draws one folder; true when its remove button was clicked.
fn folder_row(
    ui: &mut egui::Ui,
    folders: &[String],
    i: usize,
    place: Place,
    private: bool,
) -> bool {
    use egui::{Align, Align2, FontId, Layout, Rect, pos2, vec2};
    let p = w::palette(ui);
    let name = |i: usize| {
        if private {
            format!("{HIDDEN} {}", i + 1)
        } else {
            folder_name(&folders[i]).to_owned()
        }
    };
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 56.), egui::Sense::hover());
    if i > 0 {
        ui.painter()
            .hline(row.x_range(), row.top(), egui::Stroke::new(1_f32, p.divider));
    }
    let icon = Rect::from_center_size(row.left_center() + vec2(w::LG + 10., 0.), vec2(20., 20.));
    w::draw_icon(ui, icon, w::Icon::Folder, p.text_muted);
    // The pill gets at most 40% of the row, so the name keeps the rest.
    let mut end = row.shrink2(vec2(w::SM, 0.));
    end.min.x = end.right() - row.width() * 0.4 - ui.spacing().interact_size.y;
    let layout = Layout::right_to_left(Align::Center);
    let mut end = ui.new_child(egui::UiBuilder::new().max_rect(end).layout(layout));
    let label = tr!("mcp.remove", name = name(i));
    let removed = w::icon_button(&mut end, w::Icon::Close, &label).clicked();
    let status = match place {
        Place::Fine => String::new(),
        Place::Missing => t("mcp.folder_missing").into(),
        Place::In(parent) => tr!("mcp.folder_in", name = name(parent)),
    };
    if !status.is_empty() {
        let tone = if place == Place::Missing {
            w::Tone::Warning
        } else {
            w::Tone::Neutral
        };
        w::status_pill(&mut end, tone, &status);
    }
    let text = Rect::from_min_max(
        pos2(icon.right() + w::MD, row.top()),
        pos2(end.min_rect().left() - w::MD, row.bottom()),
    );
    let path = if private { "" } else { folder_path(&folders[i]) };
    let line = |dy: f32, s: &str, font, color| {
        let r = Rect::from_center_size(text.center() + vec2(0., dy), vec2(text.width(), 22.));
        w::cell(ui, r, s, font, color, Align2::LEFT_CENTER);
    };
    let dy = if private { 0. } else { 10. };
    line(-dy, &name(i), FontId::new(w::BODY, w::named("semibold")), p.text);
    line(dy, path, FontId::proportional(w::SECONDARY), p.text_muted);
    let hover = ui.interact(text, ui.id().with("text"), egui::Sense::hover());
    hover.widget_info(|| {
        let label = format!("{} {path}", name(i));
        egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label.trim_end())
    });
    if !private {
        hover.on_hover_text(path);
    }
    removed
}

impl Page {
    fn folders(
        &mut self,
        ui: &mut egui::Ui,
        core: &AppCore,
        folders: &mut Vec<String>,
        owner: isize,
    ) {
        let private = core.settings.privacy;
        ui_theme::setting_row(ui, t("mcp.folders"), Some(t("mcp.folders_hint")), |ui| {
            ui.add_enabled_ui(self.picker.is_none(), |ui| {
                if w::button(ui, t("mcp.folders_add")).clicked() {
                    self.picker = Some(session_ui::pick_folder(ui.ctx().clone(), owner, true));
                }
            });
        });
        match session_ui::picked(&mut self.picker) {
            Some(Ok(picked)) if picked.is_empty() => (),
            Some(answer) => {
                self.added =
                    Some(answer.map(|list| add_folders(&skills::paths(core), folders, &list)))
            }
            None => (),
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let due = self
            .last_jobs
            .is_none_or(|time| time.elapsed() >= Duration::from_secs(1));
        if due {
            self.jobs = jobs::recent(&core.claude.home);
            self.last_jobs = Some(Instant::now());
        }
        if due || self.places.0 != *folders {
            self.places = (folders.clone(), places(&skills::paths(core), folders));
        }
        let p = w::palette(ui);
        let mut remove = None;
        egui::Frame::NONE
            .fill(p.panel)
            .stroke(egui::Stroke::new(1_f32, p.border))
            .corner_radius(w::RADIUS)
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                if folders.is_empty() {
                    ui.add_space(w::XL);
                    ui.vertical_centered(|ui| {
                        let (icon, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(20.), egui::Sense::hover());
                        w::draw_icon(ui, icon, w::Icon::Folder, p.text_muted);
                    });
                    w::empty_state(ui, t("mcp.folders_empty"), t("mcp.folders_empty_hint"), |_| {});
                    ui.add_space(w::LG);
                }
                ui.spacing_mut().item_spacing.y = 0.;
                for (i, place) in self.places.1.iter().enumerate() {
                    if ui.push_id(i, |ui| folder_row(ui, folders, i, *place, private)).inner {
                        remove = Some(i);
                    }
                }
            });
        if let Some(i) = remove {
            folders.remove(i);
            self.added = None;
        }
        if let Some(added) = &self.added {
            let (tone, text) = match added {
                Ok(added) => added.notice(private),
                Err(()) => (w::Tone::Danger, t("desktop.folder_error").into()),
            };
            if w::wrapped_notice(ui, tone, &text) {
                self.added = None;
            }
        }
        ui.add_space(w::SM);
    }
    fn server(
        &mut self,
        ui: &mut egui::Ui,
        core: &AppCore,
        s: &mut jobs::Settings,
        owner: isize,
        action: &mut Option<Action>,
    ) {
        let home = &core.claude.home;
        let private = core.settings.privacy;
        w::section_label(ui, t("mcp.host_title"));
        ui.label(t("mcp.added"));
        for id in [Cc, Cx, Agy] {
            let file = self.state.files.get(&id);
            let wish = self
                .actions()
                .filter_map(|a| match a {
                    Action::Register(i, add, _) if *i == id => Some(*add),
                    _ => None,
                })
                .last();
            let mut added = wish.unwrap_or_else(|| file.is_some_and(|f| f.added(home)));
            let since = wish.and(self.job.as_ref().map(|j| j.since));
            ui_theme::setting_row(ui, id.display_name(), None, |ui| {
                ui.add_enabled_ui(file.is_some(), |ui| {
                    if w::switch(ui, &mut added, id.display_name()).changed() {
                        *action = Some(Action::Register(id, added, false));
                    }
                });
                w::busy(ui, since);
            });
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
                *action = Some(Action::Register(id, true, true));
            }
        }
        w::toggle_row(ui, &mut s.enabled, t("mcp.handoff"), Some(t("mcp.warning")));
        ui_theme::setting_row(ui, t("mcp.limit"), None, |ui| {
            // The control area lays out from the right.
            for n in (1..=4).rev() {
                w::segment(ui, &mut s.limit, n, &n.to_string());
            }
        });
        self.folders(ui, core, &mut s.folders, owner);
        w::section_label(ui, t("mcp.jobs"));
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
