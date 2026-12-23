use super::*;
use crate::{AppCore, cockpit, quota::QuotaWindow};
use eframe::egui;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    #[default]
    Balanced,
    SmartReset,
    Pace,
    Priority,
    LeastUsed,
    RoundRobin,
}

impl Strategy {
    fn label(self) -> &'static str {
        t(match self {
            Self::Balanced => "route.balanced",
            Self::SmartReset => "route.reset",
            Self::Pace => "route.pace",
            Self::Priority => "route.priority",
            Self::LeastUsed => "route.least",
            Self::RoundRobin => "route.rotate",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroupRule {
    strategy: Strategy,
    mode: SwitchMode,
    threshold: u8,
    muted: bool,
}

impl AppSettings {
    fn rule(&self, id: Uuid) -> Option<&GroupRule> {
        self.quota_policy.rules.get(self.groups.get(&id)?)
    }

    pub fn threshold(&self, id: Uuid) -> f32 {
        self.rule(id).map_or(self.low_quota_threshold_percent, |r| {
            r.threshold.clamp(1, 95)
        }) as f32
    }

    pub(super) fn muted(&self, id: Uuid) -> bool {
        self.rule(id).is_some_and(|rule| rule.muted)
    }

    pub fn switch_mode(&self, id: Uuid) -> SwitchMode {
        if self.quota_policy.manual_only.contains(&id) {
            return SwitchMode::Manual;
        }
        self.rule(id)
            .map_or(self.quota_policy.mode, |rule| rule.mode)
    }

    fn strategy(&self, id: Uuid) -> Strategy {
        self.rule(id)
            .map_or(self.quota_policy.strategy, |rule| rule.strategy)
    }
}

fn selection_ui(ui: &mut egui::Ui, mode: &mut SwitchMode, strategy: &mut Strategy) {
    ui.horizontal_wrapped(|ui| {
        for (value, label) in [
            (SwitchMode::Manual, t("scheduler.manual")),
            (SwitchMode::Suggest, t("scheduler.suggest")),
            (SwitchMode::Confirm, t("scheduler.confirm")),
            (SwitchMode::Automatic, t("scheduler.automatic")),
        ] {
            crate::ui_theme::segment(ui, mode, value, label);
        }
    });
    if *mode != SwitchMode::Manual {
        ui.add_space(4.0);
        crate::ui_theme::combo("strategy")
            .selected_text(strategy.label())
            .show_ui(ui, |ui| {
                use Strategy::*;
                for item in [Balanced, SmartReset, Pace, Priority, LeastUsed, RoundRobin] {
                    ui.selectable_value(strategy, item, item.label());
                }
            });
    }
}

pub fn settings_ui(ui: &mut egui::Ui, settings: &mut AppSettings, profiles: &[Profile]) {
    let policy = &mut settings.quota_policy;
    let adaptive_hint = policy.adaptive.then(|| t("scheduler.adaptive_help"));
    crate::ui_theme::toggle_row(
        ui,
        &mut policy.adaptive,
        t("scheduler.adaptive"),
        adaptive_hint,
    );
    ui.add_space(6.0);
    crate::ui_theme::setting_row(
        ui,
        t("scheduler.switch"),
        Some(t("scheduler.threshold_help")),
        |ui| {
            ui.vertical(|ui| {
                selection_ui(ui, &mut policy.mode, &mut policy.strategy);
            });
        },
    );
    ui.add_space(6.0);
    crate::ui_theme::toggle_row(ui, &mut policy.same_group, t("scheduler.same_group"), None);
    if settings.privacy {
        let p = crate::ui_theme::palette(ui);
        ui.label(
            egui::RichText::new(t("scheduler.private"))
                .size(12.0)
                .color(p.text_muted),
        );
        return;
    }
    let oauth = profiles.iter().filter(|p| p.info.auth_kind == "oauth");
    let groups: BTreeSet<_> = oauth
        .clone()
        .filter_map(|p| settings.groups.get(&p.id))
        .collect();
    if !groups.is_empty() {
        ui.add_space(6.0);
        ui.scope(|ui| {
            crate::ui_theme::section(
                ui,
                "route.groups",
                t("route.groups"),
                &crate::numbers::integer(groups.len()),
                false,
                |ui| {
                    for name in groups {
                        group_controls(ui, policy, name, settings.low_quota_threshold_percent);
                    }
                },
            );
        });
    }
    let auto = policy.mode == SwitchMode::Automatic
        || policy
            .rules
            .values()
            .any(|r| r.mode == SwitchMode::Automatic);
    if auto {
        ui.add_space(4.0);
        crate::ui_theme::notice_actions(
            ui,
            crate::ui_theme::Tone::Info,
            t("scheduler.optin"),
            None,
            None,
        );
    }
    ui.add_space(6.0);
    ui.scope(|ui| {
        crate::ui_theme::section(
            ui,
            "order",
            t("route.order"),
            &crate::numbers::integer(oauth.clone().count()),
            auto,
            |ui| {
                ui.label(t("route.order_hint"));
                for profile in oauth {
                    profile_controls(ui, policy, profile, auto);
                }
            },
        );
    });
}

#[derive(Default)]
pub(crate) struct Evaluation {
    pub suggestion: Option<Suggestion>,
    best: Option<Suggestion>,
    pub reason: &'static str,
    rows: Vec<(Uuid, &'static str)>,
}

fn fresh<'a>(
    p: &Profile,
    quotas: &'a QuotaCache,
    now: DateTime<Utc>,
) -> Result<(Vec<&'a QuotaWindow>, bool), &'static str> {
    if crate::discovery::expiry(&p.info).is_some_and(|at| at <= now) {
        return Err("desk.expired");
    }
    let entry = quotas.get(p.provider, p.id).ok_or("route.unknown")?;
    if let QuotaState::Message(s) = &entry.error.as_ref().unwrap_or(&entry.report).state
        && crate::i18n::matches("quota.mod.expired", s)
    {
        return Err("desk.expired");
    }
    usable_windows(entry, now).ok_or("route.stale")
}

fn rank(
    strategy: Strategy,
    windows: &[&QuotaWindow],
    average: f32,
    now: DateTime<Utc>,
    priority: u8,
    offset: usize,
) -> f64 {
    let enabled = windows.iter();
    match strategy {
        Strategy::Balanced => 0.,
        Strategy::SmartReset => {
            // A short rolling window must not outrank an expiring weekly allowance.
            let weekly = enabled
                .clone()
                .any(|w| w.kind() == crate::quota::WindowKind::Weekly);
            enabled
                .filter(|w| !weekly || w.kind() == crate::quota::WindowKind::Weekly)
                .filter_map(|w| w.reset_at)
                .min()
                .map_or(f64::NEG_INFINITY, |at| -(at - now).num_seconds() as f64)
        }
        Strategy::Pace => enabled
            .filter(|w| w.kind() == crate::quota::WindowKind::Weekly)
            .filter_map(|w| {
                Some(
                    f64::from(w.remaining_percent) * 3600.
                        / (w.reset_at? - now).num_seconds().max(1) as f64,
                )
            })
            .reduce(f64::min)
            .unwrap_or(f64::NEG_INFINITY),
        Strategy::Priority => -f64::from(priority),
        Strategy::LeastUsed => f64::from(average),
        Strategy::RoundRobin => -(offset as f64),
    }
}

pub(super) fn evaluate(
    profiles: &[Profile],
    quotas: &QuotaCache,
    active: Uuid,
    settings: &AppSettings,
    now: DateTime<Utc>,
) -> Evaluation {
    let policy = &settings.quota_policy;
    let mode = settings.switch_mode(active);
    let automatic = mode == SwitchMode::Automatic;
    let stop = |reason| Evaluation {
        reason,
        ..Default::default()
    };
    if mode == SwitchMode::Manual {
        return stop("scheduler.manual");
    }
    if settings.archived.contains(&active) || (automatic && !policy.allowed.contains(&active)) {
        return stop("route.denied");
    }
    let Some(index) = profiles
        .iter()
        .position(|p| p.id == active && p.info.auth_kind == "oauth")
    else {
        return stop("route.no_active");
    };
    let current = &profiles[index];
    let pid = current.provider;
    if automatic && pid == ProviderId::Agy {
        return stop("route.active_only");
    }
    let (source, reached) = match fresh(current, quotas, now) {
        Ok(value) => value,
        Err(reason) => return stop(reason),
    };
    let threshold = settings.threshold(active);
    let remaining = source
        .iter()
        .map(|w| w.remaining_percent)
        .reduce(f32::min)
        .unwrap();
    let mut result = Evaluation::default();
    let mut best = None;
    for (i, p) in profiles.iter().enumerate() {
        let id = p.id;
        if p.provider != pid
            || id == active
            || p.info.auth_kind != "oauth"
            || settings.archived.contains(&id)
        {
            continue;
        }
        let eligibility = || {
            if policy.same_group && settings.groups.get(&id) != settings.groups.get(&active) {
                return Err("route.group");
            }
            if settings.switch_mode(id) == SwitchMode::Manual {
                return Err("scheduler.manual");
            }
            if automatic && !policy.allowed.contains(&id) {
                return Err("route.denied");
            }
            let (windows, exhausted) = fresh(p, quotas, now)?;
            if exhausted {
                return Err("route.empty");
            }
            if source.iter().any(|w| {
                !windows.iter().any(|other| {
                    w.group == other.group
                        && w.kind() == other.kind()
                        && (w.kind() != crate::quota::WindowKind::Other
                            || crate::i18n::relocalize(&other.label)
                                == crate::i18n::relocalize(&w.label))
                })
            }) {
                return Err("route.incompatible");
            }
            let mut minimum = 100_f32;
            let mut total = 0.;
            let mut n = 0;
            for window in windows.iter() {
                minimum = minimum.min(window.remaining_percent);
                total += window.remaining_percent;
                n += 1;
            }
            if minimum <= threshold.max(settings.threshold(id)) {
                return Err("route.low");
            }
            let average = total / n as f32;
            let priority = policy.priorities.get(&id).copied().unwrap_or(50);
            let score = rank(
                settings.strategy(active),
                &windows,
                average,
                now,
                priority,
                (i + profiles.len() - index) % profiles.len(),
            );
            Ok((score, minimum, average))
        };
        match eligibility() {
            Err(reason) => result.rows.push((id, reason)),
            Ok(score) => {
                result.rows.push((id, "route.eligible"));
                if best.is_none_or(|prev| score >= prev) {
                    best = Some(score);
                    result.best = Some(Suggestion {
                        from: active,
                        to: id,
                        remaining,
                        minimum: score.1,
                    });
                }
            }
        }
    }
    result.reason = if !reached && remaining >= threshold {
        "route.healthy"
    } else if result.best.is_none() {
        "route.no_match"
    } else {
        result.suggestion = result.best;
        "route.recommend"
    };
    result
}

#[derive(Clone, Debug)]
pub(super) struct Record {
    at: DateTime<Utc>,
    pid: ProviderId,
    from: Option<Uuid>,
    to: Option<Uuid>,
    strategy: Strategy,
    reason: &'static str,
}

impl AppCore {
    pub fn record_decision(&mut self, pid: ProviderId, to: Option<Uuid>, reason: &'static str) {
        let from = self.displayed_active_id(pid);
        let strategy = from.map_or(self.settings.quota_policy.strategy, |id| {
            self.settings.strategy(id)
        });
        let decisions = &mut self.scheduler.decisions;
        decisions.push_front(Record {
            at: Utc::now(),
            pid,
            from,
            to,
            strategy,
            reason,
        });
        decisions.truncate(80);
    }

    pub fn decision(&self, pid: ProviderId, now: DateTime<Utc>) -> Evaluation {
        let Some(id) = self.displayed_active_id(pid) else {
            return Evaluation {
                reason: "route.no_active",
                ..Default::default()
            };
        };
        evaluate(self.vault.profiles(), &self.quotas, id, &self.settings, now)
    }
}

#[derive(Serialize)]
pub struct Pool {
    pub ready: String,
    summary: String,
    averages: Vec<String>,
    resets: Vec<String>,
    decision: String,
    accounts: Vec<String>,
    history: Vec<String>,
    candidate: Option<Uuid>,
}

impl Pool {
    pub fn show(&self, ui: &mut egui::Ui) {
        crate::ui_theme::key_value(ui, t("route.pool"), &self.summary);
        if let Some(reset) = self.resets.first() {
            crate::ui_theme::key_value(ui, t("route.next"), reset);
        }
        crate::ui_theme::section(
            ui,
            t("route.preview"),
            t("route.preview"),
            "",
            false,
            |ui| {
                ui.label(crate::ui_theme::semibold(&self.decision));
                for (heading, lines) in [
                    ("", &self.accounts),
                    (t("route.average"), &self.averages),
                    (t("route.upcoming"), &self.resets),
                    (t("route.history"), &self.history),
                ] {
                    if !lines.is_empty() && !heading.is_empty() {
                        ui.label(crate::ui_theme::semibold(heading));
                    }
                    for line in lines {
                        let (label, value) = line.split_once(" · ").unwrap_or((heading, line));
                        crate::ui_theme::key_value(ui, label, value);
                    }
                }
            },
        );
    }
}

pub fn pool(core: &AppCore, pid: ProviderId) -> Option<Pool> {
    let now = Utc::now();
    let s = &core.settings;
    let active = core.displayed_active_id(pid);
    let profiles = core.vault.profiles();
    let decision = core.decision(pid, now);
    let labels: HashMap<_, _> = profiles
        .iter()
        .filter(|p| p.provider == pid && !s.archived.contains(&p.id))
        .map(|p| {
            (
                p.id,
                crate::logs::mask_secrets(&cockpit::name(p, s.privacy)),
            )
        })
        .collect();
    let label = |id: &Uuid| {
        labels
            .get(id)
            .cloned()
            .unwrap_or_else(|| cockpit::alias(*id))
    };
    let reasons: HashMap<_, _> = decision.rows.into_iter().collect();
    let mut counts = BTreeMap::<_, usize>::new();
    let mut averages = BTreeMap::<_, (f32, usize)>::new();
    let mut resets = Vec::new();
    let mut accounts = Vec::new();
    for p in profiles
        .iter()
        .filter(|p| labels.contains_key(&p.id) && p.info.auth_kind == "oauth")
    {
        let name = label(&p.id);
        let mut values = Vec::new();
        let status = match fresh(p, &core.quotas, now) {
            Err(reason) => reason,
            Ok((windows, exhausted)) => {
                let entry = core.quotas.get(pid, p.id);
                let plan = crate::logs::mask_secrets(cockpit::plan_label(p, entry));
                let mut minimum = 100_f32;
                for w in windows.iter() {
                    minimum = minimum.min(w.remaining_percent);
                    let label = crate::i18n::relocalize(&w.label);
                    let key = crate::logs::mask_secrets(&match &w.group {
                        Some(group) => format!("{group} · {label}"),
                        None => label,
                    });
                    values.push(format!("{key} {:.0}%", w.remaining_percent));
                    if let Some(estimate) = entry.and_then(|e| e.history.estimate(w, now)) {
                        values.push(estimate);
                    }
                    if plan != t("ep.no_tier") {
                        let slot = averages.entry((plan.clone(), key.clone())).or_default();
                        slot.0 += w.remaining_percent;
                        slot.1 += 1;
                    }
                    if let Some(at) = w.reset_at {
                        resets.push((at, format!("{name} · {key}")));
                    }
                }
                if exhausted || minimum == 0. {
                    "route.empty"
                } else if minimum < s.threshold(p.id) {
                    "desk.low"
                } else {
                    "route.ready"
                }
            }
        };
        *counts.entry(status).or_default() += 1;
        let reason = if active == Some(p.id) {
            "route.active"
        } else if decision.best.is_some_and(|b| b.to == p.id) {
            "route.best"
        } else {
            reasons.get(&p.id).copied().unwrap_or(status)
        };
        if s.strategy(active.unwrap_or(p.id)) == Strategy::Priority {
            values.push(format!(
                "#{}",
                s.quota_policy.priorities.get(&p.id).unwrap_or(&50)
            ));
        }
        if status != reason && status != "route.ready" {
            values.push(t(status).to_owned());
        }
        values.push(t(reason).to_owned());
        accounts.push(format!("{name} · {}", values.join(" · ")));
    }
    if accounts.is_empty() {
        return None;
    }
    let ready = counts.get("route.ready").map(ToString::to_string).unwrap_or_default();
    let summary = counts
        .into_iter()
        .map(|(k, n)| format!("{} {}", crate::numbers::integer(n), t(k)))
        .collect::<Vec<_>>()
        .join(" · ");
    let averages = averages
        .into_iter()
        .filter(|(_, (_, n))| *n > 1)
        .map(|((plan, key), (sum, n))| format!("{plan} · {key} {:.0}% ({})", sum / n as f32, crate::numbers::integer(n)))
        .collect();
    resets.sort();
    let resets = resets
        .into_iter()
        .take(8)
        .map(|(at, name)| {
            format!(
                "{} · {name}",
                at.with_timezone(&Local).format("%d/%m %H:%M")
            )
        })
        .collect();
    let strategy = active.map_or(s.quota_policy.strategy, |id| s.strategy(id));
    let mut description = format!("{} · {}", strategy.label(), t(decision.reason));
    if let Some(id) = active {
        if s.rule(id).is_some() {
            description.push_str(&format!(" · {}", t("route.override")));
        }
        description.push_str(&format!(
            " · {} {:.0}%",
            t("route.threshold"),
            s.threshold(id)
        ));
    }
    if pid == ProviderId::Agy && decision.reason != "route.active_only" {
        description.push_str(&format!(" · {}", t("route.active_only")));
    }
    if let Some(at) = core.scheduler.blocked_until(pid, &core.quotas, now) {
        description.push_str(&format!(
            " · {} {}",
            t("route.pause"),
            at.with_timezone(&Local).format("%H:%M")
        ));
    } else if core.scheduler.busy(pid) {
        description.push_str(&format!(" · {}", t("route.checking")));
    }
    let history = core
        .scheduler
        .decisions
        .iter()
        .filter(|r| r.pid == pid)
        .take(12)
        .map(|r| {
            let from = r.from.as_ref().map(label).unwrap_or_default();
            let to =
                r.to.as_ref()
                    .map(|id| format!(" → {}", label(id)))
                    .unwrap_or_default();
            format!(
                "{} · {from}{to} · {} · {}",
                r.at.with_timezone(&Local).format("%d/%m %H:%M:%S"),
                r.strategy.label(),
                t(r.reason)
            )
        })
        .collect();
    Some(Pool {
        ready,
        summary,
        averages,
        resets,
        decision: description,
        accounts,
        history,
        candidate: decision.suggestion.map(|item| item.to),
    })
}

fn group_controls(ui: &mut egui::Ui, policy: &mut super::Policy, name: &String, threshold: u8) {
    ui.push_id(name, |ui| {
        let mut enabled = policy.rules.contains_key(name);
        if crate::ui_theme::check(ui, &mut enabled, name.as_str()).changed() {
            if enabled {
                policy.rules.insert(
                    name.clone(),
                    GroupRule {
                        strategy: policy.strategy,
                        mode: policy.mode,
                        threshold,
                        muted: false,
                    },
                );
            } else {
                policy.rules.remove(name);
            }
        }
        if let Some(rule) = policy.rules.get_mut(name) {
            selection_ui(ui, &mut rule.mode, &mut rule.strategy);
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::Slider::new(&mut rule.threshold, 1..=95)
                        .suffix("%")
                        .text(t("desk.low")),
                );
                crate::ui_theme::check(ui, &mut rule.muted, t("route.mute"));
            });
        }
    });
}
fn profile_controls(ui: &mut egui::Ui, policy: &mut super::Policy, profile: &Profile, auto: bool) {
    ui.push_id(profile.id, |ui| {
        crate::ui_theme::key_value(ui, profile.provider.display_name(), profile.display_name());
        let id = profile.id;
        crate::ui_theme::setting_row(ui, t("route.rank"), Some(t("route.rank_hint")), |ui| {
            let mut priority = policy.priorities.get(&id).copied().unwrap_or(50);
            if ui.add(egui::DragValue::new(&mut priority).range(1..=99)).changed() {
                policy.priorities.insert(id, priority);
            }
        });
        let mut manual = policy.manual_only.contains(&id);
        if crate::ui_theme::toggle_row(ui, &mut manual, t("route.manual_only"), Some(t("route.manual_hint"))).changed() {
            if manual {
                policy.manual_only.insert(id);
                policy.allowed.remove(&id);
            } else {
                policy.manual_only.remove(&id);
            }
        }
        if auto && profile.provider != ProviderId::Agy && !manual {
            let mut selected = policy.allowed.contains(&id);
            if crate::ui_theme::check(ui, &mut selected, t("scheduler.automatic")).changed() {
                if selected {
                    policy.allowed.insert(id);
                } else {
                    policy.allowed.remove(&id);
                }
            }
        }
    });
}
pub fn account_rules(ui: &mut egui::Ui, settings: &mut AppSettings, profile: &Profile) {
    let policy = &mut settings.quota_policy;
    if let Some(group) = settings.groups.get(&profile.id) {
        ui.small(t("route.groups"));
        group_controls(ui, policy, group, settings.low_quota_threshold_percent);
    } else {
        ui.label(t("seven.group_hint"));
    }
    let auto = policy.mode == SwitchMode::Automatic
        || policy
            .rules
            .values()
            .any(|r| r.mode == SwitchMode::Automatic);
    profile_controls(ui, policy, profile, auto);
}
