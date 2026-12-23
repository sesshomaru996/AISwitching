//! Pictures of the real window with invented accounts and sessions, for checking the design by eye.
//! `AI_CENTER_SHOTS=<folder> cargo test shots -- --ignored` writes one BMP per scene.
use super::*;
use std::sync::LazyLock;
use winit::platform::windows::EventLoopBuilderExtWindows;

/// Sample text, one item per line; `\n` marks a line break.
pub(super) fn line(i: usize) -> &'static str {
    static TEXT: LazyLock<Vec<String>> = LazyLock::new(|| {
        include_str!("../tests/fixtures/shots.txt")
            .lines()
            .map(|l| l.replace("\\n", "\n"))
            .collect()
    });
    &TEXT[i]
}

struct Scene {
    name: &'static str,
    size: [f32; 2],
    dark: bool,
    scale: f32,
    set: fn(&mut App),
}

fn scenes() -> Vec<Scene> {
    let quota = |app: &mut App| app.page = ActivePage::Quota;
    let mut all = vec![];
    for (name, size, dark, scale) in [
        ("quota-en-1500", [1500., 900.], false, 1.),
        ("quota-agy-dark", [1400., 1000.], true, 1.),
        ("quota-agy-light", [1400., 1000.], false, 1.),
        ("api-key-panel", [1400., 1000.], false, 1.),
        ("quota-sections", [1500., 1800.], true, 1.),
        ("dark", [1400., 880.], true, 1.),
        ("light", [1400., 880.], false, 1.),
        ("dark-150", [1240., 760.], true, 1.5),
        ("light-small", [820., 560.], false, 1.),
    ] {
        all.push(Scene {
            name,
            size,
            dark,
            scale,
            set: quota,
        });
    }
    for (name, dark, set) in [
        (
            "quota-overlay",
            true,
            (|app| {
                app.page = ActivePage::Quota;
                app.desk.schedule.overlay = true;
            }) as fn(&mut App),
        ),
        ("sessions-dark", true, |app| app.page = ActivePage::Sessions),
        ("sessions-light", false, |app| {
            app.page = ActivePage::Sessions
        }),
        ("sessions-all", true, |app| {
            app.open_sessions(None, None, None)
        }),
        ("sessions-activity", true, |app| {
            app.session_workspace.tab = 1
        }),
        ("sessions-composer", true, |app| {
            app.session_workspace.tab = 0;
            app.session_workspace.composer = (0..5).map(line).collect::<Vec<_>>().join("\n");
        }),
        ("sessions-approval", true, approval),
        ("sessions-approval-light", false, approval),
        ("sessions-820", false, |app| {
            approval(app);
            app.session_workspace.detail_open = true;
        }),
        ("sessions-list-820", false, |app| {
            app.session_workspace.detail_open = false
        }),
        ("new-session", true, |app| {
            app.session_workspace.new_open = true
        }),
        ("preview", false, |app| {
            app.session_workspace.preview =
                Some(app.sessions_state.lock().unwrap().sessions.as_ref().clone())
        }),
        ("resume", true, |app| {
            app.session_workspace.resume =
                Some(app.sessions_state.lock().unwrap().sessions[0].key())
        }),
        ("send-anyway", false, |app| {
            app.open_sessions(None, None, None);
            app.session_workspace.detail_open = true;
            let mut state = app.sessions_state.lock().unwrap();
            state.selected_key = Some(state.sessions[2].key());
            app.session_workspace.composer_key = state.selected_key.clone();
            app.session_workspace.composer = line(5).into();
            app.session_workspace.send_confirm = true;
        }),
        ("stats-820", true, |app| app.page = ActivePage::Stats),
        ("stats-dark", true, |app| app.page = ActivePage::Stats),
        ("stats-light", false, |app| app.page = ActivePage::Stats),
        ("skills-dark", true, |_| {}),
        ("skills-light", false, |_| {}),
        ("skills-820", true, |_| {}),
        ("skills-copy", true, |_| {}),
        ("mcp-server-dark", true, |_| {}),
        ("mcp-server-820", true, |_| {}),
        ("mcp-server-light", false, |_| {}),
        ("mcp-server-empty", true, |_| {}),
        ("mcp-dark", true, |_| {}),
        ("mcp-light", false, |_| {}),
        ("mcp-820", true, |_| {}),
        ("mcp-copy", true, |_| {}),
        ("settings-dark", true, |app| app.page = ActivePage::Settings),
        ("settings-light", false, |app| {
            app.page = ActivePage::Settings
        }),
        ("settings-820", true, |app| app.page = ActivePage::Settings),
        ("settings-quota", true, |app| {
            app.desk.settings_zone = cockpit::SettingsZone::Quota
        }),
        ("settings-routing", false, |app| app.desk.routing = true),
        ("settings-accounts", true, |app| {
            app.desk.settings_zone = cockpit::SettingsZone::Accounts
        }),
        ("settings-alerts", false, |app| {
            app.desk.settings_zone = cockpit::SettingsZone::Notifications
        }),
        ("settings-data", true, |app| {
            app.desk.settings_zone = cockpit::SettingsZone::Data
        }),
        ("activity-log", true, |app| {
            app.core
                .lock()
                .unwrap()
                .logs
                .push(LogLevel::Success, t("ui.saved"));
            app.show_log_panel = true;
        }),
        ("prices", false, |app| app.stats.prices_open = true),
        ("remote-dark", true, |app| app.page = ActivePage::Remote),
        ("remote-820", false, remote_on),
        ("remote-on", true, remote_on),
        ("pairing", false, |app| {
            remote_on(app);
            *app.remote_server.as_ref().unwrap().pairing.lock().unwrap() = Some(
                remote::auth::Pairing::new("http://192.0.2.10:8080/", Instant::now()),
            );
        }),
        ("review", true, |app| {
            app.page = ActivePage::Quota;
            app.desk.review = Some(vec![(
                ProviderId::Claude,
                "demo@example.test".into(),
                "demo".into(),
                true,
            )]);
        }),
        ("quota-switch", false, |app| {
            let c = app.core.lock().unwrap();
            let profiles = c.vault.profiles();
            app.desk.prompt = Some((ProviderId::Agy, profiles[4].id, profiles[5].id));
        }),
        ("pending", true, |app| {
            app.pre_switch_rx = Some(mpsc::channel().1)
        }),
        ("unsaved", false, |app| {
            app.modal = Some(Modal::Unsaved {
                pid: ProviderId::Claude,
                id: Uuid::nil(),
                signature: "demo".into(),
            })
        }),
        ("agy-error", true, |app| {
            app.modal = Some(Modal::AgySaveError(t("desk.save_error").into()))
        }),
        ("endpoint", false, |app| {
            app.modal = Some(Modal::Endpoint {
                provider: ProviderId::Codex,
                name: "Demo".into(),
                base_url: "https://example.test".into(),
                key: String::new(),
                model: "demo".into(),
            })
        }),
        ("save-current", true, |app| {
            app.modal = Some(Modal::SaveCurrent {
                provider: ProviderId::Codex,
                snapshot: Snapshot::Codex(b"{}".to_vec()),
                duplicate: Some((Uuid::nil(), "demo@example.test".into())),
                activate: false,
            })
        }),
        ("edit-profile", false, |app| {
            app.modal = Some(Modal::EditProfile {
                id: Uuid::nil(),
                name: "Demo".into(),
                note: String::new(),
                color_tag: ColorTag::None,
            })
        }),
        ("switch-list", false, |app| running(app, Stage::Ask)),
        ("switch-list-dark", true, |app| running(app, Stage::Ask)),
        ("confirm-close", false, |app| running(app, Stage::Confirm)),
        ("login-progress", true, |app| {
            app.login_session = Some(LoginSession::fixture());
            app.modal = Some(Modal::AddAccount {
                provider: ProviderId::Codex,
            });
        }),
        ("vault-export", false, |app| {
            app.modal = Some(Modal::ExportVault {
                path: String::new(),
                passphrase: String::new(),
                confirm_passphrase: String::new(),
                show_passphrase: false,
                error: None,
            })
        }),
        ("vault-import", true, |app| {
            app.modal = Some(Modal::ImportVault {
                path: String::new(),
                passphrase: String::new(),
                show_passphrase: false,
                overwrite_duplicates: false,
                error: None,
            })
        }),
        ("palette", true, |app| {
            app.page = ActivePage::Quota;
            app.desk.palette = true;
        }),
        ("add-account", false, |app| {
            app.desk.palette = false;
            app.modal = Some(Modal::AddAccount {
                provider: ProviderId::Claude,
            });
        }),
        ("delete", true, |app| {
            app.modal = Some(Modal::ConfirmDelete {
                id: Uuid::nil(),
                name: "du-an@example.test".into(),
            })
        }),
    ] {
        let size = if name.starts_with("mcp-server") {
            [if name.ends_with("820") { 820. } else { 1400. }, 1160.]
        } else if name.ends_with("820") {
            [820., 560.]
        } else if name == "quota-overlay" {
            [1000., 700.]
        } else {
            [1400., 880.]
        };
        all.push(Scene {
            name,
            size,
            dark,
            scale: 1.,
            set,
        });
    }
    all
}

