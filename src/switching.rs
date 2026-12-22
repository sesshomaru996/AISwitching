use super::*;

pub(super) enum SwitchIntent {
    Manual,
    Automatic(Uuid),
    Confirmed { signature: String, save: bool },
    Undo,
}

pub(super) enum SwitchOutcome {
    Unsaved(String),
    Switched(String),
}

pub(super) struct SwitchNotice {
    target: Uuid,
    identity: Option<String>,
    previous: Option<Uuid>,
    pub(super) started: Instant,
    count: Option<usize>,
}

const UNDO_WINDOW: Duration = Duration::from_secs(60);

impl AppCore {
    pub(super) fn switch_profile(
        &mut self,
        pid: ProviderId,
        id: Uuid,
        intent: SwitchIntent,
    ) -> anyhow::Result<SwitchOutcome> {
        use SwitchIntent::*;
        anyhow::ensure!(
            self.vault
                .profiles()
                .iter()
                .any(|p| p.provider == pid && p.id == id)
                && (matches!(intent, Undo) || !self.settings.archived.contains(&id)),
            t("main.missing")
        );
        let live = self
            .provider(pid)
            .capture_optional()
            .map_err(|_| anyhow::anyhow!(t("import.read_error")))?;
        self.observe(pid, live.as_ref());
        let mut previous = self.displayed_active_id(pid);
        match &intent {
            Undo => {
                let valid = self.switches.get(&pid).is_some_and(|n| {
                    n.started.elapsed() < UNDO_WINDOW
                        && n.previous == Some(id)
                        && previous == Some(n.target)
                        && n.identity.as_ref() == self.discovery.identities.get(&pid)
                });
                anyhow::ensure!(valid, t("switch.undo_changed"));
            }
            Automatic(from) => anyhow::ensure!(previous == Some(*from), t("desk.skipped")),
            Manual | Confirmed { .. } => {
                if let Some(snapshot) = live
                    .as_ref()
                    .filter(|s| previous.is_none() && quota::is_snapshot_oauth(s))
                {
                    let current = &self.discovery.fingerprints[&pid];
                    let Confirmed { signature, save } = &intent else {
                        return Ok(SwitchOutcome::Unsaved(current.clone()));
                    };
                    anyhow::ensure!(signature == current, t("fsutil.changed"));
                    if *save {
                        anyhow::ensure!(
                            !matches!(
                                snapshot,
                                Snapshot::Agy {
                                    possibly_stale: true,
                                    ..
                                }
                            ),
                            t("providers.agy.stale")
                        );
                        let name = self.unique_name(pid, snapshot);
                        previous = Some(self.save_explicit(pid, None, &name, snapshot.clone(), true)?);
                    }
                } else if matches!(intent, Confirmed { .. }) {
                    anyhow::bail!(t("fsutil.changed"));
                }
            }
        }
        let name = self.commit_switch(pid, id, live.as_ref())?;
        if self.settings.switch_policy == Policy::Now && matches!(intent, Manual | Confirmed { .. }) {
            self.switches.insert(
                pid,
                SwitchNotice {
                    target: id,
                    identity: self.discovery.identities.get(&pid).cloned(),
                    previous: previous.filter(|&p| p != id),
                    started: Instant::now(),
                    count: None,
                },
            );
        }
        Ok(SwitchOutcome::Switched(name))
    }
}

impl App {
    pub(super) fn perform_switch_profile(
        &mut self,
        pid: ProviderId,
        id: Uuid,
        ctx: &egui::Context,
        intent: SwitchIntent,
    ) -> bool {
        let (result, model, started) = {
            let mut c = self.core.lock().unwrap();
            let result = c.switch_profile(pid, id, intent);
            if let Err(error) = &result {
                c.set_notice(NoticeKind::Error, tr!("main.not_switched", error = error));
            }
            (result, c.tray_model(), c.switches.get(&pid).map(|n| n.started))
        };
        sync_tray_model(&self.tray, model);
        let name = match result {
            Ok(SwitchOutcome::Unsaved(signature)) => {
                self.modal = Some(Modal::Unsaved { pid, id, signature });
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                return false;
            }
            Err(err) => {
                let text = err.to_string();
                show_tray_balloon(
                    &self.tray,
                    t("main.failed"),
                    if self.stats.privacy {
                        t("desk.unverified")
                    } else {
                        &text
                    },
                    true,
                );
                return false;
            }
            Ok(SwitchOutcome::Switched(name)) => name,
        };
        quota_worker::after_switch(&self.core, &self.tray, ctx, pid, id);
        let (title, body) = format_switch_notification(
            pid,
            if self.core.lock().unwrap().settings.privacy {
                "•••"
            } else {
                &name
            },
        );
        show_tray_balloon(&self.tray, &title, &body, false);

        let core = self.core.clone();
        let state = self.sessions_state.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let scan = sessions::process::scan(true);
            let count = scan.as_ref().ok().and_then(|_| {
                let state = state.lock().unwrap();
                state.last_refreshed?;
                Some(sessions::SessionCounts::open_for_switch(&state.sessions, pid))
            });
            let mut c = core.lock().unwrap();
            if let Ok(scan) = scan {
                c.running_procs.insert(pid, scan.labels_for(pid));
            }
            if let Some(n) = c.switches.get_mut(&pid).filter(|n| Some(n.started) == started) {
                n.count = count;
            }
            ctx.request_repaint();
        });
        true
    }

    pub(super) fn switch_notices(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut undo = None;
        let mut c = self.core.lock().unwrap();
        if c.settings.show_switch_migration {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("switch.migration"));
                if ui.button(t("ui.close")).clicked() {
                    c.settings.show_switch_migration = false;
                }
            });
        }
        c.switches.retain(|_, n| n.started.elapsed() < UNDO_WINDOW);
        for (&pid, n) in &c.switches {
            ctx.request_repaint_after(UNDO_WINDOW.saturating_sub(n.started.elapsed()));
            ui.horizontal_wrapped(|ui| {
                ui.label(crate::ui_theme::semibold(pid.display_name()));
                ui.label(match n.count {
                    Some(count) => tr!("switch.sessions", count = count),
                    None => t("switch.unknown").into(),
                });
                if let Some(id) = n.previous {
                    if ui
                        .add_enabled(
                            self.pre_switch_rx.is_none() && self.modal.is_none(),
                            egui::Button::new(t("switch.undo")),
                        )
                        .clicked()
                    {
                        undo = Some((pid, id));
                    }
                }
            });
        }
        drop(c);
        if let Some((pid, id)) = undo {
            self.perform_switch_profile(pid, id, ctx, SwitchIntent::Undo);
        }
    }
}
