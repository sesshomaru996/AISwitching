//! User skill directories are data, never executable input.
use super::*;
use mcp::{BAD, CHANGED, Result, WRITE};
use providers::ProviderId::{Agy, Claude as Cc, Codex as Cx};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
};
use ui_theme as w;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetDiskFreeSpaceExW,
    MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

const LINK: &str = "skills.link_error";
const LIMIT: &str = "skills.limit";
const COLLISION: &str = "skills.collision";
const BUSY: &str = "skills.busy";
const SOURCES: [&str; 2] = ["config", "antigravity-cli"];

fn valid(name: &str) -> bool {
    let stem = name.split('.').next().unwrap().trim_end().to_uppercase();
    !name.is_empty()
        && !name.ends_with([' ', '.'])
        && !name
            .chars()
            .any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
        })
}
fn link(m: &fs::Metadata) -> bool {
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}
fn metadata(p: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(BUSY),
    }
}
fn safe(p: &Path) -> Result<()> {
    for path in p
        .ancestors()
        .filter(|p| p.has_root())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if metadata(path)?.is_some_and(|m| link(&m)) {
            return Err(LINK);
        }
    }
    Ok(())
}
fn children(p: &Path) -> Result<Vec<PathBuf>> {
    if metadata(p)?.is_none() {
        return Ok(vec![]);
    }
    fs::read_dir(p)
        .map_err(|_| BUSY)?
        .map(|e| e.map(|d| d.path()).map_err(|_| BUSY))
        .collect()
}
fn main_dir(p: &AppPaths, id: ProviderId) -> PathBuf {
    match id {
        Cx => p.codex_home.join("skills"),
        Cc => p.claude_config.join("skills"),
        Agy => p.gemini_dir.join("config/skills"),
    }
}
fn store(p: &AppPaths) -> PathBuf {
    p.user_home.join(".ai-center/skills-off/agy")
}
fn agy_dir(p: &AppPaths, source: &str, off: bool) -> PathBuf {
    if off {
        store(p).join(source)
    } else {
        p.gemini_dir.join(source).join("skills")
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Source {
    User,
    Bundle,
    Other,
    Agy(&'static str, bool),
}
impl Source {
    fn readonly(self) -> bool {
        matches!(self, Self::Bundle | Self::Other)
    }
}
fn plugins(dir: &Path, depth: usize, out: &mut Vec<(ProviderId, Source, PathBuf)>, id: ProviderId) {
    if depth == 0 || safe(dir).is_err() {
        return;
    }
    for d in children(dir).unwrap_or_default() {
        if !metadata(&d)
            .ok()
            .flatten()
            .is_some_and(|m| m.is_dir() && !link(&m))
        {
            continue;
        }
        // Marketplace checkouts are catalogs, not installed plugins.
        if d.ends_with("marketplaces") {
            continue;
        }
        if d.ends_with("skills") {
            out.push((id, Source::Bundle, d))
        } else {
            plugins(&d, depth - 1, out, id)
        }
    }
}
fn roots(p: &AppPaths) -> Vec<(ProviderId, Source, PathBuf)> {
    use Source::{Bundle, Other, User};
    let mut dirs = vec![
        (Cx, User, main_dir(p, Cx)),
        (Cx, User, p.user_home.join(".agents/skills")),
        (Cx, Bundle, main_dir(p, Cx).join(".system")),
        (Cc, User, main_dir(p, Cc)),
    ];
    for s in SOURCES {
        for off in [false, true] {
            dirs.push((ProviderId::Agy, Source::Agy(s, off), agy_dir(p, s, off)))
        }
    }
    for d in ["skills", "antigravity/skills"] {
        dirs.push((ProviderId::Agy, Other, p.gemini_dir.join(d)))
    }
    plugins(
        &p.gemini_dir.join("config/plugins"),
        2,
        &mut dirs,
        ProviderId::Agy,
    );
    plugins(&p.claude_config.join("plugins"), 6, &mut dirs, Cc);
    let mut seen = BTreeSet::new();
    dirs.retain(|(_, _, d)| seen.insert(d.to_string_lossy().replace('/', "\\").to_lowercase()));
    dirs
}
pub(super) fn inventory_dirs(p: &AppPaths) -> Vec<PathBuf> {
    roots(p)
        .into_iter()
        .filter_map(|(_, src, d)| {
            (!matches!(src, Source::Agy(_, true)) && safe(&d).is_ok()).then_some(d)
        })
        .collect()
}

#[derive(Default, Clone, PartialEq, Debug)]
struct Tree {
    files: BTreeMap<PathBuf, [u8; 32]>,
    bytes: u64,
    scripts: bool,
    description: String,
    keys: Vec<String>,
    name: String,
}
fn header(tree: &mut Tree, bytes: &[u8]) {
    let raw = String::from_utf8_lossy(bytes);
    let mut lines = raw.trim_start_matches('\u{feff}').lines().peekable();
    if lines.next().map(str::trim) != Some("---") {
        return;
    }
    while let Some(line) = lines.next() {
        if matches!(line.trim_end(), "---" | "...") {
            break;
        }
        if line.starts_with(char::is_whitespace) || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(['\'', '"']);
        let mut val = value.trim().to_owned();
        if val.starts_with(['>', '|']) || val.is_empty() {
            val.clear();
            while lines
                .peek()
                .is_some_and(|l| l.is_empty() || l.starts_with(char::is_whitespace))
            {
                val.push(' ');
                val.push_str(lines.next().unwrap().trim());
            }
        }
        let val = val.trim().trim_matches(['\'', '"']);
        match key {
            "name" if valid(val) => tree.name = val.into(),
            "description" => tree.description = logs::mask_secrets(val).chars().take(300).collect(),
            "name" | "" => (),
            _ => tree.keys.push(logs::mask_secrets(key)),
        }
    }
}
fn walk(
    root: &Path,
    rel: &Path,
    depth: usize,
    tree: &mut Tree,
    target: Option<&Path>,
) -> Result<()> {
    if depth > 16 {
        return Err(LIMIT);
    }
    let mut names = BTreeSet::new();
    // Pin each ancestor without sharing delete while descending; inspect reparse points, not their targets.
    let dir = root.join(rel);
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS,
        )
        .open(&dir)
        .map_err(|_| BUSY)?;
    if link(&guard.metadata().map_err(|_| BUSY)?) {
        return Err(LINK);
    }
    for item in fs::read_dir(dir).map_err(|_| BUSY)? {
        let item = item.map_err(|_| BUSY)?;
        let name = item.file_name().into_string().map_err(|_| COLLISION)?;
        if !valid(&name) || !names.insert(name.to_uppercase()) {
            return Err(COLLISION);
        }
        let sub = rel.join(&name);
        let m = item.metadata().map_err(|_| BUSY)?;
        if link(&m) {
            return Err(LINK);
        }
        if m.is_dir() {
            walk(root, &sub, depth + 1, tree, target)?;
            continue;
        }
        if !m.is_file() {
            return Err(LINK);
        }
        if tree.files.len() >= 2000 || m.len() > 200 * 1024 * 1024 - tree.bytes {
            return Err(LIMIT);
        }
        let mut f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(item.path())
            .map_err(|_| BUSY)?;
        if link(&f.metadata().map_err(|_| BUSY)?) {
            return Err(LINK);
        }
        let mut dest = if let Some(t) = target {
            let path = t.join(&sub);
            fs::create_dir_all(path.parent().unwrap()).map_err(|_| WRITE)?;
            Some(fs::File::create_new(path).map_err(|_| WRITE)?)
        } else {
            None
        };
        let mut hash = Sha256::new();
        let mut buf = vec![0u8; 32768];
        let mut total = 0;
        let doc = depth == 0 && name.eq_ignore_ascii_case("SKILL.md");
        let mut head = vec![];
        loop {
            let n = f.read(&mut buf).map_err(|_| BUSY)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > m.len() {
                return Err(CHANGED);
            }
            hash.update(&buf[..n]);
            if doc && head.len() < 65536 {
                head.extend_from_slice(&buf[..n])
            }
            if let Some(d) = &mut dest {
                d.write_all(&buf[..n]).map_err(|_| WRITE)?
            }
        }
        if total != m.len() {
            return Err(CHANGED);
        }
        if doc {
            header(tree, &head)
        }
        tree.bytes += total;
        tree.scripts |= sub.starts_with("scripts")
            || matches!(
                sub.extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .as_str(),
                "ps1"
                    | "cmd"
                    | "bat"
                    | "sh"
                    | "bash"
                    | "py"
                    | "js"
                    | "ts"
                    | "mjs"
                    | "cjs"
                    | "rb"
                    | "pl"
                    | "vbs"
                    | "exe"
            );
        tree.files.insert(sub, hash.finalize().into());
    }
    Ok(())
}
fn inspect(dir: &Path, target: Option<&Path>) -> Result<Tree> {
    safe(dir)?;
    let mut tree = Tree::default();
    walk(dir, Path::new(""), 0, &mut tree, target)?;
    Ok(tree)
}
fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain([0]).collect()
}
fn move_dir(from: &Path, to: &Path) -> Result<()> {
    safe(from)?;
    safe(to)?;
    if metadata(to)?.is_some() {
        return Err(COLLISION);
    }
    if !metadata(from)?.is_some_and(|m| m.is_dir()) {
        return Err(CHANGED);
    }
    fs::create_dir_all(to.parent().unwrap()).map_err(|_| WRITE)?;
    // No REPLACE_EXISTING or COPY_ALLOWED: never clobber a racing writer or cross a volume.
    if unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(BUSY);
    }
    Ok(())
}
fn marker(p: &AppPaths) -> PathBuf {
    store(p).join("pending.json")
}
pub(super) fn repair(p: &AppPaths) {
    // The rename is the commit point. Both roots are scanned; a pending intent is never replayed.
    let file = marker(p);
    if safe(&file).is_err() {
        return;
    }
    if let Ok(bytes) = fs::read(&file)
        && let Ok((s, n, _)) = serde_json::from_slice::<(String, String, bool)>(&bytes)
        && SOURCES.contains(&s.as_str())
        && valid(&n)
    {
        let ends = [false, true].map(|off| agy_dir(p, &s, off).join(&n));
        if ends.iter().all(|d| safe(d).is_ok()) && ends.iter().any(|d| d.is_dir()) {
            let _ = fs::remove_file(file);
        }
    }
}
fn agy_move(p: &AppPaths, s: &str, n: &str, off: bool) -> Result<()> {
    if !valid(n) || n.starts_with('.') || !SOURCES.contains(&s) {
        return Err(COLLISION);
    }
    let from = agy_dir(p, s, off).join(n);
    let to = agy_dir(p, s, !off).join(n);
    safe(&from)?;
    if !metadata(&from.join("SKILL.md"))?.is_some_and(|m| m.is_file() || link(&m)) {
        return Err(CHANGED);
    }
    reject_alias(&to)?;
    let file = marker(p);
    safe(&file)?;
    fsutil::atomic_write(&file, &serde_json::to_vec(&(s, n, off)).map_err(|_| WRITE)?)
        .map_err(|_| WRITE)?;
    let result = move_dir(&from, &to);
    let _ = fs::remove_file(file);
    result
}

