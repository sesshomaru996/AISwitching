use super::*;
use anyhow::{Context, Result, ensure};
use std::os::windows::process::CommandExt;

fn isolated_provider(pid: ProviderId, home: &Path) -> Result<Box<dyn Provider>> {
    Ok(match pid {
        ProviderId::Codex => Box::new(Codex(home.to_owned())),
        ProviderId::Claude => Box::new(Claude { config: home.to_owned(), home: home.to_owned() }),
        ProviderId::Agy => anyhow::bail!(t("desk.unsupported")),
    })
}

fn command(pid: ProviderId, project: &Path, home: &Path) -> Result<Command> {
    ensure!(project.is_absolute() && project.is_dir(), t("desk.launch_error"));
    let search = login::CliSearchEnv::from_system();
    let exe = match pid {
        ProviderId::Codex => login::find_codex_cli(&search),
        ProviderId::Claude => login::find_claude_cli(&search),
        _ => None,
    }
    .filter(|p| p.is_absolute() && p.is_file())
    .context(t("desk.launch_error"))?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(project).creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE);
    for key in [
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_API_KEY",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        cmd.env_remove(key);
    }
    cmd.env(if pid == ProviderId::Codex { "CODEX_HOME" } else { "CLAUDE_CONFIG_DIR" }, home);
    Ok(cmd)
}

