use crate::{fsutil, i18n::t};
use eframe::egui;
use chrono::{Local, Utc};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}}};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    Viewer,
    Chat,
    Operator,
    Full,
}

impl Role {
    pub fn allows(self, method: &tiny_http::Method, path: &str) -> bool {
        use tiny_http::Method::{Get, Post};
        if self == Self::Full { return true; }
        match method {
            Get => matches!(path, "/" | "/api/status" | "/api/overview" | "/api/profiles" |
                "/api/settings" | "/api/activity" | "/api/stats" | "/api/sessions" | "/api/runs")
                || path.starts_with("/api/sessions/") || path.starts_with("/api/runs/")
                || (self != Self::Viewer && path == "/api/folders"),
            Post => path == "/api/stats/report"
                || (self == Self::Operator && (path == "/api/quota/check"
                    || path.starts_with("/api/profiles/") && path.ends_with("/switch")))
                || (self != Self::Viewer && (path == "/api/sessions/new"
                    || path.starts_with("/api/sessions/") && path.ends_with("/prompt"))),
            _ => false,
        }
    }

    pub fn constrain(self, body: &mut serde_json::Value) {
        if self != Self::Full && body.is_object() {
            body["plan"] = true.into();
            body["force"] = false.into();
            body.as_object_mut().unwrap().remove("permission");
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Viewer => t("devices.viewer"),
            Self::Chat => t("devices.chat"),
            Self::Operator => t("devices.operator"),
            Self::Full => t("devices.full"),
        }
    }

    pub fn select(&mut self, ui: &mut egui::Ui, id: impl std::hash::Hash) {
        egui::ComboBox::from_id_salt(id).selected_text(self.label()).show_ui(ui, |ui| {
            for role in [Self::Viewer, Self::Chat, Self::Operator, Self::Full] {
                ui.selectable_value(self, role, role.label());
            }
        });
    }
}

#[derive(Clone, Default)]
pub struct Lease {
    revoked: Arc<AtomicBool>,
    expires: i64,
}
impl Lease {
    pub fn invalid(&self) -> bool {
        self.revoked.load(Ordering::Acquire) || self.expires != 0 && Utc::now().timestamp() >= self.expires
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Device {
    name: String,
    role: Role,
    last_seen: i64,
    expires: i64,
    #[serde(skip)]
    revoked: Arc<AtomicBool>,
}

pub struct Devices {
    path: PathBuf,
    devices: BTreeMap<Uuid, Device>,
    failed: bool,
}

impl Devices {
    pub fn load(root: &std::path::Path) -> anyhow::Result<Self> {
        let path = root.join("remote-devices.json");
        let devices = fsutil::read(&path)?.map(|data| serde_json::from_slice(&data)).transpose()?.unwrap_or_default();
        Ok(Self { path, devices, failed: false })
    }

    fn update(&mut self, id: Uuid, device: Option<Device>) -> anyhow::Result<()> {
        let mut next = self.devices.clone();
        next.remove(&id);
        next.retain(|_, d| d.expires > Utc::now().timestamp());
        if let Some(d) = device { next.insert(id, d); }
        fsutil::atomic_write(&self.path, &serde_json::to_vec(&next)?)?;
        if let Some(old) = self.devices.get(&id) {
            old.revoked.store(true, Ordering::Release);
        }
        self.devices = next;
        Ok(())
    }

    pub fn register(&mut self, id: Uuid, role: Role, agent: &str, now: i64) -> anyhow::Result<()> {
        let os = ["iPhone", "iPad", "Android", "Windows", "Macintosh", "Linux"].into_iter()
            .find(|s| agent.contains(s)).unwrap_or("Web");
        let browser = ["Edg", "Firefox", "Chrome", "Safari"].into_iter()
            .find(|s| agent.contains(s)).unwrap_or("");
        self.update(id, Some(Device { name: format!("{os} {browser}"), role, last_seen: now,
            expires: now + super::auth::LOGIN_SECONDS, revoked: Arc::default() }))
    }

    pub fn lookup(&mut self, id: Uuid, now: i64) -> Option<(Role, Lease)> {
        let d = self.devices.get_mut(&id)?;
        if now >= d.expires { return None; }
        d.last_seen = now;
        Some((d.role, Lease { revoked: d.revoked.clone(), expires: d.expires }))
    }

    pub fn revoke(&mut self, id: Uuid) -> anyhow::Result<()> {
        if self.devices.contains_key(&id) { self.update(id, None)?; }
        Ok(())
    }

    pub fn list(&self, current: Option<Uuid>) -> serde_json::Value {
        let now = Utc::now().timestamp();
        let rows: Vec<_> = self.devices.iter().filter(|(_, d)| d.expires > now).map(|(&id, d)| {
            serde_json::json!({"id":id,"current":Some(id)==current,"name":d.name,"role":d.role,"last_seen":d.last_seen})
        }).collect();
        serde_json::json!(rows)
    }

    pub fn set_role(&mut self, id: Uuid, role: Role) -> anyhow::Result<()> {
        let device = self.devices.get(&id).ok_or_else(|| anyhow::anyhow!("Unknown device"))?;
        self.update(id, Some(Device { role, revoked: Arc::default(), ..device.clone() }))
    }

    pub fn show(&mut self, ui: &mut egui::Ui) {
        let now = Utc::now().timestamp();
        let mut change = None;
        for (&id, device) in &self.devices {
            if device.expires <= now { continue; }
            crate::ui_theme::inset_box(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let p = crate::ui_theme::palette(ui);
                    ui.label(crate::ui_theme::semibold(format!("{} · {:.8}", device.name, id.to_string())));
                    if let Some(time) = chrono::DateTime::from_timestamp(device.last_seen, 0) {
                        ui.label(crate::ui_theme::mono(time.with_timezone(&Local).format("%d/%m %H:%M").to_string()).size(12.0).color(p.text_muted));
                    }
                    let mut role = device.role;
                    role.select(ui, id);
                    if role != device.role {
                        change = Some((id, Some(role)));
                    }
                    if ui.add(crate::ui_theme::danger_button(ui, t("devices.revoke"))).clicked() {
                        change = Some((id, None));
                    }
                });
            });
            ui.add_space(4.0);
        }
        if let Some((id, role)) = change {
            self.failed = match role {
                Some(role) => self.set_role(id, role),
                None => self.revoke(id),
            }.is_err();
        }
        if self.failed { ui.colored_label(ui.visuals().error_fg_color, t("desk.save_error")); }
    }
}
