use super::*;
use serde_json::Value;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Auth {
    Bearer,
    Anthropic,
}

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

    fn check(self) -> Report {
        let start = Instant::now();
        let agent = ureq::Agent::new_with_config(
            quota::http_config()
                .proxy(None)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(10)))
                .build(),
        );
        let request = || {
            let get = agent.get(&self.url).header("Accept", "application/json");
            if self.claude { get.header("anthropic-version", "2023-06-01") } else { get }
        };
        let authorized = match self.auth {
            _ if self.key.is_empty() => request(),
            Auth::Bearer => request().header("Authorization", format!("Bearer {}", self.key.as_str())),
            Auth::Anthropic => request().header("x-api-key", self.key.as_str()),
        };
        let Ok(mut response) = authorized.call() else { return Report::error("ep.transport") };
        let code = response.status().as_u16();
        let elapsed = start.elapsed().as_millis();
        let mut result = Report {
            http: Some((code, elapsed)),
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
        if !response.status().is_success() {
            return result;
        }
        let Some(data) = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_vec()
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return result;
        };
        if !data["error"].is_null() {
            return result;
        }
        let Some(models) = data.get("data").or_else(|| data.get("models")).and_then(Value::as_array) else {
            return result;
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
            return result;
        }
        result.models.sort_unstable();
        result.models.dedup();
        result.partial = data["has_more"] == true || data["nextPageToken"].is_string();
        // A public catalog cannot prove that a key works. Never run paid inference to test it.
        if self.key.is_empty() {
            result.message = "ep.public";
            return result;
        }
        result.message = match request().call().ok().map(|r| r.status().as_u16()) {
            Some(401 | 403) => "ep.accepted",
            Some(200..=299) => "ep.public",
            _ => "ep.unconfirmed",
        };
        result
    }
}

