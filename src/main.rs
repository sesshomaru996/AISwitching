#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod dpapi;
mod fsutil;
mod process;
mod providers;
mod quota;
mod store;
mod wincred;

use crate::{
    fsutil::Transaction,
    providers::{Agy, Claude, Codex, Provider, ProviderId, Snapshot, Status},
    quota::{QuotaReport, QuotaState, QuotaWindow},
    store::{Profile, Vault},
    wincred::WindowsCredentials,
};
use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, RichText, Stroke, Vec2};
use std::{
    collections::{HashMap, HashSet},
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};
use uuid::Uuid;

const DEFAULT_WINDOW_SIZE: [f32; 2] = [940.0, 620.0];

fn main() -> eframe::Result<()> {
    let paths = AppPaths::from_env();
    let initial_size = store::read_window_size(&paths.vault_root).unwrap_or(DEFAULT_WINDOW_SIZE);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("AISwitching — Quản lý tài khoản CLI")
            .with_inner_size(initial_size)
            .with_min_inner_size([760.0, 500.0]),
        ..Default::default()
    };

    eframe::run_native(
        "AISwitching",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, paths, initial_size)))),
    )
}

struct AppPaths {
    vault_root: PathBuf,
    codex_home: PathBuf,
    claude_config: PathBuf,
    user_home: PathBuf,
    gemini_dir: PathBuf,
}

impl AppPaths {
    fn from_env() -> Self {
        let user_home = env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let appdata = env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| user_home.join("AppData").join("Roaming"));
        let vault_root = appdata.join("AISwitching");
        let codex_home = env::var_os("CODEX_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| user_home.join(".codex"));
        let claude_config = env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| user_home.join(".claude"));
        let gemini_dir = user_home.join(".gemini");
        Self {
            vault_root,
            codex_home,
            claude_config,
            user_home,
            gemini_dir,
        }
    }
}

