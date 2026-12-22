use super::*;
use eframe::App as _;

fn fixture(dir: &Path) -> AppPaths {
    AppPaths {
        vault_root: dir.join("vault"),
        codex_home: dir.join("codex"),
        claude_config: dir.join("claude"),
        user_home: dir.to_owned(),
        gemini_dir: dir.join("gemini"),
    }
}

fn claude_fixture(core: &AppCore, workspace: &str, expiry: i64) {
    std::fs::create_dir_all(&core.claude.config).unwrap();
    std::fs::write(
        core.claude.config.join(".credentials.json"),
        serde_json::to_vec(
            &serde_json::json!({"claudeAiOauth":{"accessToken":"fixture","expiresAt":expiry,"subscriptionType":"pro"}}),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::write(core.claude.global().unwrap(),serde_json::to_vec(&serde_json::json!({"oauthAccount":{"emailAddress":"fixture@example.test","accountUuid":"demo","organizationUuid":workspace}})).unwrap()).unwrap();
}

#[test]
fn quota_retry_requires_a_renewed_active_claude_login() {
    let dir = fsutil::TestDir::new();
    let mut core = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    claude_fixture(&core, "a", 2100000000000);
    let current = core.claude.capture().unwrap();
    let id = core.vault.save(&core.claude, None, "Claude", current.clone()).unwrap();
    assert!(quota_worker::renewed_claude_login(&core, id, &current).is_none());
    let mut previous = current.clone();
    if let Snapshot::Claude { credentials, .. } = &mut previous {
        *credentials = br#"{"claudeAiOauth":{"accessToken":"old","expiresAt":1}}"#.to_vec();
    }
    assert!(quota_worker::renewed_claude_login(&core, id, &previous).is_some());
    core.settings.claude_refresh_mode = ClaudeRefreshMode::Off;
    assert!(quota_worker::renewed_claude_login(&core, id, &previous).is_none());
    core.settings.claude_refresh_mode = ClaudeRefreshMode::OfficialOnly;
    claude_fixture(&core, "b", 2100000000000);
    assert!(quota_worker::renewed_claude_login(&core, id, &previous).is_none());
}

#[test]
fn codex_login_matches_url_and_key_without_merging_presets() {
    let dir = fsutil::TestDir::new();
    let mut core = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    let pid = ProviderId::Codex;
    let preset = |url, key| manual_endpoint(pid, "Saved", url, key, "a").unwrap();
    let saved = preset("https://example.test/v1", "fixture-key");
    let id = core.vault.save_with_active(&core.codex, None, "Demo", saved, false).unwrap();
    assert_eq!(cockpit::plan_label(&core.vault.profiles()[0], None), "API");
    for (url, key, expected) in [
        ("https://example.test/v1/", "fixture-key", Some(id)),
        ("https://example.test/v1", "different", None),
        ("https://example.test/v2", "fixture-key", None),
    ] {
        let mut live = preset(url, key);
        let Snapshot::Endpoint { config, .. } = &mut live else { unreachable!() };
        *config = config.replace("aiswitching", "local") + "# local settings";
        assert_eq!(core.vault.duplicate(&core.codex, &live).unwrap(), None);
        core.observe(pid, Some(&live));
        assert_eq!(core.displayed_active_id(pid), expected);
    }
}

#[test]
fn quick_model_change_only_updates_the_selected_endpoint() {
    for pid in [ProviderId::Codex, ProviderId::Claude] {
        let dir = fsutil::TestDir::new();
        let mut core = AppCore::new(fixture(&dir.0), Ok(Default::default()));
        let (provider, path): (&dyn Provider, _) = match pid {
            ProviderId::Codex => (&core.codex, core.codex.0.join("config.toml")),
            _ => (&core.claude, core.claude.config.join("settings.json")),
        };
        let saved = manual_endpoint(pid, "Example", "https://example.test/v1", "fixture-key", "a").unwrap();
        let vault = &mut core.vault;
        let id = vault.save_with_active(provider, None, "Demo", saved, false).unwrap();
        let original = vault.profiles()[0].clone();
        vault.change_endpoint_model(provider, &original, "b", None).unwrap();
        assert!(!path.exists());
        assert!(vault.active(pid).is_none());
        vault.switch(provider, id, provider.capture_optional().unwrap().as_ref()).unwrap();
        let current = vault.profiles()[0].clone();
        assert_eq!(current.info.model.as_deref(), Some("b"));
        let raw = std::fs::read_to_string(&path).unwrap();
        let extra = if pid == ProviderId::Codex {
            format!("keep = true\n{raw}")
        } else {
            let mut json: serde_json::Value = serde_json::from_str(&raw).unwrap();
            json["keep"] = true.into();
            json.to_string()
        };
        std::fs::write(&path, extra).unwrap();
        vault.change_endpoint_model(provider, &current, "cx/new", Some(&path)).unwrap();
        let live = provider.capture().unwrap();
        assert_eq!(vault.duplicate(provider, &live).unwrap(), Some(id));
        assert_eq!(providers::profile_info(&live).model.as_deref(), Some("cx/new"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("keep"));
        assert!(vault.change_endpoint_model(provider, &current, "stale", Some(&path)).is_err());
        let changed = std::fs::read_to_string(&path).unwrap().replace("cx/new", "external");
        std::fs::write(&path, &changed).unwrap();
        let latest = vault.profiles()[0].clone();
        assert!(vault.change_endpoint_model(provider, &latest, "overwrite", Some(&path)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    }
}

#[test]
fn discovery_checks_stability_workspace_and_logout() {
    let dir = fsutil::TestDir::new();
    let mut core = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    let pid = ProviderId::Claude;
    claude_fixture(&core, "a", 2100000000000);
    core.refresh_provider_status(pid);
    assert!(core.pending_local(pid));
    core.settings.detection = settings::Detection::Auto;
    core.reconcile(pid).unwrap();
    assert!(core.vault.profiles().is_empty());
    core.refresh_provider_status(pid);
    core.reconcile(pid).unwrap();
    let a = core.displayed_active_id(pid).unwrap();
    assert_eq!(core.vault.active(pid), Some(a));
    claude_fixture(&core, "b", 2100000000000);
    core.refresh_provider_status(pid);
    core.reconcile(pid).unwrap();
    assert_eq!(core.displayed_active_id(pid), None);
    assert_eq!(core.vault.profiles().len(), 1);
    core.refresh_provider_status(pid);
    core.reconcile(pid).unwrap();
    let b = core.displayed_active_id(pid).unwrap();
    assert_ne!(a, b);
    assert_eq!(core.vault.profiles().len(), 2);
    claude_fixture(&core, "b", 2200000000000);
    for _ in 0..2 {
        core.refresh_provider_status(pid);
        core.reconcile(pid).unwrap();
    }
    assert_eq!(core.vault.snapshot(b).unwrap(), core.claude.capture().unwrap());
    let saved = core.vault.snapshot(b).unwrap();
    claude_fixture(&core, "b", 2000000000000);
    for _ in 0..2 {
        core.refresh_provider_status(pid);
        core.reconcile(pid).unwrap();
    }
    assert_eq!(core.vault.snapshot(b).unwrap(), saved);
    std::fs::remove_file(core.claude.config.join(".credentials.json")).unwrap();
    core.refresh_provider_status(pid);
    assert_eq!(core.displayed_active_id(pid), None);
    assert_eq!(core.vault.profiles().len(), 2);
    core.switch_profile(pid, a, SwitchIntent::Manual).unwrap();
    assert_eq!(core.displayed_active_id(pid), Some(a));
}

#[test]
fn unreadable_index_is_not_replaced_by_auto_import() {
    let dir = fsutil::TestDir::new();
    let paths = fixture(&dir.0);
    std::fs::create_dir_all(&paths.vault_root).unwrap();
    let index = paths.vault_root.join("profiles.json");
    std::fs::write(&index, b"truncated").unwrap();
    let mut c =
        AppCore::new(paths, Ok(AppSettings { detection: settings::Detection::Auto, ..Default::default() }));
    claude_fixture(&c, "a", 2100000000000);
    c.refresh_provider_status(ProviderId::Claude);
    c.refresh_provider_status(ProviderId::Claude);
    assert!(c.reconcile(ProviderId::Claude).is_err());
    assert_eq!(std::fs::read(&index).unwrap(), b"truncated");
}

#[test]
fn overview_probes_the_active_endpoint_without_sending_its_key() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let dir = fsutil::TestDir::new();
    let ctx = egui::Context::default();
    let mut app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()), fixture(&dir.0),
        MIN_WINDOW_SIZE, Ok(Default::default()));
    {
        let mut c = app.core.lock().unwrap();
        let AppCore { vault, codex, .. } = &mut *c;
        let snapshot = manual_endpoint(ProviderId::Codex, "local", &base, "private-key", "test-model").unwrap();
        let id = vault.save_with_active(codex, None, "local", snapshot, false).unwrap();
        vault.switch(codex, id, codex.capture_optional().unwrap().as_ref()).unwrap();
        c.refresh_provider_status(ProviderId::Codex);
        assert_eq!(c.displayed_active_id(ProviderId::Codex), Some(id));
    }
    let render = |app: &mut App| {
        let out = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200., 1600.))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.overview(ui, ctx));
        });
        out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(text) => Some(text.galley.text()), _ => None
        }).collect::<Vec<_>>().join("\n")
    };
    app.stats.privacy = true;
    app.core.lock().unwrap().settings.privacy = true;
    assert!(!render(&mut app).contains(&base));
    assert!(app.endpoint_live.is_empty());
    app.stats.privacy = false;
    app.core.lock().unwrap().settings.privacy = false;
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let headers = BufReader::new(&stream).lines().map(Result::unwrap)
            .take_while(|l| !l.is_empty()).collect::<Vec<_>>().join("\n").to_lowercase();
        assert!(headers.starts_with("get /v1/models "));
        assert!(!headers.contains("authorization") && !headers.contains("private-key"));
        write!(stream, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n").unwrap();
    });
    let mut text = render(&mut app);
    assert!(text.contains(&base) && text.contains("test-model"));
    for _ in 0..100 {
        if text.contains("HTTP 401") { break; }
        std::thread::sleep(Duration::from_millis(15));
        text = render(&mut app);
    }
    assert!(text.contains("HTTP 401") && text.contains(t("ep.auth_live")));
    worker.join().unwrap();
}