fn running(app: &mut App, stage: Stage) {
    use sessions::process::Kind::*;
    app.modal = Some(Modal::ConfirmSwitchRunning {
        stage,
        request: SwitchRequest {
            provider: ProviderId::Claude,
            profile_id: Uuid::nil(),
            profile_name: "demo@example.test".into(),
            processes: [Cli, Helper, Desktop, Unverified("ui.unverified")].into_iter().enumerate().map(|(i,kind)| sessions::process::RunningProcess {
                pid: 100 + i as u32,
                session_candidate: kind == Cli,
                kind, checked:kind.default_checked(), path:None,
                tool: ProviderId::Claude,
                name: "claude".into(),
                creation_filetime: None,
            }).collect(),
            sessions: {
                let mut sessions = app.sessions_state.lock().unwrap().sessions.as_ref().clone();
                for (i, session) in sessions.iter_mut().enumerate() {
                    session.pid = Some(100 + i as u32);
                }
                sessions
            },
            scan_failed: false,
        },
    });
}
fn remote_on(app: &mut App) {
    app.page = ActivePage::Remote;
    let mut c = app.core.lock().unwrap();
    c.settings.remote.enabled = true;
    let mut devices = remote::devices::Devices::load(&c.vault_root).unwrap();
    devices
        .register(
            Uuid::nil(),
            remote::devices::Role::Viewer,
            "Android",
            Utc::now().timestamp(),
        )
        .unwrap();
    app.remote_server = Some(remote::api::RemoteServer::fixture(devices));
}
fn prepare(app: &mut App, scene: &Scene) {
    app.modal = None;
    app.desk.review = None;
    app.desk.prompt = None;
    app.pre_switch_rx = None;
    app.login_session = None;
    app.show_log_panel = false;
    app.stats.prices_open = false;
    app.remote_server = None;
    app.core.lock().unwrap().settings.remote.enabled = false;
    app.session_workspace.new_open = false;
    app.session_workspace.resume = None;
    app.session_workspace.preview = None;
    app.session_workspace.send_confirm = false;
    app.desk.palette = false;
    app.desk.schedule.overlay = false;
    app.desk.schedule.expand_sections = scene.name == "quota-sections";
    if scene.name == "api-key-panel" {
        let core = app.core.lock().unwrap();
        let p = core.vault.profiles().iter().find(|p| p.info.auth_kind == "endpoint").unwrap();
        app.endpoint_checks.insert(p.id, endpoint::Check::fixture(p));
        app.desk.detail = Some(p.id);
    } else if scene.name.starts_with("quota-agy") || app.desk.schedule.expand_sections {
        let pid = if app.desk.schedule.expand_sections {
            ProviderId::Claude
        } else {
            ProviderId::Agy
        };
        app.desk.detail = app.core.lock().unwrap().displayed_active_id(pid);
    } else if scene.name == "dark" {
        app.desk.detail = None;
    }
    if scene.name.starts_with("settings") {
        app.page = ActivePage::Settings;
    }
    app.core.lock().unwrap().settings.quota_policy.mode = if scene.name == "settings-routing" {
        scheduler::SwitchMode::Automatic
    } else {
        scheduler::SwitchMode::Suggest
    };
    app.desk.routing = false;
    if scene.name == "settings-routing" {
        app.desk.settings_zone = cockpit::SettingsZone::Quota;
    }
    if scene.name == "settings-dark"
        || scene.name == "settings-light"
        || scene.name == "settings-820"
    {
        app.desk.settings_zone = cockpit::SettingsZone::General;
    }
    if matches!(
        scene.name,
        "new-session" | "preview" | "resume" | "send-anyway"
    ) {
        app.page = ActivePage::Sessions;
        app.session_workspace.detail_open = true;
        app.session_workspace.tab = 0;
        let mut state = app.sessions_state.lock().unwrap();
        state.selected_key = Some(state.sessions[0].key());
    }
    if scene.name.starts_with("mcp-") {
        app.page = ActivePage::Settings;
        app.desk.settings_zone = cockpit::SettingsZone::Mcp;
        let server=scene.name.starts_with("mcp-server");
        let mut core=app.core.lock().unwrap();
        core.settings.handoff.enabled=server;
        core.settings.handoff.folders = if server && scene.name != "mcp-server-empty" {
            [
                r"\\?\C:\Projects\Atlas",
                r"\\?\D:\Clients\Northwind Trading\2026\Storefront redesign\packages\checkout-web",
                r"\\?\C:\Projects\Atlas\services\billing",
                r"\\?\D:\Archive\Orion",
            ]
            .map(String::from)
            .into()
        } else {
            vec![]
        };
        app.desk.mcp.seed_folders(&core.settings.handoff.folders, scene.name == "mcp-server-820");
        app.desk.mcp.seed(&core, scene.name == "mcp-copy");
        app.desk.mcp.seed_jobs(server);
    }
    if scene.name.starts_with("skills-") {
        app.page = ActivePage::Settings;
        app.desk.settings_zone = cockpit::SettingsZone::Skills;
        app.desk.skills.seed(&app.core.lock().unwrap(), scene.name == "skills-copy");
    }
    (scene.set)(app);
}
pub(super) fn approval(app: &mut App) {
    app.open_sessions(None, None, None);
    let mut state = app.sessions_state.lock().unwrap();
    let s = &state.sessions[1];
    app.session_workspace.sample_runs = vec![remote::runner::Run {
        id: Uuid::nil(),
        tool: s.tool,
        session_id: Some(s.id.clone()),
        instance: None,
        status: remote::runner::RunStatus::Running,
        reason: None,
        output: String::new(),
        exit_code: None,
        cwd: s.project_dir.as_ref().unwrap().into(),
        model: None,
        adapter: String::new(),
        can_steer: false,
        usage: None,
        approval: Some(serde_json::json!({"request_id":"demo", "title":line(8),
            "detail":line(9), "allow_session":true})),
    }];
    state.selected_key = Some(s.key());
}