enum BgEvent {
    QuotaResult { id: Uuid, report: QuotaReport },
    RunningProcesses { provider: ProviderId, procs: Vec<String> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

struct Notice {
    kind: NoticeKind,
    text: String,
}

enum Modal {
    SaveCurrent {
        provider: ProviderId,
        snapshot: Snapshot,
        duplicate: Option<(Uuid, String)>,
    },
    Endpoint { provider: ProviderId, name: String, base_url: String, key: String, model: String },
    Rename {
        id: Uuid,
        name: String,
    },
    ConfirmDelete {
        id: Uuid,
        name: String,
    },
}

struct App {
    vault_root: PathBuf,
    vault: Vault,
    codex: Codex,
    claude: Claude,
    agy: Agy<WindowsCredentials>,
    selected: ProviderId,
    statuses: HashMap<ProviderId, Status>,
    codex_mode: Option<String>,
    running_procs: HashMap<ProviderId, Vec<String>>,
    quotas: HashMap<Uuid, QuotaReport>,
    quota_loading: HashSet<Uuid>,
    bg_tx: Sender<BgEvent>,
    bg_rx: Receiver<BgEvent>,
    modal: Option<Modal>,
    notice: Notice,
    initial_size: [f32; 2],
    last_window_size: Option<[f32; 2]>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, paths: AppPaths, initial_size: [f32; 2]) -> Self {
        configure_fonts_and_theme(&cc.egui_ctx);

        let codex = Codex(paths.codex_home);
        let claude = Claude {
            config: paths.claude_config,
            home: paths.user_home,
        };
        let agy = Agy {
            gemini: paths.gemini_dir,
            credentials: WindowsCredentials,
        };

        let (vault, notice) = match Vault::load(paths.vault_root.clone()) {
            Ok(vault) => (
                vault,
                Notice {
                    kind: NoticeKind::Info,
                    text: "Sẵn sàng (chế độ chỉ đọc — chưa thay đổi dữ liệu đăng nhập).".into(),
                },
            ),
            Err(err) => (
                Vault::empty(paths.vault_root.clone()),
                Notice {
                    kind: NoticeKind::Error,
                    text: format!("Lỗi tải kho hồ sơ: {err:#}"),
                },
            ),
        };

        let (bg_tx, bg_rx) = mpsc::channel();

        let mut app = Self {
            vault_root: paths.vault_root,
            vault,
            codex,
            claude,
            agy,
            selected: ProviderId::Codex,
            statuses: HashMap::new(),
            codex_mode: None,
            running_procs: HashMap::new(),
            quotas: HashMap::new(),
            quota_loading: HashSet::new(),
            bg_tx,
            bg_rx,
            modal: None,
            notice,
            initial_size,
            last_window_size: None,
        };
        app.refresh_all_statuses();
        app
    }

    fn provider(&self, id: ProviderId) -> &dyn Provider {
        match id {
            ProviderId::Codex => &self.codex,
            ProviderId::Claude => &self.claude,
            ProviderId::Agy => &self.agy,
        }
    }

    fn refresh_all_statuses(&mut self) {
        for pid in [ProviderId::Codex, ProviderId::Claude, ProviderId::Agy] {
            let status = self.provider(pid).detect();
            self.statuses.insert(pid, status);
        }
        self.codex_mode = self.codex.mode().ok();
    }

    fn refresh_provider_status(&mut self, pid: ProviderId) {
        let status = self.provider(pid).detect();
        self.statuses.insert(pid, status);
        if pid == ProviderId::Codex {
            self.codex_mode = self.codex.mode().ok();
        }
    }

    fn set_notice(&mut self, kind: NoticeKind, text: impl Into<String>) {
        self.notice = Notice {
            kind,
            text: text.into(),
        };
    }

    fn drain_bg_events(&mut self) {
        while let Ok(event) = self.bg_rx.try_recv() {
            match event {
                BgEvent::QuotaResult { id, report } => {
                    self.quota_loading.remove(&id);
                    self.quotas.insert(id, report);
                }
                BgEvent::RunningProcesses { provider, procs } => {
                    self.running_procs.insert(provider, procs);
                }
            }
        }
    }

    fn spawn_process_check(&self, provider: ProviderId, ctx: egui::Context) {
        let tx = self.bg_tx.clone();
        std::thread::spawn(move || {
            let procs = process::running_for(provider);
            let _ = tx.send(BgEvent::RunningProcesses { provider, procs });
            ctx.request_repaint();
        });
    }

    fn is_live_agy_profile(&self, id: Uuid) -> bool {
        let Some(status) = self.statuses.get(&ProviderId::Agy) else {
            return false;
        };
        if !status.logged_in {
            return false;
        }
        if self.vault.active(ProviderId::Agy) == Some(id) {
            return true;
        }
        // Fallback: compare live agy identity key with saved profile snapshot
        if let (Ok(Some(live)), Ok(saved)) = (self.agy.capture_optional(), self.vault.snapshot(id)) {
            let live_id = self.agy.identity(&live);
            let saved_id = self.agy.identity(&saved);
            if live_id.key.is_some() && live_id.key == saved_id.key {
                return true;
            }
        }
        false
    }

    fn start_quota_check(&mut self, profile: &Profile, ctx: &egui::Context) {
        if self.quota_loading.contains(&profile.id) {
            return;
        }
        let snapshot = match self.vault.snapshot(profile.id) {
            Ok(snap) => snap,
            Err(err) => {
                self.quotas.insert(
                    profile.id,
                    QuotaReport::now(QuotaState::Error(format!("Không đọc được snapshot: {err:#}"))),
                );
                return;
            }
        };
        let is_live_agy = profile.provider == ProviderId::Agy && self.is_live_agy_profile(profile.id);
        let id = profile.id;
        let tx = self.bg_tx.clone();
        let ctx_clone = ctx.clone();
        self.quota_loading.insert(id);
        std::thread::spawn(move || {
            let report = quota::fetch_for_snapshot(&snapshot, is_live_agy);
            let _ = tx.send(BgEvent::QuotaResult { id, report });
            ctx_clone.request_repaint();
        });
    }

    fn action_begin_save_current(&mut self, pid: ProviderId) {
        let provider = self.provider(pid);
        let live = match provider.capture() {
            Ok(snap) => snap,
            Err(err) => {
                self.set_notice(NoticeKind::Warning, format!("Không thể lưu: {err:#}"));
                return;
            }
        };
        let identity = provider.identity(&live);
        let info = providers::profile_info(&live);
        let suggested_name = if info.auth_kind == "endpoint" {
            let host = info.base_url.as_deref().and_then(|s| s.split("//").nth(1)).and_then(|s| s.split('/').next()).unwrap_or("API");
            Some(format!("{} · {host}", identity.label.as_deref().unwrap_or("Endpoint")))
        } else { info.email.or_else(|| identity.label.clone()) }
            .unwrap_or_else(|| format!("{} mới", provider.display_name()));

        let duplicate = match self.vault.duplicate(provider, &live) {
            Ok(Some(dup_id)) => self
                .vault
                .profiles()
                .iter()
                .find(|p| p.id == dup_id)
                .map(|p| (dup_id, p.name.clone())),
            Ok(None) => None,
            Err(err) => {
                self.set_notice(NoticeKind::Error, format!("Không thể kiểm tra hồ sơ trùng: {err:#}"));
                return;
            }
        };

        if duplicate.is_none() {
            let result = match pid {
                ProviderId::Codex => self.vault.save(&self.codex, None, &suggested_name, live),
                ProviderId::Claude => self.vault.save(&self.claude, None, &suggested_name, live),
                ProviderId::Agy => self.vault.save(&self.agy, None, &suggested_name, live),
            };
            self.refresh_provider_status(pid);
            match result {
                Ok(_) => self.set_notice(NoticeKind::Success, format!("Đã lưu hồ sơ \"{suggested_name}\".")),
                Err(err) => self.set_notice(NoticeKind::Error, format!("Lưu hồ sơ thất bại: {err:#}")),
            }
            return;
        }
        self.modal = Some(Modal::SaveCurrent {
            provider: pid,
            snapshot: live,
            duplicate,
        });
    }

    fn action_switch_profile(&mut self, pid: ProviderId, id: Uuid, profile_name: &str, ctx: &egui::Context) {
        let result = match pid {
            ProviderId::Codex => self.vault.switch(&self.codex, id),
            ProviderId::Claude => self.vault.switch(&self.claude, id),
            ProviderId::Agy => self.vault.switch(&self.agy, id),
        };
        self.refresh_provider_status(pid);
        self.spawn_process_check(pid, ctx.clone());
        match result {
            Ok(()) => self.set_notice(
                NoticeKind::Success,
                format!(
                    "Đã chuyển sang \"{profile_name}\". Khởi động lại phiên Codex/Claude/agy đang chạy để dùng tài khoản mới."
                ),
            ),
            Err(err) => self.set_notice(NoticeKind::Error, format!("Chuyển tài khoản thất bại: {err:#}")),
        }
    }

    fn action_update_from_current(&mut self, pid: ProviderId, id: Uuid, profile_name: &str) {
        let live = match self.provider(pid).capture() {
            Ok(snap) => snap,
            Err(err) => {
                self.set_notice(NoticeKind::Warning, format!("Không thể cập nhật: {err:#}"));
                return;
            }
        };
        let result = match pid {
            ProviderId::Codex => self.vault.update(&self.codex, id, live),
            ProviderId::Claude => self.vault.update(&self.claude, id, live),
            ProviderId::Agy => self.vault.update(&self.agy, id, live),
        };
        self.refresh_provider_status(pid);
        match result {
            Ok(()) => self.set_notice(
                NoticeKind::Success,
                format!("Đã cập nhật hồ sơ \"{profile_name}\" từ phiên đăng nhập hiện tại."),
            ),
            Err(err) => self.set_notice(NoticeKind::Error, format!("Cập nhật thất bại: {err:#}")),
        }
    }

    fn action_switch_codex_to_file_mode(&mut self) {
        let mut tx = Transaction::default();
        if let Err(err) = self.codex.stage_file_mode(&mut tx) {
            self.set_notice(NoticeKind::Error, format!("Không thể đổi chế độ Codex: {err:#}"));
            return;
        }
        match self.vault.commit_with_backup(ProviderId::Codex, tx) {
            Ok(()) => {
                self.refresh_provider_status(ProviderId::Codex);
                self.set_notice(
                    NoticeKind::Success,
                    "Đã chuyển Codex sang lưu file (đã sao lưu config.toml). Hãy chạy `codex login` một lần rồi bấm Lưu tài khoản hiện tại.",
                );
            }
            Err(err) => self.set_notice(NoticeKind::Error, format!("Lưu config.toml thất bại: {err:#}")),
        }
    }

    fn open_backup_folder(&mut self) {
        let dir = self.vault.backup_root();
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.set_notice(NoticeKind::Error, format!("Không tạo được thư mục backup: {err}"));
            return;
        }
        if let Err(err) = Command::new("explorer.exe").arg(&dir).spawn() {
            self.set_notice(NoticeKind::Error, format!("Không mở được Explorer: {err}"));
        }
    }

