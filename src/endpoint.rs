use super::*;
use serde_json::Value;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Auth {
    Bearer,
    Anthropic,
}

const CODEX_API: &str = "https://api.openai.com";

struct Target {
    url: String,
    key: Zeroizing<String>,
    auth: Auth,
    claude: bool,
}

fn models_url(base: &str, claude: bool) -> Option<String> {
    if base.contains(['@', '?', '#', '\\']) || base.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let uri = base.parse::<ureq::http::Uri>().ok()?;
    let host = uri.host()?;
    let local = host.eq_ignore_ascii_case("localhost")
        || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    match uri.scheme_str()? {
        "https" => {}
        "http" if local => {}
        _ => return None,
    }
    let root = base.trim_end_matches('/');
    let path = uri.path().trim_end_matches('/');
    let suffix = if path.ends_with("/models") {
        ""
    } else if path.is_empty() || (claude && !path.ends_with("/v1")) {
        "/v1/models"
    } else {
        "/models"
    };
    Some(format!("{root}{suffix}"))
}

pub(super) fn anthropic_key(base: &str) -> bool {
    base.parse::<ureq::http::Uri>()
        .ok()
        .is_some_and(|uri| uri.host().is_some_and(|host| host.eq_ignore_ascii_case("api.anthropic.com")))
}

impl Target {
    fn new(pid: ProviderId, base: &str, key: &str, auth: Auth) -> Option<Self> {
        let claude = pid == ProviderId::Claude;
        if pid == ProviderId::Agy || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        Some(Self { url: models_url(base, claude)?, key: Zeroizing::new(key.into()), auth, claude })
    }

    fn saved(snapshot: &Snapshot) -> Option<Self> {
        if let Snapshot::Codex(bytes) = snapshot {
            let data = providers::parse(bytes).ok()?;
            if data["auth_mode"] == "chatgpt" { return None; }
            return Self::new(ProviderId::Codex, CODEX_API,
                providers::token(&data["OPENAI_API_KEY"]).unwrap_or_default(), Auth::Bearer);
        }
        let Snapshot::Endpoint { provider, auth, config } = snapshot else { return None };

        match provider {
            ProviderId::Codex => {
                let data = auth.as_deref().map(providers::parse).transpose().ok()?.unwrap_or_default();
                let key = providers::token(&data["OPENAI_API_KEY"]).unwrap_or_default();
                let doc = config.parse::<toml_edit::DocumentMut>().ok()?;
                let base = providers::codex_endpoint_base(&doc)?;
                Self::new(*provider, base, key, Auth::Bearer)
            }
            ProviderId::Claude => {
                let env: Value = serde_json::from_str(config).ok()?;
                let base =
                    env.get("ANTHROPIC_BASE_URL").map_or(Some("https://api.anthropic.com"), Value::as_str)?;
                if let Some(k) = providers::token(&env["ANTHROPIC_AUTH_TOKEN"]) {
                    Self::new(*provider, base, k, Auth::Bearer)
                } else {
                    Self::new(
                        *provider,
                        base,
                        providers::token(&env["ANTHROPIC_API_KEY"]).unwrap_or_default(),
                        Auth::Anthropic,
                    )
                }
            }
            _ => None,
        }
    }

    fn get(&self, agent: &ureq::Agent, url: &str, timeout: Duration) -> Option<ureq::http::Response<ureq::Body>> {
        let mut get = agent.get(url).header("Accept", "application/json");
        if self.claude { get = get.header("anthropic-version", "2023-06-01"); }
        if !self.key.is_empty() {
            get = match self.auth {
                Auth::Bearer => get.header("Authorization", format!("Bearer {}", self.key.as_str())),
                Auth::Anthropic => get.header("x-api-key", self.key.as_str()),
            };
        }
        get.config().timeout_global(Some(timeout)).build().call().ok()
    }