struct Report {
    http: Option<(u16, u128)>,
    message: &'static str,
    models: Vec<String>,
    partial: bool,
    time: DateTime<Utc>,
}
impl Report {
    fn error(message: &'static str) -> Self {
        Self { http: None, message, models: Vec::new(), partial: false, time: Utc::now() }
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
    fn start(&mut self, target: Option<Target>, ctx: egui::Context) {
        self.filter.clear();
        self.hidden = false;
        let Some(target) = target else {
            self.result = Some(Report::error("ep.invalid"));
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.result = None;
        std::thread::spawn(move || {
            let _ = tx.send(target.check());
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
        let mut parts = vec![format_local_short(r.time)];
        if let Some((code, ms)) = r.http {
            parts.push(format!("HTTP {code} · {ms} ms"));
        }
        parts.push(t(r.message).to_string());
        if let Some(model) = model.filter(|m| !m.is_empty())
            && matches!(r.message, "ep.public" | "ep.accepted" | "ep.unconfirmed")
        {
            if r.models.iter().any(|id| id == model) { parts.push(t("ep.found").into()); }
            else if !r.partial { parts.push(t("ep.not_found").into()); }
        }
        if self.samples.len() > 1 {
            let trend = self.samples.iter().map(|http| http.map(|ms| ms.to_string()).unwrap_or_else(|| "×".into())).collect::<Vec<_>>();
            let failures = self.samples.iter().rev().take_while(|http| http.is_none()).count();
            parts.push(format!("{}: {} ms · {}: {failures}", t("health.latency"), trend.join(" → "), t("health.failed")));
        }
        Some(parts.join(" · "))
    }

    fn show(&mut self, ui: &mut egui::Ui, model: &str, select: bool) -> Option<String> {
        self.poll();
        if self.pending.is_some() { crate::ui_theme::loading_state(ui); }
        let report = self.result.as_ref()?;
        ui.horizontal_wrapped(|ui| {
            if ui.button(t(if self.hidden { "ep.show" } else { "ep.hide" })).clicked() {
                self.hidden = !self.hidden;
            }
            if self.hidden {
                return;
            }
            if let Some((code, ms)) = report.http {
                ui.label(crate::ui_theme::mono(format!("{} · HTTP {code} · {ms} ms", t("ep.live"))));
            }
            ui.label(crate::ui_theme::mono(format_local_short(report.time)).small());
        });
        if self.hidden {
            return None;
        }
        ui.label(t(report.message));
        if !matches!(report.message, "ep.public" | "ep.accepted" | "ep.unconfirmed") {
            return None;
        }
        ui.label(crate::ui_theme::semibold(format!(
            "{}: {}{}",
            t("ep.models"),
            report.models.len(),
            if report.partial { " +" } else { "" }
        )));
        if !model.is_empty() {
            ui.small(if report.models.iter().any(|m| m == model) {
                t("ep.found")
            } else {
                t("ep.not_found")
            });
        }
        let mut choice = None;
        if !report.models.is_empty() {
            if !select { ui.small(t("ep.apply")); }
            let width = ui.available_width();
            ui.add(egui::TextEdit::singleline(&mut self.filter).desired_width(width).hint_text(t("ep.search")));
            let q = self.filter.to_lowercase();
            egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(150.).show(ui, |ui| {
                for id in report.models.iter().filter(|m| m.to_lowercase().contains(&q)) {
                    ui.horizontal(|ui| {
                        if !select && ui.button(t("ui.copy")).on_hover_text(t("ep.copy")).clicked() {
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
        if ui.add_enabled(self.pending.is_none(), egui::Button::new(t("ep.check"))).clicked() {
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
        if p.info.auth_kind == "endpoint" {
            for (label, checks) in [("health.anonymous", &self.endpoint_live), ("health.key", &self.endpoint_checks)] {
                if let Some(status) = checks.get(&p.id).filter(|c| c.updated == Some(p.updated_at))
                    .and_then(|c| c.status(p.info.model.as_deref())) {
                    lines.push(format!("{}: {status}", t(label)));
                }
            }
        } else {
            if discovery::expiry(&p.info).is_some_and(|at| at <= Utc::now()) {
                lines.push(t("quota.mod.expired").into());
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
                lines.push(format!("{} · {}", format_local_short(latest.fetched_at), t(state)));
                if e.error.is_some() && matches!(e.report.state, QuotaState::Ok{..}) {
                    lines.push(format!("{}: {}", t("health.success"), format_local_short(e.report.fetched_at)));
                }
            }
            if let Some(at) = core.scheduler.blocked_until(p.provider, &core.quotas, Utc::now()) {
                lines.push(format!("{}: {}", t("health.retry"), format_local_short(at)));
            }
        }
        if lines.is_empty() { lines.push(t("health.unknown").into()); }
        lines
    }

    pub(super) fn health_ui(&mut self, ui: &mut egui::Ui) {
        ui.collapsing(t("health.title"), |ui| {
            let profiles: Vec<_> = {
                let c = self.core.lock().unwrap();
                c.vault.profiles().iter().filter(|p| !c.settings.archived.contains(&p.id)).cloned().collect()
            };
            for p in profiles {
                ui.push_id(("health", p.id), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let name = if self.stats.privacy { cockpit::alias(p.id) } else { p.display_name().to_owned() };
                        ui.label(crate::ui_theme::semibold(format!("{} · {name}", p.provider.display_name())));
                        self.endpoint_panel(ui, &p, true);
                    });
                    for line in self.health(&self.core.lock().unwrap(), &p) { ui.small(line); }
                    ui.separator();
                });
            }
        });
    }

    pub(super) fn endpoint_overview(&mut self, ui: &mut egui::Ui, p: &Profile) {
        if self.stats.privacy { return; }
        let base = p.info.base_url.as_deref().unwrap_or(if p.provider == ProviderId::Claude {
            "https://api.anthropic.com"
        } else { "?" });
        ui.label(tr!("ui.endpoint_info", url=base, model=p.info.model.as_deref().unwrap_or("—")));
        let check = self.endpoint_live.entry(p.id).or_default();
        if check.updated != Some(p.updated_at) {
            *check = Check { updated: Some(p.updated_at), ..Default::default() };
        }
        check.poll();
        ui.horizontal_wrapped(|ui| {
            let refresh = ui.add_enabled(check.pending.is_none(), egui::Button::new(t("ep.check")))
                .on_hover_text(t("ep.probe")).clicked();
            if check.pending.is_none() && (refresh || check.result.as_ref().is_none_or(|r|
                Utc::now() - r.time >= chrono::Duration::minutes(5))) {
                // Background reachability checks must never send a saved key.
                check.start(Target::new(p.provider, base, "", Auth::Bearer), ui.ctx().clone());
            }
            if check.pending.is_some() {
                crate::ui_theme::loading_state(ui);
            } else if let Some(r) = &check.result {
                if let Some((code, ms)) = r.http {
                    let (color, status) = match code {
                        200..=299 if r.message == "ep.public" => (crate::cockpit::positive(ui), "ep.online"),
                        401 => (ui.visuals().hyperlink_color, "ep.auth_live"),
                        403 => (ui.visuals().warn_fg_color, "ep.forbidden"),
                        _ => (ui.visuals().warn_fg_color, "ep.live"),
                    };
                    ui.label(crate::ui_theme::mono(format!("● {} · HTTP {code} · {ms} ms", t(status))).color(color))
                        .on_hover_text(t("ep.probe"));
                } else {
                    ui.colored_label(ui.visuals().error_fg_color, t(r.message));
                }
                ui.label(crate::ui_theme::mono(format_local_short(r.time)).small());
                ui.ctx().request_repaint_after(Duration::from_secs(300));
            }
        });
    }

    pub(super) fn endpoint_panel(&mut self, ui: &mut egui::Ui, p: &Profile, brief: bool) {
        if self.stats.privacy || p.info.auth_kind != "endpoint" {
            return;
        }
        let check = self.endpoint_checks.entry(p.id).or_default();
        if check.updated != Some(p.updated_at) {
            *check = Check { updated: Some(p.updated_at), ..Default::default() };
        }
        let choice = ui.push_id(("ep", p.id), |ui| {
            if ui
                .add_enabled(check.pending.is_none(), egui::Button::new(t("ep.check")))
                .on_hover_text(t("ep.hint"))
                .clicked()
            {
                let target =
                    self.core.lock().unwrap().vault.snapshot(p.id).ok().and_then(|s| Target::saved(&s));
                check.start(target, ui.ctx().clone());
                self.desk.detail = Some(p.id);
            }
            if brief { None } else { check.show(ui, p.info.model.as_deref().unwrap_or_default(), false) }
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
        check.result = Some(Report { partial: true, ..Report::error("ep.public") });
        assert!(!check.status(Some("m")).unwrap().contains(t("ep.not_found")));
        check.result.as_mut().unwrap().models.push("m".into());
        assert!(check.status(Some("m")).unwrap().contains(t("ep.found")));
    }

    #[test]
    fn saved_model_can_be_selected_at_the_right_edge() {
        let ctx = crate::ui_theme::test_context();
        let report = Report { models: vec!["short".into(), "other".into()], ..Report::error("ep.accepted") };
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
        let result = target.check();
        worker.join().unwrap();
        assert_eq!(result.http.unwrap().0, status);
        result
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
        let result = Target::new(ProviderId::Codex, &base, "", Auth::Bearer).unwrap().check();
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
