use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Scope {
    #[default]
    All,
    Endpoints,
    Account(Uuid),
    Group(String),
    Project(String),
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Window {
    Day,
    Week,
    #[default]
    Month,
    Subscription,
}
impl Window {
    fn title(self) -> &'static str {
        translate(match self {
            Self::Day => "stats.day",
            Self::Week => "stats.week",
            Self::Month => "stats.month",
            Self::Subscription => "stats.subscription",
        })
    }
    fn start(self, today: NaiveDate) -> (NaiveDate, u32) {
        match self {
            Self::Day => (today, 1),
            Self::Week => (today.week(chrono::Weekday::Mon).first_day(), 7),
            _ => {
                let first = today.with_day(1).unwrap();
                let next = first + chrono::Months::new(1);
                (first, (next - first).num_days() as u32)
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Rule {
    scope: Scope,
    period: Window,
    amount: f64,
    warn: u8,
    notify: bool,
}
impl Default for Rule {
    fn default() -> Self {
        Self { scope: Scope::All, period: Window::Month, amount: 100., warn: 80, notify: true }
    }
}
impl Rule {
    fn valid(&self) -> bool {
        (0.01..=1e9).contains(&self.amount)
            && (1..=100).contains(&self.warn)
            && (self.period != Window::Subscription || matches!(self.scope, Scope::Account(_)))
    }
}

#[derive(Default)]
struct Spend {
    known: f64,
    missing: bool,
    metered: bool,
}
#[derive(Serialize)]
struct Status {
    name: String,
    period: Window,
    start: NaiveDate,
    amount: f64,
    known: f64,
    incomplete: bool,
    projected: Option<f64>,
    level: u8,
    spike: bool,
}

impl Rule {
    fn status(&self, today: NaiveDate, name: String, days: &BTreeMap<NaiveDate, Spend>, skipped: bool) -> Status {
        let (start, length) = self.period.start(today);
        let mut known = 0.;
        let mut incomplete = skipped || !days.range(start..=today).any(|(_, d)| d.metered);
        for day in days.range(start..=today).map(|(_, d)| d) {
            known += day.known;
            incomplete |= day.missing;
        }
        let elapsed = (today - start).num_days() + 1;
        let projected = (!incomplete && length > 1).then_some(known * length as f64 / elapsed as f64);
        let mut week = 0.;
        let mut active = 0;
        let mut complete = !skipped;
        for d in days.range((today - Duration::days(7))..today).map(|(_, d)| d) {
            complete &= !d.missing;
            week += d.known;
            if d.known > 0. {
                active += 1;
            }
        }
        let spike = active >= 3
            && complete
            && days.get(&today).is_some_and(|d| !d.missing && d.known > 2. * week / active as f64);
        let level = if self.period == Window::Subscription {
            0
        } else {
            [50, self.warn, 100]
                .into_iter()
                .filter(|&limit| known >= self.amount * f64::from(limit) / 100.)
                .max()
                .unwrap_or(0)
        };
        Status {
            name,
            period: self.period,
            start,
            amount: self.amount,
            known,
            incomplete,
            projected,
            level,
            spike,
        }
    }
}

#[derive(Default)]
pub(super) struct Budgets {
    revision: Uuid,
    path: PathBuf,
    rules: Vec<Rule>,
    results: Vec<Status>,
    options: Vec<(Scope, String)>,
    draft: Rule,
    invalid: bool,
    save_error: bool,
    pub(super) dirty: bool,
    pub(super) rates: Vec<Rate>,
}

impl Budgets {
    pub(super) fn load(root: &Path) -> Self {
        let path = root.join("stats_budgets.json");
        let mut out = Self { path, dirty: true, ..Default::default() };
        match fsutil::read(&out.path).and_then(|bytes| {
            Ok(bytes.map(|v| serde_json::from_slice::<Vec<Rule>>(&v)).transpose()?.unwrap_or_default())
        }) {
            Ok(rules) if rules.iter().all(Rule::valid) => out.rules = rules,
            _ => out.invalid = true,
        }
        out
    }
    fn label(&self, scope: &Scope) -> String {
        self.options
            .iter()
            .find(|(s, _)| s == scope)
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| translate("stats.unknown").into())
    }
    pub(super) fn update(&mut self, data: &Data, pricing: &Pricing, core: &AppCore) -> bool {
        self.dirty = false;
        self.rates.clone_from(&core.settings.prices);
        let old = std::mem::take(&mut self.options);
        self.options = vec![
            (Scope::All, translate("stats.equivalent").into()),
            (Scope::Endpoints, translate("stats.endpoints").into()),
        ];
        let mut endpoints = HashSet::new();
        for p in core.vault.profiles() {
            let endpoint = p.info.auth_kind == "endpoint";
            if endpoint {
                endpoints.insert(p.id);
            }
            self.options.push((
                Scope::Account(p.id),
                format!(
                    "{} · {} · {}{}",
                    p.provider.display_name(),
                    p.name,
                    &p.id.to_string()[..8],
                    if endpoint { " · API" } else { "" }
                ),
            ));
        }
        for group in core.settings.groups.values().collect::<BTreeSet<_>>() {
            self.options
                .push((Scope::Group(group.clone()), format!("{} · {group}", translate("stats.account_group"))));
        }
        for project in &data.choices[3] {
            if !crate::i18n::matches("stats.unknown", project) {
                self.options.push((
                    Scope::Project(project.clone()),
                    format!("{} · {project}", translate("stats.project")),
                ));
            }
        }
        if self.options != old {
            self.revision = Uuid::new_v4();
        }
        if self.rules.is_empty() {
            self.results.clear();
            return false;
        }
        let today = Local::now().date_naive();
        let start = today.with_day(1).unwrap().min(today - Duration::days(7));
        let mut totals: HashMap<_, BTreeMap<_, Spend>> =
            self.rules.iter().map(|r| (&r.scope, BTreeMap::new())).collect();
        for row in &data.rows {
            let date = row.time.date_naive();
            if !(start..=today).contains(&date) {
                continue;
            }
            let cost = pricing.price(&self.rates, &row.key[2], row.n);
            let mut add = |scope: &Scope| {
                if let Some(days) = totals.get_mut(scope) {
                    let d = days.entry(date).or_default();
                    d.metered |= row.n.tokens() > 0;
                    if let Some(amount) = cost.filter(|_| row.n.tokens() > 0) {
                        d.known += amount;
                    } else if row.n.tokens() > 0 || row.key[0] == ProviderId::Agy.display_name() {
                        d.missing = true;
                    }
                }
            };
            add(&Scope::All);
            add(&Scope::Project(row.key[3].clone()));
            if let Some(id) = data.ids.get(&row.key[1]) {
                add(&Scope::Account(*id));
                if endpoints.contains(id) {
                    add(&Scope::Endpoints);
                }
                if let Some(group) = core.settings.groups.get(id) {
                    add(&Scope::Group(group.clone()));
                }
            }
        }
        let mut alert = false;
        let next = self
            .rules
            .iter()
            .enumerate()
            .map(|(i, rule)| {
                let result = rule.status(today, self.label(&rule.scope), &totals[&rule.scope], data.skipped > 0);
                let prev = self.results.get(i);
                if rule.notify
                    && ((result.level > 0
                        && prev.is_none_or(|s| s.start != result.start || s.level < result.level))
                        || (result.spike && prev.is_none_or(|s| !s.spike)))
                {
                    alert = true;
                }
                result
            })
            .collect();
        self.results = next;
        alert
    }
    pub(super) fn remote(&self, privacy: bool) -> Value {
        if privacy || self.dirty {
            return Value::Null;
        }
        Value::Array(
            self.results
                .iter()
                .map(|s| {
                    let mut item = serde_json::json!(s);
                    item["name"] = crate::logs::mask_secrets(&s.name).into();
                    item
                })
                .collect(),
        )
    }
    fn save(&mut self, rule: Rule, remove: bool) -> Result<(), &'static str> {
        if self.invalid || !rule.valid() {
            return Err("invalid budget");
        }
        let mut rules = self.rules.clone();
        let changed =
            rules.iter().position(|r| r.scope == rule.scope && r.period == rule.period).unwrap_or(rules.len());
        if remove {
            if changed == rules.len() {
                return Err("budget not found");
            }
            rules.remove(changed);
        } else if changed == rules.len() {
            rules.push(rule);
        } else {
            rules[changed] = rule;
        }
        self.save_error = serde_json::to_vec_pretty(&rules)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| fsutil::atomic_write(&self.path, &bytes))
            .is_err();
        if self.save_error {
            return Err("budget save failed");
        }
        self.revision = Uuid::new_v4();
        if remove && changed < self.results.len() {
            self.results.remove(changed);
        }
        self.rules = rules;
        self.dirty = true;
        Ok(())
    }
    pub(super) fn show(&mut self, ui: &mut Ui, data: &Data, privacy: bool) {
        if privacy {
            ui.label(translate("stats.private"));
            return;
        }
        if self.invalid {
            ui.colored_label(ui.visuals().error_fg_color, translate("stats.budget_invalid"));
            return;
        }
        ui.small(translate("stats.budget_hint"));
        if self.options.is_empty() {
            crate::ui_theme::loading_state(ui);
            return;
        }
        let mut change = None;
        ui.horizontal_wrapped(|ui| {
            crate::ui_theme::combo("scope")
                .width(250.)
                .truncate()
                .selected_text(self.label(&self.draft.scope))
                .show_ui(ui, |ui| {
                    for (scope, label) in &self.options {
                        ui.selectable_value(&mut self.draft.scope, scope.clone(), label);
                    }
                });
            if !matches!(self.draft.scope, Scope::Account(_)) && self.draft.period == Window::Subscription {
                self.draft.period = Window::Month;
            }
            crate::ui_theme::combo("budget-span").selected_text(self.draft.period.title()).show_ui(
                ui,
                |ui| {
                    for window in [Window::Day, Window::Week, Window::Month, Window::Subscription] {
                        if window != Window::Subscription || matches!(self.draft.scope, Scope::Account(_)) {
                            ui.selectable_value(&mut self.draft.period, window, window.title());
                        }
                    }
                },
            );
            ui.add(egui::DragValue::new(&mut self.draft.amount).range(0.01..=1e9).fixed_decimals(2).prefix("$"));
            if self.draft.period != Window::Subscription {
                ui.label(translate("stats.threshold"));
                ui.add(egui::DragValue::new(&mut self.draft.warn).range(1..=100).suffix("%"));
            }
            crate::ui_theme::check(ui, &mut self.draft.notify, translate("stats.alert"));
            if crate::ui_theme::button(ui, translate("ui.save")).clicked() && self.draft.valid() {
                change = Some((self.draft.clone(), false));
            }
        });
        if self.save_error {
            ui.colored_label(ui.visuals().error_fg_color, translate("stats.budget_save_error"));
        }
        if data.skipped > 0 {
            ui.small(translate("stats.incomplete"));
        }
        for (i, s) in self.results.iter().enumerate() {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.link(&s.name).clicked() {
                    self.draft = self.rules[i].clone();
                }
                ui.label(crate::ui_theme::semibold(s.period.title()));
                ui.small(s.start.to_string());
                if ui.add(crate::ui_theme::danger_button(ui,translate("ui.delete"))).clicked() {
                    change = Some((self.rules[i].clone(), true));
                }
            });
            let ratio = s.known / s.amount;
            if s.period == Window::Subscription {
                ui.label(crate::ui_theme::mono(tr!(
                    "stats.fee",
                    fee = decimal(s.amount, 2),
                    value = decimal(s.known, 4),
                    ratio = if s.incomplete { "—".into() } else { format!("{}×", decimal(ratio, 2)) }
                )));
            } else {
                ui.add(egui::ProgressBar::new(ratio.min(1.) as f32).text(format!(
                    "${} / ${}  ·  {:.1}%",
                    decimal(s.known, 4),
                    decimal(s.amount, 2),
                    ratio * 100.
                )));
            }
            ui.horizontal_wrapped(|ui| {
                if s.level > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("{} ≥ {}%", translate("stats.budgets"), s.level),
                    );
                }
                if s.spike {
                    ui.colored_label(ui.visuals().warn_fg_color, translate("stats.spike"));
                }
                if s.incomplete {
                    ui.small(translate("stats.incomplete"));
                }
                if let Some(projected) = s.projected {
                    ui.label(crate::ui_theme::mono(tr!("stats.projection", cost = decimal(projected, 2))).small());
                }
            });
        }
        if let Some((rule, remove)) = change {
            self.save_error = self.save(rule, remove).is_err();
        }
    }
}