    fn balance(&self, agent: &ureq::Agent) -> Option<Balance> {
        let base = self.url.strip_suffix("/models")?;
        let uri = self.url.parse::<ureq::http::Uri>().ok()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let read = |url: String| -> Option<Value> {
            let mut response = self.get(agent, &url, deadline.checked_duration_since(Instant::now())?)?;
            if !response.status().is_success() { return None; }
            let bytes = response.body_mut().with_config().limit(128 * 1024).read_to_vec().ok()?;
            let value: Value = serde_json::from_slice(&bytes).ok()?;
            if !value["error"].is_null() || value["success"] == false
                || value.get("code").is_some_and(|code| !matches!(code.as_u64(), Some(0 | 200))) {
                return None;
            }
            Some(value)
        };
        let v1 = if base.ends_with("/v1") { base.into() } else { format!("{base}/v1") };
        if let Some(balance) = read(format!("{v1}/usage")).as_ref().and_then(sub_usage) {
            return Some(balance);
        }
        if matches!(uri.host()?.trim_end_matches('.').to_ascii_lowercase().as_str(), "api.openai.com" | "api.anthropic.com") {
            return None;
        }
        let origin = format!("{}://{}", uri.scheme_str()?, uri.authority()?);
        if let Some(balance) = read(format!("{origin}/api/usage/token/")).as_ref().and_then(token_usage) {
            return Some(balance);
        }
        let billing = format!("{base}/dashboard/billing");
        let sub = read(format!("{billing}/subscription"))?;
        let limit = number(&sub["hard_limit_usd"])?;
        if limit == 100_000_000. { return Some(Balance::Unlimited); }
        let today = Utc::now().date_naive();
        let start = today.format("%Y-%m-01");
        let end = today.succ_opt()?;
        let usage = read(format!("{billing}/usage?start_date={start}&end_date={end}"))?;
        Balance::from_usage(limit, number(&usage["total_usage"])? / 100., Unit::Usd)
    }

    fn check(self, draft: bool) -> Report {
        let start = Instant::now();
        let agent = ureq::Agent::new_with_config(
            quota::http_config()
                .proxy(None)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(10)))
                .build(),
        );
        let Some(mut response) = self.get(&agent, &self.url, Duration::from_secs(10)) else {
            return Report { keyless: self.key.is_empty(), ..Report::error("ep.transport") };
        };
        let code = response.status().as_u16();
        let elapsed = start.elapsed().as_millis();
        let mut result = Report {
            http: Some((code, elapsed)),
            keyless: self.key.is_empty(),
            ..Report::error(match code {
                401 if self.key.is_empty() => "ep.required",
                401 => "ep.denied",
                403 => "ep.forbidden",
                404 | 405 => "ep.missing",
                429 => "ep.limited",
                300..=399 => "ep.redirect",
                500..=599 => "ep.server",
                _ => "ep.unknown",
            })
        };
        let success = response.status().is_success();
        if success {
            self.catalog(&mut response, &mut result);
        }
        drop(response);
        if !self.key.is_empty() && (success || matches!(code, 404 | 405)) {
            if !draft { result.balance = self.balance(&agent); }
            if result.balance.is_some() {
                result.message = "ep.accepted";
            } else if result.catalog_read {
                let mut get = agent.get(&self.url).header("Accept", "application/json");
                if self.claude { get = get.header("anthropic-version", "2023-06-01"); }
                result.message = match get.call().ok().map(|r| r.status().as_u16()) {
                    Some(401 | 403) => "ep.accepted",
                    Some(200) => "ep.public",
                    _ => "ep.unconfirmed",
                };
            }
        }
        result.time = Utc::now();
        result
    }

    fn catalog(&self, response: &mut ureq::http::Response<ureq::Body>, result: &mut Report) {
        let Some(data) = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_vec()
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return;
        };
        if !data["error"].is_null() {
            return;
        }
        let Some(models) = data.get("data").or_else(|| data.get("models")).and_then(Value::as_array) else {
            return;
        };
        for item in models {
            let Some(id) = item.get("id").or_else(|| item.get("name")).unwrap_or(item).as_str() else {
                continue;
            };
            if !id.is_empty()
                && id.len() <= 180
                && (self.key.is_empty() || !id.contains(self.key.as_str()))
                && id.bytes().all(|b| b.is_ascii_graphic())
            {
                result.models.push(id.to_owned());
            }
        }
        if !models.is_empty() && result.models.is_empty() {
            return;
        }
        result.models.sort_unstable();
        result.models.dedup();
        result.partial = data["has_more"] == true || data["nextPageToken"].is_string();
        result.catalog_read = true;
        result.message = if self.key.is_empty() { "ep.public" } else { "ep.accepted" };
    }
}