// A unique home prevents two terminals from overwriting each other's live login.
// Keep the CLI transcript, but not the native credential files, after exit.
struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        for file in [
            "auth.json",
            "config.toml",
            ".credentials.json",
            ".claude.json",
            ".config.json",
            "settings.json",
        ] {
            let _ = std::fs::remove_file(self.0.join(file));
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

fn run(core: &Mutex<AppCore>, pid: ProviderId, id: Uuid, project: &Path) -> Result<()> {
    let (root, initial) = {
        let c = core.lock().unwrap();
        ensure!(
            c.vault.profiles().iter().any(|p| p.id == id && p.provider == pid)
                && !c.settings.archived.contains(&id),
            t("main.missing")
        );
        (c.vault_root.join("instances"), c.vault.snapshot(id)?)
    };
    std::fs::create_dir_all(&root)?;
    let dir = root.join(Uuid::new_v4().to_string());
    std::fs::create_dir(&dir)?;
    let home = Home(dir);
    let mut cmd = command(pid, project, &home.0)?;
    let provider = isolated_provider(pid, &home.0)?;
    if pid == ProviderId::Codex {
        std::fs::write(home.0.join("config.toml"), b"cli_auth_credentials_store = \"file\"\n")?;
    }
    let mut tx = Transaction::default();
    provider.apply(&initial, &mut tx)?;
    tx.commit()?;
    fsutil::atomic_write(
        &home.0.join("aiswitching.json"),
        &serde_json::to_vec(&serde_json::json!({"profile_id":id,"provider":pid}))?,
    )?;
    let status = cmd.status()?;
    if let Ok(updated) = provider.capture() {
        if updated != initial
            && discovery::stable_identity(provider.as_ref(), &updated)
            && discovery::stable_identity(provider.as_ref(), &initial)
            && provider.identity(&initial).key == provider.identity(&updated).key
        {
            let mut c = core.lock().unwrap();
            let AppCore { vault, .. } = &mut *c;
            if vault.snapshot(id)? == initial {
                let name =
                    vault.profiles().iter().find(|p| p.id == id).context(t("main.missing"))?.name.clone();
                vault.save_with_active(provider.as_ref(), Some(id), &name, updated, false)?;
            }
        }
    }
    ensure!(status.success(), t("desk.launch_error"));
    Ok(())
}

impl App {
    pub(super) fn launch_project(&mut self, ui: &mut egui::Ui, pid: ProviderId, path: &str) {
        if pid == ProviderId::Agy || self.stats.privacy {
            return;
        }
        let key = project_key(pid, path);
        let (profiles, default) = {
            let c = self.core.lock().unwrap();
            let profiles: Vec<_> = c
                .vault
                .profiles()
                .iter()
                .filter(|p| p.provider == pid && !c.settings.archived.contains(&p.id))
                .map(|p| (p.id, p.display_name().to_owned()))
                .collect();
            (
                profiles,
                c.settings.project_profiles.get(&key).copied().or_else(|| c.displayed_active_id(pid)),
            )
        };
        let Some(first) = profiles.first() else { return };
        let selected = self.desk.project.entry(key.clone()).or_insert(default.unwrap_or(first.0));
        if !profiles.iter().any(|p| p.0 == *selected) {
            *selected = first.0;
        }
        let protected = self.core.lock().unwrap().settings.protected_projects.contains(&key);
        let mut protect = protected;
        let mut forget = false;
        let mut save = false;
        let mut launch = false;
        crate::ui_theme::section(ui, t("desk.launch"), t("desk.launch"), "", false, |ui| {
            ui.small(path);
            ui.small(t("desk.isolation"));
            crate::ui_theme::combo(&key)
                .selected_text(&profiles.iter().find(|p| p.0 == *selected).unwrap().1)
                .show_ui(ui, |ui| {
                    for (id, name) in profiles {
                        ui.selectable_value(selected, id, name);
                    }
                });
            save = crate::ui_theme::button(ui, t("desk.default")).clicked();
            forget = crate::ui_theme::button(ui, t("aff.forget")).clicked();
            crate::ui_theme::check(ui, &mut protect, t("aff.protect"));
            launch = crate::ui_theme::button(ui, t("desk.terminal")).clicked();
        });
        let id = *selected;
        if save || forget || protected != protect {
            self.edit_preferences(|s| {
                if save { s.project_profiles.insert(key.clone(), id); }
                if forget { s.project_profiles.remove(&key); }
                if protect { s.protected_projects.insert(key); }
                else { s.protected_projects.remove(&key); }
            });
        }
        if launch {
            let core = self.core.clone();
            let project = PathBuf::from(path);
            let ctx = ui.ctx().clone();
            if !core.lock().unwrap().terminals.insert(id) {
                core.lock().unwrap().set_notice(NoticeKind::Warning, t("desk.duplicate_terminal"));
                return;
            }
            std::thread::spawn(move || {
                let result = run(&core, pid, id, &project);
                let mut c = core.lock().unwrap();
                c.terminals.remove(&id);
                if result.is_err() {
                    c.set_notice(NoticeKind::Error, t("desk.launch_error"));
                }
                ctx.request_repaint();
            });
        }
    }
}

#[test]
fn isolated_codex_never_changes_default_home() {
    let dir = fsutil::TestDir::new();
    let p = isolated_provider(ProviderId::Codex, &dir.0).unwrap();
    let snapshot = Snapshot::Codex(br#"{"tokens":{"access_token":"fixture"}}"#.to_vec());
    let mut tx = Transaction::default();
    p.apply(&snapshot, &mut tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(p.capture().unwrap(), snapshot);
    drop(Home(dir.0.clone()));
    assert!(!dir.0.join("auth.json").exists());
}

pub(crate) fn project_key(pid: ProviderId, path: &str) -> String {
    format!("{}:{}", pid.slug(), path.to_lowercase())
}

impl App {
    pub(super) fn affinity_ui(&mut self, ui: &mut egui::Ui, session: &sessions::SessionSummary) {
        if session.instance.is_some() || self.stats.privacy { return }
        let pid = session.tool;
        let key = session.project_dir.as_deref().map(|dir| project_key(pid, dir));
        let c = self.core.lock().unwrap();
        let current = c.displayed_active_id(pid);
        let preferred = key.as_ref().and_then(|k| c.settings.project_profiles.get(k)).copied();
        let name = |id| c.vault.profiles().iter().find(|p| Some(p.id) == id && p.provider == pid && !c.settings.archived.contains(&p.id))
            .map(|p| p.display_name().to_owned());
        let mut switch = None;
        ui.horizontal_wrapped(|ui| {
            ui.small(format!("{}: {}", t("aff.current"), name(current).as_deref().unwrap_or(t("ui.unlinked"))));
            for (label, id) in [("aff.project", preferred), ("aff.previous", session.profile_id.filter(|v| Some(*v) != preferred))] {
                let Some(id) = id.filter(|v| Some(*v) != current) else { continue };
                let account = name(Some(id));
                let quota = c.quotas.get(pid, id).and_then(|entry| match &entry.report.state {
                    QuotaState::Ok { .. } if entry.error.is_none() && !quota::cache::stale(&entry.report, Utc::now()) =>
                        Some(entry.report.state.counted_windows().map(|w| format!("{} {:.0}%",w.label,w.remaining_percent)).collect::<Vec<_>>().join(" · ")),
                    _ => None,
                });
                ui.colored_label(ui.visuals().warn_fg_color, format!("{}: {} {}", t(label), account.as_deref().unwrap_or(t("ui.unlinked")), quota.unwrap_or_default()));
                if account.is_some() && crate::ui_theme::button(ui, t("aff.switch")).clicked() { switch = Some(id); }
            }
        });
        drop(c);
        if let Some(id) = switch { self.action_request_switch(pid, id, ui.ctx()); }
    }
}

#[test]
fn project_keys_separate_providers_and_ignore_case() {
    assert_eq!(project_key(ProviderId::Codex,"D:\\Repo"),project_key(ProviderId::Codex,"d:\\repo"));
    assert_ne!(project_key(ProviderId::Claude,"project"), project_key(ProviderId::Codex,"project"));
}