    fn active_profile_name(&self, pid: ProviderId) -> Option<String> {
        let active_id = self.vault.active(pid)?;
        self.vault
            .profiles()
            .iter()
            .find(|p| p.id == active_id && p.provider == pid)
            .map(|p| p.name.clone())
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_bg_events();

        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.last_window_size = Some([rect.width(), rect.height()]);
        }

        // Bottom status bar
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(20, 22, 28))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 46, 56)))
                    .inner_margin(egui::Margin::symmetric(14, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (dot_color, text_color) = match self.notice.kind {
                        NoticeKind::Info => (Color32::from_rgb(120, 165, 240), Color32::from_rgb(205, 212, 224)),
                        NoticeKind::Success => (Color32::from_rgb(76, 195, 130), Color32::from_rgb(185, 238, 205)),
                        NoticeKind::Warning => (Color32::from_rgb(235, 185, 65), Color32::from_rgb(248, 222, 150)),
                        NoticeKind::Error => (Color32::from_rgb(235, 95, 95), Color32::from_rgb(252, 180, 180)),
                    };
                    ui.colored_label(dot_color, "●");
                    ui.add(
                        egui::Label::new(RichText::new(&self.notice.text).color(text_color).size(12.5))
                            .truncate(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Mở thư mục backup").clicked() {
                            self.open_backup_folder();
                        }
                    });
                });
            });

        // Left sidebar with 3 provider cards
        egui::SidePanel::left("provider_sidebar")
            .resizable(false)
            .exact_width(260.0)
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(22, 24, 30))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(40, 44, 54)))
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.label(RichText::new("AISwitching").size(20.0).strong().color(Color32::WHITE));
                ui.label(
                    RichText::new("Quản lý & chuyển đổi tài khoản CLI")
                        .size(12.0)
                        .color(Color32::from_rgb(150, 158, 174)),
                );
                ui.add_space(12.0);

                for pid in [ProviderId::Codex, ProviderId::Claude, ProviderId::Agy] {
                    self.render_sidebar_card(ui, pid);
                    ui.add_space(8.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT).with_cross_justify(true), |ui| {
                    if ui.button("Làm mới trạng thái").clicked() {
                        self.refresh_all_statuses();
                        self.set_notice(NoticeKind::Info, "Đã làm mới trạng thái 3 công cụ.");
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Mọi snapshot được mã hoá DPAPI (chỉ tài khoản Windows này đọc được).")
                            .size(11.0)
                            .color(Color32::from_rgb(120, 128, 144)),
                    );
                });
            });

        // Main panel
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(16, 18, 23))
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                self.render_main_panel(ui, ctx);
            });

        // Modals
        self.render_modal(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(size) = self.last_window_size {
            let changed = (size[0] - self.initial_size[0]).abs() > 2.0
                || (size[1] - self.initial_size[1]).abs() > 2.0;
            if changed {
                let _ = store::write_window_size(&self.vault_root, size);
            }
        }
    }
}