impl Dashboard {
    pub(crate) fn budget_editor(&mut self, core: &AppCore, input: Option<Value>) -> Result<Value, &'static str> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Edit {
            revision: Uuid,
            scope: usize,
            period: Window,
            amount: f64,
            warn: u8,
            notify: bool,
            remove: bool,
        }
        let b = &mut self.budgets;
        if core.settings.privacy || b.invalid || b.dirty || b.options.is_empty() {
            return Err("budgets unavailable");
        }
        if let Some(value) = input {
            let edit: Edit = serde_json::from_value(value).map_err(|_| "invalid budget")?;
            if b.revision != edit.revision {
                return Err("budget list changed");
            }
            let scope = b.options.get(edit.scope).ok_or("invalid scope")?.0.clone();
            let rule =
                Rule { scope, period: edit.period, amount: edit.amount, warn: edit.warn, notify: edit.notify };
            b.save(rule, edit.remove)?;
            self.budget_alert |= b.update(&self.data, &self.pricing, core);
            self.remote_cached = None;
        }
        let scopes = b
            .options
            .iter()
            .map(|(scope, name)| {
                serde_json::json!({
                    "name": crate::logs::mask_secrets(name), "account": matches!(scope, Scope::Account(_))
                })
            })
            .collect::<Vec<_>>();
        let rules = b.rules.iter().filter_map(|r| {
            let i = b.options.iter().position(|(s,_)| *s == r.scope)?;
            Some(serde_json::json!({"scope": i, "period": r.period, "amount": r.amount, "warn": r.warn, "notify": r.notify}))
        }).collect::<Vec<_>>();
        Ok(serde_json::json!({"revision": b.revision, "scopes": scopes, "rules": rules}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar_windows_thresholds_and_activity_spikes() {
        let today = NaiveDate::from_ymd_opt(2024, 2, 4).unwrap();
        let mut days = BTreeMap::new();
        for i in 0..4 {
            days.insert(
                today - Duration::days(i),
                Spend { known: if i == 0 { 60. } else { 10. }, missing: false, metered: true },
            );
        }
        let mut rule = Rule::default();
        let result = rule.status(today, String::new(), &days, false);
        assert_eq!(result.level, 80);
        assert!(result.spike);
        assert_eq!(result.projected, Some(652.5));
        assert_eq!(Window::Week.start(today).0.to_string(), "2024-01-29");
        rule.period = Window::Day;
        assert_eq!(rule.status(today, String::new(), &days, false).level, 50);
        rule.period = Window::Subscription;
        assert!(!rule.valid());
        assert_eq!(rule.status(today, String::new(), &days, true).projected, None);
    }

    #[test]
    fn account_groups_costs_alerts_and_remote_privacy() {
        let dir = fsutil::TestDir::new();
        let mut core = AppCore::new(
            crate::AppPaths {
                vault_root: dir.0.join("vault"),
                codex_home: dir.0.join("codex"),
                claude_config: dir.0.join("claude"),
                gemini_dir: dir.0.join("gemini"),
                user_home: dir.0.clone(),
            },
            Ok(Default::default()),
        );
        let id = Uuid::new_v4();
        core.settings.groups.insert(id, "Private group".into());
        let mut b = Budgets::load(&dir.0);
        b.save(Rule { scope: Scope::Group("Private group".into()), amount: 1., ..Rule::default() }, false)
            .unwrap();
        let mut b = Budgets::load(&dir.0);
        let mut data = Data::default();
        data.ids.insert("acct".into(), id);
        let time = Local::now();
        let row = |name: &str, model: &str| Row {
            session: 1,
            time,
            key: ["Codex".into(), name.into(), model.into(), "private path".into()],
            n: Counts { read: 1_000_000, ..Default::default() },
        };
        data.rows.push(row("acct", "gpt-4o"));
        data.rows.push(row("other", "gpt-4o"));
        let report = Report::build(&data, &default_filter(), test_price, (time.date_naive(), time.date_naive()));
        assert_eq!(report.cache_savings(), Some(2.5));
        let pricing = Pricing::new(&dir.0);
        assert!(b.update(&data, &pricing, &core));
        assert!(!b.update(&data, &pricing, &core));
        assert!(b.remote(true).is_null());
        assert_eq!(b.remote(false)[0]["known"], 1.25);
        data.rows.push(row("acct", "unpriced"));
        b.update(&data, &pricing, &core);
        assert_eq!(b.remote(false)[0]["incomplete"], true);
        assert!(b.remote(false)[0]["projected"].is_null());
        let paths = SessionScanPaths {
            vault_root: dir.0.clone(),
            codex_home: dir.0.clone(),
            claude_config: dir.0.clone(),
            gemini_dir: dir.0.clone(),
        };
        let mut dash = Dashboard::new(paths, dir.0.clone(), egui::Context::default());
        dash.budgets.update(&data, &pricing, &core);
        let options = dash.budget_editor(&core, None).unwrap();
        let mut edit = serde_json::json!({"scope":0,"period":"month","revision":options["revision"],
            "amount":0,"warn":75,"notify":true,"remove":false});
        assert!(dash.budget_editor(&core, Some(edit.clone())).is_err());
        edit["amount"] = 12.5.into();
        let saved = dash.budget_editor(&core, Some(edit.clone())).unwrap();
        assert_eq!(saved["rules"][1]["amount"], 12.5);
        assert!(dash.budget_editor(&core, Some(edit.clone())).is_err());
        edit["revision"] = saved["revision"].clone();
        edit["remove"] = true.into();
        let removed = dash.budget_editor(&core, Some(edit)).unwrap();
        assert_eq!(removed["rules"].as_array().unwrap().len(), 1);
        core.settings.privacy = true;
        assert!(dash.budget_editor(&core, None).is_err());
        fs::write(&b.path, b"{").unwrap();
        assert!(Budgets::load(&dir.0).invalid);
    }
}