type Bytes = Option<Vec<u8>>;
#[derive(Clone)]
struct Edit {
    path: PathBuf,
    before: Bytes,
    after: Bytes,
}
fn commit(p: &AppPaths, edits: &[Edit], reverse: bool) -> Result<()> {
    let mut tx = Transaction::default();
    for e in edits {
        let (old, new) = if reverse {
            (&e.after, &e.before)
        } else {
            (&e.before, &e.after)
        };
        safe(&e.path)?;
        if fsutil::read(&e.path).map_err(|_| BAD)? != *old {
            return Err(CHANGED);
        }
        tx.file_from(&e.path, old.clone(), new.clone());
    }
    let vault = Vault::load(p.vault_root.clone()).map_err(|_| BAD)?;
    mcp::commit(&vault, "skills", tx, || {
        edits.iter().all(|e| {
            fsutil::read(&e.path).is_ok_and(|b| {
                b == if reverse {
                    e.before.clone()
                } else {
                    e.after.clone()
                }
            })
        })
    })
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Owned {
    missing: bool,
    parent: bool,
    entries: BTreeMap<String, String>,
    hidden: BTreeMap<String, (usize, String)>,
    empty_root: Option<String>,
    empty_fields: Option<String>,
}
fn overrides(root: &str) -> Result<Option<&str>> {
    Ok(mcp::members(root)?
        .into_iter()
        .find(|x| x.0 == "skillOverrides")
        .map(|x| x.2))
}
fn path_key(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}
#[derive(Clone)]
struct Native {
    path: PathBuf,
    bytes: Bytes,
    states: BTreeMap<String, Option<bool>>,
}
impl Native {
    fn load(p: &AppPaths, id: ProviderId) -> Result<Self> {
        let path = if id == Cx {
            p.codex_home.join("config.toml")
        } else {
            p.claude_config.join("settings.json")
        };
        safe(&path)?;
        let bytes = fsutil::read(&path).map_err(|_| BAD)?;
        let states = Self::parse(id, &bytes)?;
        Ok(Self {
            path,
            bytes,
            states,
        })
    }
    fn parse(id: ProviderId, bytes: &Bytes) -> Result<BTreeMap<String, Option<bool>>> {
        let text = mcp::text_of(bytes.as_deref(), id == Cx)?;
        let mut states = BTreeMap::new();
        if id == Cx {
            let doc = text.parse::<toml_edit::DocumentMut>().map_err(|_| BAD)?;
            if let Some(config) = doc.get("skills").and_then(|i| i.get("config")) {
                for table in config.as_array_of_tables().ok_or(BAD)?.iter() {
                    let key = path_key(table.get("path").and_then(|i| i.as_str()).ok_or(BAD)?);
                    let on = table
                        .get("enabled")
                        .map(|i| i.as_bool().ok_or(BAD))
                        .transpose()?
                        .unwrap_or(true);
                    if states.insert(key, Some(on)).is_some() {
                        return Err(BAD);
                    }
                }
            }
        } else if let Some(raw) = overrides(mcp::json_root(text)?)? {
            for (key, _, val) in mcp::members(raw)? {
                states.insert(
                    key,
                    serde_json::from_str::<String>(val)
                        .is_ok_and(|s| s == "off")
                        .then_some(false),
                );
            }
        }
        Ok(states)
    }
    fn flip(&self, p: &AppPaths, skill: &Skill) -> Result<Vec<Edit>> {
        let id = skill.id;
        let full = skill.dir.join("SKILL.md").to_str().ok_or(BAD)?.to_owned();
        let key = if id == Cx {
            path_key(&full)
        } else {
            // Claude Code addresses user skills by folder, not by the front matter name.
            skill.folder().to_owned()
        };
        let on = self
            .states
            .get(&key)
            .copied()
            .unwrap_or(Some(true))
            .ok_or("skills.custom")?;
        let digest = Sha256::digest(self.path.as_os_str().as_encoded_bytes());
        let ledger = p.vault_root.join(format!("skills-{digest:x}.json"));
        safe(&ledger)?;
        let before = fsutil::read(&ledger).map_err(|_| BAD)?;
        let mut owned: Owned = before
            .as_ref()
            .map(|b| serde_json::from_slice(b).map_err(|_| BAD))
            .transpose()?
            .unwrap_or_default();
        if self.bytes.is_none() {
            owned = Owned {
                missing: true,
                ..Default::default()
            }
        }
        let text = mcp::text_of(self.bytes.as_deref(), id == Cx)?;
        let mut out = text.to_owned();
        let prior = owned.entries.remove(&key);
        if id == Cx {
            let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let doc = text
                .parse::<toml_edit::ImDocument<String>>()
                .map_err(|_| BAD)?;
            let table = doc
                .get("skills")
                .and_then(|s| s.get("config"))
                .and_then(|v| v.as_array_of_tables())
                .and_then(|a| {
                    a.iter().find(|t| {
                        t.get("path")
                            .and_then(|v| v.as_str())
                            .is_some_and(|v| path_key(v) == key)
                    })
                });
            if let Some(table) = table {
                if let Some(flag) = table.get("enabled") {
                    let span = flag.span().ok_or(BAD)?;
                    if !on
                        && let Some(fragment) = prior
                        && !fragment.is_empty()
                        && text[..span.end].ends_with(&fragment)
                        && (table.len() == 2 || !fragment.contains("[[skills.config]]"))
                    {
                        out.replace_range(span.end - fragment.len()..span.end, "");
                    } else {
                        out.replace_range(span, if on { "false" } else { "true" });
                    }
                } else {
                    let pos = table.get("path").and_then(|v| v.span()).ok_or(BAD)?.end;
                    let fragment = format!("{nl}enabled = false");
                    out.insert_str(pos, &fragment);
                    owned.entries.insert(key.clone(), fragment);
                }
            } else {
                // Own the separator too, so removing blocks in any order preserves the original.
                let fragment = format!(
                    "{nl}[[skills.config]]{nl}path = {}{nl}enabled = false",
                    toml_edit::Value::from(full)
                );
                out.push_str(&fragment);
                owned.entries.insert(key.clone(), fragment);
            }
        } else {
            let root = mcp::json_root(text)?;
            let base = overrides(root)?;
            if base.is_none() {
                owned.parent = true;
                if mcp::members(root)?.is_empty() {
                    owned.empty_root = Some(root.into())
                }
            }
            let raw = base.unwrap_or("{}");
            if on && mcp::members(raw)?.is_empty() {
                owned.empty_fields = Some(raw.into())
            }
            // Claude's default is absence, not an invented "on" value. Keep external
            // off members verbatim and in order, like MCP's disabled Claude servers.
            let restoring = on && owned.hidden.contains_key(&key);
            let mut fields = if restoring {
                mcp::toggle_member(raw, &mut owned.hidden, &key, true)?
            } else if !on && prior.is_none() {
                mcp::toggle_member(raw, &mut owned.hidden, &key, false)?
            } else {
                mcp::replace(raw, &key, on.then_some("\"off\""))?
            };
            let remove = owned.parent && fields == "{}";
            if fields == "{}"
                && let Some(empty) = owned.empty_fields.take()
            {
                fields = empty
            }
            if remove {
                owned.parent = false
            }
            let mut replaced =
                mcp::replace(root, "skillOverrides", (!remove).then_some(fields.as_str()))?;
            if replaced == "{}"
                && let Some(empty) = owned.empty_root.take()
            {
                replaced = empty
            }
            out = text.replacen(root, &replaced, 1);
            if on && !restoring {
                owned.entries.insert(key.clone(), String::new());
            }
        }
        if self
            .bytes
            .as_deref()
            .is_some_and(|b| b.starts_with(b"\xef\xbb\xbf"))
        {
            out.insert(0, '\u{feff}')
        }
        let after = (!(owned.missing && (out.is_empty() || out == "{}"))).then(|| out.into_bytes());
        if Self::parse(id, &after)?
            .get(&key)
            .copied()
            .unwrap_or(Some(true))
            != Some(!on)
        {
            return Err(BAD);
        }
        let record = if owned.entries.is_empty() && owned.hidden.is_empty() {
            None
        } else {
            Some(serde_json::to_vec(&owned).map_err(|_| WRITE)?)
        };
        Ok(vec![
            Edit {
                path: self.path.clone(),
                before: self.bytes.clone(),
                after,
            },
            Edit {
                path: ledger,
                before,
                after: record,
            },
        ])
    }
}

#[derive(Clone)]
struct Skill {
    id: ProviderId,
    source: Source,
    dir: PathBuf,
    // The folder while switched on: it names a copy even after Antigravity moves it.
    home: PathBuf,
    name: String,
    tree: Result<Tree>,
    on: Option<bool>,
    linked: bool,
}
impl Skill {
    fn folder(&self) -> &str {
        self.dir.file_name().unwrap().to_str().unwrap()
    }
    fn switchable(&self) -> bool {
        !self.source.readonly() && self.on.is_some() && (!self.linked || self.id != Agy)
    }
}
fn user_on(
    native: &BTreeMap<ProviderId, Native>,
    id: ProviderId,
    dir: &Path,
    folder: &str,
) -> Option<bool> {
    let cfg = native.get(&id)?;
    let key = if id == Cx {
        path_key(&dir.join("SKILL.md").to_string_lossy())
    } else {
        folder.to_owned()
    };
    cfg.states.get(&key).copied().unwrap_or(Some(true))
}
#[derive(Default, Clone)]
struct Scan {
    rows: BTreeMap<String, Vec<Skill>>,
    native: BTreeMap<ProviderId, Native>,
    error: Option<&'static str>,
}
impl Scan {
    fn read(p: &AppPaths) -> Self {
        let mut data = Self::default();
        for id in [Cx, Cc] {
            match Native::load(p, id) {
                Ok(n) => {
                    data.native.insert(id, n);
                }
                Err(e) => data.error = Some(e),
            }
        }
        let mut found = vec![];
        for (id, source, root) in roots(p) {
            let dirs = match safe(&root).and_then(|_| children(&root)) {
                Ok(v) => v,
                Err(e) => {
                    data.error = Some(e);
                    continue;
                }
            };
            for dir in dirs {
                let Some(folder) = dir.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if folder.starts_with('.') || !valid(folder) {
                    continue;
                }
                let Ok(Some(m)) = metadata(&dir) else {
                    continue;
                };
                if !m.is_dir() && !link(&m) {
                    continue;
                }
                let doc = dir.join("SKILL.md");
                if !link(&m)
                    && !metadata(&doc)
                        .ok()
                        .flatten()
                        .is_some_and(|m| m.is_file() || link(&m))
                {
                    continue;
                }
                found.push((id, source, dir.clone(), folder.to_owned(), link(&m)));
            }
        }
        // Hashing dominates a scan, so share it between a few threads.
        let next = std::sync::atomic::AtomicUsize::new(0);
        let trees = Mutex::new(BTreeMap::new());
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) {
                scope.spawn(|| {
                    while let Some(item) =
                        found.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        let tree = inspect(&item.2, None);
                        trees.lock().unwrap().insert(item.2.clone(), tree);
                    }
                });
            }
        });
        let mut trees = trees.into_inner().unwrap();
        for (id, source, dir, folder, linked) in found {
                let folder = folder.as_str();
                let tree = trees.remove(&dir).unwrap_or(Err(BUSY));
                let name = tree
                    .as_ref()
                    .ok()
                    .map(|t| t.name.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(folder)
                    .to_owned();
                let on = match source {
                    Source::Agy(_, off) => Some(!off),
                    Source::User => user_on(&data.native, id, &dir, folder),
                    _ => None,
                };
                let home = match source {
                    Source::Agy(s, _) => agy_dir(p, s, false).join(folder),
                    _ => dir.clone(),
                };
                data.rows.entry(name.clone()).or_default().push(Skill {
                    id,
                    source,
                    dir,
                    home,
                    name,
                    tree,
                    on,
                    linked,
                });
        }
        data
    }
    fn reload(&mut self, p: &AppPaths, id: ProviderId) -> Result<()> {
        self.native.insert(id, Native::load(p, id)?);
        for s in self.rows.values_mut().flatten() {
            if s.id == id && s.source == Source::User {
                s.on = user_on(&self.native, id, &s.dir, s.dir.file_name().unwrap().to_str().unwrap());
            }
        }
        Ok(())
    }
    fn moved(&mut self, p: &AppPaths, source: &'static str, folder: &str, off: bool) {
        if let Some(s) = self.rows.values_mut().flatten().find(|s| {
            s.source == Source::Agy(source, !off) && s.folder() == folder
        }) {
            s.dir = agy_dir(p, source, off).join(folder);
            s.source = Source::Agy(source, off);
            s.on = Some(!off);
        }
    }
    /// Catches up with an undone switch without hashing again; false needs a full scan.
    fn undone(&mut self, p: &AppPaths, r: &Revert) -> bool {
        match r {
            Revert::Native(edits) => {
                let id = [Cx, Cc].into_iter().find(|id| {
                    self.native
                        .get(id)
                        .is_some_and(|n| edits.first().is_some_and(|e| e.path == n.path))
                });
                id.is_some_and(|id| self.reload(p, id).is_ok())
            }
            Revert::Agy(source, folder, off) => {
                self.moved(p, source, folder, !off);
                true
            }
            Revert::Many(list) => list.iter().rev().all(|r| self.undone(p, r)),
            Revert::Copy { .. } => false,
        }
    }
    /// Switches every matching copy, or none of them.
    fn set(&mut self, p: &AppPaths, set: &Set) -> Result<Option<Revert>> {
        for &id in &set.ids {
            if self.native.contains_key(&id) {
                self.reload(p, id)?;
            }
        }
        let mut done = vec![];
        loop {
            // A switched copy no longer matches, so this ends.
            let Some(skill) = self.rows.get(&set.name).and_then(|row| {
                row.iter()
                    .find(|s| set.covers(s) && s.switchable() && s.on != Some(set.on))
            }) else {
                break;
            };
            let id = skill.id;
            let step = toggle(p, self, skill).and_then(|r| {
                match &r {
                    Revert::Agy(source, folder, off) => self.moved(p, source, folder, *off),
                    _ => self.reload(p, id)?,
                }
                Ok(r)
            });
            match step {
                Ok(r) => done.push(r),
                Err(e) => {
                    for r in done.iter().rev() {
                        let _ = r.run(p);
                    }
                    return Err(e);
                }
            }
        }
        Ok(if done.len() > 1 {
            Some(Revert::Many(done))
        } else {
            done.pop()
        })
    }
}