pub(super) fn seed(app: &App, profiles: &[Profile]) {
    let now = Utc::now();
    let hours = chrono::Duration::hours;
    let window = |label: &str, left: f32, reset: i64| QuotaWindow {
        group: None,
        description: None,
        kind: None,
        label: label.into(),
        remaining_percent: left,
        reset_at: Some(now + hours(reset)),
        disabled: false,
    };
    let mut c = app.core.lock().unwrap();
    // (use per hour, percent left, hours to the weekly reset)
    for (p, (rate, left, reset)) in profiles.iter().zip([
        (0.8, 64., 62),
        (1.6, 41., 130),
        (0., 88., 30),
        (0.4, 57., 90),
        (2.4, 11., 70),
        (0., 76., 190),
    ]) {
        for minutes in [180, 120, 60, 0] {
            let used = rate * minutes as f32 / 60.;
            let windows = if p.provider == ProviderId::Agy {
                let grouped =
                    |group: &str, models: &str, label, pct, hours, disabled| QuotaWindow {
                        group: Some(group.into()),
                        description: Some(models.into()),
                        disabled,
                        ..window(label, pct, hours)
                    };
                vec![
                    grouped(
                        "Gemini Models",
                        "Gemini Neon, Gemini Flash, Gemini Pro",
                        "weekly",
                        left + used,
                        reset,
                        false,
                    ),
                    grouped(
                        "Gemini Models",
                        "Gemini Neon, Gemini Flash, Gemini Pro",
                        "5h",
                        90.,
                        3,
                        false,
                    ),
                    grouped(
                        "Claude and GPT models",
                        "Claude, GPT",
                        "weekly",
                        0.,
                        60,
                        false,
                    ),
                    grouped("Claude and GPT models", "Claude, GPT", "5h", 0., 1, true),
                ]
            } else {
                vec![
                    window(t("quota.claude.five_hours"), 72., 3),
                    window(t("quota.claude.seven_days"), left + used, reset),
                ]
            };
            c.quotas.record(
                p.provider,
                p.id,
                QuotaReport {
                    fetched_at: now - chrono::Duration::minutes(minutes),
                    retry_after: None,
                    state: QuotaState::Ok {
                        plan: p.plan.clone(),
                        limit_reached: false,
                        windows,
                    },
                },
            );
        }
    }
    for i in [0, 2, 4] {
        c.discovery
            .live
            .insert(profiles[i].provider, profiles[i].id);
    }
    let ids: Vec<_> = profiles.iter().map(|p| p.id).collect();
    drop(c);
    let mut state = app.sessions_state.lock().unwrap();
    let make = |i: usize,
                title: &str,
                tool,
                project: &str,
                status,
                activity: sessions::Activity,
                minutes| {
        let mut s: SessionSummary = serde_json::from_value(serde_json::json!({
            "tool": tool, "id": format!("demo-{i}"), "project_dir": format!("D:\\Demo\\{project}"),
            "started": now - hours(2), "last_activity": now - chrono::Duration::minutes(minutes),
            "status": status, "activity": activity, "account_label": profiles[[0,2,4,1,3][i]].name, "title": title,
            "model": "demo-model", "log_path": null, "file_size": 0, "partial_only": false, "note": null,
            "profile_id": ids[[0,2,4,1,3][i]],
            "tokens": sessions::TokenUsage { total_tokens: 41_000 * (i as u64 + 1), ..Default::default() },
        })).unwrap();
        s.log_mtime = s.last_activity;
        s.tool_present = status != SessionStatus::Finished;
        s
    };
    use SessionStatus::*;
    use sessions::Activity as A;
    state.sessions = Arc::new(vec![
        make(
            0,
            line(0),
            ProviderId::Claude,
            "cua-hang",
            Running,
            A::Tool,
            0,
        ),
        make(
            1,
            line(1),
            ProviderId::Codex,
            "cua-hang",
            Running,
            A::Approval,
            2,
        ),
        make(
            2,
            line(2),
            ProviderId::Agy,
            "tai-lieu",
            Idle,
            A::Completed,
            14,
        ),
        make(
            3,
            line(3),
            ProviderId::Claude,
            "bao-cao",
            Finished,
            A::Completed,
            95,
        ),
        make(
            4,
            line(4),
            ProviderId::Codex,
            "may-chu",
            Finished,
            A::Interrupted,
            400,
        ),
    ]);
    let event = |kind, text: &str, minutes, tool: Option<&str>| SessionEvent {
        time: Some(now - chrono::Duration::minutes(minutes)),
        kind,
        text: text.into(),
        tool_name: tool.map(Into::into),
        meta: Default::default(),
    };
    use sessions::EventKind::*;
    state.last_refreshed = Some(now);
    state.stats.counts = sessions::SessionCounts::of(state.sessions.iter());
    state.selected_key = Some((ProviderId::Claude, "demo-0".into()));
    state.selected_events = Arc::new(vec![
        event(User, line(5), 20, None),
        event(
            ToolCall,
            "{\"file_path\":\"src/auth.rs\"}",
            19,
            Some("Read"),
        ),
        event(ToolResult, line(6), 19, Some("Read")),
        event(
            ToolCall,
            "{\"command\":\"cargo test auth\"}",
            12,
            Some("Bash"),
        ),
        event(ToolResult, "12 passed", 11, Some("Bash")),
        event(Assistant, line(7), 3, None),
    ]);
}