#[test]
fn vault_actions_present_in_both_privacy_modes() {
    let dir = fsutil::TestDir::new();
    let ctx = egui::Context::default();
    let mut app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()), fixture(&dir.0),
        MIN_WINDOW_SIZE, Ok(Default::default()));
    for privacy in [false, true] {
        app.core.lock().unwrap().settings.privacy = privacy;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 6000.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.render_settings_panel(ui));
        });
        let shown = |key: &'static str| out.shapes.iter().any(|s|
            matches!(&s.shape, egui::Shape::Text(label) if label.galley.text() == t(key)));
        assert!(shown("ui.export_action") && shown("ui.import_action"));
        assert_eq!(shown("ui.vault_private"), privacy);
    }
}

#[test]
fn native_pages_render_at_minimum_size_and_privacy_hides_identity() {
    let dir = fsutil::TestDir::new();
    let ctx = egui::Context::default();
    let mut app = App::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        fixture(&dir.0),
        MIN_WINDOW_SIZE,
        Ok(Default::default()),
    );
    let pid = ProviderId::Claude;
    {
        let mut c = app.core.lock().unwrap();
        claude_fixture(&c, "demo", 2100000000000);
        c.settings.detection = settings::Detection::Auto;
        for _ in 0..2 {
            c.refresh_provider_status(pid);
            c.reconcile(pid).unwrap();
        }
        let id = c.displayed_active_id(pid).unwrap();
        c.record_quota(
            pid,
            id,
            QuotaReport::now(QuotaState::Ok {
                plan: None,
                limit_reached: false,
                windows: vec![QuotaWindow {
                    label: "5h".into(),
                    remaining_percent: 65.,
                    reset_at: Some(Utc::now() + chrono::Duration::hours(2)),
                    disabled: false,
                }],
            }),
        );
        c.running_procs.insert(pid, vec!["claude.exe".into()]);
        app.desk.detail = Some(id);
    }
    {
        let mut c = app.core.lock().unwrap();
        assert!(!c.tray_model().warning);
        c.settings.tray_alert_icon = true;
        c.attention_count = 1;
        assert!(c.tray_model().warning);
        c.attention_count = 0;
        assert!(!c.tray_model().warning);
    }
    let mut frame = eframe::Frame::_new_kittest();
    for privacy in [false, true] {
        {
            let mut c = app.core.lock().unwrap();
            c.settings.privacy = privacy;
            c.settings.theme = if privacy { settings::Theme::Light } else { settings::Theme::Dark };
        }
        for page in [
            ActivePage::Overview,
            ActivePage::Provider(pid),
            ActivePage::Settings,
            ActivePage::Sessions,
            ActivePage::Stats,
        ] {
            app.go(page);
            let mut texts = Vec::new();
            for _ in 0..2 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, MIN_WINDOW_SIZE.into())),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| app.update(ctx, &mut frame));
                let sidebar_activity = out.shapes.iter().any(|shape| matches!(
                    &shape.shape, egui::Shape::Text(text) if text.pos.x < 212.
                        && text.galley.text().ends_with(t("desk.activity"))
                ));
                assert_eq!(sidebar_activity, !privacy);
                texts = out
                    .shapes
                    .into_iter()
                    .filter_map(|s| match s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(texts.iter().any(|s| s == "AI Center"));
            assert!(!texts.iter().any(|s| s.contains("claude.exe")));
            if page == ActivePage::Overview {
                assert!(texts.iter().any(|s| s == "PRO"));
            }
            if privacy {
                assert!(!texts.iter().any(|s| s.contains("fixture@example.test")));
            } else if page == ActivePage::Provider(pid) {
                assert!(texts.iter().any(|s| s.contains("fixture@example.test")));
            }
        }
    }
}
#[test]
fn automatic_switch_rechecks_external_logins_and_terminal_ownership() {
    let dir = fsutil::TestDir::new();
    let mut c = AppCore::new(
        fixture(&dir.0),
        Ok(AppSettings { detection: settings::Detection::Auto, ..Default::default() }),
    );
    let pid = ProviderId::Claude;
    let mut ids = Vec::new();
    for (org, remaining_percent) in [("standby", 80.), ("work", 5.)] {
        claude_fixture(&c, org, 2100000000000);
        for _ in 0..2 {
            c.refresh_provider_status(pid);
            c.reconcile(pid).unwrap();
        }
        let id = c.displayed_active_id(pid).unwrap();
        ids.push(id);
        c.quotas.record(
            pid,
            id,
            QuotaReport::now(QuotaState::Ok {
                plan: None,
                limit_reached: false,
                windows: vec![QuotaWindow {
                    label: "5h".into(),
                    remaining_percent,
                    reset_at: Some(Utc::now() + chrono::Duration::hours(1)),
                    disabled: false,
                }],
            }),
        );
    }
    c.settings.quota_policy.mode = scheduler::SwitchMode::Automatic;
    c.scheduler.pending.insert(pid, (ids[1], scheduler::SwitchMode::Automatic));
    assert!(quota_worker::take_action(&mut c).is_none());
    c.settings.quota_policy.allowed.extend(ids.iter().copied());
    c.scheduler.pending.insert(pid, (ids[1], scheduler::SwitchMode::Suggest));
    assert!(quota_worker::take_action(&mut c).is_none());
    c.scheduler.pending.insert(pid, (ids[1], scheduler::SwitchMode::Automatic));
    let (_, suggestion, automatic) = quota_worker::take_action(&mut c).unwrap();
    assert!(automatic);
    c.settings.privacy = true;
    c.settings.groups.insert(ids[1], "private group".into());
    c.settings.groups.insert(ids[0], "private group".into());
    let pool = serde_json::to_value(scheduler::pool(&c, pid)).unwrap();
    assert_eq!(pool["candidate"], suggestion.to.to_string());
    assert_eq!(pool["history"].as_array().unwrap().len(), 3);
    assert_eq!(pool["resets"].as_array().unwrap().len(), 2);
    assert!(pool["accounts"].to_string().contains(&cockpit::alias(suggestion.to)));
    assert!(!pool.to_string().contains("@example.test"));
    assert!(!pool.to_string().contains("private group"));
    assert!(pool["history"].to_string().contains(&cockpit::alias(suggestion.from)));
    c.settings.privacy = false;
    c.terminals.insert(suggestion.to);
    assert!(!quota_worker::eligible_auto(&c, pid, suggestion.from, suggestion.to));
    c.terminals.clear();
    assert!(quota_worker::eligible_auto(&c, pid, suggestion.from, suggestion.to));
    claude_fixture(&c, "outside", 2100000000000);
    assert!(!quota_worker::eligible_auto(&c, pid, suggestion.from, suggestion.to));
    assert_eq!(c.vault.active(pid), Some(suggestion.from));
}
#[test]
fn discovery_matches_active_agy_credential_across_legacy_and_unified_stores() {
    use providers::agy::AgySource;
    let dir = fsutil::TestDir::new();
    let mut core = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    let snapshot = |source, refresh: &str, extra, possibly_stale| {
        let primary = serde_json::to_vec(&serde_json::json!({
            "token": {"refresh_token": refresh},
            "id_token_email": "same@example.org",
            "extra": extra,
        })).unwrap();
        Snapshot::Agy { primary, unified: None, source, possibly_stale }
    };
    let legacy = snapshot(AgySource::Legacy, "fixture", false, false);
    let id = core.vault.save(&core.agy, None, "Fixture", legacy).unwrap();
    let pid = ProviderId::Agy;
    let live = snapshot(AgySource::Unified, "fixture", true, false);
    assert_eq!(core.vault.duplicate(&core.agy, &live).unwrap(), None);
    core.observe(pid, Some(&live));
    assert_eq!(core.displayed_active_id(pid), Some(id));

    for unverified in [
        snapshot(AgySource::Unified, "different", true, false),
        snapshot(AgySource::File, "fixture", true, true),
    ] {
        core.observe(pid, Some(&unverified));
        assert_eq!(core.displayed_active_id(pid), None);
    }
}

