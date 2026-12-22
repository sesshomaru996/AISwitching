//! Pictures of the real window with invented accounts and sessions, for checking the design by eye.
//! `AI_CENTER_SHOTS=<folder> cargo test shots -- --ignored` writes one BMP per scene.
use super::*;
use std::sync::LazyLock;
use winit::platform::windows::EventLoopBuilderExtWindows;

/// Sample text, one item per line; `\n` marks a line break.
fn line(i: usize) -> &'static str {
    static TEXT: LazyLock<Vec<String>> = LazyLock::new(|| {
        include_str!("../tests/fixtures/shots.txt").lines().map(|l| l.replace("\\n", "\n")).collect()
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
        ("dark", [1400., 880.], true, 1.),
        ("light", [1400., 880.], false, 1.),
        ("dark-150", [1240., 760.], true, 1.5),
        ("light-small", [820., 560.], false, 1.),
    ] {
        all.push(Scene { name, size, dark, scale, set: quota });
    }
    for (name, dark, set) in [
        ("quota-overlay", true, (|app| { app.page = ActivePage::Quota; app.desk.schedule.overlay = true; }) as fn(&mut App)),
        ("sessions-dark", true, |app| app.page = ActivePage::Sessions),
        ("sessions-light", false, |app| app.page = ActivePage::Sessions),
        ("stats-dark", true, |app| app.page = ActivePage::Stats),
        ("stats-light", false, |app| app.page = ActivePage::Stats),
        ("settings-dark", true, |app| app.page = ActivePage::Settings),
        ("settings-light", false, |app| app.page = ActivePage::Settings),
        ("remote-dark", true, |app| app.page = ActivePage::Remote),
        ("palette", true, |app| { app.page = ActivePage::Quota; app.desk.palette = true; }),
        ("add-account", false, |app| { app.desk.palette = false; app.modal = Some(Modal::AddAccount { provider: ProviderId::Claude }); }),
        ("delete", true, |app| app.modal = Some(Modal::ConfirmDelete { id: Uuid::nil(), name: "du-an@example.test".into() })),
    ] {
        let size = if name == "quota-overlay" { [1000., 700.] } else { [1400., 880.] };
        all.push(Scene { name, size, dark, scale: 1., set });
    }
    all
}