struct Shots {
    app: App,
    scenes: Vec<Scene>,
    at: usize,
    frames: u32,
    folder: PathBuf,
}

fn save_bmp(path: &Path, image: &egui::ColorImage) {
    let [w, h] = image.size;
    let bytes = (w * h * 4) as u32;
    let mut out = b"BM".to_vec();
    for n in [
        54 + bytes,
        0,
        54,
        40,
        w as u32,
        (-(h as i32)) as u32,
        1 | 32 << 16,
        0,
        bytes,
        2835,
        2835,
        0,
        0,
    ] {
        out.extend(n.to_le_bytes());
    }
    for p in &image.pixels {
        out.extend([p.b(), p.g(), p.r(), 255]);
    }
    std::fs::write(path, out).unwrap();
}

impl eframe::App for Shots {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = shot {
            save_bmp(
                &self
                    .folder
                    .join(format!("{}.bmp", self.scenes[self.at].name)),
                &image,
            );
            self.at += 1;
            self.frames = 0;
        }
        let Some(scene) = self.scenes.get(self.at) else {
            self.app.allow_exit.store(true, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        if self.frames == 0 {
            i18n::TEST_VI
                .set(scene.name != "quota-en-1500" && env::var_os("AI_CENTER_SHOTS_EN").is_none());
            ctx.set_theme(if scene.dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            ctx.set_pixels_per_point(scene.scale);
        }
        if self.frames == 2 {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(scene.size.into()));
        }
        if self.frames == 5 {
            prepare(&mut self.app, scene);
        }
        if self.frames == 14 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        self.frames += 1;
        self.app.render_desktop(ctx);
        ctx.request_repaint();
    }
}

pub(super) fn fixture(dir: &fsutil::TestDir) -> (AppPaths, Vec<Profile>) {
    let paths = AppPaths {
        vault_root: dir.0.join("vault"),
        codex_home: dir.0.join("codex"),
        claude_config: dir.0.join("claude"),
        user_home: dir.0.clone(),
        gemini_dir: dir.0.join("gemini"),
    };
    let now = Utc::now();
    let profiles: Vec<Profile> = [
        (ProviderId::Claude, "ca-nhan@example.test", "Max", "oauth"),
        (ProviderId::Claude, "cong-ty@example.test", "Pro", "oauth"),
        (ProviderId::Codex, "du-an@example.test", "Plus", "oauth"),
        (ProviderId::Codex, "du-phong@example.test", "Pro", "oauth"),
        (
            ProviderId::Agy,
            "lan@example.test",
            "Google AI Pro",
            "oauth",
        ),
        (
            ProviderId::Agy,
            "minh@example.test",
            "Google AI Pro",
            "oauth",
        ),
        (
            ProviderId::Codex,
            "chua-kiem-tra@example.test",
            "Plus",
            "oauth",
        ),
        (ProviderId::Codex, "Demo API", "", "endpoint"),
    ]
    .map(|(provider, name, plan, kind)| Profile {
        id: Uuid::new_v4(),
        provider,
        name: name.into(),
        label: None,
        plan: Some(plan.into()),
        info: providers::ProfileInfo {
            auth_kind: kind.into(),
            base_url: (kind == "endpoint").then(|| "https://example.test/v1".into()),
            model: (kind == "endpoint").then(|| "demo-model".into()),
            ..Default::default()
        },
        note: None,
        color_tag: ColorTag::None,
        created_at: now,
        updated_at: now,
        last_used: None,
    })
    .into();
    std::fs::create_dir_all(&paths.vault_root).unwrap();
    let active: HashMap<_, _> = [0, 2, 4]
        .map(|i| (profiles[i].provider, profiles[i].id))
        .into();
    std::fs::write(
        paths.vault_root.join("profiles.json"),
        serde_json::to_vec(&serde_json::json!({"active": active, "profiles": profiles})).unwrap(),
    )
    .unwrap();
    (paths, profiles)
}

#[test]
#[ignore = "opens a window; writes pictures to AI_CENTER_SHOTS"]
fn shots() {
    let folder = PathBuf::from(env::var_os("AI_CENTER_SHOTS").expect("set AI_CENTER_SHOTS"));
    std::fs::create_dir_all(&folder).unwrap();
    i18n::TEST_VI.set(env::var_os("AI_CENTER_SHOTS_EN").is_none());
    let dir = fsutil::TestDir::new();
    let (paths, profiles) = fixture(&dir);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400., 880.])
            .with_position([-6000., 100.])
            .with_active(false)
            .with_taskbar(false),
        event_loop_builder: Some(Box::new(|b| {
            b.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "AI Center shots",
        options,
        Box::new(move |cc| {
            let mut app = App::new(
                cc,
                paths,
                [1400., 880.],
                Ok(AppSettings {
                    auto_suggestion_dismissed: true,
                    ..Default::default()
                }),
            );
            seed(&app, &profiles);
            app.stats.seed_shots();
            ui_theme::apply_style(&cc.egui_ctx, false);
            Ok(Box::new(Shots {
                app,
                scenes: scenes(),
                at: 0,
                frames: 0,
                folder,
            }))
        }),
    )
    .unwrap();
}

#[test]
fn session_layout_matrix() {
    let dir = fsutil::TestDir::new();
    let (paths, profiles) = fixture(&dir);
    let ctx = egui::Context::default();
    let mut app = App::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        paths,
        MIN_WINDOW_SIZE,
        Ok(AppSettings {
            auto_suggestion_dismissed: true,
            ..Default::default()
        }),
    );
    seed(&app, &profiles);
    app.open_sessions(None, None, None);
    {
        let mut state = app.sessions_state.lock().unwrap();
        state.selected_events = Arc::new(
            state
                .selected_events
                .iter()
                .cycle()
                .take(600)
                .cloned()
                .collect(),
        );
        let mut sessions = state.sessions.as_ref().clone();
        for i in 5..100 {
            let mut s = sessions[0].clone();
            s.id = format!("demo-{i}");
            s.title = format!("{i} {}", line(0).repeat(5));
            sessions.push(s);
        }
        state.sessions = Arc::new(sessions);
    }
    for vi in [false, true] {
        i18n::TEST_VI.set(vi);
        for dark in [false, true] {
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            for scale in [1., 1.5] {
                ui_theme::apply_style(&ctx, false);
                for width in [820., 1099., 1100., 1400.] {
                    let frame = |app: &mut App, events| {
                        let mut input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 560.),
                            )),
                            events,
                            ..Default::default()
                        };
                        input
                            .viewports
                            .get_mut(&egui::ViewportId::ROOT)
                            .unwrap()
                            .native_pixels_per_point = Some(scale);
                        let out = ctx.run(input, |ctx| {
                            egui::CentralPanel::default()
                                .frame(egui::Frame::NONE)
                                .show(ctx, |ui| app.shell(ui));
                        });
                        out.shapes
                            .into_iter()
                            .filter_map(|s| match s.shape {
                                egui::Shape::Text(text) => {
                                    let r = egui::Rect::from_min_size(text.pos, text.galley.size());
                                    assert!(
                                        r.left() >= -1. && r.right() <= width + 1.,
                                        "{width} {} {r:?}",
                                        text.galley.text()
                                    );
                                    Some((text.galley.text().to_owned(), r))
                                }
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    };
                    app.session_workspace.detail_open = false;
                    frame(&mut app, vec![]);
                    let list = frame(&mut app, vec![]);
                    for k in [
                        "sx.title",
                        "desktop.new",
                        "seven.filter",
                        "sx.working",
                        "sx.needs_you",
                        "sx.open",
                        "sx.done",
                        "sx.all",
                    ] {
                        assert!(
                            list.iter().any(|(text, _)| text.starts_with(t(k))),
                            "{width} {k} {list:?}"
                        );
                    }
                    assert_eq!(
                        list.iter().any(|(text, _)| text == t("desktop.send")),
                        width >= 1100.
                    );
                    let pos = egui::pos2(186., 395.);
                    frame(
                        &mut app,
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0., -320.),
                                modifiers: Default::default(),
                            },
                        ],
                    );
                    for _ in 0..12 {
                        frame(&mut app, vec![]);
                    }
                    let before = frame(&mut app, vec![]);
                    let first = |labels: &[(String, egui::Rect)]| {
                        labels
                            .iter()
                            .find(|(text, r)| {
                                r.left() < 145.
                                    && text.chars().next().is_some_and(|c| c.is_ascii_digit())
                                    && text.contains(" ")
                            })
                            .cloned()
                    };
                    assert!(first(&before).is_some(), "{width} {before:?}");
                    app.session_workspace.detail_open = true;
                    frame(&mut app, vec![]);
                    let detail = frame(&mut app, vec![]);
                    for key in [
                        "sx.conversation",
                        "sx.timeline",
                        "sx.usage",
                        "sx.details",
                        "desktop.runs",
                        "terminal.live",
                        "seven.more",
                        "desktop.send",
                    ] {
                        assert!(
                            detail
                                .iter()
                                .any(|(s, r)| s == t(key) && r.bottom() <= 560. && r.top() >= 0.),
                            "{key} {width} {detail:?}"
                        );
                    }
                    if width < 1100. {
                        let back = egui::Event::Key {
                            key: egui::Key::ArrowLeft,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::ALT,
                        };
                        let after = frame(&mut app, vec![back]);
                        assert!(!app.session_workspace.detail_open);
                        assert_eq!(first(&before).unwrap().0, first(&after).unwrap().0);
                    }
                }
            }
        }
    }
    i18n::TEST_VI.set(false);
}