#[test]
fn remote_stop_button_disables_listener_and_persists() {
    let dir = fsutil::TestDir::new();
    let ctx = egui::Context::default();
    let mut app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()),
        fixture(&dir.0), MIN_WINDOW_SIZE, Ok(Default::default()));
    {
        let mut core = app.core.lock().unwrap();
        core.settings.remote.enabled = true;
        core.settings.remote.bind = "0.0.0.0".into();
        core.settings.remote.port = 0;
    }
    app.go(ActivePage::Remote);
    let mut frame = eframe::Frame::_new_kittest();
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, MIN_WINDOW_SIZE.into())),
        ..Default::default()
    };
    let out = ctx.run(input.clone(), |ctx| app.update(ctx, &mut frame));
    let addr = app.remote_server.as_ref().unwrap().address;
    let pos = out.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(label) if label.galley.text() == t("remote.stop") =>
            Some(label.pos + label.galley.size() * 0.5),
        _ => None,
    }).unwrap();
    for pressed in [true, false] {
        input.events = vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
        }];
        let _ = ctx.run(input.clone(), |ctx| app.update(ctx, &mut frame));
    }
    app.sync_remote_server();
    assert!(app.remote_server.is_none());
    assert!(!settings::load_settings(&fixture(&dir.0).vault_root).unwrap().remote.enabled);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    while let Err(error) = std::net::TcpListener::bind(addr) {
        assert!(std::time::Instant::now() < deadline, "{addr}: {error}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn settings_zones_and_remote_render_in_both_themes_at_minimum_size() {
    let dir = fsutil::TestDir::new();
    let ctx = egui::Context::default();
    let mut app = App::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        fixture(&dir.0),
        MIN_WINDOW_SIZE,
        Ok(Default::default()),
    );
    let mut frame = eframe::Frame::_new_kittest();
    for theme in [settings::Theme::Dark, settings::Theme::Light] {
        app.core.lock().unwrap().settings.theme = theme;
        app.go(ActivePage::Remote);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, MIN_WINDOW_SIZE.into())),
            ..Default::default()
        };
        let out = ctx.run(input.clone(), |ctx| app.update(ctx, &mut frame));
        assert!(out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(label) if label.galley.text().ends_with(t("remote.server_title"))
        )));

        app.go(ActivePage::Settings);
        for zone in [
            cockpit::SettingsZone::All,
            cockpit::SettingsZone::General,
            cockpit::SettingsZone::Accounts,
            cockpit::SettingsZone::Quota,
            cockpit::SettingsZone::Notifications,
            cockpit::SettingsZone::Data,
        ] {
            app.desk.settings_zone = zone;
            let out = ctx.run(input.clone(), |ctx| app.update(ctx, &mut frame));
            if zone == cockpit::SettingsZone::General {
                assert!(out.shapes.iter().any(|s| matches!(
                    &s.shape,
                    egui::Shape::Text(label) if label.galley.text().ends_with(t("settings.general_title"))
                )));
            }
        }
    }
}