#[derive(Clone, Copy)]
enum Unit { Usd, EstimatedUsd, Quota, Period(&'static str) }

enum Balance {
    Unlimited,
    Amount { left: f64, limit: Option<f64>, unit: Unit },
}

impl Balance {
    fn from_usage(limit: f64, used: f64, unit: Unit) -> Option<Self> {
        (limit > 0.).then_some(Self::Amount { left: (limit - used).max(0.), limit: Some(limit), unit })
    }

    fn column(&self) -> String {
        match self {
            Self::Unlimited => "–".into(),
            _ => self.amount(),
        }
    }

    fn amount(&self) -> String {
        match *self {
            Self::Unlimited => t("ep.unlimited").into(),
            Self::Amount { left, unit, .. } => match unit {
                Unit::Quota => crate::numbers::decimal(left, 2),
                Unit::EstimatedUsd => format!("≈${}", crate::numbers::decimal(left, 2)),
                _ => format!("${}", crate::numbers::decimal(left, 2)),
            }
        }
    }

    fn label(&self) -> String {
        let mut amount = self.amount();
        if let Self::Amount { limit: Some(limit), unit, .. } = *self {
            let total = Self::Amount { left: limit, limit: None, unit };
            amount = format!("{amount} / {}", total.amount());
        }
        match self {
            Self::Amount { unit: Unit::EstimatedUsd, .. } => format!("{amount} ({})", t("ep.estimate")),
            Self::Amount { unit: Unit::Period(period), .. } => format!("{}: {amount}", t(period)),
            _ => amount,
        }
    }
}

fn number(v: &Value) -> Option<f64> {
    let n = v.as_f64().or_else(|| v.as_str()?.parse().ok())?;
    (0.0..=1e15).contains(&n).then_some(n)
}

fn sub_usage(v: &Value) -> Option<Balance> {
    let v = v.get("data").filter(|d| d.is_object()).unwrap_or(v);
    let q = &v["quota"];
    let unit = match v["unit"].as_str() {
        Some(u) if u.eq_ignore_ascii_case("usd") || u == "$" => Unit::Usd,
        _ => Unit::Quota,
    };
    let limit = number(&q["limit"]).or_else(|| number(&v["limit"]));
    if let Some(left) = number(&q["remaining"]).or_else(|| number(&v["remaining"])) {
        return Some(Balance::Amount { left, limit, unit });
    }
    if let (Some(limit), Some(used)) = (limit, number(&q["used"])) {
        return Balance::from_usage(limit, used, unit);
    }
    if let Some(left) = number(&v["balance"]) {
        return Some(Balance::Amount { left, limit: None, unit: if v["unit"].is_null() { Unit::Usd } else { unit } });
    }
    let sub = &v["subscription"];
    for (period, label) in [("daily","ep.daily"),("weekly","ep.weekly"),("monthly","ep.monthly")] {
        if let (Some(limit), Some(used)) = (number(&sub[format!("{period}_limit_usd")]), number(&sub[format!("{period}_usage_usd")]))
            && let Some(amount) = Balance::from_usage(limit, used, Unit::Period(label)) {
            return Some(amount);
        }
    }
    None
}

fn token_usage(v: &Value) -> Option<Balance> {
    if v["success"] != true && !matches!(v["code"].as_u64(), Some(0 | 200)) { return None; }
    let data = &v["data"];
    let granted = number(&data["total_granted"]);
    if data["unlimited_quota"] == true || granted == Some(100_000_000.) { return Some(Balance::Unlimited); }
    let limit = granted.map(|n| n / 500_000.);
    let unit = Unit::EstimatedUsd;
    if let Some(left) = number(&data["total_available"]) {
        return Some(Balance::Amount { left: left / 500_000., limit, unit });
    }
    Balance::from_usage(limit?, number(&data["total_used"])? / 500_000., unit)
}

struct Report {
    balance: Option<Balance>,
    keyless: bool,
    http: Option<(u16, u128)>,
    message: &'static str,
    models: Vec<String>,
    catalog_read: bool,
    partial: bool,
    time: DateTime<Utc>,
}
impl Report {
    fn badge(&self) -> (ui_theme::Tone, &'static str) {
        use ui_theme::Tone;
        match self.message {
            "ep.accepted" => (Tone::Success, t("ep.accepted")),
            "ep.denied" => (Tone::Danger, t("ep.denied")),
            "ep.transport" => (Tone::Danger, t("ep.transport")),
            "ep.public" => (Tone::Neutral, t("ep.public_short")),
            _ => (Tone::Warning, t("health.unknown")),
        }
    }

    fn summary(&self) -> String {
        let mut text = if self.keyless {
            format!("{} · {}", t("ep.no_key"), t(self.message))
        } else { t(self.message).to_owned() };
        if let Some((code, _)) = self.http {
            text.push_str(&format!(" · HTTP {code}"));
        }
        if !self.keyless {
            let balance = self.balance.as_ref().map_or_else(|| t("ep.no_balance").to_owned(), Balance::label);
            text.push_str(&format!(" · {balance}"));
        }
        format!("{text} · {}", format_local_short(self.time))
    }

    fn error(message: &'static str) -> Self {
        Self { balance: None, keyless:false, http: None, message, models: Vec::new(), catalog_read: false, partial: false, time: Utc::now() }
    }
}

#[derive(Default)]
pub(super) struct Check {
    samples: std::collections::VecDeque<Option<u128>>,
    pending: Option<Receiver<Report>>,
    result: Option<Report>,
    filter: String,
    hidden: bool,
    updated: Option<DateTime<Utc>>,
}
impl Check {
    #[cfg(test)]
    pub(super) fn fixture(p: &Profile) -> Self {
        Self {
            updated: Some(p.updated_at),
            result: Some(Report {
                balance: Balance::from_usage(50., 8., Unit::Usd),
                http: Some((200, 124)),
                catalog_read: true,
                models: vec!["demo-model".into()],
                ..Report::error("ep.accepted")
            }),
            ..Default::default()
        }
    }

    fn start(&mut self, target: Option<Target>, ctx: egui::Context) {
        if self.pending.is_some() { return; }
        let draft = self.updated.is_none();
        if draft {
            self.filter.clear();
            self.hidden = false;
            self.result = None;
        }
        let Some(target) = target else {
            self.result = Some(Report::error("ep.invalid"));
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(target.check(draft));
            ctx.request_repaint();
        });
    }

    pub(super) fn poll(&mut self) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(report) => {
                    if self.samples.len() == 12 { self.samples.pop_front(); }
                    self.samples.push_back(report.http.map(|(_, ms)| ms));
                    self.result = Some(report);
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => self.result = Some(Report::error("ep.transport")),
            }
            self.pending = None;
        }
    }

    fn status(&self, model: Option<&str>) -> Option<String> {
        let r = self.result.as_ref()?;
        let mut parts = vec![r.summary()];
        if let Some(model) = model.filter(|m| !m.is_empty())
            && r.catalog_read
        {
            if r.models.iter().any(|id| id == model) { parts.push(t("ep.found").into()); }
            else if !r.partial { parts.push(t("ep.not_found").into()); }
        }
        if self.samples.len() > 1 {
            let trend = self.samples.iter().map(|http| http.map(|ms| crate::numbers::integer(ms)).unwrap_or_else(|| "×".into())).collect::<Vec<_>>();
            let failures = self.samples.iter().rev().take_while(|http| http.is_none()).count();
            parts.push(format!("{}: {} ms · {}: {failures}", t("health.latency"), trend.join(" → "), t("health.failed")));
        }
        Some(parts.join(" · "))
    }

    fn show(&mut self, ui: &mut egui::Ui, model: &str, select: bool) -> Option<String> {
        if self.updated.is_none() { self.poll(); }
        if self.pending.is_some() { crate::ui_theme::loading_state(ui); }
        let report = self.result.as_ref()?;
        ui.horizontal_wrapped(|ui| {
            if crate::ui_theme::button(ui, t(if self.hidden { "ep.show" } else { "ep.hide" })).clicked() {
                self.hidden = !self.hidden;
            }
            if self.hidden {
                return;
            }
            if self.updated.is_some() { return; }
            if let Some((code, ms)) = report.http {
                ui.label(format!("{} · HTTP {code} · {} ms", t("ep.live"), crate::numbers::integer(ms)));
            }
            ui.label(crate::ui_theme::mono(format_local_short(report.time)).small());
        });
        if self.hidden {
            return None;
        }
        if self.updated.is_none() { ui.label(t(report.message)); }
        if !report.catalog_read {
            return None;
        }
        ui.label(crate::ui_theme::semibold(format!(
            "{}: {}{}",
            t("ep.models"),
            report.models.len(),
            if report.partial { " +" } else { "" }
        )));
        if !model.is_empty() {
            ui.label(if report.models.iter().any(|m| m == model) {
                t("ep.found")
            } else {
                t("ep.not_found")
            });
        }
        let mut choice = None;
        if !report.models.is_empty() {
            if !select { ui.label(t("ep.apply")); }
            let width = ui.available_width();
            ui.add(crate::ui_theme::input(ui, &mut self.filter).desired_width(width).hint_text(t("ep.search")));
            let q = self.filter.to_lowercase();
            egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(150.).show(ui, |ui| {
                for id in report.models.iter().filter(|m| m.to_lowercase().contains(&q)) {
                    ui.horizontal(|ui| {
                        if !select && crate::ui_theme::button(ui, t("ui.copy")).on_hover_text(t("ep.copy")).clicked() {
                            ui.ctx().copy_text(id.clone());
                        }
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            if ui.selectable_label(id == model, id)
                                .on_hover_text(t(if select { "ep.use" } else { "ep.apply" })).clicked() && id != model {
                                choice = Some(id.clone());
                            }
                        });
                    });
                }
            });
        }
        choice
    }

    pub(super) fn draft(
        &mut self,
        ui: &mut egui::Ui,
        pid: ProviderId,
        base: &str,
        key: &str,
        model: &mut String,
    ) {
        ui.small(t("ep.hint"));
        if ui.add_enabled(self.pending.is_none(), crate::ui_theme::button_widget(t("ep.check"))).clicked() {
            let auth =
                if pid == ProviderId::Claude && anthropic_key(base) { Auth::Anthropic } else { Auth::Bearer };
            self.start(Target::new(pid, base, key, auth), ui.ctx().clone());
        }
        if let Some(id) = self.show(ui, model, true) {
            *model = id;
        }
    }
}