impl App {
    fn render_sidebar_card(&mut self, ui: &mut egui::Ui, pid: ProviderId) {
        let selected = self.selected == pid;
        let display_name = self.provider(pid).display_name();
        let active_name = self.active_profile_name(pid);
        let status = self.statuses.get(&pid);
        let installed = status.is_some_and(|s| s.installed);
        let logged_in = status.is_some_and(|s| s.logged_in);
        let live_label = status.and_then(|s| s.label.as_deref());
        let has_warning = status.is_some_and(|s| s.warning.is_some())
            || (pid == ProviderId::Codex && matches!(self.codex_mode.as_deref(), Some("keyring" | "auto")));

        let bg = if selected {
            Color32::from_rgb(35, 44, 62)
        } else {
            Color32::from_rgb(28, 31, 39)
        };
        let border = if selected {
            Stroke::new(1.5_f32, Color32::from_rgb(86, 142, 240))
        } else {
            Stroke::new(1.0_f32, Color32::from_rgb(46, 51, 63))
        };

        let frame = egui::Frame::NONE
            .fill(bg)
            .stroke(border)
            .corner_radius(8.0)
            .inner_margin(egui::Margin::same(10));

        let resp = frame
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(display_name).size(15.0).strong().color(Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (badge, color) = if installed {
                            ("Đã cài", Color32::from_rgb(76, 195, 130))
                        } else {
                            ("Chưa cài", Color32::from_rgb(135, 142, 156))
                        };
                        ui.label(RichText::new(badge).size(11.5).color(color));
                    });
                });

                ui.add_space(4.0);
                let live_text = if logged_in {
                    live_label.unwrap_or("Đã đăng nhập")
                } else {
                    "Chưa đăng nhập"
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Hiện tại: {live_text}"))
                            .size(12.0)
                            .color(if logged_in {
                                Color32::from_rgb(208, 216, 230)
                            } else {
                                Color32::from_rgb(130, 138, 152)
                            }),
                    )
                    .truncate(),
                );

                let active_text = active_name.as_deref().unwrap_or("Chưa lưu");
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Hồ sơ: {active_text}"))
                            .size(12.0)
                            .color(if active_name.is_some() {
                                Color32::from_rgb(130, 185, 250)
                            } else {
                                Color32::from_rgb(130, 138, 152)
                            }),
                    )
                    .truncate(),
                );

                if has_warning {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("⚠ Cần kiểm tra cấu hình")
                            .size(11.5)
                            .color(Color32::from_rgb(240, 190, 75)),
                    );
                }
            })
            .response
            .interact(egui::Sense::click());

        if resp.clicked() {
            self.selected = pid;
        }
    }

    fn render_main_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let pid = self.selected;
        let display_name = self.provider(pid).display_name();
        let profiles: Vec<Profile> = self
            .vault
            .profiles()
            .iter()
            .filter(|p| p.provider == pid)
            .cloned()
            .collect();
        let active_id = self.vault.active(pid);

        // Header row
        ui.horizontal(|ui| {
            ui.label(RichText::new(display_name).size(22.0).strong().color(Color32::WHITE));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let save_btn = egui::Button::new(
                    RichText::new("Lưu tài khoản hiện tại")
                        .color(Color32::WHITE)
                        .strong(),
                )
                .fill(Color32::from_rgb(46, 108, 214))
                .corner_radius(6.0);
                if ui.add(save_btn).clicked() {
                    self.action_begin_save_current(pid);
                }

                if pid != ProviderId::Agy && ui.button("Thêm endpoint thủ công").clicked() {
                    self.modal = Some(Modal::Endpoint { provider: pid, name: String::new(), base_url: String::new(), key: String::new(), model: String::new() });
                }
                if !profiles.is_empty() && ui.button("Kiểm tra tất cả").clicked() {
                    for profile in &profiles {
                        self.start_quota_check(profile, ctx);
                    }
                }
            });
        });

        ui.add_space(6.0);

        // Help text (SPEC line 56)
        egui::Frame::NONE
            .fill(Color32::from_rgb(24, 28, 36))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 48, 60)))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(
                        "Đăng xuất / đăng nhập tài khoản mới bằng lệnh `codex login`, `claude` → /login, hoặc `agy` rồi bấm Lưu tài khoản hiện tại.",
                    )
                    .size(12.0)
                    .color(Color32::from_rgb(172, 182, 198)),
                );
            });

        // Codex keyring/auto warning banner
        if pid == ProviderId::Codex {
            if let Some(mode @ ("keyring" | "auto")) = self.codex_mode.as_deref() {
                ui.add_space(8.0);
                let mut switch_to_file = false;
                egui::Frame::NONE
                    .fill(Color32::from_rgb(56, 44, 22))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(190, 145, 45)))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "⚠ Codex đang dùng chế độ lưu `{mode}` (v1 chỉ hỗ trợ chế độ `file`). Chuyển sang `file` sẽ sao lưu config.toml trước, sau đó chạy `codex login` một lần."
                                ))
                                .color(Color32::from_rgb(252, 224, 150))
                                .size(12.5),
                            );
                            if ui.button("Chuyển Codex sang lưu file").clicked() {
                                switch_to_file = true;
                            }
                        });
                    });
                if switch_to_file {
                    self.action_switch_codex_to_file_mode();
                }
            }
        }

        // Provider detect warning (if not already explained by Codex mode banner)
        if let Some(warning) = self.statuses.get(&pid).and_then(|s| s.warning.clone()) {
            let skip_dup = pid == ProviderId::Codex
                && matches!(self.codex_mode.as_deref(), Some("keyring" | "auto"));
            if !skip_dup {
                ui.add_space(8.0);
                egui::Frame::NONE
                    .fill(Color32::from_rgb(56, 30, 30))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(175, 70, 70)))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            RichText::new(format!("⚠ {warning}"))
                                .color(Color32::from_rgb(250, 185, 185))
                                .size(12.5),
                        );
                    });
            }
        }

        // Non-blocking running process warning banner
        if let Some(procs) = self.running_procs.get(&pid).filter(|p| !p.is_empty()) {
            ui.add_space(8.0);
            egui::Frame::NONE
                .fill(Color32::from_rgb(52, 42, 22))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(185, 140, 48)))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new(format!(
                            "⚠ Phát hiện tiến trình đang chạy ({}) — hãy khởi động lại phiên làm việc để áp dụng tài khoản mới.",
                            procs.join(", ")
                        ))
                        .color(Color32::from_rgb(248, 220, 145))
                        .size(12.0),
                    );
                });
        }

        ui.add_space(12.0);

        // Profile list
        let mut pending_switch: Option<(Uuid, String)> = None;
        let mut pending_update: Option<(Uuid, String)> = None;
        let mut pending_rename: Option<(Uuid, String)> = None;
        let mut pending_delete: Option<(Uuid, String)> = None;
        let mut pending_quota: Option<Profile> = None;

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if profiles.is_empty() {
                egui::Frame::NONE
                    .fill(Color32::from_rgb(24, 27, 34))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 58)))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(24))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(format!("Chưa có hồ sơ {display_name} nào được lưu"))
                                    .size(15.0)
                                    .color(Color32::from_rgb(185, 192, 206)),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(
                                    "Hãy đăng nhập trong terminal rồi bấm \"Lưu tài khoản hiện tại\" ở góc trên.",
                                )
                                .size(12.5)
                                .color(Color32::from_rgb(130, 138, 154)),
                            );
                        });
                    });
                return;
            }

            for profile in &profiles {
                let is_active = active_id == Some(profile.id);
                let is_loading_quota = self.quota_loading.contains(&profile.id);
                let quota_report = self.quotas.get(&profile.id).cloned();

                let border = if is_active {
                    Stroke::new(1.2_f32, Color32::from_rgb(76, 165, 118))
                } else {
                    Stroke::new(1.0_f32, Color32::from_rgb(45, 50, 62))
                };

                egui::Frame::NONE
                    .fill(Color32::from_rgb(25, 28, 36))
                    .stroke(border)
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());

                        // Top row: Name + active/plan badges + action buttons
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&profile.name)
                                    .size(15.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            );
                            if is_active {
                                badge(ui, "Đang dùng", Color32::from_rgb(30, 74, 52), Color32::from_rgb(125, 232, 170));
                            }
                            if let Some(plan) = profile.plan.as_deref() {
                                badge(ui, plan, Color32::from_rgb(40, 50, 74), Color32::from_rgb(156, 195, 255));
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button("Xoá").clicked() {
                                    pending_delete = Some((profile.id, profile.name.clone()));
                                }
                                if ui.button("Đổi tên").clicked() {
                                    pending_rename = Some((profile.id, profile.name.clone()));
                                }
                                if ui.button("Cập nhật từ hiện tại").clicked() {
                                    pending_update = Some((profile.id, profile.name.clone()));
                                }
                                let quota_label = if is_loading_quota {
                                    "Đang kiểm tra..."
                                } else {
                                    "Kiểm tra quota"
                                };
                                if ui
                                    .add_enabled(!is_loading_quota, egui::Button::new(quota_label))
                                    .clicked()
                                {
                                    pending_quota = Some(profile.clone());
                                }
                                let switch_btn = egui::Button::new(
                                    RichText::new("Chuyển").color(Color32::WHITE).strong(),
                                )
                                .fill(Color32::from_rgb(46, 118, 86))
                                .corner_radius(5.0);
                                if ui.add(switch_btn).clicked() {
                                    pending_switch = Some((profile.id, profile.name.clone()));
                                }
                            });
                        });

                        // Metadata row: email/label & last_used
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let label = profile.label.as_deref().unwrap_or("Không rõ định danh");
                            ui.label(RichText::new(label).size(12.5).color(Color32::from_rgb(185, 194, 210)));
                            ui.label(RichText::new("·").color(Color32::from_rgb(100, 108, 122)));
                            let used_str = match profile.last_used {
                                Some(dt) => format!("Dùng lần cuối: {}", format_local_dt(dt)),
                                None => "Chưa chuyển lần nào".to_owned(),
                            };
                            ui.label(RichText::new(used_str).size(12.0).color(Color32::from_rgb(138, 146, 162)));
                        });

                        if profile.info.auth_kind == "endpoint" {
                            ui.label(format!("Endpoint: {} · Model: {}", profile.info.base_url.as_deref().unwrap_or("?"), profile.info.model.as_deref().unwrap_or("?")));
                        }
                        // Quota section
                        if let Some(report) = quota_report {
                            ui.add_space(8.0);
                            render_quota_report(ui, &report);
                        }
                    });
                ui.add_space(8.0);
            }
        });

        if let Some((id, name)) = pending_switch {
            self.action_switch_profile(pid, id, &name, ctx);
        }
        if let Some((id, name)) = pending_update {
            self.action_update_from_current(pid, id, &name);
        }
        if let Some((id, name)) = pending_rename {
            self.modal = Some(Modal::Rename { id, name });
        }
        if let Some((id, name)) = pending_delete {
            self.modal = Some(Modal::ConfirmDelete { id, name });
        }
        if let Some(profile) = pending_quota {
            self.start_quota_check(&profile, ctx);
        }
    }

    fn render_modal(&mut self, ctx: &egui::Context) {
        let mut close_modal = false;
        let mut action_save: Option<(ProviderId, Option<Uuid>, String, Snapshot)> = None;
        let mut action_endpoint: Option<(ProviderId, String, String, String, String)> = None;
        let mut action_rename: Option<(Uuid, String)> = None;
        let mut action_delete: Option<(Uuid, String)> = None;

        if let Some(modal) = &mut self.modal {
            match modal {
                Modal::Endpoint { provider, name, base_url, key, model } => {
                    egui::Window::new("Thêm endpoint thủ công").collapsible(false).show(ctx, |ui| {
                        ui.label("Tên"); ui.text_edit_singleline(name);
                        ui.label("Base URL"); ui.text_edit_singleline(base_url);
                        ui.label("API key"); ui.add(egui::TextEdit::singleline(key).password(true));
                        ui.label("Model"); ui.text_edit_singleline(model);
                        if ui.button("Lưu").clicked() { action_endpoint = Some((*provider, name.clone(), base_url.clone(), key.clone(), model.clone())); }
                        if ui.button("Hủy").clicked() { close_modal = true; }
                    });
                }
                Modal::SaveCurrent {
                    provider,
                    snapshot,
                    duplicate,
                } => {
                    egui::Window::new("Lưu tài khoản hiện tại")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(380.0);
                            if let Some((dup_id, dup_name)) = duplicate.as_ref() {
                                ui.label(format!("Cập nhật hồ sơ có sẵn \"{dup_name}\"?"));
                                ui.horizontal(|ui| {
                                    if ui.button("Cập nhật").clicked() {
                                        action_save = Some((*provider, Some(*dup_id), dup_name.clone(), snapshot.clone()));
                                        close_modal = true;
                                    }
                                    if ui.button("Hủy").clicked() { close_modal = true; }
                                });
                            }

                        });
                }
                Modal::Rename { id, name } => {
                    egui::Window::new("Đổi tên hồ sơ")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(340.0);
                            ui.horizontal(|ui| {
                                ui.label("Tên mới:");
                                ui.text_edit_singleline(name);
                            });
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                if ui.button("Lưu tên").clicked() {
                                    action_rename = Some((*id, name.clone()));
                                    close_modal = true;
                                }
                                if ui.button("Huỷ").clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
                Modal::ConfirmDelete { id, name } => {
                    egui::Window::new("Xác nhận xoá hồ sơ")
                        .collapsible(false)
                        .resizable(false)
                        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                        .show(ctx, |ui| {
                            ui.set_min_width(340.0);
                            ui.label(format!(
                                "Bạn có chắc muốn xoá hồ sơ \"{name}\"? Thao tác này không ảnh hưởng đến phiên đang đăng nhập hiện tại."
                            ));
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                let del_btn = egui::Button::new(
                                    RichText::new("Xoá hồ sơ").color(Color32::WHITE).strong(),
                                )
                                .fill(Color32::from_rgb(185, 55, 55));
                                if ui.add(del_btn).clicked() {
                                    action_delete = Some((*id, name.clone()));
                                    close_modal = true;
                                }
                                if ui.button("Huỷ").clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
            }
        }

        if close_modal {
            self.modal = None;
        }
        if let Some((pid, existing_id, name, snapshot)) = action_save {
            let result = match pid {
                ProviderId::Codex => self.vault.save(&self.codex, existing_id, &name, snapshot),
                ProviderId::Claude => self.vault.save(&self.claude, existing_id, &name, snapshot),
                ProviderId::Agy => self.vault.save(&self.agy, existing_id, &name, snapshot),
            };
            self.refresh_provider_status(pid);
            match result {
                Ok(_) => self.set_notice(NoticeKind::Success, format!("Đã lưu hồ sơ \"{name}\".")),
                Err(err) => self.set_notice(NoticeKind::Error, format!("Lưu hồ sơ thất bại: {err:#}")),
            }
        }
        if let Some((pid, name, url, key, model)) = action_endpoint {
            let result = (|| -> anyhow::Result<()> {
                let snapshot = manual_endpoint(pid, &name, &url, &key, &model)?;
                let provider: &dyn Provider = if pid == ProviderId::Codex { &self.codex } else { &self.claude };
                anyhow::ensure!(self.vault.duplicate(provider, &snapshot)?.is_none(), "Endpoint đã được lưu");
                self.vault.save_with_active(provider, None, &name, snapshot, false)?;
                Ok(())
            })();
            match result { Ok(()) => { self.modal = None; self.set_notice(NoticeKind::Success, "Đã lưu endpoint."); }, Err(e) => self.set_notice(NoticeKind::Error, format!("Không thể lưu endpoint: {e:#}")) }
        }
        if let Some((id, name)) = action_rename {
            match self.vault.rename(id, &name) {
                Ok(()) => self.set_notice(NoticeKind::Success, format!("Đã đổi tên thành \"{name}\".")),
                Err(err) => self.set_notice(NoticeKind::Error, format!("Đổi tên thất bại: {err:#}")),
            }
        }
        if let Some((id, name)) = action_delete {
            match self.vault.delete(id) {
                Ok(()) => {
                    self.quotas.remove(&id);
                    self.set_notice(NoticeKind::Success, format!("Đã xoá hồ sơ \"{name}\"."));
                }
                Err(err) => self.set_notice(NoticeKind::Error, format!("Xoá hồ sơ thất bại: {err:#}")),
            }
        }
    }
}

fn badge(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    egui::Frame::NONE
        .fill(fill)
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(fg));
        });
}