pub(super) fn regular_doc(dir: &Path) -> bool {
    metadata(dir)
        .ok()
        .flatten()
        .is_some_and(|m| m.is_dir() && !link(&m))
        && metadata(&dir.join("SKILL.md"))
            .ok()
            .flatten()
            .is_some_and(|m| m.is_file() && !link(&m))
}
struct Plan {
    src: Skill,
    to: ProviderId,
    dest: PathBuf,
    old: Option<Tree>,
    diff: Vec<String>,
}
fn reject_alias(dir: &Path) -> Result<()> {
    let parent = dir.parent().ok_or(COLLISION)?;
    safe(parent)?;
    let name = dir.file_name().and_then(|n| n.to_str()).ok_or(COLLISION)?;
    if !valid(name) || name.starts_with('.') {
        return Err(COLLISION);
    }
    for d in children(parent)? {
        let n = d.file_name().unwrap().to_string_lossy();
        if n != name && n.to_uppercase() == name.to_uppercase() {
            return Err(COLLISION);
        }
    }
    Ok(())
}
fn destination(dir: &Path) -> Result<Option<Tree>> {
    reject_alias(dir)?;
    if metadata(dir)?.is_none() {
        return Ok(None);
    }
    if !regular_doc(dir) {
        return Err(COLLISION);
    }
    inspect(dir, None).map(Some)
}
impl Plan {
    fn new(p: &AppPaths, src: Skill, to: ProviderId) -> Result<Self> {
        let tree = src.tree.as_ref().map_err(|e| *e)?;
        let dest = main_dir(p, to).join(src.folder());
        if to == src.id || !valid(&src.name) {
            return Err(COLLISION);
        }
        if to == Agy {
            let stored = agy_dir(p, "config", true).join(src.folder());
            reject_alias(&stored)?;
            if metadata(&stored)?.is_some() {
                return Err(COLLISION);
            }
        }
        let old = destination(&dest)?;
        let mut diff = vec![];
        if let Some(prev) = &old {
            if prev.files == tree.files {
                return Err("skills.same");
            }
            for path in prev
                .files
                .keys()
                .chain(tree.files.keys())
                .collect::<BTreeSet<_>>()
            {
                if prev.files.get(path) != tree.files.get(path) {
                    diff.push(logs::mask_secrets(&path.to_string_lossy()))
                }
            }
        }
        Ok(Self {
            src,
            to,
            dest,
            old,
            diff,
        })
    }
    fn apply(self, p: &AppPaths) -> Result<Revert> {
        let tree = self.src.tree.as_ref().map_err(|e| *e)?;
        let parent = self.dest.parent().unwrap();
        safe(parent)?;
        fs::create_dir_all(parent).map_err(|_| WRITE)?;
        let mut free = 0;
        if unsafe {
            GetDiskFreeSpaceExW(
                wide(parent).as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
            || free < tree.bytes
        {
            return Err("skills.space");
        }
        let temp = parent.join(format!(".skills-{}", Uuid::new_v4()));
        fs::create_dir(&temp).map_err(|_| WRITE)?;
        let result = (|| {
            if inspect(&self.src.dir, Some(&temp))? != *tree || destination(&self.dest)? != self.old
            {
                return Err(CHANGED);
            }
            let backup = swap(p, &self.dest, Some(&temp), self.old.is_some())?;
            Ok(Revert::Copy {
                dest: self.dest,
                backup,
                old: self.old,
                new: tree.clone(),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(temp);
        }
        result
    }
}
fn swap(p: &AppPaths, dest: &Path, next: Option<&Path>, exists: bool) -> Result<Option<PathBuf>> {
    let mut backup = None;
    if exists {
        let b = p
            .user_home
            .join(".ai-center/skills-backup")
            .join(format!(
                "{}-{}",
                Utc::now().format("%Y%m%dT%H%M%SZ"),
                Uuid::new_v4()
            ))
            .join(dest.file_name().unwrap());
        move_dir(dest, &b)?;
        backup = Some(b);
    }
    if let Some(next) = next
        && let Err(e) = move_dir(next, dest)
    {
        if let Some(b) = &backup {
            move_dir(b, dest).map_err(|_| WRITE)?
        }
        return Err(e);
    }
    Ok(backup)
}
enum Revert {
    Many(Vec<Revert>),
    Native(Vec<Edit>),
    Agy(&'static str, String, bool),
    Copy {
        dest: PathBuf,
        backup: Option<PathBuf>,
        old: Option<Tree>,
        new: Tree,
    },
}
impl Revert {
    fn run(&self, p: &AppPaths) -> Result<()> {
        match self {
            Self::Many(list) => {
                for (i, r) in list.iter().enumerate().rev() {
                    if let Err(e) = r.run(p) {
                        for undone in &list[i + 1..] {
                            let _ = undone.redo(p);
                        }
                        return Err(e);
                    }
                }
                Ok(())
            }
            Self::Native(edits) => commit(p, edits, true),
            Self::Agy(s, n, off) => agy_move(p, s, n, *off),
            Self::Copy {
                dest,
                backup,
                old,
                new,
            } => {
                if destination(dest)?.as_ref() != Some(new)
                    || backup.as_ref().map(|b| inspect(b, None)).transpose()? != *old
                {
                    return Err(CHANGED);
                }
                swap(p, dest, backup.as_deref(), true).map(|_| ())
            }
        }
    }
    // Only switches are ever grouped.
    fn redo(&self, p: &AppPaths) -> Result<()> {
        match self {
            Self::Native(edits) => commit(p, edits, false),
            Self::Agy(s, n, off) => agy_move(p, s, n, !off),
            _ => Err(CHANGED),
        }
    }
}
fn toggle(p: &AppPaths, data: &Scan, s: &Skill) -> Result<Revert> {
    if !s.switchable() {
        return Err("skills.readonly");
    }
    if let Source::Agy(src, off) = s.source {
        agy_move(p, src, s.folder(), off)?;
        Ok(Revert::Agy(src, s.folder().into(), !off))
    } else {
        let edits = data.native.get(&s.id).ok_or(BAD)?.flip(p, s)?;
        commit(p, &edits, false)?;
        Ok(Revert::Native(edits))
    }
}
pub(super) fn paths(core: &AppCore) -> AppPaths {
    AppPaths {
        codex_home: core.codex.0.clone(),
        claude_config: core.claude.config.clone(),
        user_home: core.claude.home.clone(),
        gemini_dir: core.agy.gemini.clone(),
        vault_root: core.vault_root.clone(),
    }
}
#[derive(Clone)]
struct Set {
    name: String,
    ids: Vec<ProviderId>,
    // One copy, by its `home`; otherwise every copy of these tools.
    dir: Option<PathBuf>,
    on: bool,
}
impl Set {
    fn covers(&self, s: &Skill) -> bool {
        self.ids.contains(&s.id) && self.dir.as_ref().is_none_or(|d| *d == s.home)
    }
}
enum Action {
    Refresh,
    Set(Set),
    Preview(Skill, ProviderId),
    Apply(Plan),
    Undo(Instant, Revert),
    Open(PathBuf),
}
#[derive(Default)]
struct PageResult {
    data: Option<Arc<Scan>>,
    pending: Option<Plan>,
    undo: Option<(Instant, Revert)>,
    message: Option<&'static str>,
}
impl PageResult {
    fn run(p: &AppPaths, data: &Scan, a: Action) -> Self {
        let mut out = Self::default();
        let result = match a {
            Action::Refresh => Ok(None),
            Action::Open(d) => {
                out.message = safe(&d)
                    .and_then(|_| {
                        if !d.is_dir() {
                            return Err(CHANGED);
                        }
                        Command::new("explorer.exe")
                            .arg(d)
                            .spawn()
                            .map_err(|_| BUSY)?;
                        Ok(())
                    })
                    .err();
                return out;
            }
            Action::Preview(s, to) => {
                match Plan::new(p, s, to) {
                    Ok(plan) => out.pending = Some(plan),
                    Err(e) => out.message = Some(e),
                }
                return out;
            }
            Action::Set(set) => {
                let mut next = data.clone();
                next.set(p, &set).map(|undo| {
                    out.data = Some(Arc::new(next));
                    undo
                })
            }
            Action::Apply(plan) => plan.apply(p).map(Some),
            Action::Undo(start, r) => {
                if start.elapsed() >= switching::UNDO_WINDOW {
                    Err(CHANGED)
                } else {
                    r.run(p).map(|_| {
                        let mut next = data.clone();
                        if next.undone(p, &r) {
                            out.data = Some(Arc::new(next));
                        }
                        None
                    })
                }
            }
        };
        match result {
            Ok(r) => out.undo = r.map(|r| (Instant::now(), r)),
            Err(e) => out.message = Some(e),
        }
        // Copies, their undo and any failure are read from disk again.
        out.data.get_or_insert_with(|| Arc::new(Scan::read(p)));
        out
    }
}
struct Job {
    rx: Receiver<PageResult>,
    since: Instant,
    set: Option<Set>,
    // Refresh and copies show their progress next to the refresh button.
    slow: bool,
}
#[derive(Default)]
pub(super) struct Page {
    data: Arc<Scan>,
    loaded: bool,
    job: Option<Job>,
    queue: VecDeque<Action>,
    query: String,
    filter: Option<bool>,
    selected: String,
    undo: Option<(Instant, Revert)>,
    pending: Option<Plan>,
    message: Option<&'static str>,
}
fn size(bytes: u64) -> String {
    let kb = bytes as f64 / 1024.;
    if kb < 1024. {
        format!("{} KB", crate::numbers::integer(kb.ceil() as u64))
    } else {
        format!("{} MB", crate::numbers::decimal(kb / 1024., 1))
    }
}
fn display(s: &str, private: bool) -> String {
    if private && s.contains(['@', '/', '\\', ':']) {
        "•••".into()
    } else {
        logs::mask_secrets(s)
    }
}
fn details(
    ui: &mut egui::Ui,
    s: &Skill,
    several: bool,
    private: bool,
    pending: (bool, Option<Instant>),
    action: &mut Option<Action>,
) {
    let state = if s.source == Source::Other {
        "skills.other"
    } else if s.source.readonly() {
        "skills.readonly"
    } else {
        match s.on {
            Some(true) => "mcp.on",
            Some(false) => "mcp.off",
            None => "skills.custom",
        }
    };
    w::section(
        ui,
        ("skills", &s.dir),
        s.id.display_name(),
        t(state),
        true,
        |ui| {
            // The table already has the switch when there is one source.
            if several && s.switchable() {
                let (mut on, since) = pending;
                ui.horizontal(|ui| {
                    let label = format!("{} · {}", display(&s.name, private), s.id.display_name());
                    if w::switch(ui, &mut on, &label).changed() {
                        *action = Some(Action::Set(Set {
                            name: s.name.clone(),
                            ids: vec![s.id],
                            dir: Some(s.home.clone()),
                            on,
                        }))
                    }
                    w::busy(ui, since)
                });
            }
            if !private {
                w::key_value(
                    ui,
                    t("skills.location"),
                    &display(&s.dir.to_string_lossy(), false),
                )
            }
            match &s.tree {
                Ok(tree) => {
                    w::key_value(
                        ui,
                        t("skills.description"),
                        &display(&tree.description, private),
                    );
                    w::key_value(
                        ui,
                        t("skills.files"),
                        &format!("{} · {}", crate::numbers::integer(tree.files.len()), size(tree.bytes)),
                    );
                    w::key_value(
                        ui,
                        t("skills.scripts"),
                        t(if tree.scripts { "ui.yes" } else { "ui.no" }),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("mcp.to"));
                        for to in ALL_PROVIDERS {
                            if to != s.id && w::quiet_button(ui, to.display_name()).clicked() {
                                *action = Some(Action::Preview(s.clone(), to))
                            }
                        }
                    });
                }
                Err(e) => {
                    ui.label(t(e));
                }
            }
            if !private && !s.linked && w::quiet_button(ui, t("skills.open")).clicked() {
                *action = Some(Action::Open(s.dir.clone()))
            }
        },
    );
}
impl Page {
    pub(super) fn confirming(&self) -> bool {
        self.pending.is_some()
    }
    /// Clicks waiting for the running job; they must move on while another page is shown.
    pub(super) fn queued(&self) -> bool {
        !self.queue.is_empty()
    }
    pub(super) fn advance(&mut self, ctx: &egui::Context, core: &AppCore) {
        self.receive();
        self.start(ctx, core);
    }
    fn dialog(&mut self, ctx: &egui::Context, private: bool) -> Option<Action> {
        let plan = self.pending.as_ref()?;
        let mut ok = false;
        let mut cancel = false;
        let response = w::dialog(
            ctx,
            "skills-copy".into(),
            t("skills.copy"),
            |ui| {
                ui.label(w::semibold(display(&plan.src.name, private)));
                ui.label(format!(
                    "{} → {}",
                    plan.src.id.display_name(),
                    plan.to.display_name()
                ));
                if !private {
                    ui.label(display(&plan.dest.to_string_lossy(), false));
                }
                if let Ok(tree) = &plan.src.tree
                    && !tree.keys.is_empty()
                {
                    ui.label(format!(
                        "{} {}",
                        t("skills.keys"),
                        display(&tree.keys.join(", "), private)
                    ));
                }
                ui.label(t("skills.warning"));
                if !plan.diff.is_empty() {
                    ui.label(format!("{} ({})", t("skills.overwrite"), plan.diff.len()));
                    for file in plan.diff.iter().take(10) {
                        ui.label(display(file, private));
                    }
                }
            },
            |ui| {
                ok = w::enabled_primary(ui, true, t("mcp.confirm")).clicked();
                cancel = w::quiet_button(ui, t("ui.cancel")).clicked();
            },
        );
        if cancel || response.cancelled {
            self.pending = None;
        }
        if ok {
            self.pending.take().map(Action::Apply)
        } else {
            None
        }
    }
    // A later click must not wipe what another job reports, so only set values apply.
    fn receive(&mut self) {
        let Some(job) = &self.job else { return };
        match job.rx.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return,
            Ok(result) => {
                if let Some(data) = result.data {
                    self.data = data;
                    self.loaded = true;
                }
                self.message = result.message.or(self.message);
                self.pending = result.pending.or(self.pending.take());
                self.undo = result.undo.or(self.undo.take());
            }
            Err(_) => {
                self.message = Some(WRITE);
                self.loaded = true;
            }
        }
        self.job = None;
    }
    fn start(&mut self, ctx: &egui::Context, core: &AppCore) {
        if self.job.is_some() {
            return;
        }
        let Some(a) = self.queue.pop_front() else {
            return;
        };
        let set = match &a {
            Action::Set(set) => Some(set.clone()),
            _ => None,
        };
        let slow = matches!(
            a,
            Action::Refresh | Action::Apply(_) | Action::Undo(_, Revert::Copy { .. })
        );
        let (tx, rx) = mpsc::channel();
        self.job = Some(Job {
            rx,
            since: Instant::now(),
            set,
            slow,
        });
        let p = paths(core);
        let data = self.data.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(PageResult::run(&p, &data, a));
            repaint.request_repaint();
        });
        ctx.request_repaint();
    }
    /// The state a switch shows for one copy, and since when a change to it is running.
    fn wished(&self, name: &str, s: &Skill) -> (bool, Option<Instant>) {
        let mine = |set: &&Set| set.name == name && set.covers(s);
        let running = self.job.as_ref().and_then(|j| j.set.as_ref()).filter(mine);
        let queued = self
            .queue
            .iter()
            .filter_map(|a| match a {
                Action::Set(set) => Some(set),
                _ => None,
            })
            .filter(mine)
            .last();
        let since = (running.is_some() || queued.is_some())
            .then(|| self.job.as_ref().map(|j| j.since))
            .flatten();
        let on = queued.or(running).map_or(s.on == Some(true), |set| set.on);
        (on, since)
    }
    /// One switch for all switchable copies of these tools: on if any of them is.
    fn column(
        &self,
        ui: &mut egui::Ui,
        (name, row): (&str, &[Skill]),
        ids: &[ProviderId],
        label: &str,
        action: &mut Option<Action>,
    ) -> Option<egui::Response> {
        let copies: Vec<_> = row
            .iter()
            .filter(|s| ids.contains(&s.id) && s.switchable())
            .map(|s| self.wished(name, s))
            .collect();
        if copies.is_empty() {
            return None;
        }
        let mut on = copies.iter().any(|c| c.0);
        let response = w::switch(ui, &mut on, label);
        if response.changed() {
            *action = Some(Action::Set(Set {
                name: name.into(),
                ids: ids.to_vec(),
                dir: None,
                on,
            }))
        }
        w::busy(ui, copies.iter().find_map(|c| c.1));
        Some(response)
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, core: &AppCore) {
        self.receive();
        let private = core.settings.privacy;
        if !self.loaded && self.job.is_none() && self.queue.is_empty() {
            self.queue.push_back(Action::Refresh);
        }
        let mut action = None;
        ui.label(t("mcp.sessions"));
        ui.horizontal(|ui| {
            ui.allocate_ui(egui::vec2(ui.available_width() - 130., 44.), |ui| {
                w::search_input(ui, &mut self.query, t("skills.search"));
            });
            if w::quiet_button(ui, t("stats.refresh")).clicked() {
                action = Some(Action::Refresh)
            }
            w::busy(ui, self.job.as_ref().filter(|j| j.slow).map(|j| j.since));
        });
        w::segmented(
            ui,
            &mut self.filter,
            &[
                (None, t("desk.all")),
                (Some(true), t("mcp.on")),
                (Some(false), t("mcp.off")),
            ],
        );
        // Undoing under a running switch would only report that the files moved on.
        if self.queue.is_empty()
            && self.job.as_ref().is_none_or(|j| j.set.is_none())
            && let Some((start, _)) = &self.undo
        {
            let left = switching::UNDO_WINDOW.saturating_sub(start.elapsed());
            if left.is_zero() {
                self.undo = None
            } else {
                ui.ctx().request_repaint_after(left);
                let (undo, close) = w::toast(
                    ui,
                    "skills-undo",
                    w::Tone::Success,
                    t("skills.saved"),
                    Some(t("switch.undo")),
                );
                if undo {
                    let (start, r) = self.undo.take().unwrap();
                    action = Some(Action::Undo(start, r))
                }
                if close {
                    self.undo = None
                }
            }
        }
        if let Some(msg) = self.message
            && w::notice(ui, w::Tone::Info, t(msg), None).1
        {
            self.message = None
        }
        if let Some(e) = self.data.error {
            ui.label(t(e));
        }
        let q = self.query.trim().to_lowercase();
        if !self.loaded {
            w::loading_state(ui);
            self.start(ui.ctx(), core);
            return;
        }
        // A switch and its spinner need 72 px; tool names need the rest.
        let col = (ui.available_width() * 0.175).min(120.);
        let all = 72.;
        let first = ui.available_width()
            - all
            - 3. * col
            - 4. * ui.spacing().item_spacing.x;
        ui.horizontal(|ui| {
            ui.allocate_ui(egui::vec2(first, 24.), |ui| {
                ui.set_min_width(first);
                ui.label(t("skills.name"));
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
        let mut seen = false;
        let data = self.data.clone();
        for (name, row) in &data.rows {
            let label = display(name, private);
            if !label.to_lowercase().contains(&q)
                || self.filter.is_some() && !row.iter().any(|s| s.on == self.filter)
            {
                continue;
            }
            seen = true;
            let mut trees = row.iter().filter_map(|s| s.tree.as_ref().ok());
            let differs = trees
                .next()
                .is_some_and(|base| trees.any(|t| t.files != base.files));
            ui.separator();
            let mut clicked = false;
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(first, 44.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        clicked = w::nav_row(ui, self.selected == *name, &label).clicked();
                        for (show, key) in [
                            (differs, "mcp.diff"),
                            (row.iter().any(|s| s.source.readonly()), "skills.readonly"),
                            (
                                row.iter().any(|s| s.linked || s.tree == Err(LINK)),
                                "skills.link",
                            ),
                        ] {
                            if show {
                                w::status_pill(ui, w::Tone::Warning, t(key))
                            }
                        }
                    },
                );
                ui.allocate_ui(egui::vec2(all, 44.), |ui| {
                    ui.set_min_width(all);
                    let hint = format!("{} · {}", label, t("mcp.all"));
                    match self.column(ui, (name, row), &ALL_PROVIDERS, &hint, &mut action) {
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
                        let hint = format!("{} · {}", label, id.display_name());
                        if self
                            .column(ui, (name, row), &[id], &hint, &mut action)
                            .is_some()
                        {
                        } else if row.iter().any(|s| s.id == id) {
                            ui.label("—");
                        } else if let Some(src) = row.iter().find(|s| s.tree.is_ok()) {
                            if w::quiet_button(ui, t("mcp.add")).clicked() {
                                action = Some(Action::Preview(src.clone(), id))
                            }
                        } else {
                            ui.label("—");
                        }
                    });
                }
            });
            if clicked {
                if self.selected == *name {
                    self.selected.clear()
                } else {
                    self.selected = name.clone()
                }
            }
            if self.selected == *name {
                for s in row {
                    let several = row.iter().filter(|o| o.id == s.id && !o.source.readonly()).count() > 1;
                        details(ui, s, several, private, self.wished(name, s), &mut action)
                }
            }
        }
        if !seen {
            w::empty_state(ui, t("skills.empty"), "", |_| {});
        }
        if let Some(a) = self.dialog(ui.ctx(), private) {
            action = Some(a)
        }
        if let Some(a) = action {
            self.message = None;
            self.queue.push_back(a);
            ui.ctx().request_repaint();
        }
        self.start(ui.ctx(), core);
    }
}

#[cfg(test)]
fn sample(dir: &Path, description: &str) {
    fsutil::atomic_write(
        &dir.join("SKILL.md"),
        format!("---\nname: docs\ndescription: {description}\nallowed-tools: Read\n---\n")
            .as_bytes(),
    )
    .unwrap();
}
#[cfg(test)]
impl Page {
    pub(super) fn seed(&mut self, core: &AppCore, copy: bool) {
        let p = paths(core);
        if !self.loaded {
            sample(
                &main_dir(&p, Cx).join("docs"),
                "Write project documentation",
            );
            sample(&main_dir(&p, Cc).join("docs"), "token=MCP_CANARY");
            fsutil::atomic_write(
                &main_dir(&p, Agy).join("format/SKILL.md"),
                b"---\nname: format\n---",
            )
            .unwrap();
            self.data = Arc::new(Scan::read(&p));
            self.loaded = true;
        }
        self.selected = "docs".into();
        self.pending = copy.then(|| Plan::new(&p, self.data.rows["docs"][0].clone(), Cc).unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (fsutil::TestDir, AppPaths) {
        let d = fsutil::TestDir::new();
        let (p, _) = shots::fixture(&d);
        (d, p)
    }
    fn flip(p: &AppPaths, id: ProviderId) -> Result<Revert> {
        let data = Scan::read(p);
        toggle(
            p,
            &data,
            data.rows["docs"].iter().find(|s| s.id == id).unwrap(),
        )
    }
    #[test]
    fn native_roundtrip() {
        let (_d, p) = fixture();
        for id in [Cx, Cc] {
            let dir = main_dir(&p, id).join("docs");
            sample(&dir, "safe");
            let cfg = Native::load(&p, id).unwrap().path;
            flip(&p, id).unwrap();
            assert_eq!(
                Scan::read(&p).rows["docs"]
                    .iter()
                    .find(|s| s.id == id)
                    .unwrap()
                    .on,
                Some(false)
            );
            flip(&p, id).unwrap();
            assert!(!cfg.exists());
            let original = if id == Cx {
                "\u{feff}# untouched\r\n[other]\r\nx=4"
            } else {
                "\u{feff}{\r\n \"precision\":123456789012345678901, \"skillOverrides\":{\"other\":\"hidden\"}\r\n}\r\n"
            };
            fs::write(&cfg, original).unwrap();
            flip(&p, id).unwrap();
            flip(&p, id).unwrap();
            assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
            let undo = flip(&p, id).unwrap();
            undo.run(&p).unwrap();
            assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
            let data = Scan::read(&p);
            fs::write(&cfg, "# external").unwrap();
            assert!(matches!(
                toggle(
                    &p,
                    &data,
                    data.rows["docs"].iter().find(|s| s.id == id).unwrap()
                ),
                Err(CHANGED)
            ));
            assert_eq!(fs::read_to_string(&cfg).unwrap(), "# external");
        }
    }
    #[test]
    fn existing_native_and_custom() {
        let (_d, p) = fixture();
        let dir = main_dir(&p, Cx).join("docs");
        sample(&dir, "a");
        let cfg = p.codex_home.join("config.toml");
        for flag in ["enabled = false # keep", "enabled = true", ""] {
            let original = format!(
                "[[skills.config]]\r\npath = '{}'\r\n{flag}\r\nnote='mine'\r\n",
                dir.join("SKILL.md").display()
            );
            fs::write(&cfg, &original).unwrap();
            flip(&p, Cx).unwrap();
            flip(&p, Cx).unwrap();
            assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
        }
        sample(&main_dir(&p, Cc).join("docs"), "a");
        let cfg = p.claude_config.join("settings.json");
        let json = r#"{"skillOverrides":{"docs":"hidden","other":"off"}}"#;
        fs::write(&cfg, json).unwrap();
        assert!(flip(&p, Cc).is_err());
        assert_eq!(fs::read_to_string(&cfg).unwrap(), json);
        for original in [
            "{ \r\n }",
            "{\"skillOverrides\":{  }}",
            "{\"skillOverrides\":{ \"docs\" : \"off\", \"other\": \"hidden\"}}",
        ] {
            fs::write(&cfg, original).unwrap();
            flip(&p, Cc).unwrap();
            flip(&p, Cc).unwrap();
            assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
        }
        fs::write(&cfg, json.replace("hidden", "off")).unwrap();
        let undo = flip(&p, Cc).unwrap();
        assert!(
            fs::read_to_string(&cfg)
                .unwrap()
                .contains("\"other\":\"off\"")
        );
        undo.run(&p).unwrap();
        assert_eq!(
            fs::read_to_string(&cfg).unwrap(),
            json.replace("hidden", "off")
        );
    }
    #[test]
    fn codex_two_sources_toggle_independently() {
        let (_d, p) = fixture();
        sample(&main_dir(&p, Cx).join("docs"), "one");
        sample(&p.user_home.join(".agents/skills/docs"), "two");
        for (index, expected) in [
            (0, [true, true]),
            (1, [false, true]),
            (0, [false, false]),
            (1, [true, false]),
        ] {
            let data = Scan::read(&p);
            let row = &data.rows["docs"];
            assert_eq!(
                row.iter().map(|s| s.on.unwrap()).collect::<Vec<_>>(),
                expected
            );
            toggle(&p, &data, &row[index]).unwrap();
        }
        assert!(!p.codex_home.join("config.toml").exists());
    }
    fn set(ids: &[ProviderId], on: bool) -> Set {
        Set {
            name: "docs".into(),
            ids: ids.to_vec(),
            dir: None,
            on,
        }
    }
    fn states(data: &Scan) -> Vec<(ProviderId, PathBuf, Option<bool>, bool)> {
        data.rows
            .values()
            .flatten()
            .map(|s| (s.id, s.dir.clone(), s.on, s.source == Source::User))
            .collect()
    }
    fn run(p: &AppPaths, data: &Scan, a: Action) -> (Arc<Scan>, Option<Revert>) {
        let out = PageResult::run(p, data, a);
        assert_eq!(out.message, None);
        let data = out.data.unwrap();
        // The quick rescan must agree with a full one.
        assert_eq!(states(&data), states(&Scan::read(p)));
        (data, out.undo.map(|u| u.1))
    }
    #[test]
    fn one_set_covers_two_codex_copies() {
        let (_d, p) = fixture();
        sample(&main_dir(&p, Cx).join("docs"), "one");
        sample(&p.user_home.join(".agents/skills/docs"), "two");
        let cfg = p.codex_home.join("config.toml");
        let original = "# mine\r\n[other]\r\nx = 4\r\n";
        fsutil::atomic_write(&cfg, original.as_bytes()).unwrap();
        let on = |data: &Scan| data.rows["docs"].iter().map(|s| s.on).collect::<Vec<_>>();
        let (off, undo) = run(&p, &Scan::read(&p), Action::Set(set(&[Cx], false)));
        assert_eq!(on(&off), [Some(false); 2]);
        let (back, _) = run(&p, &off, Action::Undo(Instant::now(), undo.unwrap()));
        assert_eq!(on(&back), [Some(true); 2]);
        assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
        let (off, _) = run(&p, &back, Action::Set(set(&[Cx], false)));
        let (again, _) = run(&p, &off, Action::Set(set(&[Cx], true)));
        assert_eq!(on(&again), [Some(true); 2]);
        assert_eq!(fs::read_to_string(&cfg).unwrap(), original);
    }
    #[test]
    fn set_all_tools_undo_and_rollback() {
        let (_d, p) = fixture();
        for id in ALL_PROVIDERS {
            sample(&main_dir(&p, id).join("docs"), "same");
        }
        let start = Scan::read(&p);
        let (off, undo) = run(&p, &start, Action::Set(set(&ALL_PROVIDERS, false)));
        assert!(off.rows["docs"].iter().all(|s| s.on == Some(false)));
        let (back, _) = run(&p, &off, Action::Undo(Instant::now(), undo.unwrap()));
        assert_eq!(states(&back), states(&start));
        let configs = || {
            [p.codex_home.join("config.toml"), p.claude_config.join("settings.json")]
                .map(|f| fs::read(f).ok())
        };
        assert_eq!(configs(), [None, None]);
        // Antigravity goes last and cannot move onto a folder in the way.
        fs::create_dir_all(agy_dir(&p, "config", true).join("docs")).unwrap();
        let out = PageResult::run(&p, &back, Action::Set(set(&ALL_PROVIDERS, false)));
        assert_eq!(out.message, Some(COLLISION));
        assert!(out.undo.is_none());
        assert_eq!(states(&out.data.unwrap()), states(&start));
        assert_eq!(configs(), [None, None]);
    }
    fn draw(ctx: &egui::Context, page: &mut Page, core: &AppCore) -> String {
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| page.show(ui, core));
        });
        let texts = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        });
        texts.collect::<Vec<_>>().join("\n")
    }
    #[test]
    fn page_keeps_rows_and_runs_queued_clicks_in_order() {
        let d = fsutil::TestDir::new();
        let (p, _) = shots::fixture(&d);
        sample(&main_dir(&p, Cx).join("docs"), "a");
        sample(&main_dir(&p, Cc).join("docs"), "a");
        let core = AppCore::new(p.clone(), Ok(Default::default()));
        let ctx = egui::Context::default();
        configure_fonts_and_theme(&ctx);
        let mut page = Page {
            data: Arc::new(Scan::read(&p)),
            loaded: true,
            ..Default::default()
        };
        let (_tx, rx) = mpsc::channel();
        page.job = Some(Job {
            rx,
            since: Instant::now(),
            set: Some(set(&[Cx], false)),
            slow: false,
        });
        draw(&ctx, &mut page, &core);
        assert!(draw(&ctx, &mut page, &core).contains("docs"));
        let shown = |page: &Page| page.wished("docs", &page.data.rows["docs"][0]).0;
        assert!(!shown(&page));
        page.job = None;
        assert!(shown(&page));
        page.queue
            .extend([Cx, Cc].map(|id| Action::Set(set(&[id], false))));
        let started = Instant::now();
        while page.job.is_some() || !page.queue.is_empty() {
            draw(&ctx, &mut page, &core);
            assert!(started.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(page.message, None);
        assert!(Scan::read(&p).rows["docs"].iter().all(|s| s.on == Some(false)));
    }
    #[test]
    fn agy_atomic_repair_and_conflict() {
        for src in SOURCES {
            let (_d, p) = fixture();
            let dir = agy_dir(&p, src, false).join("docs");
            let off = agy_dir(&p, src, true).join("docs");
            sample(&dir, "original");
            let intent = || {
                fsutil::atomic_write(
                    &marker(&p),
                    &serde_json::to_vec(&(src, "docs", false)).unwrap(),
                )
                .unwrap()
            };
            intent();
            repair(&p);
            assert!(dir.exists() && !marker(&p).exists());
            flip(&p, Agy).unwrap();
            assert!(off.exists() && !dir.exists());
            intent();
            repair(&p);
            assert!(off.exists() && !marker(&p).exists());
            flip(&p, Agy).unwrap();
            assert!(dir.exists() && !off.exists());
            let undo = flip(&p, Agy).unwrap();
            sample(&dir, "conflict");
            assert_eq!(undo.run(&p), Err(COLLISION));
            assert!(off.exists() && dir.exists());
        }
    }
    #[test]
    fn locked_folder_does_not_move() {
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let (_d, p) = fixture();
        let dir = main_dir(&p, Agy).join("docs");
        sample(&dir, "a");
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&dir)
            .unwrap();
        assert_eq!(agy_move(&p, "config", "docs", false), Err(BUSY));
        assert!(dir.exists() && !marker(&p).exists());
    }
    #[test]
    fn copy_preview_conflict_restore() {
        let (_d, p) = fixture();
        let from = main_dir(&p, Cx).join("docs");
        let to = main_dir(&p, Cc).join("docs");
        sample(&from, "token=MCP_CANARY");
        for i in 0..11 {
            fsutil::atomic_write(&from.join(format!("scripts/{i}.py")), b"not run").unwrap()
        }
        let src = Scan::read(&p).rows["docs"][0].clone();
        let meta = src.tree.as_ref().unwrap();
        assert!(meta.scripts && !meta.description.contains("MCP_CANARY"));
        assert_eq!(meta.keys, ["allowed-tools"]);
        let plan = || Plan::new(&p, src.clone(), Cc);
        let undo = plan().unwrap().apply(&p).unwrap();
        assert!(matches!(plan(), Err("skills.same")));
        undo.run(&p).unwrap();
        assert!(!to.exists());
        sample(&to, "other");
        let old = inspect(&to, None).unwrap();
        let conflict = plan().unwrap();
        assert_eq!(conflict.diff.len(), 12);
        let undo = conflict.apply(&p).unwrap();
        assert_eq!(&inspect(&to, None).unwrap(), meta);
        undo.run(&p).unwrap();
        assert_eq!(inspect(&to, None).unwrap(), old);
        let stale = plan().unwrap();
        sample(&to, "changed");
        assert!(matches!(stale.apply(&p), Err(CHANGED)));
    }
    #[test]
    fn names_links_junctions_and_limits() {
        let (d, p) = fixture();
        for n in [
            "", "..", "../a", "\\x", "foo.", "aux.txt", "LPT1", "com²", "a:b",
        ] {
            assert!(!valid(n))
        }
        let from = main_dir(&p, Cx).join("docs");
        sample(&from, "a");
        sample(&main_dir(&p, Cc).join("Docs"), "a");
        assert_eq!(destination(&main_dir(&p, Cc).join("docs")), Err(COLLISION));
        let outside = d.0.join("outside");
        sample(&outside, "external");
        let junction = |path: &Path| {
            assert!(
                Command::new("cmd.exe")
                    .args(["/d", "/c", "mklink", "/J"])
                    .arg(path)
                    .arg(&outside)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        junction(&from.join("sub"));
        assert_eq!(inspect(&from, None), Err(LINK));
        junction(&main_dir(&p, Cx).join("linked"));
        let data = Scan::read(&p);
        let s = &data.rows["linked"][0];
        assert!(s.linked && s.switchable());
        assert!(matches!(Plan::new(&p, s.clone(), Cc), Err(LINK)));
        toggle(&p, &data, s).unwrap();
        if std::os::windows::fs::symlink_dir(&outside, d.0.join("sym")).is_ok() {
            assert_eq!(inspect(&d.0.join("sym"), None), Err(LINK))
        }
        let big = d.0.join("big");
        fs::create_dir(&big).unwrap();
        fs::File::create(big.join("file"))
            .unwrap()
            .set_len(200 * 1024 * 1024 + 1)
            .unwrap();
        assert_eq!(inspect(&big, None), Err(LIMIT));
        let deep = d.0.join("deep");
        fs::create_dir_all(deep.join("x/".repeat(17))).unwrap();
        assert_eq!(inspect(&deep, None), Err(LIMIT));
        let mut tree = Tree::default();
        for i in 0..2000 {
            tree.files.insert(PathBuf::from(i.to_string()), [0; 32]);
        }
        assert_eq!(
            walk(&outside, Path::new(""), 0, &mut tree, None),
            Err(LIMIT)
        );
    }
    #[test]
    fn read_only_and_inventory() {
        let (_d, p) = fixture();
        for dir in [
            main_dir(&p, Cx).join(".system"),
            p.claude_config.join("plugins/cache/market/pkg/v1/skills"),
            p.gemini_dir.join("config/plugins/sample/skills"),
            p.gemini_dir.join("skills"),
            p.gemini_dir.join("antigravity/skills"),
        ] {
            sample(&dir.join("docs"), "original");
        }
        let data = Scan::read(&p);
        assert_eq!(data.rows["docs"].len(), 5);
        for s in &data.rows["docs"] {
            assert!(toggle(&p, &data, s).is_err());
            assert_eq!(inspect(&s.dir, None), s.tree);
        }
        for src in SOURCES {
            sample(&agy_dir(&p, src, false).join("docs"), "same")
        }
        assert_eq!(inventory::Inventory::scan(&p).summary()["skills"], 1);
    }
    #[test]
    fn scan_150() {
        let (_d, p) = fixture();
        for i in 0..150 {
            fs::create_dir_all(main_dir(&p, Cx).join(format!("skill{i}"))).unwrap();
            fs::write(
                main_dir(&p, Cx).join(format!("skill{i}/SKILL.md")),
                b"---\ndescription: sample\n---",
            )
            .unwrap()
        }
        let start = Instant::now();
        let data = Scan::read(&p);
        assert_eq!(data.rows.len(), 150);
        eprintln!("150 skills: {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