impl App {
    pub(crate) fn health(&self, core: &AppCore, p: &Profile) -> Vec<String> {
        let mut lines = Vec::new();
        if matches!(p.info.auth_kind.as_str(), "endpoint" | "apikey") {
            if !core.settings.privacy && let Some(status) = self.endpoint_checks.get(&p.id)
                .filter(|c| c.updated == Some(p.updated_at)).and_then(|c| c.status(p.info.model.as_deref())) {
                lines.push(status);
            }
        } else {
            for (event, at) in Self::check_events(core, p) {
                lines.push(format!("{event}: {}", format_local_short(at)));
            }
        }
        if lines.is_empty() { lines.push(t("health.unknown").into()); }
        lines
    }

    pub(super) fn check_events(core: &AppCore, p: &Profile) -> Vec<(&'static str, DateTime<Utc>)> {
        let mut events = Vec::new();
        if let Some(at) = discovery::expiry(&p.info).filter(|at| *at <= Utc::now()) {
            events.push((t("quota.mod.expired"), at));
        }
        if let Some(e) = core.quotas.get(p.provider, p.id) {
            let latest = e.error.as_ref().unwrap_or(&e.report);
            let state = match &latest.state {
                QuotaState::Ok{..} if quota::cache::stale(latest, Utc::now()) => "health.stale",
                QuotaState::Ok{..} => "health.ok",
                QuotaState::RateLimited(_) => "ep.limited",
                QuotaState::Message(_) => "health.unknown",
                _ => "health.error",
            };
            events.push((t(state), latest.fetched_at));
            if e.error.is_some() && matches!(e.report.state, QuotaState::Ok{..}) {
                events.push((t("health.success"), e.report.fetched_at));
            }
        }
        if let Some(at) = core.scheduler.blocked_until(p.provider, &core.quotas, Utc::now()) {
            events.push((t("health.retry"), at));
        }
        events
    }