fn manual_endpoint(pid: ProviderId, name: &str, url: &str, key: &str, model: &str) -> anyhow::Result<Snapshot> {
                anyhow::ensure!(!name.trim().is_empty() && !key.is_empty() && !model.trim().is_empty(), "Điền đầy đủ thông tin");
                anyhow::ensure!((url.starts_with("https://") || url.starts_with("http://")) && !url.contains(['@', '?', '#', ' ', '\n', '\r']), "Base URL không hợp lệ");
                let snapshot = if pid == ProviderId::Codex {
                    let mut doc = toml_edit::DocumentMut::new();
                    doc["model_provider"] = toml_edit::value("aiswitching"); doc["model"] = toml_edit::value(model);
                    doc["model_providers"] = toml_edit::Item::Table(toml_edit::Table::new());
                    doc["model_providers"]["aiswitching"] = toml_edit::Item::Table(toml_edit::Table::new());
                    doc["model_providers"]["aiswitching"]["name"] = toml_edit::value(name);
                    doc["model_providers"]["aiswitching"]["base_url"] = toml_edit::value(url);
                    doc["model_providers"]["aiswitching"]["wire_api"] = toml_edit::value("responses");
                    doc["model_providers"]["aiswitching"]["requires_openai_auth"] = toml_edit::value(true);
                    Snapshot::Endpoint { provider: pid, auth: Some(serde_json::to_vec(&serde_json::json!({"auth_mode":"apikey","OPENAI_API_KEY":key}))?), config: doc.to_string() }
                } else {
                    Snapshot::Endpoint { provider: pid, auth: None, config: serde_json::to_string(&serde_json::json!({"ANTHROPIC_BASE_URL":url,"ANTHROPIC_AUTH_TOKEN":key,"ANTHROPIC_MODEL":model}))? }
                };
                Ok(snapshot)
}