fn seed(app: &App, profiles: &[Profile]) {
    let now = Utc::now();
    let hours = chrono::Duration::hours;
    let window = |label: &str, left: f32, reset: i64| QuotaWindow {
        label: label.into(),
        remaining_percent: left,
        reset_at: Some(now + hours(reset)),
        disabled: false,
    };
    let mut c = app.core.lock().unwrap();
    // (use per hour, percent left, hours to the weekly reset)
    for (p, (rate, left, reset)) in profiles.iter().zip([
        (0.8, 64., 62), (1.6, 41., 130), (0., 88., 30), (0.4, 57., 90), (2.4, 9., 70), (0., 76., 190),
    ]) {
        for minutes in [180, 120, 60, 0] {
            let used = rate * minutes as f32 / 60.;
            let label = if p.provider == ProviderId::Agy { "Gemini weekly" } else { t("quota.claude.seven_days") };
            c.quotas.record(p.provider, p.id, QuotaReport {
                fetched_at: now - chrono::Duration::minutes(minutes),
                retry_after: None,
                state: QuotaState::Ok {
                    plan: p.plan.clone(),
                    limit_reached: false,
                    windows: vec![window(t("quota.claude.five_hours"), 72., 3), window(label, left + used, reset)],
                },
            });
        }
    }
    for i in [0, 2, 4] {
        c.discovery.live.insert(profiles[i].provider, profiles[i].id);
    }
    let ids: Vec<_> = profiles.iter().map(|p| p.id).collect();
    drop(c);
    let mut state = app.sessions_state.lock().unwrap();
    let make = |i: usize, title: &str, tool, project: &str, status, activity: sessions::Activity, minutes| {
        let mut s: SessionSummary = serde_json::from_value(serde_json::json!({
            "tool": tool, "id": format!("demo-{i}"), "project_dir": format!("D:\\Demo\\{project}"),
            "started": now - hours(2), "last_activity": now - chrono::Duration::minutes(minutes),
            "status": status, "activity": activity, "account_label": null, "title": title,
            "model": "demo-model", "log_path": null, "file_size": 0, "partial_only": false, "note": null,
            "profile_id": ids[i % ids.len()],
            "tokens": sessions::TokenUsage { total_tokens: 41_000 * (i as u64 + 1), ..Default::default() },
        })).unwrap();
        s.log_mtime = s.last_activity;
        s.tool_present = status != SessionStatus::Finished;
        s
    };
    use sessions::Activity as A;
    use SessionStatus::*;
    state.sessions = Arc::new(vec![
        make(0, line(0), ProviderId::Claude, "cua-hang", Running, A::Tool, 0),
        make(1, line(1), ProviderId::Codex, "cua-hang", Running, A::Approval, 2),
        make(2, line(2), ProviderId::Agy, "tai-lieu", Idle, A::Completed, 14),
        make(3, line(3), ProviderId::Claude, "bao-cao", Finished, A::Completed, 95),
        make(4, line(4), ProviderId::Codex, "may-chu", Finished, A::Interrupted, 400),
    ]);
    let event = |kind, text: &str, minutes, tool: Option<&str>| SessionEvent {
        time: Some(now - chrono::Duration::minutes(minutes)),
        kind, text: text.into(), tool_name: tool.map(Into::into), meta: Default::default(),
    };
    use sessions::EventKind::*;
    state.selected_key = Some((ProviderId::Claude, "demo-0".into()));
    state.selected_events = Arc::new(vec![
        event(User, line(5), 20, None),
        event(ToolCall, "{\"file_path\":\"src/auth.rs\"}", 19, Some("Read")),
        event(ToolResult, line(6), 19, Some("Read")),
        event(ToolCall, "{\"command\":\"cargo test auth\"}", 12, Some("Bash")),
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
    for n in [54 + bytes, 0, 54, 40, w as u32, (-(h as i32)) as u32, 1 | 32 << 16, 0, bytes, 2835, 2835, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    for p in &image.pixels {
        out.extend([p.b(), p.g(), p.r(), 255]);
    }
    std::fs::write(path, out).unwrap();
}

impl eframe::App for Shots {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let shot = ctx.input(|i| i.raw.events.iter().find_map(|e| match e {
            egui::Event::Screenshot { image, .. } => Some(image.clone()),
            _ => None,
        }));
        if let Some(image) = shot {
            save_bmp(&self.folder.join(format!("{}.bmp", self.scenes[self.at].name)), &image);
            self.at += 1;
            self.frames = 0;
        }
        let Some(scene) = self.scenes.get(self.at) else {
            self.app.allow_exit.store(true, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        if self.frames == 0 {
            ctx.set_theme(if scene.dark { egui::Theme::Dark } else { egui::Theme::Light });
            ctx.set_pixels_per_point(scene.scale);
        }
        if self.frames == 2 {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(scene.size.into()));
        }
        if self.frames == 5 {
            (scene.set)(&mut self.app);
        }
        if self.frames == 25 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        self.frames += 1;
        self.app.update(ctx, frame);
        ctx.request_repaint();
    }
}

#[test]
#[ignore = "opens a window; writes pictures to AI_CENTER_SHOTS"]
fn shots() {
    let folder = PathBuf::from(env::var_os("AI_CENTER_SHOTS").expect("set AI_CENTER_SHOTS"));
    std::fs::create_dir_all(&folder).unwrap();
    i18n::TEST_VI.set(env::var_os("AI_CENTER_SHOTS_EN").is_none());
    let dir = fsutil::TestDir::new();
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
        (ProviderId::Agy, "lan@example.test", "Google AI Pro", "oauth"),
        (ProviderId::Agy, "minh@example.test", "Google AI Pro", "oauth"),
        (ProviderId::Codex, "chua-kiem-tra@example.test", "Plus", "oauth"),
    ]
    .map(|(provider, name, plan, kind)| Profile {
        id: Uuid::new_v4(), provider, name: name.into(), label: None, plan: Some(plan.into()),
        info: providers::ProfileInfo { auth_kind: kind.into(), ..Default::default() },
        note: None, color_tag: ColorTag::None, created_at: now, updated_at: now, last_used: None,
    })
    .into();
    std::fs::create_dir_all(&paths.vault_root).unwrap();
    let active: HashMap<_, _> = [0, 2, 4].map(|i| (profiles[i].provider, profiles[i].id)).into();
    std::fs::write(
        paths.vault_root.join("profiles.json"),
        serde_json::to_vec(&serde_json::json!({"active": active, "profiles": profiles})).unwrap(),
    )
    .unwrap();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400., 880.])
            .with_position([-6000., 100.])
            .with_active(false)
            .with_taskbar(false),
        event_loop_builder: Some(Box::new(|b| { b.with_any_thread(true); })),
        ..Default::default()
    };
    eframe::run_native("AI Center shots", options, Box::new(move |cc| {
        let app = App::new(cc, paths, [1400., 880.], Ok(AppSettings { auto_suggestion_dismissed: true, ..Default::default() }));
        seed(&app, &profiles);
        Ok(Box::new(Shots { app, scenes: scenes(), at: 0, frames: 0, folder }))
    }))
    .unwrap();
}