    pub(super) fn live_status(
        &mut self,
        p: &Profile,
        ctx: &egui::Context,
        refresh: bool,
    ) -> (String, String) {
        if self.stats.privacy {
            return (t("seven.endpoint").into(), "–".into());
        }
        let check = self.endpoint_checks.entry(p.id).or_default();
        check.poll();
        if check.updated != Some(p.updated_at) {
            if check.pending.is_some() {
                return (t("ui.checking").into(), "–".into());
            }
            *check = Check { updated: Some(p.updated_at), ..Default::default() };
        }
        if check.pending.is_none() && (refresh || check.result.as_ref()
            .is_none_or(|r| Utc::now() - r.time >= chrono::Duration::minutes(5))) {
            let target = {
                let core = self.core.lock().unwrap();
                if core.settings.privacy { return (t("seven.endpoint").into(), "–".into()); }
                core.vault.snapshot(p.id).ok().and_then(|s| Target::saved(&s))
            };
            check.start(target, ctx.clone());
        }
        ctx.request_repaint_after(Duration::from_secs(300));
        let Some(r) = &check.result else { return (t("ui.checking").into(), "–".into()) };
        (r.badge().1.into(), r.balance.as_ref().map_or_else(|| "–".into(), Balance::column))
    }

    pub(super) fn endpoint_panel(&mut self, ui: &mut egui::Ui, p: &Profile) {
        use crate::ui_theme as ds;
        if self.stats.privacy { return; }
        self.live_status(p, ui.ctx(), false);
        let result = self.endpoint_checks.get(&p.id)
            .filter(|c| c.updated == Some(p.updated_at)).and_then(|c| c.result.as_ref());
        if let Some(r) = result {
            let (tone, label) = r.badge();
            ds::status_pill(ui, tone, label);
            if label != t(r.message) { ui.label(t(r.message)); }
        } else {
            ui.label(t("ui.checking"));
        }
        let balance = result.and_then(|r| r.balance.as_ref()).map(Balance::label);
        ds::key_value(ui, t("ep.balance"), balance.as_deref().unwrap_or("–"));
        let http = result.and_then(|r| r.http);
        ds::key_value(ui, t("ep.http"), &http.map_or_else(|| "–".into(), |(code, _)| code.to_string()));
        ds::key_value(ui, t("ep.duration"), &http.map_or_else(|| "–".into(), |(_, ms)| format!("{} ms", crate::numbers::integer(ms))));
        let address = p.info.base_url.as_deref().or_else(|| {
            (p.provider == ProviderId::Codex && p.info.auth_kind == "apikey").then_some(CODEX_API)
        });
        if let Some(url) = address {
            let key = ui.id().with("hide_url");
            let hidden = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
            if !hidden { ds::key_value(ui, t("ep.address"), url); }
            if ds::quiet_button(ui, t(if hidden { "seven.show_url" } else { "seven.hide_url" })).clicked() {
                ui.data_mut(|d| d.insert_temp(key, !hidden));
            }
        }
        ds::key_value(ui, t("ui.model"), p.info.model.as_deref().unwrap_or("–"));
        ds::key_value(ui, t("ep.last"), &result.map_or_else(|| "–".into(), |r| format_local_short(r.time)));
        if p.info.auth_kind != "endpoint" { return; }
        let Some(check) = self.endpoint_checks.get_mut(&p.id).filter(|c| c.updated == Some(p.updated_at)) else { return };
        let choice = ui.push_id(("ep", p.id), |ui| {
            check.show(ui, p.info.model.as_deref().unwrap_or_default(), false)
        }).inner;
        if let Some(model) = choice {
            let mut core = self.core.lock().unwrap();
            let live = core.displayed_active_id(p.provider) == Some(p.id);
            let AppCore { vault, codex, claude, .. } = &mut *core;
            let (provider, path): (&dyn Provider, _) = match p.provider {
                ProviderId::Codex => (codex, codex.0.join("config.toml")),
                ProviderId::Claude => (claude, claude.config.join("settings.json")),
                _ => return,
            };
            match vault.change_endpoint_model(provider, p, &model, live.then_some(path.as_path())) {
                Ok(updated) => {
                    check.updated = Some(updated);
                    core.set_notice(NoticeKind::Success, t(if live { "ep.applied" } else { "ep.saved" }));
                }
                Err(err) => core.set_notice(NoticeKind::Error, tr!("main.save_failed", error=err)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn health_keeps_anonymous_401_separate_from_model_verification() {
        let mut check = Check { result: Some(Report { http: Some((401, 18)), ..Report::error("ep.required") }), ..Default::default() };
        let line = check.status(Some("m")).unwrap();
        assert!(line.contains("401") && line.contains(t("ep.required")) && !line.contains(t("ep.denied")));
        check.result = Some(Report { catalog_read: true, partial: true, ..Report::error("ep.public") });
        assert!(!check.status(Some("m")).unwrap().contains(t("ep.not_found")));
        check.result.as_mut().unwrap().models.push("m".into());
        assert!(check.status(Some("m")).unwrap().contains(t("ep.found")));
    }

    #[test]
    fn saved_model_can_be_selected_at_the_right_edge() {
        let ctx = crate::ui_theme::test_context();
        let report = Report { catalog_read: true, models: vec!["short".into(), "other".into()], ..Report::error("ep.accepted") };
        let mut check = Check { result: Some(report), ..Default::default() };
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600., 400.))),
            ..Default::default()
        };
        let mut choice = None;
        for _ in 0..2 {
            let out = ctx.run(input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    choice = check.show(ui, "other", false);
                });
            });
            let y = out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "short" => Some(t.visual_bounding_rect().center().y),
                _ => None,
            }).unwrap();
            let pos = egui::pos2(565., y);
            input.events.push(egui::Event::PointerMoved(pos));
            for pressed in [true, false] {
                input.events.push(egui::Event::PointerButton {
                    pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
                });
            }
        }
        assert_eq!(choice.as_deref(), Some("short"));
    }

    #[test]
    fn hide_and_reopen_results_without_another_request() {
        let ctx = crate::ui_theme::test_context();
        let mut check = Check { result: Some(Report::error("ep.invalid")), ..Default::default() };
        for hidden in [false, true, false] {
            let mut input = egui::RawInput::default();
            if hidden || check.hidden {
                let pos = egui::pos2(20., 18.);
                input.events.push(egui::Event::PointerMoved(pos));
                for pressed in [true, false] {
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    });
                }
            }
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    check.show(ui, "", false);
                });
            });
            assert_eq!(check.hidden, hidden);
            assert!(check.result.is_some() && check.pending.is_none());
        }
        check.hidden = true;
        check.start(None, ctx);
        assert!(!check.hidden);
    }

    #[test]
    fn destinations_and_saved_profiles() {
        let official =
            manual_endpoint(ProviderId::Claude, "demo", "https://api.anthropic.com", "fake", "model")
                .unwrap();
        assert!(matches!(Target::saved(&official).unwrap().auth, Auth::Anthropic));
        for url in [
            "http://remote.test",
            "https://x@y",
            "https://x?key=a",
            "https://x/#y",
            "https://x\\y",
            "file:///x",
        ] {
            assert!(models_url(url, false).is_none());
        }
        for (pid, expected) in
            [(ProviderId::Claude, "/prefix/v1/models"), (ProviderId::Codex, "/prefix/models")]
        {
            let s = manual_endpoint(pid, "demo", "https://example.test/prefix/", "fake", "example").unwrap();
            let t = Target::saved(&s).unwrap();
            assert_eq!(t.url, format!("https://example.test{expected}"));
            assert!(matches!(t.auth, Auth::Bearer));
        }
        let mut s =
            manual_endpoint(ProviderId::Codex, "demo", "https://example.test/v1", "fake", "example").unwrap();
        if let Snapshot::Endpoint { config, .. } = &mut s {
            config.insert_str(0, "openai_base_url='https://other.test'\n");
        }
        assert_eq!(Target::saved(&s).unwrap().url, "https://example.test/v1/models");
        assert_eq!(providers::profile_info(&s).base_url.as_deref(), Some("https://example.test/v1"));
        if let Snapshot::Endpoint { config, .. } = &mut s {
            *config = "openai_base_url=42".into();
        }
        assert!(Target::saved(&s).is_none());
    }

    fn mock(status: u16, body: &'static str, anon: Option<u16>, claude: bool) -> Report {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for (i, code) in [Some(status), anon].into_iter().flatten().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                let headers = BufReader::new(&stream)
                    .lines()
                    .map(|line| line.unwrap())
                    .take_while(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n")
                    .to_ascii_lowercase();
                assert!(headers.starts_with("get /v1/models "));
                assert_eq!(headers.contains("fake-key"), i == 0);
                if i == 0 {
                    assert!(headers.contains(if claude {
                        "x-api-key: fake-key"
                    } else {
                        "authorization: bearer fake-key"
                    }));
                }
                assert_eq!(headers.contains("anthropic-version: 2023-06-01"), claude);
                write!(stream,"HTTP/1.1 {code} Status\r\nConnection: close\r\nLocation: /other\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let target = if claude {
            Target::saved(&Snapshot::Endpoint {
                provider: ProviderId::Claude,
                auth: None,
                config: serde_json::json!({"ANTHROPIC_BASE_URL":base,"ANTHROPIC_API_KEY":"fake-key"})
                    .to_string(),
            })
            .unwrap()
        } else {
            Target::new(ProviderId::Codex, &base, "fake-key", Auth::Bearer).unwrap()
        };
        let result = target.check(true);
        worker.join().unwrap();
        assert_eq!(result.http.unwrap().0, status);
        result
    }

    fn relay(routes: &[(&str, u16, &str)]) -> Report {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let base = format!("http://{}/relay/v1", listener.local_addr().unwrap());
        let redirect = format!("http://{}/elsewhere", other.local_addr().unwrap());
        let saved = manual_endpoint(ProviderId::Codex, "fixture", &base, "fixture-key", "m").unwrap();
        let worker = std::thread::spawn(move || Target::saved(&saved).unwrap().check(false));
        let deadline = Instant::now() + Duration::from_secs(6);
        for (i, (path, code, body)) in routes.iter().enumerate() {
            let mut stream = loop {
                if let Ok((stream, _)) = listener.accept() { break stream; }
                assert!(Instant::now() < deadline && !worker.is_finished());
                std::thread::sleep(Duration::from_millis(5));
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let headers = BufReader::new(&stream).lines().map(Result::unwrap)
                .take_while(|l| !l.is_empty()).collect::<Vec<_>>().join("\n").to_lowercase();
            assert!(headers.starts_with(&format!("get {path}")));
            if i > 0 && *path == routes[0].0 {
                assert!(!headers.contains("authorization:") && !headers.contains("x-api-key:"));
            } else {
                assert!(headers.contains("authorization: bearer fixture-key"));
            }
            if path.contains("start_date") { assert!(headers.contains("&end_date=")); }
            write!(stream, "HTTP/1.1 {code} Test\r\nLocation: {redirect}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
        while !worker.is_finished() {
            assert!(listener.accept().is_err() && other.accept().is_err());
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(listener.accept().is_err() && other.accept().is_err());
        worker.join().unwrap()
    }

    #[test]
    fn saved_checks_stay_on_origin_and_stop_at_first_balance() {
        let models = ("/relay/v1/models", 200, r#"{"data":["m"]}"#);
        let usage = "/relay/v1/usage";
        let token = "/api/usage/token/";
        let subscription = "/relay/v1/dashboard/billing/subscription";
        let r = relay(&[models, (usage, 200, r#"{"quota":{"limit":40,"remaining":10},"unit":"USD"}"#)]);
        assert_eq!(r.message, "ep.accepted");
        assert_eq!(r.models, ["m"]);
        assert_eq!(r.balance.unwrap().column(), "$10.00");
        let r = relay(&[(models.0, 404, ""), (usage, 403, ""),
            (token, 200, r#"{"code":0,"data":{"total_granted":1000000,"total_available":500000}}"#)]);
        assert_eq!(r.message, "ep.accepted");
        assert!(!r.catalog_read);
        let balance = r.balance.unwrap();
        assert_eq!(balance.column(), "≈$1.00");
        assert!(balance.label().contains(t("ep.estimate")));
        let r = relay(&[models, (usage, 401, ""), (token, 200, "garbage"),
            (subscription, 200, r#"{"hard_limit_usd":20}"#),
            ("/relay/v1/dashboard/billing/usage?start_date=", 200, r#"{"total_usage":760}"#)]);
        assert_eq!(r.message, "ep.accepted");
        assert_eq!(r.balance.unwrap().amount(), "$12.40");
        for (code, message) in [(401, "ep.accepted"), (403, "ep.accepted"), (200, "ep.public"),
            (204, "ep.unconfirmed"), (429, "ep.unconfirmed")] {
            let r = relay(&[models, (usage, 200, "<html>login</html>"), (token, 302, ""),
                (subscription, 200, "bad"), (models.0, code, "")]);
            assert!(r.balance.is_none() && r.summary().contains(t("ep.no_balance")));
            assert_eq!(r.message, message);
        }
        assert_eq!(relay(&[(models.0, 302, "")]).message, "ep.redirect");
        assert_eq!(relay(&[(models.0, 401, "")]).message, "ep.denied");
    }

    #[test]
    fn plain_key_and_defensive_balances() {
        assert_eq!(sub_usage(&serde_json::json!({"balance":1234.56})).unwrap().column(), "$1,234.56");
        let plain = Snapshot::Codex(br#"{"OPENAI_API_KEY":"fixture-key"}"#.to_vec());
        let target = Target::saved(&plain).unwrap();
        assert!(target.key.as_str() == "fixture-key");
        assert_eq!(target.url, "https://api.openai.com/v1/models");
        for n in ["NaN", "inf", "-1", "1e99", ""] {
            assert!(sub_usage(&serde_json::json!({"balance":n})).is_none());
        }
        assert_eq!(sub_usage(&serde_json::json!({"balance":12.4})).unwrap().column(), "$12.40");
        assert_eq!(sub_usage(&serde_json::json!({"subscription":{"weekly_limit_usd":10,"weekly_usage_usd":2}})).unwrap().column(), "$8.00");
        assert!(matches!(token_usage(&serde_json::json!({"success":true,"data":{"unlimited_quota":true}})), Some(Balance::Unlimited)));
    }

    #[test]
    fn keyless_check_only_requests_the_catalog_once() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for line in BufReader::new(&stream).lines() {
                let line = line.unwrap().to_ascii_lowercase();
                if line.is_empty() {
                    break;
                }
                assert!(!line.contains("authorization") && !line.contains("x-api-key"));
            }
            let body = r#"{"models":["demo"]}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        });
        let result = Target::new(ProviderId::Codex, &base, "", Auth::Bearer).unwrap().check(true);
        worker.join().unwrap();
        assert_eq!(result.message, "ep.public");
        assert_eq!(result.models, ["demo"]);
    }

    #[test]
    fn public_lists_are_not_key_verification() {
        let body = r#"{"data":[{"id":"b"},{"id":"a"},{"id":"b"},{"id":"fake-key"}],"has_more":true}"#;
        let result = mock(200, body, Some(401), true);
        assert_eq!(result.message, "ep.accepted");
        assert_eq!(result.models, ["a", "b"]);
        assert!(result.partial);
        assert_eq!(mock(200, body, Some(200), false).message, "ep.public");
        assert_eq!(mock(200, body, Some(429), false).message, "ep.unconfirmed");
    }

    #[test]
    fn distinguishes_http_errors_and_bad_catalogs() {
        for (code, msg) in [
            (401, "ep.denied"),
            (403, "ep.forbidden"),
            (404, "ep.missing"),
            (302, "ep.redirect"),
            (429, "ep.limited"),
            (503, "ep.server"),
            (200, "ep.unknown"),
        ] {
            assert_eq!(mock(code, "not json", None, false).message, msg);
        }
        assert_eq!(mock(200, r#"{"error":"failed","data":[]}"#, None, false).message, "ep.unknown");
    }
}