#[cfg(test)]
mod endpoint_form_tests {
    use super::*;
    #[test]
    fn manual_endpoint_validates_and_masks_both_providers() {
        for pid in [ProviderId::Codex, ProviderId::Claude] {
            let snapshot = manual_endpoint(pid, "Test", "https://example.test/v1", "secret-1234", "model").unwrap();
            let info = providers::profile_info(&snapshot);
            assert_eq!(info.base_url.as_deref(), Some("https://example.test/v1"));
            assert_eq!(info.model.as_deref(), Some("model"));
            assert!(!serde_json::to_string(&info).unwrap().contains("secret"));
            assert!(manual_endpoint(pid, "Test", "https://user:secret@example.test", "key", "model").is_err());
        }
    }
}

fn render_quota_report(ui: &mut egui::Ui, report: &QuotaReport) {
    let fetched_hm = report.fetched_at.with_timezone(&Local).format("%H:%M");
    egui::Frame::NONE
        .fill(Color32::from_rgb(19, 22, 29))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(38, 43, 54)))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            match &report.state {
                QuotaState::Ok {
                    plan,
                    windows,
                    limit_reached,
                } => {
                    ui.horizontal(|ui| {
                        let title = match plan {
                            Some(p) => format!("Quota ({p})"),
                            None => "Quota".to_owned(),
                        };
                        ui.label(RichText::new(title).size(12.0).strong().color(Color32::from_rgb(200, 208, 224)));
                        if *limit_reached {
                            badge(ui, "Đã chạm giới hạn", Color32::from_rgb(95, 32, 32), Color32::from_rgb(255, 165, 165));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("cập nhật lúc {fetched_hm}"))
                                    .size(11.0)
                                    .color(Color32::from_rgb(125, 134, 150)),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    for window in windows {
                        render_quota_bar(ui, window);
                        ui.add_space(3.0);
                    }
                }
                QuotaState::Message(msg) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(msg).size(12.0).color(Color32::from_rgb(235, 195, 95)));
                        ui.label(
                            RichText::new(format!("· cập nhật lúc {fetched_hm}"))
                                .size(11.0)
                                .color(Color32::from_rgb(125, 134, 150)),
                        );
                    });
                }
                QuotaState::Error(err) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(err).size(12.0).color(Color32::from_rgb(240, 125, 125)));
                        ui.label(
                            RichText::new(format!("· cập nhật lúc {fetched_hm}"))
                                .size(11.0)
                                .color(Color32::from_rgb(125, 134, 150)),
                        );
                    });
                }
            }
        });
}

