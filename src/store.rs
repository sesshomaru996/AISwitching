use crate::{
    dpapi,
    fsutil::{self, Transaction},
    providers::{
        ProfileInfo, Provider, ProviderId, Snapshot, agy, profile_info, snapshot_identity,
        snapshot_matches_provider,
    },
    quota::{QuotaReport, QuotaState, select_five_hour_window},
};
use anyhow::{Context, Result, anyhow, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorTag {
    #[default]
    None,
    Blue,
    Green,
    Yellow,
    Orange,
    Red,
    Purple,
    Gray,
}

pub const ALL_COLOR_TAGS: [ColorTag; 8] = [
    ColorTag::None,
    ColorTag::Blue,
    ColorTag::Green,
    ColorTag::Yellow,
    ColorTag::Orange,
    ColorTag::Red,
    ColorTag::Purple,
    ColorTag::Gray,
];

impl ColorTag {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => crate::i18n::t("store.none"),
            Self::Blue => crate::i18n::t("store.blue"),
            Self::Green => crate::i18n::t("store.green"),
            Self::Yellow => crate::i18n::t("store.yellow"),
            Self::Orange => crate::i18n::t("store.orange"),
            Self::Red => crate::i18n::t("store.red"),
            Self::Purple => crate::i18n::t("store.purple"),
            Self::Gray => crate::i18n::t("store.gray"),
        }
    }

    pub fn rgb(self) -> Option<(u8, u8, u8)> {
        match self {
            Self::None => None,
            Self::Blue => Some((78, 148, 245)),
            Self::Green => Some((72, 195, 130)),
            Self::Yellow => Some((236, 194, 68)),
            Self::Orange => Some((238, 138, 64)),
            Self::Red => Some((228, 86, 86)),
            Self::Purple => Some((168, 118, 240)),
            Self::Gray => Some((148, 156, 172)),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: Uuid,
    pub provider: ProviderId,
    pub name: String,
    pub label: Option<String>,
    pub plan: Option<String>,
    #[serde(default)]
    pub info: ProfileInfo,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub color_tag: ColorTag,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
}

impl Profile {
    pub fn display_name(&self) -> &str {
        if self.provider == ProviderId::Agy {
            return self.info.email.as_deref().unwrap_or(&self.name);
        }
        &self.name
    }

    fn normalize_agy(&mut self, source: Option<&str>) {
        if self.provider != ProviderId::Agy { return; }
        let known = [self.info.email.as_deref(), self.label.as_deref(), Some(&self.name)]
            .into_iter().flatten().find_map(agy::email_in);
        self.info.email = agy::resolve_email(&serde_json::Value::Null, source, known);
        self.label = Some(self.info.email.clone().unwrap_or_else(|| agy::unknown_label().into()));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProfileSort {
    #[default]
    Default,
    LastUsedDesc,
    QuotaRemainingDesc,
    NameAsc,
    ResetAsc,
    Health,
}

impl ProfileSort {
    pub const ALL: [ProfileSort; 6] = [
        ProfileSort::Default,
        ProfileSort::LastUsedDesc,
        ProfileSort::QuotaRemainingDesc,
        ProfileSort::NameAsc,
        ProfileSort::ResetAsc,
        ProfileSort::Health,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => crate::i18n::t("store.default"),
            Self::LastUsedDesc => crate::i18n::t("store.recent"),
            Self::QuotaRemainingDesc => crate::i18n::t("store.quota"),
            Self::ResetAsc => crate::i18n::t("desk.reset"),
            Self::Health => crate::i18n::t("desk.health"),
            Self::NameAsc => crate::i18n::t("store.name"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileFilter {
    pub query: String,
    pub color_tag: Option<ColorTag>,
    pub sort: ProfileSort,
}

const MAX_SWITCH_HISTORY: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchHistoryEntry {
    pub provider: ProviderId,
    pub profile_id: Uuid,
    pub from: DateTime<Utc>,
    #[serde(default)]
    pub profile_name: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Index {
    profiles: Vec<Profile>,
    active: BTreeMap<ProviderId, Uuid>,
    #[serde(default)]
    switch_history: Vec<SwitchHistoryEntry>,
}

pub struct Vault {
    root: PathBuf,
    index: Index,
    read_only: bool,
}

impl Vault {
    pub fn load(root: PathBuf) -> Result<Self> {
        let index = fsutil::read(&root.join("profiles.json"))?
            .map(|bytes| serde_json::from_slice(&bytes).context(crate::i18n::t("store.invalid")))
            .transpose()?.unwrap_or_default();
        let mut vault = Self { root, index, read_only:false };
        // In-memory migration; the next transaction persists it with the usual backup.
        for i in 0..vault.index.profiles.len() {
            let p = &vault.index.profiles[i];
            if p.provider == ProviderId::Agy {
                let email = vault.snapshot(p.id).ok().and_then(|s| profile_info(&s).email);
                vault.index.profiles[i].normalize_agy(email.as_deref());
            } else if p.provider == ProviderId::Claude && p.info.auth_kind == "oauth" {
                // Guarded renewals persist the snapshot independently of the profile index.
                if let Ok(s @ Snapshot::Claude { .. }) = vault.snapshot(p.id) {
                    vault.index.profiles[i].info.expires_at = profile_info(&s).expires_at;
                }
            }
        }
        Ok(vault)
    }

    pub fn empty(root: PathBuf) -> Self {
        Self { read_only:root.join("profiles.json").try_exists().unwrap_or(true),root, index: Index::default() }
    }

    pub fn match_live_agy(&self, provider: &dyn Provider, live: &Snapshot) -> Option<Uuid> {
        let Snapshot::Agy { primary, .. } = live else { return None };
        let live_id = provider.identity(live);
        let live_email = live_id.label.as_deref().and_then(agy::email_in);
        let live_auth = serde_json::from_slice::<serde_json::Value>(primary).ok();
        let live_refresh = live_auth
            .as_ref()
            .and_then(|v| v["token"]["refresh_token"].as_str())
            .filter(|s| !s.is_empty());
        let active_id = self.active(ProviderId::Agy);
        let mut best: Option<(u8, bool, Uuid)> = None;

        for p in self.profiles().iter().filter(|p| p.provider == ProviderId::Agy) {
            let Ok(saved) = self.snapshot(p.id) else { continue };
            let Snapshot::Agy { primary: saved_primary, .. } = &saved else { continue };
            let saved_id = provider.identity(&saved);
            if live_id.key.is_some() && saved_id.key.is_some() && live_id.key != saved_id.key {
                continue;
            }
            let saved_auth = serde_json::from_slice::<serde_json::Value>(saved_primary).ok();
            let saved_refresh = saved_auth
                .as_ref()
                .and_then(|v| v["token"]["refresh_token"].as_str())
                .filter(|s| !s.is_empty());

            let score = if live_id.key.is_some() && saved_id.key == live_id.key {
                3
            } else if let Some(live_em) = live_email {
                let matches_email = [
                    p.info.email.as_deref().and_then(agy::email_in),
                    saved_id.label.as_deref().and_then(agy::email_in),
                    agy::email_in(&p.name),
                ]
                .into_iter()
                .flatten()
                .any(|e| e.eq_ignore_ascii_case(live_em));
                if matches_email { 2 } else { 0 }
            } else if saved_primary == primary
                || (live_refresh.is_some() && saved_refresh == live_refresh)
            {
                1
            } else {
                0
            };

            if score == 0 {
                continue;
            }
            let is_active = active_id == Some(p.id);
            let replace = match best {
                None => true,
                Some((best_score, best_active, _)) => {
                    score > best_score || (score == best_score && is_active && !best_active)
                }
            };
            if replace {
                best = Some((score, is_active, p.id));
            }
        }

        best.map(|(_, _, id)| id)
    }

    pub fn agy_label(&mut self, live: &Snapshot, label: Option<String>) -> Option<String> {
        let Snapshot::Agy { primary, .. } = live else { return label };
        let auth = serde_json::from_slice::<serde_json::Value>(primary).ok()?;
        let refresh = auth["token"]["refresh_token"].as_str().filter(|s| !s.is_empty());
        let mut matched = None;
        for p in &self.index.profiles {
            if p.provider != ProviderId::Agy { continue; }
            let Ok(Snapshot::Agy { primary: saved, .. }) = self.snapshot(p.id) else { continue };
            let data = serde_json::from_slice::<serde_json::Value>(&saved).unwrap_or_default();
            if saved == *primary || (refresh.is_some() && refresh == data["token"]["refresh_token"].as_str()) {
                matched = Some(p.id);
                if self.active(ProviderId::Agy) == matched { break; }
            }
        }
        if let Some(p) = self.index.profiles.iter_mut().find(|p| Some(p.id) == matched) {
            p.normalize_agy(label.as_deref());
            return p.label.clone();
        }
        label
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.index.profiles
    }

    pub fn active(&self, provider: ProviderId) -> Option<Uuid> {
        self.index.active.get(&provider).copied()
    }

    pub fn switch_history(&self) -> &[SwitchHistoryEntry] {
        &self.index.switch_history
    }

    pub(crate) fn root(&self) -> &Path { &self.root }

    pub fn backup_root(&self) -> PathBuf {
        self.root.join("backups")
    }

    fn profile(&self, id: Uuid) -> Result<&Profile> {
        self.profiles().iter().find(|profile| profile.id == id).context(crate::i18n::t("store.missing"))
    }

    fn snapshot_path(&self, id: Uuid) -> PathBuf {
        self.root.join("profiles").join(id.to_string()).join("snapshot.dpapi")
    }

    pub fn snapshot(&self, id: Uuid) -> Result<Snapshot> {
        let sealed = fs::read(self.snapshot_path(id)).context(crate::i18n::t("store.read"))?;
        serde_json::from_slice(&dpapi::open(&sealed)?).context(crate::i18n::t("store.snapshot"))
    }

    pub fn duplicate(&self, provider: &dyn Provider, live: &Snapshot) -> Result<Option<Uuid>> {
        let Some(key) = provider.identity(live).key else { return Ok(None) };
        for profile in self.profiles().iter().filter(|p| p.provider == provider.id()) {
            if provider.identity(&self.snapshot(profile.id)?).key.as_deref() == Some(&key) {
                return Ok(Some(profile.id));
            }
        }
        Ok(None)
    }

    pub fn save(
        &mut self, provider: &dyn Provider, id: Option<Uuid>, name: &str, live: Snapshot,
    ) -> Result<Uuid> {
        self.save_with_active(provider, id, name, live, true)
    }

    pub fn save_with_active(&mut self, provider: &dyn Provider, id: Option<Uuid>, name: &str, live: Snapshot, id_was_live: bool) -> Result<Uuid> {
        let name = clean_name(name)?;
        let identity = provider.identity(&live);
        let mut info = profile_info(&live);
        if provider.id() == ProviderId::Agy {
            info.email = identity.label.as_deref().and_then(agy::email_in).map(str::to_owned)
                .or_else(|| id.and_then(|id| self.profile(id).ok()?.info.email.clone()));
        }
        let mut next = self.index.clone();
        let now = Utc::now();
        let (existing_note, existing_tag) = id
            .and_then(|eid| self.profile(eid).ok())
            .map(|p| (p.note.clone(), p.color_tag))
            .unwrap_or((None, ColorTag::None));
        let mut saved_name = name.clone();
        let id = if let Some(id) = id {
            let profile = next.profiles.iter_mut().find(|p| p.id == id && p.provider == provider.id())
                .context(crate::i18n::t("store.tool_missing"))?;
            profile.name = name;
            profile.updated_at = now;
            profile.label = identity.label;
            profile.plan = identity.plan;
            info.origin=profile.info.origin.take();
            profile.info = info;
            saved_name = profile.name.clone();
            id
        } else {
            let id = Uuid::new_v4();
            info.origin=Some(if matches!(live,Snapshot::Endpoint{..}) && !id_was_live {"endpoint"} else if id_was_live {"local"} else {"login"}.into());
            next.profiles.push(Profile {
                id, provider: provider.id(), name, label: identity.label, plan: identity.plan, info,
                note: existing_note, color_tag: existing_tag,
                created_at: now, updated_at: now, last_used: None,
            });
            id
        };
        if id_was_live {
            let changed = next.active.get(&provider.id()).copied() != Some(id);
            next.active.insert(provider.id(), id);
            if changed {
                push_switch_history(&mut next.switch_history, provider.id(), id, saved_name, now);
            }
        }
        let mut tx = Transaction::default();
        self.stage_snapshot(&mut tx, id, &live)?;
        self.finish(provider.id(), next, tx)?;
        Ok(id)
    }

    pub(crate) fn change_endpoint_model(
        &mut self, provider: &dyn Provider, profile: &Profile, model: &str, live_path: Option<&Path>,
    ) -> Result<DateTime<Utc>> {
        let changed = crate::i18n::t("fsutil.changed");
        let id = profile.id;
        ensure!(self.profile(id)?.updated_at == profile.updated_at && profile.provider == provider.id(), changed);
        ensure!(!model.is_empty() && model.len() <= 180 && model.bytes().all(|b| b.is_ascii_graphic()), changed);
        let mut saved = self.snapshot(id)?;
        let mut tx = Transaction::default();
        let set_model = |text: &str, live: bool| -> Result<String> {
            match provider.id() {
                ProviderId::Codex => {
                    let mut doc = text.parse::<toml_edit::DocumentMut>().map_err(|_| anyhow!(changed))?;
                    let mut value = toml_edit::Value::from(model);
                    if let Some(old) = doc.get("model").and_then(|item| item.as_value()) {
                        *value.decor_mut() = old.decor().clone();
                    }
                    doc["model"] = toml_edit::Item::Value(value);
                    Ok(doc.to_string())
                }
                ProviderId::Claude => {
                    let mut json: serde_json::Value = serde_json::from_str(text)?;
                    let env = if live { &mut json["env"] } else { &mut json };
                    env.as_object_mut().context(changed)?.insert("ANTHROPIC_MODEL".into(), model.into());
                    if live { Ok(serde_json::to_string_pretty(&json)?) } else { Ok(serde_json::to_string(&json)?) }
                }
                _ => anyhow::bail!(changed),
            }
        };
        if let Some(path) = live_path {
            let raw = fsutil::read(path)?.context(changed)?;
            ensure!(provider.identity(&provider.capture()?).key == provider.identity(&saved).key, changed);
            let updated = set_model(std::str::from_utf8(&raw)?, true)?;
            tx.file_from(path, Some(raw), Some(updated.into_bytes()));
        }
        let Snapshot::Endpoint { config, provider: pid, .. } = &mut saved else { anyhow::bail!(changed) };
        ensure!(*pid == provider.id(), changed);
        *config = set_model(config, false)?;
        ensure!(self.duplicate(provider, &saved)?.is_none_or(|other| other == id), crate::i18n::t("ui.duplicate_endpoint"));
        let mut next = self.index.clone();
        let row = next.profiles.iter_mut().find(|p| p.id == id).context(changed)?;
        row.info.model = Some(model.into());
        let now = Utc::now();
        row.updated_at = now;
        self.stage_snapshot(&mut tx, id, &saved)?;
        self.finish(provider.id(), next, tx)?;
        Ok(now)
    }

    pub fn update(&mut self, provider: &dyn Provider, id: Uuid, live: Snapshot) -> Result<()> {
        let saved = self.snapshot(id)?;
        let saved_identity = provider.identity(&saved);
        let live_identity = provider.identity(&live);
        ensure!(saved == live || (saved_identity.key.is_some() && saved_identity.key == live_identity.key), crate::i18n::t("store.account"));
        let name = self.profile(id)?.name.clone();
        self.save(provider, Some(id), &name, live)?;
        Ok(())
    }

    // Never authorize automatic writes using a display label or the active UUID alone.
    pub fn sync_login(&mut self, provider: &dyn Provider, id: Uuid, saved: &Snapshot) -> Result<Snapshot> {
        let live = provider.capture()?;
        ensure!(self.snapshot(id)? == *saved, crate::i18n::t("fsutil.changed"));
        if live == *saved {
            return Ok(live);
        }
        let tokens = |s: &Snapshot| -> Result<serde_json::Value> {
            match s {
                Snapshot::Agy { primary, possibly_stale: false, .. } =>
                    Ok(crate::providers::parse(primary)?["token"].clone()),
                Snapshot::Claude { credentials, .. } =>
                    Ok(crate::providers::parse(credentials)?["claudeAiOauth"].clone()),
                _ => anyhow::bail!(crate::i18n::t("store.account")),
            }
        };
        let old = tokens(saved)?;
        let new = tokens(&live)?;
        let field = if provider.id() == ProviderId::Agy { "refresh_token" } else { "refreshToken" };
        let same = match (provider.identity(saved).key, provider.identity(&live).key) {
            (Some(a), Some(b)) => a == b,
            _ => crate::providers::token(&old[field]).is_some() && old[field] == new[field],
        };
        ensure!(same, crate::i18n::t("store.account"));
        if old != new {
            let name = self.profile(id)?.name.clone();
            self.save_with_active(provider, Some(id), &name, live.clone(), false)?;
        }
        Ok(live)
    }

    pub(crate) fn replace_claude_snapshot(&mut self, id: Uuid, expected: &Snapshot, next: &Snapshot) -> Result<()> {
        let row = self.index.profiles.iter().position(|p| p.id == id && p.provider == ProviderId::Claude)
            .context(crate::i18n::t("store.tool"))?;
        ensure!(matches!((expected, next), (Snapshot::Claude { .. }, Snapshot::Claude { .. })),
            crate::i18n::t("store.tool"));
        let path = self.snapshot_path(id);
        let before = fs::read(&path)?;
        let saved: Snapshot = serde_json::from_slice(&dpapi::open(&before)?)?;
        ensure!(saved == *expected, crate::i18n::t("fsutil.changed"));
        if saved != *next {
            let after = dpapi::seal(&serde_json::to_vec(next)?)?;
            ensure!(fsutil::compare_write(&path, &before, &after)?, crate::i18n::t("fsutil.changed"));
        }
        self.index.profiles[row].info.expires_at = profile_info(next).expires_at;
        Ok(())
    }

    pub fn update_metadata(
        &mut self,
        id: Uuid,
        name: &str,
        note: Option<String>,
        color_tag: ColorTag,
    ) -> Result<()> {
        let mut next = self.index.clone();
        let profile = next.profiles.iter_mut().find(|p| p.id == id).context(crate::i18n::t("store.missing"))?;
        profile.name = clean_name(name)?;
        profile.note = clean_note(note);
        profile.color_tag = color_tag;
        profile.updated_at = Utc::now();
        let provider = profile.provider;
        self.finish(provider, next, Transaction::default())
    }

    pub fn import_entries(
        &mut self,
        entries: Vec<(Profile, Snapshot)>,
        overwrite_duplicates: bool,
    ) -> Result<ImportSummary> {
        if entries.is_empty() {
            return Ok(ImportSummary::default());
        }
        let mut next = self.index.clone();
        let mut tx = Transaction::default();
        let mut summary = ImportSummary::default();

        // Cache existing identity keys per (provider, profile_id)
        let mut known_keys: Vec<(ProviderId, Uuid, Option<String>)> = Vec::with_capacity(next.profiles.len());
        for p in &next.profiles {
            let key = self
                .snapshot(p.id)
                .ok()
                .and_then(|s| snapshot_identity(p.provider, &s).key);
            known_keys.push((p.provider, p.id, key));
        }

        let now = Utc::now();
        for (incoming_profile, snapshot) in entries {
            ensure!(
                snapshot_matches_provider(incoming_profile.provider, &snapshot),
                tr!("store.mismatch", name = incoming_profile.name)
            );
            let name = clean_name(&incoming_profile.name)?;
            let note = clean_note(incoming_profile.note);
            let identity = snapshot_identity(incoming_profile.provider, &snapshot);
            let mut info = profile_info(&snapshot);
            info.origin=Some("backup".into());
            if incoming_profile.provider == ProviderId::Agy {
                info.email = info.email.or(incoming_profile.info.email)
                    .or_else(|| incoming_profile.label.as_deref().and_then(agy::email_in).map(str::to_owned));
            }

            let dup_id = if let Some(ref key) = identity.key {
                known_keys
                    .iter()
                    .find(|(prov, _, k)| *prov == incoming_profile.provider && k.as_deref() == Some(key))
                    .map(|(_, id, _)| *id)
            } else {
                next.profiles
                    .iter()
                    .find(|p| p.id == incoming_profile.id && p.provider == incoming_profile.provider)
                    .map(|p| p.id)
            };

            if let Some(existing_id) = dup_id {
                if !overwrite_duplicates {
                    summary.skipped += 1;
                    continue;
                }
                let target = next
                    .profiles
                    .iter_mut()
                    .find(|p| p.id == existing_id)
                    .context(crate::i18n::t("store.duplicate"))?;
                target.name = name;
                target.label = identity.label;
                target.plan = identity.plan;
                if target.provider == ProviderId::Agy && info.email.is_none() {
                    info.email = target.info.email.clone();
                }
                target.info = info;
                target.note = note;
                target.color_tag = incoming_profile.color_tag;
                target.updated_at = now;
                self.stage_snapshot(&mut tx, existing_id, &snapshot)?;
                summary.updated += 1;
            } else {
                let id = if next.profiles.iter().any(|p| p.id == incoming_profile.id) {
                    Uuid::new_v4()
                } else {
                    incoming_profile.id
                };
                next.profiles.push(Profile {
                    id,
                    provider: incoming_profile.provider,
                    name,
                    label: identity.label.or(incoming_profile.label),
                    plan: identity.plan.or(incoming_profile.plan),
                    info,
                    note,
                    color_tag: incoming_profile.color_tag,
                    created_at: incoming_profile.created_at,
                    updated_at: now,
                    last_used: incoming_profile.last_used,
                });
                known_keys.push((incoming_profile.provider, id, identity.key));
                self.stage_snapshot(&mut tx, id, &snapshot)?;
                summary.imported += 1;
            }
        }

        if summary.imported == 0 && summary.updated == 0 {
            return Ok(summary);
        }

        for p in &mut next.profiles { p.normalize_agy(None); }
        self.stage_index(&mut tx, &next)?;
        self.commit_named_backup("import", tx)?;
        self.index = next;
        Ok(summary)
    }

    pub fn delete(&mut self, id: Uuid) -> Result<()> {
        let provider = self.profile(id)?.provider;
        let mut next = self.index.clone();
        next.profiles.retain(|p| p.id != id);
        next.active.retain(|_, active| *active != id);
        let mut tx = Transaction::default();
        tx.file(&self.snapshot_path(id), None)?;
        self.finish(provider, next, tx)?;
        let _ = fs::remove_dir(self.root.join("profiles").join(id.to_string()));
        Ok(())
    }

    pub fn switch(&mut self, provider: &dyn Provider, id: Uuid, expected: Option<&Snapshot>) -> Result<()> {
        ensure!(self.profile(id)?.provider == provider.id(), crate::i18n::t("store.tool"));
        let mut next = self.index.clone();
        let mut tx = Transaction::default();
        let mut destination = self.snapshot(id)?;
        if let Some(active) = self.active(provider.id()).filter(|&a| self.profile(a).is_ok()) {
            let saved = self.snapshot(active)?;
            let identity = provider.identity(&saved);
            if let Some(live) = expected {
                let live_identity = provider.identity(live);
                if identity.key.is_some() && identity.key == live_identity.key {
                    self.stage_snapshot(&mut tx, active, live)?;
                    let current = next.profiles.iter_mut().find(|p| p.id == active)
                        .context(crate::i18n::t("store.active"))?;
                    current.updated_at = Utc::now();
                    current.label = live_identity.label;
                    current.plan = live_identity.plan;
                    let old_email = current.info.email.take();
                    let origin=current.info.origin.take();
                    current.info = profile_info(live);
                    current.info.origin=origin;
                    if provider.id() == ProviderId::Agy && current.info.email.is_none() {
                        current.info.email = current.label.as_deref().and_then(agy::email_in).map(str::to_owned).or(old_email);
                    }
                    if active == id {
                        destination = live.clone();
                    }
                } else if active == id && &saved == live {
                    // With no stable identity, identical raw snapshots require no write-back.
                    destination = live.clone();
                }
            }
        }
        provider.apply(&destination, &mut tx)?;
        // Bind the staged transaction to the login the user approved, including logout.
        ensure!(provider.capture_optional()?.as_ref() == expected, crate::i18n::t("fsutil.changed"));
        let now = Utc::now();
        let target_profile = next.profiles.iter_mut().find(|p| p.id == id)
            .ok_or_else(|| anyhow!(crate::i18n::t("store.target")))?;
        target_profile.last_used = Some(now);
        let target_name = target_profile.name.clone();
        next.active.insert(provider.id(), id);
        push_switch_history(&mut next.switch_history, provider.id(), id, target_name, now);
        self.finish(provider.id(), next, tx)
    }

    fn stage_snapshot(&self, tx: &mut Transaction<'_>, id: Uuid, snapshot: &Snapshot) -> Result<()> {
        tx.file(&self.snapshot_path(id), Some(dpapi::seal(&serde_json::to_vec(snapshot)?)?))
    }

    pub fn commit_with_backup(&self, provider: ProviderId, tx: Transaction<'_>) -> Result<()> {
        self.commit_named_backup(provider.slug(), tx)
    }

    pub fn commit_named_backup(&self, folder: &str, tx: Transaction<'_>) -> Result<()> {
        ensure!(!self.read_only,crate::i18n::t("store.invalid"));
        self.write_backup(folder, &tx)?;
        let result = tx.commit();
        prune(&self.backup_root().join(folder))?;
        result
    }

    pub(crate) fn backup_transaction(&self, folder: &str, tx: &Transaction<'_>) -> Result<()> {
        self.write_backup(folder, tx)?;
        prune(&self.backup_root().join(folder))?;
        Ok(())
    }

    fn write_backup(&self, folder: &str, tx: &Transaction<'_>) -> Result<()> {
        let root = self.backup_root().join(folder);
        let timestamp = format!("{}-{}", Utc::now().format("%Y%m%dT%H%M%S%.9fZ"), Uuid::new_v4());
        fsutil::atomic_write(&root.join(timestamp).join("backup.dpapi"), &dpapi::seal(&tx.backup_bytes()?)?)
    }

    fn stage_index(&self, tx: &mut Transaction<'_>, next: &Index) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(next)?;
        tx.file(&self.root.join("profiles.json.bak"), Some(dpapi::seal(&bytes)?))?;
        tx.file(&self.root.join("profiles.json"), Some(bytes))
    }

    pub(crate) fn validate_index(root: &Path, index: Index) -> Result<Index> {
        let vault = Self { root: root.to_owned(), index, read_only: true };
        for p in &vault.index.profiles {
            ensure!(crate::providers::snapshot_matches_provider(p.provider, &vault.snapshot(p.id)?),
                crate::i18n::t("store.invalid"));
        }
        for (pid, id) in &vault.index.active {
            ensure!(vault.profile(*id)?.provider == *pid, crate::i18n::t("store.invalid"));
        }
        Ok(vault.index)
    }

    fn finish(&mut self, provider: ProviderId, mut next: Index, mut tx: Transaction<'_>) -> Result<()> {
        for p in &mut next.profiles { p.normalize_agy(None); }
        self.stage_index(&mut tx, &next)?;
        let result = self.commit_with_backup(provider, tx);
        if result.is_ok() {
            self.index = next;
        }
        result
    }
}

pub fn read_window_size(root: &Path) -> Option<[f32; 2]> {
    let bytes = fsutil::read(&root.join("window.json")).ok()??;
    let size: [f32; 2] = serde_json::from_slice(&bytes).ok()?;
    size.iter().all(|value| value.is_finite() && (320.0..=8192.0).contains(value)).then_some(size)
}

pub fn write_window_size(root: &Path, size: [f32; 2]) -> Result<()> {
    if !size.iter().all(|value| value.is_finite() && (320.0..=8192.0).contains(value)) {
        return Ok(());
    }
    fsutil::atomic_write(&root.join("window.json"), &serde_json::to_vec(&size)?)
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    ensure!(!name.is_empty(), crate::i18n::t("store.empty"));
    Ok(name.to_owned())
}

fn clean_note(note: Option<String>) -> Option<String> {
    note.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn push_switch_history(
    history: &mut Vec<SwitchHistoryEntry>,
    provider: ProviderId,
    profile_id: Uuid,
    profile_name: String,
    from: DateTime<Utc>,
) {
    history.push(SwitchHistoryEntry {
        provider,
        profile_id,
        from,
        profile_name: Some(profile_name),
    });
    if history.len() > MAX_SWITCH_HISTORY {
        let excess = history.len() - MAX_SWITCH_HISTORY;
        history.drain(0..excess);
    }
}

/// Resolves which profile was active for `provider` at `session_time` using switch history.
pub fn resolve_account_for_time(
    provider: ProviderId,
    session_time: Option<DateTime<Utc>>,
    history: &[SwitchHistoryEntry],
    profiles: &[Profile],
) -> Option<String> {
    let chosen = resolve_entry_for_time(provider, session_time, history)?;
    profiles
        .iter()
        .find(|p| p.id == chosen.profile_id)
        .map(|p| p.name.clone())
        .or_else(|| chosen.profile_name.clone())
}

pub fn resolve_entry_for_time(
    provider: ProviderId,
    session_time: Option<DateTime<Utc>>,
    history: &[SwitchHistoryEntry],
) -> Option<&SwitchHistoryEntry> {
    let ts = session_time?;
    // max_by_key returns the last entry when switch timestamps tie.
    history.iter().filter(|e| e.provider == provider && e.from <= ts).max_by_key(|e| e.from)
}

pub fn quota_remaining_score(report: Option<&QuotaReport>) -> Option<f32> {
    let report = report?;
    match &report.state {
        QuotaState::Ok {
            windows,
            limit_reached,
            ..
        } => {
            if *limit_reached {
                Some(0.0)
            } else {
                select_five_hour_window(windows).map(|w| w.remaining_percent.clamp(0.0, 100.0))
            }
        }
        QuotaState::Message(_) | QuotaState::Warning(_) | QuotaState::RateLimited(_) | QuotaState::Error(_) => None,
    }
}

pub fn filter_and_sort_profiles<'a>(
    profiles: &'a [Profile],
    filter: &ProfileFilter,
    quotas: &HashMap<Uuid, QuotaReport>,
) -> Vec<&'a Profile> {
    let q = filter.query.trim().to_lowercase();
    let mut list: Vec<&'a Profile> = profiles
        .iter()
        .filter(|p| {
            if let Some(tag) = filter.color_tag {
                if p.color_tag != tag {
                    return false;
                }
            }
            if q.is_empty() {
                return true;
            }
            let haystacks = [
                Some(p.name.as_str()),
                p.label.as_deref(),
                p.plan.as_deref(),
                p.note.as_deref(),
                p.info.email.as_deref(),
                p.info.organization.as_deref(),
                p.info.base_url.as_deref(),
                p.info.model.as_deref(),
                Some(p.color_tag.label()),
            ];
            haystacks
                .into_iter()
                .flatten()
                .any(|field| field.to_lowercase().contains(&q))
        })
        .collect();

    match filter.sort {
        ProfileSort::Default => {}
        ProfileSort::LastUsedDesc => {
            list.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        }
        ProfileSort::QuotaRemainingDesc => {
            list.sort_by(|a, b| {
                let sa = quota_remaining_score(quotas.get(&a.id));
                let sb = quota_remaining_score(quotas.get(&b.id));
                match (sb, sa) {
                    (Some(vb), Some(va)) => vb
                        .total_cmp(&va)
                        .then_with(|| b.last_used.cmp(&a.last_used)),
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    (None, None) => b.last_used.cmp(&a.last_used),
                }
            });
        }
        ProfileSort::ResetAsc => list.sort_by_key(|p| {
            let at=quotas.get(&p.id).and_then(|r|match &r.state {
                QuotaState::Ok{windows,..}=>windows.iter().filter(|w|!w.disabled).filter_map(|w|w.reset_at).min(),
                _=>None,
            });
            (at.is_none(),at)
        }),
        ProfileSort::Health => {
            let now=Utc::now();
            list.sort_by_key(|p|match quotas.get(&p.id){
                _ if crate::discovery::expiry(&p.info).is_some_and(|d|d<=now)=>0,
                Some(r) if !matches!(r.state,QuotaState::Ok{..})=>1,
                None=>2,
                _=>3,
            });
        }
        ProfileSort::NameAsc => {
            list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        }
    }

    list
}

fn prune(root: &Path) -> io::Result<()> {
    let mut backups = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.path().join("backup.dpapi").is_file() {
            backups.push(entry.path());
        }
    }
    backups.sort_unstable();
    let excess = backups.len().saturating_sub(10);
    for path in backups.into_iter().take(excess) {
        fs::remove_file(path.join("backup.dpapi"))?;
        let _ = fs::remove_dir(path);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fsutil::TestDir,
        providers::{Agy, AgySource, Codex},
        wincred::{Credentials, FakeCredentials},
    };

    fn codex_chatgpt_json(email_b64_payload: &str, refresh: &str, account_id: &str) -> Vec<u8> {
        format!(
            r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"e30.{email_b64_payload}.sig","access_token":"acc","refresh_token":"{refresh}","account_id":"{account_id}"}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn sync_after_usage() {
        let root = TestDir::new();
        let agy = Agy { gemini: root.0.clone(), credentials: FakeCredentials::default() };
        let mut vault = Vault::empty(root.0.clone());
        let set = |access: &str, refresh: &str| {
            let data = serde_json::json!({"token":{"access_token":access,"refresh_token":refresh,
                "token_type":"Bearer","expiry":"2020-01-01T00:00:00Z"}});
            agy.credentials.write(agy::PRIMARY.0, agy::PRIMARY.1, &serde_json::to_vec(&data).unwrap()).unwrap();
        };
        set("old", "same");
        let saved = agy.capture().unwrap();
        let id = vault.save(&agy, None, "test", saved.clone()).unwrap();
        let report = crate::quota::fetch_for_snapshot(&saved, true, || {
            set("new", "same");
            QuotaState::Error("parse".into())
        });
        assert!(matches!(report.state, QuotaState::Error(_)));
        let live = vault.sync_login(&agy, id, &saved).unwrap();
        assert_ne!(saved, live);
        assert_eq!(vault.snapshot(id).unwrap(), live);
        set("other", "different");
        assert!(vault.sync_login(&agy, id, &live).is_err());
        assert_eq!(vault.snapshot(id).unwrap(), live);
    }

    #[test]
    fn sync_rotated_login() {
        let root = TestDir::new();
        let mut vault = Vault::empty(root.0.clone());
        let claude = crate::providers::Claude { home: root.0.clone(), config: root.0.clone() };
        let login = |account: &str, token: &str| {
            let auth = serde_json::json!({"claudeAiOauth":{"accessToken":token,"refreshToken":token}});
            let global = serde_json::json!({"oauthAccount":{"accountUuid":account}});
            fs::write(root.0.join(".credentials.json"), auth.to_string()).unwrap();
            fs::write(root.0.join(".claude.json"), global.to_string()).unwrap();
            claude.capture().unwrap()
        };
        let saved = login("a", "old");
        let id = vault.save(&claude, None, "test", saved.clone()).unwrap();
        let live = login("a", "new");
        assert_eq!(vault.sync_login(&claude, id, &saved).unwrap(), live);
        login("b", "other");
        assert!(vault.sync_login(&claude, id, &live).is_err());
        assert_eq!(vault.snapshot(id).unwrap(), live);
    }

    #[test]
    fn guarded_claude_snapshot_replace() {
        let root = TestDir::new();
        let mut vault = Vault::empty(root.0.clone());
        let claude = crate::providers::Claude { home: root.0.clone(), config: root.0.clone() };
        let snap = |r: &str| Snapshot::Claude {
            credentials: serde_json::to_vec(&serde_json::json!({"claudeAiOauth":{"refreshToken":r,"accessToken":"a","expiresAt":if r == "new" { 2100000000000i64 } else { 1 }}})).unwrap(),
            account: None,
        };
        let old = snap("old");
        let new = snap("new");
        let id = vault.save(&claude, None, "fixture", old.clone()).unwrap();
        vault.replace_claude_snapshot(id, &old, &new).unwrap();
        assert!(vault.replace_claude_snapshot(id, &old, &snap("stale")).is_err());
        assert_eq!(vault.snapshot(id).unwrap(), new);
        assert_eq!(vault.profile(id).unwrap().info.expires_at.as_deref(), Some("2100000000000"));
        let reopened = Vault::load(root.0.clone()).unwrap();
        assert_eq!(reopened.profile(id).unwrap().info.expires_at, profile_info(&new).expires_at);
    }

    #[test]
    fn manual_endpoint_save_stays_inactive_and_detects_duplicate() {
        let root = TestDir::new(); let home = TestDir::new();
        let codex = Codex(home.0.clone()); let mut vault = Vault::empty(root.0.clone());
        let snap = Snapshot::Endpoint { provider: ProviderId::Codex, auth: Some(br#"{"OPENAI_API_KEY":"fixture-1234"}"#.to_vec()), config: "openai_base_url = 'https://example.test'\nmodel = 'm'\n".into() };
        let id = vault.save_with_active(&codex, None, "Example", snap.clone(), false).unwrap();
        assert_eq!(vault.active(ProviderId::Codex), None);
        assert_eq!(vault.duplicate(&codex, &snap).unwrap(), Some(id));
        assert_eq!(vault.profiles()[0].info.auth_kind, "endpoint");
        assert!(!std::fs::read_to_string(root.0.join("profiles.json")).unwrap().contains("fixture-1234"));
    }

    #[test]
    fn recovery_checks_snapshot_presence_and_never_rewrites_credentials() {
        let root = TestDir::new();
        let codex = Codex(root.0.join("cli"));
        let mut vault = Vault::empty(root.0.clone());
        let snap = Snapshot::Endpoint { provider: ProviderId::Codex, auth: Some(br#"{"OPENAI_API_KEY":"fixture-1234"}"#.to_vec()), config: "openai_base_url = 'https://example.test'\nmodel = 'm'\n".into() };
        let id = vault.save_with_active(&codex, None, "Example", snap, false).unwrap();
        let credentials = vault.snapshot_path(id);
        let original = fs::read(&credentials).unwrap();
        let file = root.0.join("profiles.json");
        fs::write(&file, [0; 20]).unwrap();
        assert_eq!(crate::recovery::startup(&root.0), [("profiles.json","recovery.restored")]);
        assert_eq!(Vault::load(root.0.clone()).unwrap().profiles()[0].id, id);
        assert_eq!(fs::read(&credentials).unwrap(), original);
        fs::remove_file(credentials).unwrap();
        fs::write(&file, b"broken").unwrap();
        assert_eq!(crate::recovery::startup(&root.0), [("profiles.json","recovery.failed")]);
        assert_eq!(fs::read(file).unwrap(), b"broken");
    }

    #[test]
    fn switch_writes_back_rotated_token_and_prunes_backups() {
        let vault_dir = TestDir::new();
        let codex_dir = TestDir::new();
        let codex = Codex(codex_dir.0.clone());

        // Account A: user-a@example.com
        // {"email":"user-a@example.com"} -> eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9
        let auth_a_v1 = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9", "ref-a-1", "acc-a");
        let auth_a_v2 = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9", "ref-a-rotated", "acc-a");
        // Account B: user-b@example.com
        // {"email":"user-b@example.com"} -> eyJlbWFpbCI6InVzZXItYkBleGFtcGxlLmNvbSJ9
        let auth_b = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYkBleGFtcGxlLmNvbSJ9", "ref-b-1", "acc-b");

        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();

        // Save A and B
        std::fs::write(codex_dir.0.join("auth.json"), &auth_a_v1).unwrap();
        let live_a = codex.capture().unwrap();
        let id_a = vault.save(&codex, None, "Account A", live_a).unwrap();

        std::fs::write(codex_dir.0.join("auth.json"), &auth_b).unwrap();
        let live_b = codex.capture().unwrap();
        let id_b = vault.save(&codex, None, "Account B", live_b).unwrap();

        // Duplicate detection finds B
        let dup = vault.duplicate(&codex, &codex.capture().unwrap()).unwrap();
        assert_eq!(dup, Some(id_b));

        // Switch back to A
        vault.switch(&codex, id_a, codex.capture_optional().unwrap().as_ref()).unwrap();
        assert_eq!(std::fs::read(codex_dir.0.join("auth.json")).unwrap(), auth_a_v1);
        assert_eq!(vault.active(ProviderId::Codex), Some(id_a));

        // Simulate Codex rotating refresh_token while A is active
        std::fs::write(codex_dir.0.join("auth.json"), &auth_a_v2).unwrap();

        // Now switch to B -> A must be re-captured (write-back) before applying B
        vault.switch(&codex, id_b, codex.capture_optional().unwrap().as_ref()).unwrap();
        assert_eq!(std::fs::read(codex_dir.0.join("auth.json")).unwrap(), auth_b);
        assert_eq!(vault.snapshot(id_a).unwrap(), Snapshot::Codex(auth_a_v2));

        // Perform 12 renames to ensure backups are pruned to at most 10
        for i in 0..12 {
            vault
                .update_metadata(id_b, &format!("Profile B {i}"), None, ColorTag::None)
                .unwrap();
        }
        let backup_entries = fs::read_dir(vault.backup_root().join("codex"))
            .unwrap()
            .filter_map(Result::ok)
            .count();
        assert!(backup_entries <= 10 && backup_entries > 0);

        // Delete profile A
        vault.delete(id_a).unwrap();
        assert_eq!(vault.profiles().len(), 1);

        // Window size roundtrip
        write_window_size(&vault_dir.0, [960.0, 640.0]).unwrap();
        assert_eq!(read_window_size(&vault_dir.0), Some([960.0, 640.0]));
    }

    #[test]
    fn failed_switch_rolls_back_agy_and_keeps_active_profile() {
        let vault_dir = TestDir::new();
        let gemini_dir = TestDir::new();
        let agy = Agy {
            gemini: gemini_dir.0.clone(),
            credentials: FakeCredentials::default(),
        };
        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();

        let cred_a = br#"{"token":{"access_token":"a1","refresh_token":"r1","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"auth_method":"consumer"}"#;
        let cred_b = br#"{"token":{"access_token":"a2","refresh_token":"r2","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"auth_method":"consumer"}"#;

        let id_a = vault
            .save(
                &agy,
                None,
                "Agy A",
                Snapshot::Agy {
                    primary: cred_a.to_vec(),
                    unified: None,
                    source: AgySource::Legacy,
                    possibly_stale: false,
                },
            )
            .unwrap();
        let id_b = vault
            .save(
                &agy,
                None,
                "Agy B",
                Snapshot::Agy {
                    primary: cred_b.to_vec(),
                    unified: None,
                    source: AgySource::Legacy,
                    possibly_stale: false,
                },
            )
            .unwrap();

        vault.switch(&agy, id_a, agy.capture_optional().unwrap().as_ref()).unwrap();
        assert_eq!(vault.active(ProviderId::Agy), Some(id_a));

        // Inject credential write failure when switching to B
        agy.credentials.fail_write.set(true);
        assert!(vault.switch(&agy, id_b, agy.capture_optional().unwrap().as_ref()).is_err());
        assert_eq!(vault.active(ProviderId::Agy), Some(id_a));
        assert_eq!(
            std::fs::read(gemini_dir.0.join("jetski-standalone-oauth-token")).unwrap(),
            cred_a
        );
    }

    #[test]
    fn updates_note_and_color_tag_and_deserializes_legacy_profiles_json() {
        let vault_dir = TestDir::new();
        let codex_dir = TestDir::new();
        let codex = Codex(codex_dir.0.clone());

        let legacy_id = Uuid::new_v4();
        let now = Utc::now();
        let legacy_json = serde_json::json!({
            "profiles": [{
                "id": legacy_id,
                "provider": "codex",
                "name": "legacy@example.com",
                "label": "legacy@example.com",
                "plan": "plus",
                "created_at": now,
                "updated_at": now,
                "last_used": null
            }],
            "active": {}
        });
        fsutil::atomic_write(
            &vault_dir.0.join("profiles.json"),
            &serde_json::to_vec_pretty(&legacy_json).unwrap(),
        )
        .unwrap();

        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();
        assert_eq!(vault.profiles()[0].note, None);
        assert_eq!(vault.profiles()[0].color_tag, ColorTag::None);

        vault
            .update_metadata(
                legacy_id,
                "Work Primary",
                Some("  Main project  ".into()),
                ColorTag::Green,
            )
            .unwrap();
        let reloaded = Vault::load(vault_dir.0.clone()).unwrap();
        assert_eq!(reloaded.profiles()[0].name, "Work Primary");
        assert_eq!(
            reloaded.profiles()[0].note.as_deref(),
            Some("Main project")
        );
        assert_eq!(reloaded.profiles()[0].color_tag, ColorTag::Green);
        let _ = codex;
    }

    #[test]
    fn filters_by_query_and_color_tag_and_sorts_by_last_used_and_quota() {
        use crate::quota::QuotaWindow;
        let now = Utc::now();
        let p1 = Profile {
            id: Uuid::new_v4(),
            provider: ProviderId::Codex,
            name: "Alpha".into(),
            label: Some("alpha@example.com".into()),
            plan: Some("plus".into()),
            info: ProfileInfo::default(),
            note: Some("Backup account".into()),
            color_tag: ColorTag::Blue,
            created_at: now,
            updated_at: now,
            last_used: Some(now - chrono::Duration::hours(5)),
        };
        let mut p2 = p1.clone();
        p2.id = Uuid::new_v4();
        p2.name = "Beta".into();
        p2.label = Some("beta@example.com".into());
        p2.note = Some("Work".into());
        p2.color_tag = ColorTag::Green;
        p2.last_used = Some(now - chrono::Duration::hours(1));

        let mut p3 = p1.clone();
        p3.id = Uuid::new_v4();
        p3.name = "Gamma".into();
        p3.label = Some("gamma@example.com".into());
        p3.note = None;
        p3.color_tag = ColorTag::Blue;
        p3.last_used = None;

        let profiles = vec![p1.clone(), p2.clone(), p3.clone()];
        let mut quotas = HashMap::new();
        quotas.insert(
            p1.id,
            QuotaReport::now(QuotaState::Ok {
                plan: None,
                windows: vec![QuotaWindow {
                    label: crate::i18n::t("quota.claude.five_hours").into(),
                    remaining_percent: 85.0,
                    reset_at: None,
                    disabled: false,
                }],
                limit_reached: false,
            }),
        );
        quotas.insert(
            p2.id,
            QuotaReport::now(QuotaState::Ok {
                plan: None,
                windows: vec![QuotaWindow {
                    label: crate::i18n::t("quota.claude.five_hours").into(),
                    remaining_percent: 25.0,
                    reset_at: None,
                    disabled: false,
                }],
                limit_reached: false,
            }),
        );

        let filtered = filter_and_sort_profiles(
            &profiles,
            &ProfileFilter {
                query: "backup".into(),
                color_tag: Some(ColorTag::Blue),
                sort: ProfileSort::Default,
            },
            &quotas,
        );
        assert_eq!(filtered.iter().map(|p| p.id).collect::<Vec<_>>(), vec![p1.id]);

        let sorted_last_used = filter_and_sort_profiles(
            &profiles,
            &ProfileFilter {
                sort: ProfileSort::LastUsedDesc,
                ..Default::default()
            },
            &quotas,
        );
        assert_eq!(
            sorted_last_used.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![p2.id, p1.id, p3.id]
        );

        let sorted_quota = filter_and_sort_profiles(
            &profiles,
            &ProfileFilter {
                sort: ProfileSort::QuotaRemainingDesc,
                ..Default::default()
            },
            &quotas,
        );
        assert_eq!(
            sorted_quota.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![p1.id, p2.id, p3.id]
        );
    }

    #[test]
    fn records_switch_history_and_resolves_account_by_timestamp() {
        let vault_dir = TestDir::new();
        let codex_dir = TestDir::new();
        let codex = Codex(codex_dir.0.clone());
        let auth_a = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYUBleGFtcGxlLmNvbSJ9", "ref-a", "acc-a");
        let auth_b = codex_chatgpt_json("eyJlbWFpbCI6InVzZXItYkBleGFtcGxlLmNvbSJ9", "ref-b", "acc-b");

        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();
        std::fs::write(codex_dir.0.join("auth.json"), &auth_a).unwrap();
        let id_a = vault.save(&codex, None, "Account A", codex.capture().unwrap()).unwrap();

        std::fs::write(codex_dir.0.join("auth.json"), &auth_b).unwrap();
        let id_b = vault.save(&codex, None, "Account B", codex.capture().unwrap()).unwrap();

        vault.switch(&codex, id_a, codex.capture_optional().unwrap().as_ref()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        vault.switch(&codex, id_b, codex.capture_optional().unwrap().as_ref()).unwrap();

        let reloaded = Vault::load(vault_dir.0.clone()).unwrap();
        let codex_history: Vec<&SwitchHistoryEntry> = reloaded
            .switch_history()
            .iter()
            .filter(|h| h.provider == ProviderId::Codex)
            .collect();
        assert!(codex_history.len() >= 3);

        // Synthetic timeline test for pure interval resolution
        let t0 = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let t1 = t0 + chrono::Duration::minutes(10);
        let t2 = t0 + chrono::Duration::minutes(30);
        let history = vec![
            SwitchHistoryEntry {
                provider: ProviderId::Codex,
                profile_id: id_a,
                from: t1,
                profile_name: Some("Account A".into()),
            },
            SwitchHistoryEntry {
                provider: ProviderId::Codex,
                profile_id: id_b,
                from: t2,
                profile_name: Some("Account B".into()),
            },
        ];

        assert_eq!(
            resolve_account_for_time(ProviderId::Codex, Some(t0), &history, reloaded.profiles()),
            None
        );
        assert_eq!(
            resolve_account_for_time(
                ProviderId::Codex,
                Some(t1 + chrono::Duration::minutes(5)),
                &history,
                reloaded.profiles(),
            )
            .as_deref(),
            Some("Account A")
        );
        assert_eq!(
            resolve_account_for_time(
                ProviderId::Codex,
                Some(t2 + chrono::Duration::minutes(1)),
                &history,
                reloaded.profiles(),
            )
            .as_deref(),
            Some("Account B")
        );

        // Renaming B reflects in resolved account; deleting A falls back to recorded profile_name
        let mut mut_vault = reloaded;
        mut_vault.update_metadata(id_b, "B Renamed", None, ColorTag::None).unwrap();
        mut_vault.delete(id_a).unwrap();

        assert_eq!(
            resolve_account_for_time(
                ProviderId::Codex,
                Some(t2 + chrono::Duration::minutes(1)),
                &history,
                mut_vault.profiles(),
            )
            .as_deref(),
            Some("B Renamed")
        );
        assert_eq!(
            resolve_account_for_time(
                ProviderId::Codex,
                Some(t1 + chrono::Duration::minutes(2)),
                &history,
                mut_vault.profiles(),
            )
            .as_deref(),
            Some("Account A")
        );
    }

    #[test]
    fn migrates_agy_profile_email() {
        let root = TestDir::new();
        let mut vault = Vault::empty(root.0.clone());
        let agy = Agy { gemini: root.0.clone(), credentials: FakeCredentials::default() };
        let snap = Snapshot::Agy { primary: b"{}".to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false };
        vault.save(&agy, None, "dev@example.org", snap).unwrap();
        let path = root.0.join("profiles.json");
        let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        old["profiles"][0]["label"] = crate::i18n::t("providers.agy.unknown").into();
        old["profiles"][0]["info"]["email"] = serde_json::Value::Null;
        fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut loaded = Vault::load(root.0.clone()).unwrap();
        let p = &loaded.profiles()[0];
        assert_eq!(p.label.as_deref(), Some("dev@example.org"));
        assert_eq!(p.info.email, p.label);
        assert_eq!(p.display_name(), "dev@example.org");
        let same = Snapshot::Agy { primary: b"{}".to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false };
        let other = Snapshot::Agy { primary: br#"{"token":{"refresh_token":"other"}}"#.to_vec(), unified: None, source: AgySource::Legacy, possibly_stale: false };
        assert_eq!(loaded.agy_label(&same, Some(agy::unknown_label().into())).as_deref(), Some("dev@example.org"));
        assert_eq!(loaded.agy_label(&other, None), None);
    }

    #[test]
    fn matches_live_unified_agy_profile_by_email_and_switches_preserving_extra_fields() {
        let vault_dir = TestDir::new();
        let gemini_dir = TestDir::new();
        std::fs::write(gemini_dir.0.join("antigravity-unified-session"), []).unwrap();
        let backup = gemini_dir.0.join("jetski-standalone-oauth-token");
        std::fs::write(&backup, b"initial-backup").unwrap();

        let agy = Agy {
            gemini: gemini_dir.0.clone(),
            credentials: FakeCredentials::default(),
        };
        let mut vault = Vault::load(vault_dir.0.clone()).unwrap();

        let payload_a = br#"{"token":{"access_token":"aa","refresh_token":"ra","token_type":"Bearer","expiry":"2027-01-01T00:00:00Z"},"id_token_email":"alice@gmail.com","keep_field":"v1"}"#;
        agy.credentials.write("gemini:antigravity-unified", "antigravity-unified", payload_a).unwrap();
        let snap_a = agy.capture().unwrap();
        let id_a = vault.save(&agy, None, "Alice", snap_a).unwrap();

        let payload_b = br#"{"token":{"access_token":"ab","refresh_token":"rb","token_type":"Bearer","expiry":"2028-01-01T00:00:00Z"},"id_token_email":"bob@gmail.com","keep_field":"v2"}"#;
        agy.credentials.write("gemini:antigravity-unified", "antigravity-unified", payload_b).unwrap();
        let snap_b = agy.capture().unwrap();
        let id_b = vault.save(&agy, None, "Bob", snap_b).unwrap();

        // Simulate external login back to Alice with rotated access token and no id_token
        let payload_a_rotated = br#"{"token":{"access_token":"aa_new","refresh_token":"ra_new","token_type":"Bearer","expiry":"2029-01-01T00:00:00Z"},"id_token_email":"alice@gmail.com","extra_live":"preserved"}"#;
        agy.credentials.write("gemini:antigravity-unified", "antigravity-unified", payload_a_rotated).unwrap();
        let live = agy.capture().unwrap();
        assert_eq!(vault.match_live_agy(&agy, &live), Some(id_a));

        // Switch from Bob (active) to Alice -> preserves live extra fields
        vault.switch(&agy, id_a, agy.capture_optional().unwrap().as_ref()).unwrap();
        assert_eq!(vault.active(ProviderId::Agy), Some(id_a));
        let updated: serde_json::Value = serde_json::from_slice(
            &agy.credentials.read("gemini:antigravity-unified").unwrap().unwrap(),
        )
        .unwrap();
        assert_eq!(updated["extra_live"], "preserved");
        assert_eq!(updated["token"]["access_token"], "aa");
        assert_eq!(updated["id_token_email"], "alice@gmail.com");
        assert_eq!(std::fs::read(&backup).unwrap(), agy.credentials.read("gemini:antigravity-unified").unwrap().unwrap());

        // Write failure during switch to Bob rolls back active profile and credential/backup
        let before_cred = agy.credentials.read("gemini:antigravity-unified").unwrap().unwrap();
        agy.credentials.fail_write.set(true);
        assert!(vault.switch(&agy, id_b, agy.capture_optional().unwrap().as_ref()).is_err());
        assert_eq!(vault.active(ProviderId::Agy), Some(id_a));
        assert_eq!(agy.credentials.read("gemini:antigravity-unified").unwrap().as_deref(), Some(before_cred.as_slice()));
        assert_eq!(std::fs::read(&backup).unwrap(), before_cred);
    }
}