#[test]
fn quota_panel_scenes() {
    let dir = fsutil::TestDir::new();
    let (paths, profiles) = fixture(&dir);
    let ctx = egui::Context::default();
    let mut app = App::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        paths,
        MIN_WINDOW_SIZE,
        Ok(AppSettings {
            auto_suggestion_dismissed: true,
            ..Default::default()
        }),
    );
    seed(&app, &profiles);
    for scene in scenes().iter().filter(|s| {
        matches!(s.name, "quota-en-1500" | "quota-sections" | "api-key-panel" | "settings-routing")
            || s.name.starts_with("mcp-") || s.name.starts_with("skills-") || s.name.starts_with("quota-agy") || s.name.starts_with("switch-list")
    }) {
        ctx.set_theme(if scene.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        prepare(&mut app, scene);
        for vi in [false, true] {
            i18n::TEST_VI.set(vi);
            for scale in [1., 1.5] {
                let mut input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(scene.size[0], 3200.),
                    )),
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let mut render = || ctx.run(input.clone(), |ctx| app.render_desktop(ctx));
                render();
                let mut labels: Vec<(String, egui::Rect)> = vec![];
                let output = render();
                if scene.name.starts_with("mcp-") || scene.name.starts_with("skills-") {
                    let warning = if scene.name.starts_with("skills-") { t("skills.warning") } else { t("mcp.secret") };
                    let mut seen = false;
                    for shape in &output.shapes {
                        if let egui::Shape::Text(text) = &shape.shape {
                            let label = text.galley.text();
                            assert!(!label.contains("MCP_CANARY"));
                            let r = text.galley.rect.translate(text.pos.to_vec2());
                            if label == "docs" || [t("mcp.secret"),t("mcp.add"),t("mcp.added"),t("mcp.handoff"),t("mcp.result"),t("mcp.limit"),warning].contains(&label) {
                                assert!(r.right() <= scene.size[0]+1., "{} {label} {r:?}",scene.name);
                            }
                            if scene.name == "skills-820" || scene.name == "mcp-820" {
                                let names = ALL_PROVIDERS.map(|p| p.display_name());
                                if names.contains(&label) || [t("mcp.add"), t("mcp.all")].contains(&label) {
                                    assert!(!text.galley.elided && text.galley.rows.len() == 1 && r.right() <= scene.size[0], "{label} {r:?}");
                                }
                            }
                            seen |= label == if scene.name.starts_with("mcp-server") { t("mcp.result") } else if scene.name.ends_with("-copy") { warning } else { "docs" };
                        }
                    }
                    assert!(seen, "{}", scene.name);
                    continue;
                }
                if scene.name.starts_with("switch-list") {
                    for key in ["ui.proc_cli", "ui.helpers", "ui.proc_desktop", "ui.cannot_close"] {
                        assert!(output.shapes.iter().any(|s| matches!(&s.shape,
                            egui::Shape::Text(text) if text.galley.text() == t(key))), "missing {key}");
                    }
                    continue;
                }
                for shape in output.shapes {
                    if let egui::Shape::Text(text) = shape.shape {
                        let r = text
                            .galley
                            .rect
                            .translate(text.pos.to_vec2())
                            .intersect(shape.clip_rect);
                        if !r.is_positive() || (scene.name != "settings-routing" && r.left() < scene.size[0] - 300.) {
                            continue;
                        }
                        for (other, rect) in &labels {
                            let overlap = r.intersect(*rect);
                            assert!(
                                overlap.width() <= 0.5 || overlap.height() <= 0.5,
                                "{} {} {r:?} overlaps {other} {rect:?}",
                                scene.name,
                                text.galley.text()
                            );
                        }
                        labels.push((text.galley.text().into(), r));
                    }
                }
                let shown = |label: &str| labels.iter().any(|(s, _)| s == label);
                if scene.name.starts_with("quota-agy") {
                    for label in [
                        "Gemini Models",
                        "Claude and GPT models",
                        "11%",
                        "90%",
                        "0%",
                        t("seven.disabled"),
                        t("seven.shown"),
                    ] {
                        assert!(shown(label), "{}: {label}", scene.name);
                    }
                    assert!(!shown(t("main.limit")));
                    let top = |label: &str| labels.iter().find(|(s, _)| s == label).unwrap().1.top();
                    assert!(top("90%") < top("11%"));
                    assert!(top(t("seven.disabled")) < top("0%"));
                    assert_eq!(labels.iter().filter(|(s, _)| s == t("desk.in_use")).count(), 1);
                } else if scene.name == "settings-routing" {
                    for label in [t("route.rank"), t("route.rank_hint"), t("route.manual_only"), t("route.manual_hint")] {
                        assert!(shown(label), "missing {label}");
                    }
                } else if scene.name == "api-key-panel" {
                    for label in [t("ep.accepted"), "$42.00 / $50.00", "200", "124 ms", "demo-model", t("seven.check"), t("seven.more")] {
                        assert!(shown(label), "missing {label}");
                    }
                } else if scene.name == "quota-sections" {
                    for label in [
                        line(0),
                        t("route.pool"),
                        t("desk.created"),
                        t("route.rank"),
                        t("route.manual_only"),
                    ] {
                        assert!(shown(label), "missing {label}");
                    }
                }
            }
        }
    }
    i18n::TEST_VI.set(false);
}