fn render_quota_bar(ui: &mut egui::Ui, window: &QuotaWindow) {
    let pct = window.remaining_percent.clamp(0.0, 100.0);
    let fill_color = if window.disabled {
        Color32::from_rgb(95, 102, 116)
    } else if pct > 50.0 {
        Color32::from_rgb(65, 185, 115)
    } else if pct >= 20.0 {
        Color32::from_rgb(230, 180, 55)
    } else {
        Color32::from_rgb(225, 78, 78)
    };

    ui.horizontal(|ui| {
        let reset_text = window
            .reset_at
            .map(|dt| format!(" · đặt lại {}", format_local_short(dt)))
            .unwrap_or_default();
        let disabled_tag = if window.disabled { " [tắt]" } else { "" };
        ui.label(
            RichText::new(format!("{}{disabled_tag}", window.label))
                .size(12.0)
                .color(Color32::from_rgb(198, 206, 220)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("còn {:.0}%{reset_text}", pct))
                    .size(11.5)
                    .color(Color32::from_rgb(165, 175, 192)),
            );
        });
    });

    let bar = egui::ProgressBar::new(pct / 100.0)
        .desired_height(8.0)
        .fill(fill_color)
        .corner_radius(4.0);
    ui.add(bar);
}

fn format_local_dt(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%H:%M %d/%m/%Y").to_string()
}

fn format_local_short(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%H:%M %d/%m").to_string()
}

fn configure_fonts_and_theme(ctx: &egui::Context) {
    ctx.set_visuals(egui::Visuals::dark());

    let mut fonts = FontDefinitions::default();
    if let Ok(bytes) = std::fs::read(Path::new(r"C:\Windows\Fonts\segoeui.ttf")) {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("segoe_ui".to_owned());
    }
    ctx.set_fonts(fonts);
}