#[test]
fn explicit_import_preserves_metadata_and_never_reverts_renewal() {
    use discovery::Import::*;
    let dir = fsutil::TestDir::new();
    let mut c = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    let pid = ProviderId::Claude;
    assert_eq!(c.import_current(pid, false), NotSignedIn);
    claude_fixture(&c, "a", 1);
    let Added(id) = c.import_current(pid, false) else { panic!("expired login not imported") };
    assert_eq!(c.vault.profiles()[0].name, "fixture@example.test");
    assert_eq!(c.import_current(pid, false), Unchanged(id));
    claude_fixture(&c, "b", 1);
    assert!(matches!(c.import_current(pid, false), Added(_)));
    assert_eq!(c.vault.profiles()[1].name, "fixture@example.test (2)");
    c.vault.update_metadata(id, "Work", Some("note".into()), ColorTag::Blue).unwrap();
    c.settings.archived.insert(id);
    claude_fixture(&c, "a", 2200000000000);
    assert_eq!(c.import_current(pid, false), Updated(id));
    let p = &c.vault.profiles()[0];
    assert_eq!(p.name, "Work");
    assert_eq!(p.note.as_deref(), Some("note"));
    assert_eq!(p.color_tag, ColorTag::Blue);
    assert!(c.settings.archived.contains(&id));
    let newer = c.claude.capture().unwrap();
    claude_fixture(&c, "a", 2100000000000);
    assert_eq!(c.import_current(pid, false), Unchanged(id));
    assert!(c.vault.snapshot(id).unwrap() == newer);
}