#[test]
fn desktop_scene_matrix() {
    let dir = fsutil::TestDir::new();
    let (paths, profiles) = fixture(&dir);
    let ctx = egui::Context::default();
    let mut app = App::new(
        &eframe::CreationContext::_new_kittest(ctx.clone()),
        paths,
        MIN_WINDOW_SIZE,
        Ok(AppSettings {
            auto_suggestion_dismissed: true,
            ..Default::default()
        }),
    );
    seed(&app, &profiles);
    app.stats.seed_shots();
    let bounds = egui::Id::new("dialog-bounds");
    for vi in [false, true] {
        i18n::TEST_VI.set(vi);
        for dark in [false, true] {
            ctx.set_theme(if dark {
                egui::Theme::Dark
            } else {
                egui::Theme::Light
            });
            ui_theme::apply_style(&ctx, false);
            for scale in [1., 1.5] {
                for width in [820., 1099., 1100., 1400.] {
                    let screen =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 560.));
                    let mut input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(scale);
                    app.page = ActivePage::Stats;
                    for page in 0..=8 {
                        app.stats.shot_page(page);
                        let output = ctx.run(input.clone(), |ctx| app.render_desktop(ctx));
                        assert!(output.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(text) if text.galley.text()==t("stats.overview"))),"stats {page} width {width}");
                    }
                    app.stats.shot_page(0);
                    for scene in scenes().iter().skip_while(|s| s.name != "new-session") {
                        prepare(&mut app, scene);
                        let dialog = !scene.name.starts_with("settings")
                            && !scene.name.starts_with("stats")
                            && !scene.name.starts_with("remote")
                            && (!scene.name.starts_with("skills-") || scene.name == "skills-copy")
                            && (!scene.name.starts_with("mcp-") || scene.name == "mcp-copy");
                        let mut render = || {
                            ctx.run(input.clone(), |ctx| {
                                ctx.data_mut(|d| d.remove::<(egui::Rect, egui::Rect)>(bounds));
                                app.render_desktop(ctx);
                            })
                        };
                        render();
                        let output = render();
                        let name = scene.name;
                        let actual = ctx.data(|d| d.get_temp::<(egui::Rect, egui::Rect)>(bounds));
                        assert_eq!(
                            actual.is_some(),
                            dialog,
                            "{name} {width} {scale} {vi} {dark}"
                        );
                        if name.starts_with("switch-list") {
                            let (_, footer) = actual.unwrap();
                            assert!(footer.height() <= 46., "{name} {vi}: {footer:?}");
                            let mut right = footer.left() - 1.;
                            for key in ["ui.cancel", "ui.scan_again", "ui.manual_switch", "ui.close_switch"] {
                                let rect = output.shapes.iter().find_map(|s| match &s.shape {
                                    egui::Shape::Text(text) if text.galley.text() == t(key) => {
                                        let r = text.galley.rect.translate(text.pos.to_vec2());
                                        footer.contains(r.center()).then_some(r)
                                    }
                                    _ => None,
                                }).unwrap_or_else(|| panic!("{name}: missing {key}"));
                                assert!(rect.left() > right && footer.expand(1.).contains_rect(rect), "{key} {rect:?}");
                                right = rect.right();
                            }
                        }
                        if let Some((header, footer)) = actual {
                            assert!(
                                screen.expand(1.).contains_rect(header)
                                    && screen.expand(1.).contains_rect(footer),
                                "{name} {width} {scale}: {header:?} {footer:?}"
                            );
                        }
                        assert!(
                            output
                                .shapes
                                .iter()
                                .any(|s| matches!(s.shape, egui::Shape::Text(_))),
                            "{name}"
                        );
                        for shape in output.shapes {
                            if let egui::Shape::Text(label) = shape.shape {
                                assert!(!label.galley.text().contains("PERF WARNING"), "{name}");
                            }
                        }
                    }
                }
            }
        }
    }
    i18n::TEST_VI.set(false);
}