#[test]
fn explicit_import_rejects_unknown_stale_endpoint_and_unreadable_logins() {
    use discovery::Import::*;
    let dir = fsutil::TestDir::new();
    let mut c = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    claude_fixture(&c, "a", 1);
    std::fs::remove_file(c.claude.global().unwrap()).unwrap();
    assert_eq!(c.import_current(ProviderId::Claude, false), NotRecognised("import.unknown"));
    std::fs::create_dir_all(&c.codex.0).unwrap();
    let path = c.codex.0.join("auth.json");
    std::fs::write(&path, br#"{"OPENAI_API_KEY":"fixture"}"#).unwrap();
    assert_eq!(c.import_current(ProviderId::Codex, false), NotRecognised("import.endpoint"));
    std::fs::write(&path, b"invalid").unwrap();
    assert_eq!(c.import_current(ProviderId::Codex, false), Failed("import.read_error"));
    let stale = Snapshot::Agy {
        primary: b"{}".to_vec(), unified: None, source: providers::AgySource::File, possibly_stale: true,
    };
    assert_eq!(c.import_snapshot(ProviderId::Agy, stale, true).unwrap(), NotRecognised("providers.agy.stale"));
    assert!(c.vault.profiles().is_empty());
    std::fs::write(c.claude.global().unwrap(), br#"{"oauthAccount":{"accountUuid":"x","organizationName":"Team"}}"#).unwrap();
    assert!(matches!(c.import_current(ProviderId::Claude, false), Added(_)));
    assert_eq!(c.vault.profiles()[0].name, "Team");
}

#[test]
fn damaged_profile_can_be_deleted() {
    let dir = fsutil::TestDir::new();
    let mut c = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    claude_fixture(&c, "a", 2100000000000);
    let discovery::Import::Added(id) = c.import_current(ProviderId::Claude, false) else { panic!("not imported") };
    let snapshot = c.vault_root.join("profiles").join(id.to_string()).join("snapshot.dpapi");
    std::fs::write(&snapshot, b"damaged").unwrap();
    assert!(c.vault.snapshot(id).is_err());
    c.delete_profile(ProviderId::Claude, id).unwrap();
    assert!(c.vault.profiles().is_empty() && !snapshot.exists());
}

#[test]
fn ignored_and_deleted_identities_survive_restart_and_explicit_import_clears_them() {
    use discovery::Import::*;
    let dir = fsutil::TestDir::new();
    let paths = || fixture(&dir.0);
    let reload = || AppCore::new(paths(), settings::load_settings(&paths().vault_root));
    let mut c = reload();
    let pid = ProviderId::Claude;
    claude_fixture(&c, "deleted", 2100000000000);
    let id = c.import_current(pid, false).id().unwrap();
    claude_fixture(&c, "ignored", 2100000000000);
    c.refresh_provider_status(pid);
    c.ignore_current(pid);
    c.delete_profile(pid, id).unwrap();
    let mut c = reload();
    assert_eq!(c.settings.ignored[&pid].len(), 2);
    assert!(!serde_json::to_string(&c.settings.ignored).unwrap().contains("demo"));
    for org in ["deleted", "ignored"] {
        claude_fixture(&c, org, 2200000000000);
        for _ in 0..2 {
            c.refresh_provider_status(pid);
            c.reconcile(pid).unwrap();
        }
        assert!(!c.pending_local(pid));
        assert_eq!(c.import_current(pid, false), Skipped);
    }
    assert!(c.vault.profiles().is_empty());
    assert!(matches!(c.import_current(pid, true), Added(_)));
    assert!(matches!(reload().import_current(pid, false), Unchanged(_)));
    claude_fixture(&c, "deleted", 2200000000000);
    c.save_explicit(pid, None, "manual", c.claude.capture().unwrap(), false).unwrap();
    assert!(reload().settings.ignored[&pid].is_empty());
}

#[test]
fn undo_uses_actual_live_login_and_rejects_external_changes_or_expiry() {
    use switching::{SwitchIntent::*, SwitchOutcome::*};
    let dir = fsutil::TestDir::new();
    let mut c = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    let pid = ProviderId::Claude;
    claude_fixture(&c, "a", 2100000000000);
    let a = c.import_current(pid, false).id().unwrap();
    claude_fixture(&c, "b", 2100000000000);
    let b = c.import_current(pid, false).id().unwrap();
    claude_fixture(&c, "a", 2100000000000);
    assert!(matches!(c.switch_profile(pid, b, Manual).unwrap(), Switched(_)));
    assert!(matches!(c.switch_profile(pid, a, Undo).unwrap(), Switched(_)));
    assert_eq!(c.displayed_active_id(pid), Some(a));
    assert!(!c.switches.contains_key(&pid));
    c.switch_profile(pid, b, Manual).unwrap();
    claude_fixture(&c, "outside", 2100000000000);
    assert!(c.switch_profile(pid, a, Undo).is_err());
    assert_eq!(c.displayed_active_id(pid), None);
    claude_fixture(&c, "b", 2100000000000);
    c.switches.get_mut(&pid).unwrap().started -= Duration::from_secs(61);
    assert!(c.switch_profile(pid, a, Undo).is_err());
    assert_eq!(c.displayed_active_id(pid), Some(b));
}

#[test]
fn unsaved_login_requires_a_choice_bound_to_the_live_snapshot() {
    use switching::{SwitchIntent::*, SwitchOutcome::*};
    let dir = fsutil::TestDir::new();
    let mut c = AppCore::new(fixture(&dir.0), Ok(Default::default()));
    let pid = ProviderId::Claude;
    claude_fixture(&c, "saved", 2100000000000);
    let id = c.import_current(pid, false).id().unwrap();
    claude_fixture(&c, "outside", 2100000000000);
    let original = c.claude.capture().unwrap();
    for policy in [Policy::Ask, Policy::Close, Policy::Now] {
        c.settings.switch_policy = policy;
        assert!(matches!(c.switch_profile(pid, id, Manual).unwrap(), Unsaved(_)));
        assert!(original == c.claude.capture().unwrap());
    }
    let Unsaved(signature) = c.switch_profile(pid, id, Manual).unwrap() else { panic!() };
    claude_fixture(&c, "changed", 2100000000000);
    assert!(c.switch_profile(pid, id, Confirmed { signature, save: false }).is_err());
    let Unsaved(signature) = c.switch_profile(pid, id, Manual).unwrap() else { panic!() };
    c.switch_profile(pid, id, Confirmed { signature, save: true }).unwrap();
    assert_eq!(c.vault.profiles().len(), 2);
    assert_eq!(c.displayed_active_id(pid), Some(id));
    claude_fixture(&c, "outside", 2100000000000);
    let Unsaved(signature) = c.switch_profile(pid, id, Manual).unwrap() else { panic!() };
    c.switch_profile(pid, id, Confirmed { signature, save: false }).unwrap();
    assert_eq!(c.vault.profiles().len(), 2);
    assert_eq!(c.displayed_active_id(pid), Some(id));
}

#[test]
fn import_queues_manual_quota_even_when_archived_but_obeys_pauses() {
    let dir = fsutil::TestDir::new();
    let ctx = egui::Context::default();
    let mut app = App::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        fixture(&dir.0), MIN_WINDOW_SIZE, Ok(Default::default()),
    );
    let pid = ProviderId::Claude;
    {
        let mut c = app.core.lock().unwrap();
        assert!(!c.settings.auto_check_quota);
        // Own the worker queue so no HTTP worker is started.
        assert!(c.scheduler.enqueue(pid, Uuid::nil(), true, false));
    }
    for expiry in [2100000000000, 2200000000000, 2200000000000] {
        claude_fixture(&app.core.lock().unwrap(), "a", expiry);
        app.import_one(pid, false, &ctx);
        let mut c = app.core.lock().unwrap();
        let id = c.displayed_active_id(pid).unwrap();
        assert_eq!(c.scheduler.next_job(pid), Some((id, false)));
        assert!(c.quota_loading.remove(&id));
        c.settings.archived.insert(id);
    }
    app.core.lock().unwrap().scheduler.providers.entry(pid).or_default().rate_limited_until =
        Some(Utc::now() + chrono::Duration::hours(1));
    app.import_one(pid, false, &ctx);
    let mut c = app.core.lock().unwrap();
    assert_eq!(c.scheduler.next_job(pid), Some((Uuid::nil(), true)));
    assert!(c.quota_loading.is_empty());
}
