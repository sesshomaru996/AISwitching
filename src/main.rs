#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod numbers;
use i18n::{Language, t};
mod quota_page;
mod endpoint;
mod cockpit;
mod claude_desktop;
mod discovery;
mod switching;
use switching::SwitchIntent;
#[cfg(test)]
mod desktop_tests;
#[cfg(test)]
mod shots;
mod launch;
mod autostart;
mod branding;
mod diagnose;
mod dpapi;
mod fsutil;
mod instance;
mod login;
mod logs;
mod process;
mod providers;
mod quota;
mod quota_worker;
mod remote;
use quota_worker::{run_scheduled_tick, spawn_quota_fetch, trigger_all_quota_check};
mod scheduler;
mod sessions;
mod session_ui;
mod settings;
mod recovery;
mod inventory;
mod mcp;
mod skills;
mod mcp_server;
mod jobs;
mod stats;
mod store;
mod tray;
pub mod ui_theme;
mod vault_crypto;
mod wincred;

use crate::{
    fsutil::Transaction,
    process::{Choice, Policy, Stage},
    login::{LoginMode, LoginSession, LoginState},
    logs::{LogBuffer, LogLevel},
    providers::{ALL_PROVIDERS, Agy, Claude, Codex, Provider, ProviderId, Snapshot, Status},
    quota::{QuotaReport, QuotaState, QuotaWindow, claude_refresh, cache::{QuotaCache, Severity, message, severity}},
    scheduler::SchedulerState,
    sessions::{
        EventKind, SessionEvent, SessionFilter, SessionMonitor, SessionScanPaths, SessionStats, SessionStatus,
        SessionSummary,
    },
    settings::{ALLOWED_INTERVALS, AppSettings, ClaudeRefreshMode, QuotaCheckScope},
    store::{ALL_COLOR_TAGS, ColorTag, Profile, ProfileFilter, ProfileSort, Vault},
    tray::{TrayAction, TrayHandle, TrayModel},
    wincred::WindowsCredentials,
};
use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::{
    collections::{HashMap, HashSet},
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

const DEFAULT_WINDOW_SIZE: [f32; 2] = [940.0, 620.0];
const MIN_WINDOW_SIZE: [f32; 2] = [820.0, 560.0];

fn show_pairing(ui: &mut egui::Ui, pairing: &remote::auth::Pairing, remaining: u64) -> bool {
    let mut cancel = false;
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    let response = ui_theme::dialog_frame(
        ui.ctx(),
        "pair".into(),
        t("remote.pair_title"),
        640.,
        |ui| {
            ui.label(format!(
                "{}: {}",
                t("devices.permission"),
                pairing.role.label()
            ));
            ui.horizontal_wrapped(|ui| {
                let width = pairing.qr.width();
                let px = ui.ctx().pixels_per_point();
                let cell = (4.0 * px).round().max(1.0) / px;
                let side = (width + 8) as f32 * cell;
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
                ui.painter().rect_filled(rect, 6.0, egui::Color32::WHITE);
                for y in 0..width {
                    for x in 0..width {
                        if pairing.qr[(x, y)] == qrcode::Color::Dark {
                            let at = rect.min + egui::vec2((x + 4) as f32, (y + 4) as f32) * cell;
                            ui.painter().rect_filled(
                                egui::Rect::from_min_size(at, egui::Vec2::splat(cell)),
                                0.0,
                                egui::Color32::BLACK,
                            );
                        }
                    }
                }
                ui.vertical(|ui| {
                    let p = ui_theme::palette(ui);
                    ui.label(
                        RichText::new(pairing.url.split('#').next().unwrap_or_default())
                            .monospace()
                            .size(12.5)
                            .color(p.text_muted),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "{} {}",
                            &pairing.code[..4],
                            &pairing.code[4..]
                        ))
                        .family(ui_theme::named("mono-medium"))
                        .size(27.0)
                        .color(p.text_strong),
                    );
                    ui.label(
                        ui_theme::mono(format!(
                            "{:02}:{:02} · {}",
                            remaining / 60,
                            remaining % 60,
                            t("remote.pair_note")
                        ))
                        .size(12.0)
                        .color(p.text_muted),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if crate::ui_theme::button(ui, t("remote.copy_pin")).clicked() {
                            ui.ctx().copy_text(pairing.code.clone());
                        }
                        if crate::ui_theme::button(ui, t("remote.copy_link")).clicked() {
                            ui.ctx().copy_text(pairing.url.clone());
                        }
                    });
                });
            });
        },
        |ui| {
            cancel = ui
                .add(ui_theme::danger_button(ui, t("remote.pair_cancel")))
                .clicked()
        },
    );
    cancel || response.cancelled
}

fn main() -> eframe::Result<()> {
    match env::args_os().nth(1).as_deref().and_then(|s| s.to_str()) {
        Some("mcp") => { mcp_server::serve(); return Ok(()); }
        Some("mcp-job") => {
            if let Some(id) = env::args_os().nth(2).and_then(|s| s.to_str()?.parse().ok()) {
                jobs::supervise(id);
            }
            return Ok(());
        }
        Some("mcp-setup") => { mcp::setup(); return Ok(()); }
        _ => {}
    }
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--verify-agy-isolation")) {
        diagnose::attach_console();
        let id = env::args_os().nth(2).and_then(|s| Uuid::parse_str(s.to_str()?).ok());
        quota::agy::isolated::verify(&AppPaths::from_env(), id);
        return Ok(());
    }
    if env::args_os().skip(1).any(|arg| arg == "--diagnose") {
        i18n::activate(Language::Auto);
        diagnose::run(&AppPaths::from_env());
        return Ok(());
    }
    branding::init_taskbar();
    let _single_instance = match instance::SingleInstance::acquire(instance::APP_MUTEX_NAME) {
        Ok(Some(guard)) => Some(guard),
        Ok(None) => {
            let _ = instance::notify_existing_instance(tray::TRAY_WINDOW_CLASS);
            return Ok(());
        }
        Err(_) => None,
    };

    let paths = AppPaths::from_env();
    quota::agy::isolated::cleanup(&paths.vault_root);
    let recovered = recovery::startup(&paths.vault_root);
    std::thread::spawn(|| {
        let paths = AppPaths::from_env();
        mcp::refresh_bin(&paths);
        jobs::cleanup(&paths.user_home);
    });
    let settings = settings::load_settings(&paths.vault_root);
    if let Ok(settings) = &settings { i18n::activate(settings.language); }
    let mut initial_size = store::read_window_size(&paths.vault_root).unwrap_or(DEFAULT_WINDOW_SIZE);
    for (side, minimum) in initial_size.iter_mut().zip(MIN_WINDOW_SIZE) {
        *side = side.max(minimum);
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(t("main.title"))
            .with_icon(branding::window_icon())
            .with_inner_size(initial_size)
            .with_min_inner_size(MIN_WINDOW_SIZE),
        ..Default::default()
    };

    eframe::run_native(
        "AI Center",
        options,
        Box::new(move |cc| {
            let app = App::new(cc, paths, initial_size, settings);
            if !recovered.is_empty() {
                let mut core = app.core.lock().unwrap();
                let text = format!("{} · {}", recovered.iter().map(|(file, key)| format!("{file}: {}", t(key))).collect::<Vec<_>>().join(" · "), core.notices[0].1.text);
                core.set_notice(NoticeKind::Warning, text);
            }
            Ok(Box::new(app))
        }),
    )
}

#[derive(Clone)]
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    Quota,
    Sessions,
    Stats,
    Remote,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone)]
struct Notice {
    kind: NoticeKind,
    text: String,
}

enum ControllerCmd {
    Tray(TrayAction),
    CheckQuotaNow,
    SettingsChanged,
    Shutdown,
}

struct SwitchRequest {
    provider: ProviderId,
    profile_id: Uuid,
    profile_name: String,
    processes: Vec<sessions::process::RunningProcess>,
    sessions: Vec<SessionSummary>,
    scan_failed: bool,
}

impl SwitchRequest {
    fn running(&self) -> impl Iterator<Item = &SessionSummary> {
        self.sessions.iter().filter(|s| s.status.busy())
    }

    fn blocks_automatic(&self) -> bool {
        self.scan_failed || !self.processes.is_empty() || !self.sessions.is_empty()
    }

    fn can_close(&self) -> bool {
        !self.scan_failed && self.processes.iter().any(|p| p.checked)
    }
}

enum SwitchEvent {
    Checked(SwitchRequest, bool),
    Stopped(ProviderId, Uuid, anyhow::Result<()>),
}

enum SessionWorkerCmd {
    RefreshNow,
    Select(Option<(ProviderId, String)>),
    Shutdown,
}

#[derive(Default)]
struct SessionWorkerState {
    sessions: Arc<Vec<SessionSummary>>,
    stats: SessionStats,
    selected_key: Option<(ProviderId, String)>,
    selected_events: Arc<Vec<SessionEvent>>,
    selected_truncated: bool,
    selected_loaded_sig: Option<(Option<PathBuf>, u64, Option<DateTime<Utc>>)>,
    last_refreshed: Option<DateTime<Utc>>,
    event_error: Option<String>,
}

fn agy_read_message(reason: Option<&str>, running: bool) -> String {
    let reason = match reason {
        Some(s) if !i18n::matches("providers.mod.missing", s) => s,
        _ => t("ui.agy_missing"),
    };
    let mut message = tr!("ui.agy_read", reason = reason);
    if running {
        message.push('\n');
        message.push_str(t("ui.agy_running"));
    }
    message
}

#[test]
fn agy_missing_and_read_error_are_distinct() {
    let missing = agy_read_message(None, false);
    assert_eq!(missing, agy_read_message(Some(t("providers.mod.missing")), false));
    assert!(missing.contains(t("ui.agy_missing")));
    assert!(!missing.contains(t("ui.agy_running")));
    let failed = agy_read_message(Some(t("providers.mod.json")), true);
    assert!(failed.contains(t("providers.mod.json")));
    assert!(failed.contains(t("ui.agy_running")));
    assert!(!failed.contains(t("ui.agy_missing")));
}

enum Modal {
    Unsaved { pid: ProviderId, id: Uuid, signature: String },
    AgySaveError(String),
    SaveCurrent {
        provider: ProviderId,
        snapshot: Snapshot,
        duplicate: Option<(Uuid, String)>,
        activate: bool,
    },
    Endpoint {
        provider: ProviderId,
        name: String,
        base_url: String,
        key: String,
        model: String,
    },
    EditProfile {
        id: Uuid,
        name: String,
        note: String,
        color_tag: ColorTag,
    },
    ConfirmDelete {
        id: Uuid,
        name: String,
    },
    ConfirmSwitchRunning { request: SwitchRequest, stage: Stage },
    AddAccount {
        provider: ProviderId,
    },
    ExportVault {
        path: String,
        passphrase: String,
        confirm_passphrase: String,
        show_passphrase: bool,
        error: Option<String>,
    },
    ImportVault {
        path: String,
        passphrase: String,
        show_passphrase: bool,
        overwrite_duplicates: bool,
        error: Option<String>,
    },
}

struct AppCore {
    discovery: discovery::State,
    switches: HashMap<ProviderId, switching::SwitchNotice>,
    tray_switch: Option<(ProviderId, Uuid, Option<String>)>,
    vault_root: PathBuf,
    vault: Vault,
    codex: Codex,
    claude: Claude,
    agy: Agy<WindowsCredentials>,
    running_count: usize,
    attention_count: usize,
    terminals: HashSet<Uuid>,
    statuses: HashMap<ProviderId, Status>,
    codex_mode: Option<String>,
    claude_desktop: Option<claude_desktop::Info>,
    running_procs: HashMap<ProviderId, Vec<String>>,
    quotas: QuotaCache,
    quota_loading: HashSet<Uuid>,
    agy_tier: Option<(Uuid, Instant, String)>,
    claude_refresh_attempt: HashMap<Uuid, Option<Instant>>,
    settings: AppSettings,
    scheduler: SchedulerState,
    logs: LogBuffer,
    notices: std::collections::VecDeque<(Instant, Notice)>,
}

impl AppCore {
    fn new(paths: AppPaths, settings: anyhow::Result<AppSettings>) -> Self {
        let codex = Codex(paths.codex_home);
        let claude = Claude {
            config: paths.claude_config,
            home: paths.user_home,
        };
        let agy = Agy {
            gemini: paths.gemini_dir,
            credentials: WindowsCredentials,
        };

        let (vault, mut notice) = match Vault::load(paths.vault_root.clone()) {
            Ok(vault) => (
                vault,
                Notice {
                    kind: NoticeKind::Info,
                    text: t("main.ready").into(),
                },
            ),
            Err(err) => (
                Vault::empty(paths.vault_root.clone()),
                Notice {
                    kind: NoticeKind::Error,
                    text: tr!("main.vault_error", error=format!("{err:#}")),
                },
            ),
        };

        let settings = match settings {
            Ok(s) => s,
            Err(err) => {
                notice = Notice {
                    kind: NoticeKind::Warning,
                    text: tr!("main.settings_error", error=format!("{err:#}")),
                };
                AppSettings { detection: settings::Detection::Off, ..Default::default() }
            }
        };

        let mut logs = LogBuffer::default();
        logs.push(
            match notice.kind {
                NoticeKind::Info => LogLevel::Info,
                NoticeKind::Success => LogLevel::Success,
                NoticeKind::Warning => LogLevel::Warn,
                NoticeKind::Error => LogLevel::Error,
            },
            &notice.text,
        );

        let quotas = QuotaCache::load(&paths.vault_root).unwrap_or_else(|_| {
            logs.push(LogLevel::Warn, t("main.cache_read"));
            QuotaCache::default()
        });
        let mut core = Self {
            discovery: discovery::State::default(),
            switches: HashMap::new(),
            tray_switch: None,
            vault_root: paths.vault_root,
            vault,
            codex,
            claude,
            agy,
            running_count: 0,
            attention_count: 0,
            terminals: HashSet::new(),
            statuses: HashMap::new(),
            codex_mode: None,
            claude_desktop: None,
            running_procs: HashMap::new(),
            quotas,
            quota_loading: HashSet::new(),
            agy_tier: None,
            claude_refresh_attempt: HashMap::new(),
            settings,
            scheduler: SchedulerState::default(),
            logs,
            notices: [(Instant::now(), notice)].into(),
        };
        if !cfg!(test) {core.refresh_all_statuses();}
        core
    }

    fn provider(&self, id: ProviderId) -> &dyn Provider {
        match id {
            ProviderId::Codex => &self.codex,
            ProviderId::Claude => &self.claude,
            ProviderId::Agy => &self.agy,
        }
    }

    fn refresh_all_statuses(&mut self) {
        for pid in ALL_PROVIDERS {
            self.refresh_provider_status(pid);
        }
    }

    fn refresh_provider_status(&mut self, pid: ProviderId) -> Option<Snapshot> {
        let (mut status, snapshot) = self.provider(pid).detect();
        self.observe(pid, snapshot.as_ref());
        if let Some(live @ Snapshot::Agy { source, possibly_stale, .. }) = snapshot.as_ref() {
            status.label = self.vault.agy_label(live, status.label);
            if *possibly_stale && status.warning.is_none() {
                status.warning = Some(t("providers.agy.stale").into());
            }
            if !self.discovery.stable.contains(&pid) {
                let redacted = status
                .label
                .as_deref()
                .and_then(providers::agy::email_in)
                .map(diagnose::redact_email)
                .unwrap_or_else(|| t("diagnose.none").into());
            self.log(
                LogLevel::Info,
                &tr!("providers.agy.source_log", source = source.as_str(), email = redacted),
            );
            }
        }
        self.statuses.insert(pid, status);
        if pid == ProviderId::Codex {
            self.codex_mode = self.codex.mode().ok();
        }
        if pid == ProviderId::Claude && !cfg!(test) {
            self.claude_desktop = self.claude.global().ok()
                .and_then(|path| claude_desktop::detect(&login::CliSearchEnv::from_system(), &path));
        }
        snapshot
    }

    fn set_notice(&mut self, kind: NoticeKind, text: impl Into<String>) {
        let text = text.into();
        let level = match kind {
            NoticeKind::Info => LogLevel::Info,
            NoticeKind::Success => LogLevel::Success,
            NoticeKind::Warning => LogLevel::Warn,
            NoticeKind::Error => LogLevel::Error,
        };
        self.logs.push(level, &text);
        self.notices.push_front((Instant::now(), Notice { kind, text }));
        self.notices.truncate(32);
    }

    fn log(&mut self, level: LogLevel, text: &str) {
        self.logs.push(level, text);
    }

    fn is_live_agy_profile(&self, id: Uuid) -> bool {
        self.agy.capture_optional().ok().flatten().is_some_and(|live|
            !matches!(live, Snapshot::Agy{possibly_stale:true,..})
            && self.vault.match_live_agy(&self.agy,&live)==Some(id))
    }

    fn displayed_active_id(&self, pid: ProviderId) -> Option<Uuid> {
        self.discovery.live.get(&pid).copied()
    }

    fn active_map(&self) -> HashMap<ProviderId, Uuid> {
        let mut map = HashMap::new();
        for pid in ALL_PROVIDERS {
            if let Some(id) = self.displayed_active_id(pid) {
                map.insert(pid, id);
            }
        }
        map
    }

    fn save_quotas(&mut self) {
        if self.quotas.save(&self.vault_root).is_err() {
            self.logs.push(LogLevel::Warn, t("main.cache_write"));
        }
    }

    fn record_quota(&mut self, pid: ProviderId, id: Uuid, report: QuotaReport) {
        self.quotas.record(pid, id, report);
        self.save_quotas();
    }

    fn tray_model(&self) -> TrayModel {
        let mut profiles = self.vault.profiles().to_vec();
        profiles.retain(|p| !self.settings.archived.contains(&p.id));
        if self.settings.privacy {
            for p in &mut profiles { p.name = cockpit::alias(p.id); p.info.email = None; }
        }
        let active=self.active_map();
        let mut model=tray::build_tray_model(&profiles,&active,&self.quotas);
        model.configure(&profiles, &self.quotas, &self.settings);
        model.running=self.running_count;
        model.attention=self.attention_count;
        model.warning=self.settings.tray_alert_icon && (self.attention_count>0 || active.into_iter().any(|(pid,id)|{
            self.quotas.get(pid,id).is_some_and(|e|e.error.is_none() && !quota::cache::stale(&e.report,Utc::now())
                && e.report.state.needs_attention(self.settings.threshold(id)))
        }));
        model
    }

    fn commit_switch(&mut self, pid: ProviderId, id: Uuid, live: Option<&Snapshot>) -> anyhow::Result<String> {
        let profile_name = self
            .vault
            .profiles()
            .iter()
            .find(|p| p.id == id && p.provider == pid)
            .map(|p| p.display_name().to_owned())
            .ok_or_else(|| anyhow::anyhow!(t("main.missing")))?;

        self.record_decision(pid, Some(id), "route.requested");
        let result = match pid {
            ProviderId::Codex => self.vault.switch(&self.codex, id, live),
            ProviderId::Claude => self.vault.switch(&self.claude, id, live),
            ProviderId::Agy => self.vault.switch(&self.agy, id, live),
        };
        self.refresh_provider_status(pid);
        if result.is_ok() { self.switches.remove(&pid); }
        let verified = result.is_ok() && self.displayed_active_id(pid) == Some(id);
        self.record_decision(pid, None, if verified { "route.switched" } else { "route.failed" });
        match result {
            Ok(()) if self.displayed_active_id(pid) != Some(id) => {
                self.set_notice(NoticeKind::Warning, t("desk.unverified_switch"));
                anyhow::bail!(t("desk.unverified_switch"))
            }
            Ok(()) => {
                let message = if pid == ProviderId::Agy {
                    tr!("main.agy_switched", name=&profile_name)
                } else {
                    tr!("main.switched", name=&profile_name)
                };
                self.set_notice(
                    NoticeKind::Success,
                    message,
                );
                Ok(profile_name)
            }
            Err(err) => {
                self.set_notice(NoticeKind::Error, tr!("main.switch_error", error=format!("{err:#}")));
                Err(err)
            }
        }
    }
}

struct App {
    inventory: inventory::Inventory,
    endpoint_checks:HashMap<Uuid,endpoint::Check>,
    endpoint_draft:endpoint::Check,
    desk: cockpit::Desk,
    stats: stats::Dashboard,
    core: Arc<Mutex<AppCore>>,
    tray: Arc<Mutex<Option<TrayHandle>>>,
    cmd_tx: Sender<ControllerCmd>,
    controller_thread: Option<std::thread::JoinHandle<()>>,
    sessions_state: Arc<Mutex<SessionWorkerState>>,
    session_control: Arc<remote::SessionControl>,
    remote_server: Option<remote::api::RemoteServer>,
    remote_applied: Option<settings::RemoteSettings>,
    remote_error: Option<String>,
    sessions_tx: Sender<SessionWorkerCmd>,
    sessions_thread: Option<std::thread::JoinHandle<()>>,
    main_hwnd: Arc<AtomicIsize>,
    allow_exit: Arc<AtomicBool>,
    hwnd_captured: bool,
    startup_hide_applied: bool,
    page: ActivePage,
    modal: Option<Modal>,
    filter: ProfileFilter,
    session_query: String,
    session_tool_filter: Option<ProviderId>,
    session_status_filter: Vec<SessionFilter>,
    session_workspace: session_ui::Workspace,
    session_auto_scroll: bool,
    show_log_panel: bool,
    login_session: Option<LoginSession>,
    login_handled: bool,
    pre_switch_rx: Option<Receiver<SwitchEvent>>,
    initial_size: [f32; 2],
    last_window_size: Option<[f32; 2]>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, paths: AppPaths, initial_size: [f32; 2], settings: anyhow::Result<AppSettings>) -> Self {
        configure_fonts_and_theme(&cc.egui_ctx);

        let scan_paths = SessionScanPaths {
            vault_root: paths.vault_root.clone(),
            codex_home: paths.codex_home.clone(),
            claude_config: paths.claude_config.clone(),
            gemini_dir: paths.gemini_dir.clone(),
        };

        let stats = stats::Dashboard::new(scan_paths.clone(), paths.vault_root.clone(), cc.egui_ctx.clone());
        skills::repair(&paths);
        let inventory = if cfg!(test) || settings.as_ref().is_ok_and(|s| s.privacy) {
            inventory::Inventory::default()
        } else { inventory::Inventory::scan(&paths) };
        let core = Arc::new(Mutex::new(AppCore::new(paths, settings)));
        let initial_model = core.lock().unwrap().tray_model();

        let (cmd_tx, cmd_rx) = mpsc::channel::<ControllerCmd>();
        let (tray_tx, tray_rx) = mpsc::channel::<TrayAction>();

        let tray_handle = if cfg!(test){None}else{TrayHandle::start(initial_model, tray_tx)};
        let tray = Arc::new(Mutex::new(tray_handle));

        let cmd_tx_fwd = cmd_tx.clone();
        std::thread::spawn(move || {
            while let Ok(action) = tray_rx.recv() {
                if cmd_tx_fwd.send(ControllerCmd::Tray(action)).is_err() {
                    break;
                }
            }
        });

        let main_hwnd = Arc::new(AtomicIsize::new(0));
        let allow_exit = Arc::new(AtomicBool::new(false));

        let core_bg = Arc::clone(&core);
        let tray_bg = Arc::clone(&tray);
        let ctx_bg = cc.egui_ctx.clone();
        let hwnd_bg = Arc::clone(&main_hwnd);
        let exit_bg = Arc::clone(&allow_exit);

        let controller_thread = if cfg!(test){None}else{std::thread::Builder::new()
            .name("aiswitching-controller".to_owned())
            .spawn(move || {
                run_controller(core_bg, tray_bg, ctx_bg, hwnd_bg, exit_bg, cmd_rx);
            })
            .ok()};

        let session_control = Arc::new(remote::SessionControl::new(scan_paths.clone()));
        let sessions_control = Arc::clone(&session_control);
        let sessions_state = Arc::new(Mutex::new(SessionWorkerState::default()));
        let (sessions_tx, sessions_rx) = mpsc::channel::<SessionWorkerCmd>();
        let sessions_core = Arc::clone(&core);
        let sessions_tray = Arc::clone(&tray);
        let sessions_state_bg = Arc::clone(&sessions_state);
        let sessions_ctx = cc.egui_ctx.clone();
        let sessions_thread = if cfg!(test){None}else{std::thread::Builder::new()
            .name("aiswitching-sessions".to_owned())
            .spawn(move || {
                run_session_worker(
                    scan_paths,
                    sessions_core,
                    sessions_tray,
                    sessions_state_bg,
                    sessions_control,
                    sessions_ctx,
                    sessions_rx,
                );
            })
            .ok()};

        Self {
            inventory,
            endpoint_checks:HashMap::new(),
            endpoint_draft:Default::default(),
            stats,
            core,
            tray,
            cmd_tx,
            controller_thread,
            sessions_state,
            session_control,
            remote_server: None,
            remote_applied: None,
            remote_error: None,
            sessions_tx,
            sessions_thread,
            main_hwnd,
            allow_exit,
            hwnd_captured: cfg!(test),
            startup_hide_applied: false,
            desk: cockpit::Desk::default(),
            page: ActivePage::Quota,
            modal: None,
            filter: ProfileFilter::default(),
            session_query: String::new(),
            session_tool_filter: None,
            session_status_filter: Vec::new(),
            session_workspace: Default::default(),
            session_auto_scroll: true,
            show_log_panel: false,
            login_session: None,
            login_handled: false,
            pre_switch_rx: None,
            initial_size,
            last_window_size: None,
        }
    }

    fn tray_available(&self) -> bool {
        self.tray.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    fn sync_tray(&self) {
        let model = self.core.lock().unwrap().tray_model();
        sync_tray_model(&self.tray, model);
    }

    fn start_quota_check(&self, profile: &Profile, ctx: &egui::Context) {
        spawn_quota_fetch(
            Arc::clone(&self.core),
            Arc::clone(&self.tray),
            ctx.clone(),
            profile.clone(),
            false,
        );
    }

    fn action_begin_save_current(&mut self, pid: ProviderId) {
        let (live, suggested_name, duplicate) = {
            let mut core = self.core.lock().unwrap();
            let provider = core.provider(pid);
            let live = match provider.capture() {
                Ok(snap) => snap,
                Err(err) if pid == ProviderId::Agy => {
                    let reason = format!("{err:#}");
                    let running = core.running_procs.get(&pid).is_some_and(|p| !p.is_empty());
                    let message = agy_read_message(Some(&reason), running);
                    core.statuses.insert(pid, Status {
                        installed: providers::executable(pid).is_some(),
                        logged_in: false, label: None, warning: (!i18n::matches("providers.mod.missing", &reason)).then_some(reason),
                    });
                    core.set_notice(NoticeKind::Error, tr!("main.cannot_save", error = message));
                    self.modal = Some(Modal::AgySaveError(message));
                    return;
                }
                Err(err) => {
                    drop(core);
                    self.core
                        .lock()
                        .unwrap()
                        .set_notice(NoticeKind::Warning, tr!("main.cannot_save", error=format!("{err:#}")));
                    return;
                }
            };
            let mut suggested_name = suggested_profile_name(provider, &live);

            let duplicate = match core.vault.duplicate(provider, &live) {
                Ok(Some(dup_id)) => core
                    .vault
                    .profiles()
                    .iter()
                    .find(|p| p.id == dup_id)
                    .map(|p| (dup_id, p.name.clone())),
                Ok(None) => None,
                Err(err) => {
                    if pid == ProviderId::Agy {
                        self.modal = Some(Modal::AgySaveError(tr!("ui.agy_vault_check", error = err)));
                    }
                    drop(core);
                    self.core.lock().unwrap().set_notice(
                        NoticeKind::Error,
                        tr!("main.duplicate_error", error=format!("{err:#}")),
                    );
                    return;
                }
            };
            if pid == ProviderId::Agy {
                suggested_name = core.vault.agy_label(&live, Some(suggested_name)).unwrap_or_default();
            }
            (live, suggested_name, duplicate)
        };

        if duplicate.is_none() {
            let mut core = self.core.lock().unwrap();
            if core.provider(pid).capture().ok().as_ref()!=Some(&live) || !matches!(core.vault.duplicate(core.provider(pid),&live),Ok(None)){
                core.set_notice(NoticeKind::Warning,t("fsutil.changed"));
                return;
            }
            let result = core.save_explicit(pid, None, &suggested_name, live, true);
            core.refresh_provider_status(pid);
            let new_id=result.as_ref().ok().copied();
            match result {
                Ok(_) => core.set_notice(
                    NoticeKind::Success,
                    tr!("main.saved", name=suggested_name),
                ),
                Err(err) => {
                    if pid == ProviderId::Agy {
                        self.modal = Some(Modal::AgySaveError(tr!("ui.agy_vault_save", error = err)));
                    }
                    core.set_notice(NoticeKind::Error, tr!("main.save_failed", error=format!("{err:#}")));
                }
            }
            let model = core.tray_model();
            drop(core);
            sync_tray_model(&self.tray, model);
            if let Some(id)=new_id{self.desk.new_accounts.push(id);}
            return;
        }
        self.modal = Some(Modal::SaveCurrent {
            provider: pid,
            snapshot: live,
            duplicate,
            activate: true,
        });
    }

    fn action_request_switch(&mut self, pid: ProviderId, id: Uuid, ctx: &egui::Context) {
        self.scan_switch(pid, id, ctx, false);
    }

    fn scan_switch(&mut self, pid: ProviderId, id: Uuid, ctx: &egui::Context, rescan: bool) {
        if self.pre_switch_rx.is_some() || self.modal.is_some() { return; }
        let profile_name = {
            let mut core = self.core.lock().unwrap();
            if core.settings.archived.contains(&id){return}
            let Some(name) = core
                .vault
                .profiles()
                .iter()
                .find(|p| p.id == id && p.provider == pid)
                .map(|p| p.display_name().to_owned())
            else {
                core.set_notice(NoticeKind::Error, t("main.missing"));
                return;
            };
            if core.settings.privacy {cockpit::alias(id)}else{name}
        };

        if !rescan && self.desk.auto.is_none() && self.core.lock().unwrap().settings.switch_policy == Policy::Now {
            self.perform_switch_profile(pid, id, ctx, SwitchIntent::Manual);
            return;
        }
        let state = Arc::clone(&self.sessions_state);
        let (tx, rx) = mpsc::channel();
        self.pre_switch_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let scan = process::targets(pid);
            let sessions = state.lock().unwrap().sessions.iter()
                .filter(|s| s.origin.is_none() && s.tool == pid && (s.status.busy() || s.pid.is_some()))
                .cloned().collect();
            let _ = tx.send(SwitchEvent::Checked(SwitchRequest {
                provider: pid, profile_id: id, profile_name, sessions,
                scan_failed: scan.is_err(), processes: scan.unwrap_or_default(),
            }, rescan));
            ctx.request_repaint();
        });
    }

    fn start_isolated_login(&mut self, pid: ProviderId, mode: LoginMode, ctx: &egui::Context) {
        if let Some(prev) = self.login_session.take() {
            prev.cancel();
        }
        self.login_handled = false;
        match LoginSession::start(pid, mode, ctx.clone()) {
            Ok(session) => {
                self.core.lock().unwrap().log(
                    LogLevel::Info,
                    &tr!("main.login", tool=pid.display_name()),
                );
                self.login_session = Some(session);
            }
            Err(err) => {
                self.core.lock().unwrap().set_notice(
                    NoticeKind::Error,
                    tr!("main.login_start_error", error=format!("{err:#}")),
                );
            }
        }
    }

    fn poll_background_events(&mut self, ctx: &egui::Context) {
        if self.pre_switch_rx.is_none() && self.modal.is_none() && !self.desk.busy() {
            let pending = self.core.lock().unwrap().tray_switch.take();
            if let Some((pid, id, signature)) = pending {
                if let Some(signature) = signature {
                    self.modal = Some(Modal::Unsaved { pid, id, signature });
                } else {
                    self.action_request_switch(pid, id, ctx);
                }
            }
        }
        if let Some(rx) = &self.pre_switch_rx {
            match rx.try_recv() {
                Ok(SwitchEvent::Checked(request, rescan)) => {
                    self.pre_switch_rx = None;
                    let policy = self.core.lock().unwrap().settings.switch_policy;
                    let active = request.scan_failed || !request.processes.is_empty() || request.running().next().is_some();
                    if let Some(from)=self.desk.auto.take(){
                        let mut c=self.core.lock().unwrap();
                        c.refresh_provider_status(request.provider);
                        let protected = self.session_control.sessions.read().unwrap().iter().any(|s|
                            s.origin.is_none() && s.tool == request.provider && s.instance.is_none() && s.status != SessionStatus::Finished
                            && s.project_dir.as_deref().is_some_and(|path| c.settings.protected_projects.contains(&launch::project_key(s.tool, path))));
                        if protected || request.blocks_automatic() || c.vault.active(request.provider)!=Some(from)
                            || c.settings.switch_mode(from)!=scheduler::SwitchMode::Automatic
                            || !quota_worker::eligible_auto(&c,request.provider,from,request.profile_id)
                            || !quota_worker::recommendation(&c,request.provider).is_some_and(|s|s.from==from && s.to==request.profile_id){
                            let reason = if protected { "aff.protected" } else if request.scan_failed { "route.scan" }
                                else if request.blocks_automatic() { "route.busy" }
                                else { "route.changed" };
                            c.record_decision(request.provider, Some(request.profile_id), reason);
                            c.set_notice(NoticeKind::Warning,t("desk.skipped"));
                            return;
                        }
                        drop(c);
                        self.perform_switch_profile(request.provider, request.profile_id, ctx, SwitchIntent::Automatic(from));
                        return;
                    }
                    let stage = if rescan { Stage::Ask } else { process::start(policy, active, request.can_close()) };
                    if stage == Stage::Switch {
                        self.perform_switch_profile(request.provider, request.profile_id, ctx, SwitchIntent::Manual);
                    } else {
                        self.modal = Some(Modal::ConfirmSwitchRunning { request, stage });
                    }
                }
                Ok(SwitchEvent::Stopped(pid, id, result)) => {
                    self.pre_switch_rx = None;
                    match result {
                        Ok(()) => { self.perform_switch_profile(pid, id, ctx, SwitchIntent::Manual); }
                        Err(err) => self.core.lock().unwrap().set_notice(NoticeKind::Error,
                            tr!("main.not_switched", error=format!("{err:#}"))),
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pre_switch_rx = None;
                    self.desk.auto=None;
                    self.core.lock().unwrap().set_notice(NoticeKind::Error, t("main.interrupted"));
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let login_state = self.login_session.as_ref().map(|s| s.snapshot_state());
        if let Some(state) = login_state {
            match state {
                LoginState::Running { .. } => {
                    ctx.request_repaint_after(Duration::from_millis(250));
                }
                LoginState::Succeeded { provider, snapshot } if !self.login_handled => {
                    self.login_handled = true;
                    if matches!(self.modal, Some(Modal::AddAccount { .. })) {
                        self.modal = None;
                    }
                    let (suggested_name, duplicate) = {
                        let mut core = self.core.lock().unwrap();
                        let prov = core.provider(provider);
                        let suggested = suggested_profile_name(prov, &snapshot);
                        let dup = match core.vault.duplicate(prov, &snapshot) {
                            Ok(Some(dup_id)) => core
                                .vault
                                .profiles()
                                .iter()
                                .find(|p| p.id == dup_id)
                                .map(|p| (dup_id, p.name.clone())),
                            Ok(None) => None,
                            Err(err) => {
                                core.set_notice(
                                    NoticeKind::Error,
                                    tr!("main.check_error", error=format!("{err:#}")),
                                );
                                return;
                            }
                        };
                        (suggested, dup)
                    };

                    if duplicate.is_none() {
                        let model = {
                            let mut core = self.core.lock().unwrap();
                            if !matches!(core.vault.duplicate(core.provider(provider),&snapshot),Ok(None)){
                                core.set_notice(NoticeKind::Warning,t("fsutil.changed"));return;
                            }
                            let result = core.save_explicit(provider, None, &suggested_name, snapshot, false);
                            core.refresh_provider_status(provider);
                            if let Ok(id)=&result{self.desk.new_accounts.push(*id);}
                            match result {
                                Ok(_) => core.set_notice(
                                    NoticeKind::Success,
                                    tr!("main.added", name=suggested_name),
                                ),
                                Err(err) => core.set_notice(
                                    NoticeKind::Error,
                                    tr!("main.add_error", error=format!("{err:#}")),
                                ),
                            }
                            core.tray_model()
                        };
                        sync_tray_model(&self.tray, model);
                        self.login_session = None;
                    } else {
                        self.login_session = None;
                        self.modal = Some(Modal::SaveCurrent {
                            provider,
                            snapshot,
                            duplicate,
                            activate: false,
                        });
                    }
                }
                LoginState::Cancelled if !self.login_handled => {
                    self.login_handled = true;
                    self.core
                        .lock()
                        .unwrap()
                        .set_notice(NoticeKind::Info, t("main.cancel"));
                }
                LoginState::Failed(err) if !self.login_handled => {
                    self.login_handled = true;
                    self.core
                        .lock()
                        .unwrap()
                        .set_notice(NoticeKind::Error, tr!("main.login_failed", error=err));
                }
                _ => {}
            }
        }
    }

    fn action_update_from_current(&self, pid: ProviderId, id: Uuid, profile_name: &str) {
        let model = {
            let mut core = self.core.lock().unwrap();
            let live = match core.provider(pid).capture() {
                Ok(snap) => snap,
                Err(err) => {
                    core.set_notice(NoticeKind::Warning, tr!("main.cannot_update", error=format!("{err:#}")));
                    return;
                }
            };
            let AppCore {
                vault,
                codex,
                claude,
                agy,
                ..
            } = &mut *core;
            let result = match pid {
                ProviderId::Codex => vault.update(codex, id, live),
                ProviderId::Claude => vault.update(claude, id, live),
                ProviderId::Agy => vault.update(agy, id, live),
            };
            core.refresh_provider_status(pid);
            match result {
                Ok(()) => core.set_notice(
                    NoticeKind::Success,
                    tr!("main.updated", name=profile_name),
                ),
                Err(err) => core.set_notice(NoticeKind::Error, tr!("main.update_failed", error=format!("{err:#}"))),
            }
            core.tray_model()
        };
        sync_tray_model(&self.tray, model);
    }

    fn action_switch_codex_to_file_mode(&self) {
        let mut core = self.core.lock().unwrap();
        let mut tx = Transaction::default();
        if let Err(err) = core.codex.stage_file_mode(&mut tx) {
            core.set_notice(
                NoticeKind::Error,
                tr!("main.mode_error", error=format!("{err:#}")),
            );
            return;
        }
        match core.vault.commit_with_backup(ProviderId::Codex, tx) {
            Ok(()) => {
                core.refresh_provider_status(ProviderId::Codex);
                core.set_notice(
                    NoticeKind::Success,
                    t("main.mode"),
                );
            }
            Err(err) => core.set_notice(
                NoticeKind::Error,
                tr!("main.config", error=format!("{err:#}")),
            ),
        }
    }

    fn open_backup_folder(&self) {
        let dir = self.core.lock().unwrap().vault.backup_root();
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.core
                .lock()
                .unwrap()
                .set_notice(NoticeKind::Error, tr!("main.backup_error", error=err));
            return;
        }
        if let Err(err) = Command::new("explorer.exe").arg(&dir).spawn() {
            self.core
                .lock()
                .unwrap()
                .set_notice(NoticeKind::Error, tr!("main.explorer", error=err));
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.desk.skills.queued() || self.desk.mcp.queued() {
            let core = self.core.lock().unwrap();
            self.desk.skills.advance(ctx, &core);
            self.desk.mcp.advance(ctx, &core);
        }
        if !cfg!(test) {
            for check in self.endpoint_checks.values_mut() { check.poll(); }
            self.stats.poll(&self.core);
            if std::mem::take(&mut self.stats.budget_alert) {
                show_tray_balloon(&self.tray, t("stats.budgets"), t("stats.budget_alert"), true);
                self.core.lock().unwrap().set_notice(NoticeKind::Warning, t("stats.budget_alert"));
            }
        }
        self.desktop_tick(ctx);
        ctx.request_repaint_after(Duration::from_secs(30));
        if !self.hwnd_captured {
            let hwnd = tray::find_current_thread_main_window();
            if hwnd != 0 {
                branding::set_large_icon(hwnd);
                self.main_hwnd.store(hwnd, Ordering::SeqCst);
                self.hwnd_captured = true;
            }
        }
        if !self.startup_hide_applied {
            self.startup_hide_applied = true;
            let start_min = self.core.lock().unwrap().settings.start_minimized_to_tray;
            if start_min && self.tray_available() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
        }

        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if close_requested && !self.allow_exit.load(Ordering::SeqCst) {
            let minimize_on_close = self.core.lock().unwrap().settings.minimize_to_tray_on_close;
            if minimize_on_close && self.tray_available() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }else if !self.core.lock().unwrap().terminals.is_empty(){
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.core.lock().unwrap().set_notice(NoticeKind::Warning,t("desk.close_instances"));
            }
        }

        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.last_window_size = Some([rect.width(), rect.height()]);
        }

        self.sync_remote_server();
        self.remote_desktop_tick(ctx);
        self.poll_background_events(ctx);

        self.render_desktop(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(session) = &self.login_session {
            session.cancel();
        }
        if let Some(size) = self.last_window_size {
            let changed = (size[0] - self.initial_size[0]).abs() > 2.0
                || (size[1] - self.initial_size[1]).abs() > 2.0;
            if changed {
                let vault_root = self.core.lock().unwrap().vault_root.clone();
                let _ = store::write_window_size(&vault_root, size);
            }
        }
        let _ = self.sessions_tx.send(SessionWorkerCmd::Shutdown);
        if let Some(handle) = self.sessions_thread.take() {
            let _ = handle.join();
        }
        let _ = self.cmd_tx.send(ControllerCmd::Shutdown);
        if let Some(handle) = self.controller_thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut guard) = self.tray.lock()
            && let Some(mut tray) = guard.take() {
                tray.shutdown();
            }
    }
}

impl App {
    fn render_desktop(&mut self, ctx: &egui::Context) {
        if self.show_log_panel && !self.stats.privacy {
            self.render_log_panel(ctx);
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(ui_theme::Palette::from_dark(ctx.style().visuals.dark_mode).canvas),
            )
            .show(ctx, |ui| self.shell(ui));

        if self.stats.prices_open {
            let (mut rates, mut automatic) = {
                let core = self.core.lock().unwrap();
                (
                    core.settings.prices.clone(),
                    core.settings.auto_refresh_prices,
                )
            };
            let mut close = false;
            let response = ui_theme::dialog_frame(
                ctx,
                "prices".into(),
                t("desk.pricing"),
                640.,
                |ui| {
                    self.stats.price_editor(ui, &mut rates, &mut automatic);
                },
                |ui| close = ui.add(ui_theme::primary_button(t("ui.close"))).clicked(),
            );
            self.stats.prices_open = !(close || response.cancelled);
            let mut core = self.core.lock().unwrap();
            if core.settings.prices != rates || core.settings.auto_refresh_prices != automatic {
                core.settings.prices = rates;
                core.settings.auto_refresh_prices = automatic;
                match settings::save_settings(&core.vault_root, &core.settings) {
                    Ok(()) => core.set_notice(NoticeKind::Success, t("ui.saved")),
                    Err(err) => {
                        core.set_notice(NoticeKind::Error, tr!("ui.settings_error", err = err))
                    }
                }
                let _ = self.cmd_tx.send(ControllerCmd::SettingsChanged);
            }
        }
        self.desktop_actions(ctx);
        // Modals
        if self.stats.privacy
            && !matches!(
                self.modal,
                None | Some(Modal::ConfirmSwitchRunning { .. } | Modal::Unsaved { .. })
            )
        {
            if let Some(session) = self.login_session.take() {
                session.cancel();
            }
            self.modal = None;
        }
        self.render_modal(ctx);
    }

    fn sync_remote_server(&mut self) {
        let remote = {
            let mut core = self.core.lock().unwrap();
            if core.settings.remote.enabled && core.settings.remote.token.is_empty() {
                let mut settings = core.settings.clone();
                settings.remote.token = remote::auth::generate_token();
                if let Err(error) = settings::save_settings(&core.vault_root, &settings) {
                    self.remote_error = Some(error.to_string());
                    self.remote_server = None;
                    return;
                }
                core.settings = settings;
            }
            core.settings.remote.clone()
        };
        *self.session_control.settings.write().unwrap() = remote.clone();
        let restart = self.remote_applied.as_ref().is_none_or(|old| old.enabled != remote.enabled || old.bind != remote.bind || old.port != remote.port || old.token != remote.token);
        if !restart { return; }
        self.remote_server = None;
        if !remote.enabled {
            self.session_control.stop_remote_work();
        }
        self.remote_error = None;
        if remote.enabled {
            match remote::api::RemoteServer::start(&format!("{}:{}", remote.bind, remote.port), remote.token.clone(), self.session_control.clone()) {
                Ok(server) => self.remote_server = Some(server),
                Err(error) => self.remote_error = Some(error),
            }
        }
        self.remote_applied = Some(remote);
    }

    fn render_remote(&mut self, ui: &mut egui::Ui) {
        ui.set_max_width(ui.available_width().min(720.));
        let mut settings = self.core.lock().unwrap().settings.clone();
        let original = settings.remote.clone();
        let (status_tone, status_text) = if self.remote_error.is_some() {
            (ui_theme::Tone::Danger, t("remote.error"))
        } else if self.remote_server.is_some() {
            (ui_theme::Tone::Success, t("remote.listening"))
        } else {
            (ui_theme::Tone::Neutral, t("remote.off"))
        };
        ui.horizontal_wrapped(|ui| {
            ui_theme::status_pill(ui, status_tone, status_text);
            if self.remote_server.is_some()
                && ui
                    .add(ui_theme::danger_button(ui, t("remote.stop")))
                    .on_hover_text(t("remote.stop_hint"))
                    .clicked()
            {
                settings.remote.enabled = false;
            }
        });
        ui.add_space(6.0);

        let clients = self.session_control.clients.load(Ordering::Relaxed);
        let last = self.session_control.last_request.load(Ordering::Relaxed);
        let last = chrono::DateTime::from_timestamp(last as i64, 0)
            .filter(|_| last != 0)
            .map(|v| {
                v.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_else(|| "-".into());
        let remote_error = self.remote_error.clone();
        let listening_addr = self.remote_server.as_ref().map(|s| s.address);

        ui_theme::toggle_row(
            ui,
            &mut settings.remote.enabled,
            t("remote.server_title"),
            Some(t("remote.server_sub")),
        );
        if let Some(error) = &remote_error {
            ui_theme::notice_actions(
                ui,
                ui_theme::Tone::Danger,
                &format!("{}: {error}", t("remote.error")),
                None,
                None,
            );
            ui.add_space(6.0);
        }
        ui.scope(|ui| {
            let p = ui_theme::palette(ui);
            ui.horizontal_wrapped(|ui| {
                if let Some(addr) = listening_addr {
                    ui.label(
                        RichText::new(format!("{}:", t("remote.listening"))).color(p.text_muted),
                    );
                    ui.label(
                        RichText::new(addr.to_string())
                            .family(ui_theme::named("mono-medium"))
                            .color(p.text_strong),
                    );
                } else {
                    ui.label(RichText::new(t("remote.off")).color(p.text_muted));
                }
            });
            ui.label(
                ui_theme::mono(format!(
                    "{}: {clients}  ·  {}: {last}",
                    t("remote.clients"),
                    t("remote.last")
                ))
                .size(12.0)
                .color(p.text_muted),
            );
        });
        if let Some(server) = &mut self.remote_server {
            ui.add_space(10.0);
            let p = ui_theme::palette(ui);
            ui_theme::setting_row(
                ui,
                t("devices.permission"),
                Some(t("remote.network_note")),
                |ui| server.pair_role.select(ui, "pair-role"),
            );
            #[cfg(test)]
            let endpoints = if server.is_fixture() {
                Some(vec![
                    (remote::Network::Lan, server.address),
                    (
                        remote::Network::Tailscale,
                        "100.64.0.2:8080".parse().unwrap(),
                    ),
                ])
            } else {
                remote::endpoints(server.address, ui.ctx())
            };
            #[cfg(not(test))]
            let endpoints = remote::endpoints(server.address, ui.ctx());
            if endpoints.is_none() {
                crate::ui_theme::loading_state(ui);
            } else if endpoints.as_ref().is_some_and(Vec::is_empty) {
                ui.add_space(4.0);
                ui_theme::notice_actions(
                    ui,
                    ui_theme::Tone::Warning,
                    t("remote.no_address"),
                    None,
                    None,
                );
            }
            ui.add_space(6.0);
            let mut pairing = server.pairing.lock().unwrap();
            for (kind, addr) in endpoints.unwrap_or_default() {
                let url = format!("http://{addr}/");
                let label = match kind {
                    remote::Network::Tailscale => "Tailscale",
                    remote::Network::Lan => "LAN",
                    remote::Network::Other => "IP",
                };
                ui_theme::setting_row(ui, label, Some(&url), |ui| {
                    if crate::ui_theme::button(ui, t("remote.copy")).clicked() {
                        ui.ctx().copy_text(url.clone());
                    }
                    if ui.add(ui_theme::primary_button(t("remote.pair"))).clicked() {
                        let mut new = remote::auth::Pairing::new(&url, Instant::now());
                        new.role = server.pair_role;
                        *pairing = Some(new);
                    }
                });
            }
            if let Some(code) = pairing.as_ref() {
                let remaining = code
                    .expires
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .div_ceil(1000) as u64;
                if remaining == 0 || show_pairing(ui, code, remaining) {
                    *pairing = None;
                }
            }
            drop(pairing);
            ui.label(crate::ui_theme::semibold(t("devices.title")));
            ui.label(
                RichText::new(t("devices.help"))
                    .size(12.0)
                    .color(p.text_muted),
            );
            ui.add_space(6.0);
            server.devices.lock().unwrap().show(ui);
        }
        ui.add_space(12.);
        ui_theme::section_label(ui, t("remote.security_title"));
        ui.small(t("remote.security_sub"));
        let remote = &mut settings.remote;
        ui_theme::setting_row(ui, t("remote.bind"), None, |ui| {
            ui.add(ui_theme::input(ui, &mut remote.bind).desired_width(130.));
            if remote.bind != "0.0.0.0"
                && crate::ui_theme::button(ui, t("remote.bind_all")).clicked()
            {
                remote.bind = "0.0.0.0".into();
            }
        });
        ui_theme::setting_row(ui, t("remote.port"), None, |ui| {
            // A configured zero asks the OS for an ephemeral port. Rendering must not restart the listener.
            ui.add(
                egui::DragValue::new(&mut remote.port)
                    .range(1..=65535)
                    .clamp_existing_to_range(false),
            );
        });
        ui_theme::setting_row(ui, t("remote.token"), None, |ui| {
            ui.add(
                crate::ui_theme::input(ui, &mut remote.token)
                    .desired_width(140.)
                    .password(true)
                    .interactive(false),
            );
            if crate::ui_theme::button(ui, t("remote.copy")).clicked() {
                ui.ctx().copy_text(remote.token.clone());
            }
            if ui
                .add(ui_theme::danger_button(ui, t("remote.regenerate")))
                .clicked()
            {
                remote.token = remote::auth::generate_token();
            }
        });
        for (label, id, value, choices) in [
            (
                "Claude",
                "remote_claude",
                &mut remote.claude_permission_mode,
                &["default", "acceptEdits", "plan", "bypassPermissions"][..],
            ),
            (
                "Codex",
                "remote_codex",
                &mut remote.codex_sandbox,
                &["read-only", "workspace-write", "danger-full-access"][..],
            ),
            (
                ProviderId::Agy.display_name(),
                "remote_agy",
                &mut remote.agy_mode,
                &["accept-edits", "auto", "plan"][..],
            ),
        ] {
            ui_theme::setting_row(ui, label, None, |ui| {
                crate::ui_theme::combo(id)
                    .selected_text(value.as_str())
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(value, (*choice).to_owned(), *choice);
                        }
                    });
            });
        }
        ui_theme::setting_row(ui, t("p4.timeout"), None, |ui| {
            ui.add(
                egui::DragValue::new(&mut remote.turn_timeout_minutes)
                    .range(1..=u32::MAX)
                    .clamp_existing_to_range(false),
            );
        });
        let mut added_root = false;
        ui_theme::setting_row(ui, t("p4.roots"), Some(t("p4.root_hint")), |ui| {
            let path = self.desk.root_draft.trim();
            if ui_theme::enabled_primary(
                ui,
                Path::new(path).is_absolute() && !remote.allowed_roots.iter().any(|p| p == path),
                t("stats.add"),
            )
            .clicked()
            {
                remote.allowed_roots.push(path.to_owned());
                added_root = true;
            }
            ui.add(ui_theme::input(ui, &mut self.desk.root_draft).desired_width(200.));
        });
        remote.allowed_roots.retain(|path| {
            let mut remove = false;
            ui_theme::setting_row(ui, path, None, |ui| {
                remove = ui
                    .add(ui_theme::danger_button(ui, t("stats.remove")))
                    .clicked()
            });
            !remove
        });
        if settings.remote != original {
            let mut core = self.core.lock().unwrap();
            match settings::save_settings(&core.vault_root, &settings) {
                Ok(()) => {
                    if added_root {
                        self.desk.root_draft.clear();
                    }
                    core.settings = settings;
                    core.log(LogLevel::Success, t("ui.saved"));
                }
                Err(error) => self.remote_error = Some(error.to_string()),
            }
            ui.ctx().request_repaint();
        }
    }

    fn apply_language_choice(&mut self, choice: Language, ctx: &egui::Context) {
        let mut core = self.core.lock().unwrap();
        if core.settings.language == choice {
            return;
        }
        let mut settings = core.settings.clone();
        settings.language = choice;
        if let Err(error) = settings::save_settings(&core.vault_root, &settings) {
            core.set_notice(NoticeKind::Error, tr!("app.save_error", error=error));
            return;
        }
        core.settings = settings;
        i18n::activate(choice);
        core.refresh_all_statuses();
        core.set_notice(NoticeKind::Info, t("app.changed"));
        drop(core);
        self.sync_tray();
        self.stats.language_changed();
        let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(t("main.title").into()));
        ctx.request_repaint();
    }

    fn render_settings_panel(&mut self, ui: &mut egui::Ui) {
        let loading_count = self.core.lock().unwrap().quota_loading.len();
        use cockpit::SettingsZone::*;
        let groups = [
            (General, "settings.zone.general"),
            (Quota, "settings.zone.quota"),
            (Accounts, "settings.zone.accounts"),
            (Notifications, "settings.zone.notifications"),
            (Mcp, "settings.zone.mcp"),
            (Skills, "settings.zone.skills"),
            (Data, "settings.zone.data"),
        ];
        let width = if ui.available_width() < 850. {
            170.
        } else {
            214.
        };
        egui::SidePanel::left("settings-list")
            .resizable(false)
            .exact_width(width)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(8, 0)))
            .show_inside(ui, |ui| {
                ui.label(ui_theme::semibold(t("ui.settings")).size(ui_theme::PAGE));
                ui.add_space(10.);
                ui.spacing_mut().item_spacing.y = 4.;
                for (zone, key) in groups {
                    if ui_theme::nav_row(ui, self.desk.settings_zone == zone, t(key)).clicked() {
                        self.desk.settings_zone = zone;
                        self.desk.routing = false;
                    }
                }
            });
        let zone = self.desk.settings_zone;
        let title = groups.iter().find(|g| g.0 == zone).unwrap().1;
        let margin = if width > 200. { 40 } else { 16 };
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: margin,
                ..Default::default()
            })
            .show(ui, |ui| {
                if self.shell_header(ui, t(title)) {
                    return;
                }
                let (mut settings, schedule_snapshot, profiles) = {
                    let core = self.core.lock().unwrap();
                    let profiles: Vec<_> = core
                        .vault
                        .profiles()
                        .iter()
                        .filter(|p| !core.settings.archived.contains(&p.id))
                        .cloned()
                        .collect();
                    (core.settings.clone(), core.scheduler.clone(), profiles)
                };
                let original = settings.clone();
                let prev_startup = settings.launch_on_startup;
                let mut lang_choice = settings.language;
                let mut open_backup = false;
                let mut open_export = false;
                let mut open_import = false;
                egui::ScrollArea::vertical()
                    .id_salt(("settings", title, self.desk.routing))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(720.));
                        let p = ui_theme::palette(ui);
                        match zone {
                            Skills => self.desk.skills.show(ui, &self.core.lock().unwrap()),
                            Mcp => self.desk.mcp.show(ui, &self.core.lock().unwrap(), &mut settings.handoff, self.main_hwnd.load(Ordering::SeqCst)),
                            General => {
                                ui_theme::setting_row(
                                    ui,
                                    t("app.language"),
                                    Some(t("hint.language")),
                                    |ui| {
                                        for (val, key) in [
                                            (Language::En, "app.english"),
                                            (Language::Vi, "app.vietnamese"),
                                            (Language::Auto, "app.auto"),
                                        ] {
                                            ui_theme::segment(ui, &mut lang_choice, val, t(key));
                                        }
                                    },
                                );
                                ui_theme::setting_row(
                                    ui,
                                    t("desk.theme"),
                                    Some(t("hint.theme")),
                                    |ui| {
                                        for (mode, label) in [
                                            (settings::Theme::Dark, t("desk.dark")),
                                            (settings::Theme::Light, t("desk.light")),
                                            (settings::Theme::System, t("desk.system")),
                                        ] {
                                            ui_theme::segment(ui, &mut settings.theme, mode, label);
                                        }
                                    },
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.compact,
                                    t("desk.compact"),
                                    Some(t("hint.compact")),
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.privacy,
                                    t("desk.privacy"),
                                    Some(t("hint.privacy")),
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.minimize_to_tray_on_close,
                                    t("ui.minimize"),
                                    Some(t("hint.tray")),
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.start_minimized_to_tray,
                                    t("ui.minimized"),
                                    None,
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.launch_on_startup,
                                    t("ui.startup"),
                                    None,
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.wsl_sessions,
                                    t("sx.wsl"),
                                    Some(t("sx.wsl_hint")),
                                );
                                ui.label(
                                    RichText::new(t("ui.tray_hint"))
                                        .size(12.0)
                                        .color(ui_theme::palette(ui).text_muted),
                                );
                            }
                            Accounts => {
                                ui_theme::setting_row(
                                    ui,
                                    t("desk.local"),
                                    Some(t("desk.local_hint")),
                                    |ui| {
                                        for (mode, label) in [
                                            (settings::Detection::Auto, t("desk.auto")),
                                            (settings::Detection::Ask, t("desk.ask")),
                                            (settings::Detection::Off, t("desk.off")),
                                        ] {
                                            ui_theme::segment(
                                                ui,
                                                &mut settings.detection,
                                                mode,
                                                label,
                                            );
                                        }
                                        if settings.detection == settings::Detection::Auto {
                                            settings.auto_suggestion_dismissed = true;
                                        }
                                    },
                                );
                                ui_theme::setting_row(
                                    ui,
                                    t("settings.process_policy"),
                                    Some(t("ui.tray_policy")),
                                    |ui| {
                                        for (pol, label) in [
                                            (Policy::Now, t("ui.switch_now")),
                                            (Policy::Close, t("ui.close_all")),
                                            (Policy::Ask, t("ui.ask")),
                                        ] {
                                            ui_theme::segment(
                                                ui,
                                                &mut settings.switch_policy,
                                                pol,
                                                label,
                                            );
                                        }
                                    },
                                );
                                ui_theme::setting_row(
                                    ui,
                                    t("ui.claude_refresh"),
                                    Some(t("ui.refresh_note")),
                                    |ui| {
                                        for (mode, key) in [
                                            (ClaudeRefreshMode::Off, "ui.refresh_off"),
                                            (
                                                ClaudeRefreshMode::OfficialThenApp,
                                                "ui.official_then_app",
                                            ),
                                            (ClaudeRefreshMode::OfficialOnly, "ui.official_only"),
                                        ] {
                                            ui_theme::segment(
                                                ui,
                                                &mut settings.claude_refresh_mode,
                                                mode,
                                                t(key),
                                            );
                                        }
                                    },
                                );
                                ui.label(
                                    RichText::new(t("ui.safety")).size(12.0).color(p.text_muted),
                                );
                            }
                            Quota if self.desk.routing => {
                                if ui_theme::button(ui, t("stats.back")).clicked() {
                                    self.desk.routing = false;
                                }
                                scheduler::settings_ui(ui, &mut settings, &profiles);
                            }
                            Quota => {
                                ui_theme::setting_row(ui, t("ui.scheduler"), None, |ui| {
                                    if ui_theme::enabled_primary(
                                        ui,
                                        loading_count == 0,
                                        t("ui.check_now"),
                                    )
                                    .clicked()
                                    {
                                        let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
                                    }
                                });
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.auto_check_quota,
                                    t("ui.auto_check"),
                                    None,
                                );
                                ui_theme::setting_row(ui, t("ui.interval"), None, |ui| {
                                    for mins in ALLOWED_INTERVALS.into_iter().rev() {
                                        ui_theme::segment(
                                            ui,
                                            &mut settings.quota_interval_minutes,
                                            mins,
                                            &tr!("ui.minutes", mins = mins),
                                        );
                                    }
                                });
                                ui_theme::setting_row(ui, t("ui.scope"), None, |ui| {
                                    ui_theme::segment(
                                        ui,
                                        &mut settings.quota_check_scope,
                                        QuotaCheckScope::AllOAuth,
                                        t("ui.all_oauth"),
                                    );
                                    ui_theme::segment(
                                        ui,
                                        &mut settings.quota_check_scope,
                                        QuotaCheckScope::ActiveOnly,
                                        t("ui.active_only"),
                                    );
                                });
                                ui_theme::setting_row(ui, t("ui.low_quota"), None, |ui| {
                                    let mut threshold =
                                        i32::from(settings.low_quota_threshold_percent);
                                    let drag = egui::DragValue::new(&mut threshold)
                                        .range(1..=95)
                                        .suffix("%");
                                    if ui.add(drag).changed() {
                                        settings.low_quota_threshold_percent =
                                            threshold.clamp(1, 95) as u8;
                                    }
                                });
                                ui_theme::setting_row(ui, t("p4.routing"), None, |ui| {
                                    if ui_theme::button(ui, t("ui.edit")).clicked() {
                                        self.desk.routing = true;
                                    }
                                });
                                ui.add_space(4.0);
                                let now = Utc::now();
                                for pid in ALL_PROVIDERS {
                                    let (dot_tone, summary) = match schedule_snapshot
                                        .providers
                                        .get(&pid)
                                    {
                                        None => {
                                            (ui_theme::Tone::Neutral, t("ui.not_run").to_owned())
                                        }
                                        Some(st)
                                            if st.rate_limited_until.is_some_and(|u| u > now) =>
                                        {
                                            let until = st.rate_limited_until.unwrap();
                                            (
                                                ui_theme::Tone::Warning,
                                                tr!(
                                                    "ui.paused",
                                                    time =
                                                        until.with_timezone(&Local).format("%H:%M")
                                                ),
                                            )
                                        }
                                        Some(st) if st.consecutive_errors > 0 => {
                                            let next = st
                                                .next_allowed_at
                                                .map(|u| {
                                                    u.with_timezone(&Local)
                                                        .format("%H:%M")
                                                        .to_string()
                                                })
                                                .unwrap_or_else(|| "?".into());
                                            (
                                                ui_theme::Tone::Danger,
                                                tr!(
                                                    "ui.backoff",
                                                    errors = st.consecutive_errors,
                                                    time = next
                                                ),
                                            )
                                        }
                                        Some(st) => {
                                            let last = st
                                                .last_attempt_at
                                                .map(|u| {
                                                    u.with_timezone(&Local)
                                                        .format("%H:%M")
                                                        .to_string()
                                                })
                                                .unwrap_or_else(|| t("ui.not_run").into());
                                            (
                                                ui_theme::Tone::Success,
                                                tr!("ui.last_check", last = last),
                                            )
                                        }
                                    };
                                    let (_, _, dot_fg) = p.tone(dot_tone);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.colored_label(dot_fg, "●");
                                        ui.label(crate::ui_theme::semibold(pid.display_name()));
                                        ui.label(
                                            RichText::new(summary).size(12.0).color(p.text_muted),
                                        );
                                    });
                                }
                            }
                            Notifications => {
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.low_quota_alert_enabled,
                                    t("p4.low_alert"),
                                    None,
                                );
                                ui_theme::toggle_row(ui, &mut settings.weekly_reminder, t("weekly.enable"), None);
                                if settings.weekly_reminder {
                                    for (label, value, range) in [
                                        (t("weekly.remaining"), &mut settings.weekly_remaining_percent, 10..=90),
                                        (t("weekly.hours"), &mut settings.weekly_hours, 6..=72),
                                    ] {
                                        let labels: Vec<_> = range.map(|n| (n, n.to_string())).collect();
                                        let choices: Vec<_> = labels.iter().map(|(n, s)| (*n, s.as_str())).collect();
                                        ui_theme::select(ui, label, value, &choices);
                                    }
                                }
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.tray_alert_icon,
                                    t("desk.tray_alert"),
                                    None,
                                );
                                ui_theme::toggle_row(
                                    ui,
                                    &mut settings.session_notifications_enabled,
                                    t("ui.notify"),
                                    None,
                                );
                                ui.add_space(6.0);
                                self.render_notification_options(ui, &mut settings);
                            }
                            Data => {
                                ui_theme::setting_row(
                                    ui,
                                    t("p4.vault_export"),
                                    Some(t("ui.vault_hint")),
                                    |ui| {
                                        if ui
                                            .add_enabled(
                                                !settings.privacy,
                                                crate::ui_theme::button_widget(t(
                                                    "ui.export_action",
                                                )),
                                            )
                                            .clicked()
                                        {
                                            open_export = true;
                                        }
                                    },
                                );
                                ui_theme::setting_row(ui, t("p4.vault_import"), None, |ui| {
                                    if ui
                                        .add_enabled(
                                            !settings.privacy,
                                            crate::ui_theme::button_widget(t("ui.import_action")),
                                        )
                                        .clicked()
                                    {
                                        open_import = true;
                                    }
                                });
                                if settings.privacy {
                                    ui.small(t("ui.vault_private"));
                                } else {
                                    ui_theme::setting_row(ui, t("desk.activity"), None, |ui| {
                                        self.show_log_panel |=
                                            ui_theme::button(ui, t("p4.open")).clicked();
                                    });
                                }
                                ui_theme::setting_row(
                                    ui,
                                    t("main.backup"),
                                    Some(t("p4.backups_hint")),
                                    |ui| {
                                        open_backup =
                                            ui_theme::button(ui, t("p4.open")).clicked();
                                    },
                                );
                                ui_theme::setting_row(
                                    ui,
                                    t("desk.pricing"),
                                    Some(t("p4.prices_hint")),
                                    |ui| {
                                        self.stats.prices_open |=
                                            ui_theme::button(ui, t("ui.edit")).clicked();
                                    },
                                );
                                if !settings.privacy {
                                    self.inventory.show(ui);
                                }
                            }
                        }
                    });
                if open_backup {
                    self.open_backup_folder();
                }
                if open_export {
                    let default_path =
                        vault_crypto::pick_export_file_path(self.main_hwnd.load(Ordering::SeqCst))
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                    self.modal = Some(Modal::ExportVault {
                        path: default_path,
                        passphrase: String::new(),
                        confirm_passphrase: String::new(),
                        show_passphrase: false,
                        error: None,
                    });
                }
                if open_import {
                    let default_path =
                        vault_crypto::pick_import_file_path(self.main_hwnd.load(Ordering::SeqCst))
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default();
                    self.modal = Some(Modal::ImportVault {
                        path: default_path,
                        passphrase: String::new(),
                        show_passphrase: false,
                        overwrite_duplicates: false,
                        error: None,
                    });
                }
                if lang_choice != original.language {
                    self.apply_language_choice(lang_choice, ui.ctx());
                    return;
                }

                settings.sanitize();
                if settings != original {
                    let mut startup_err: Option<String> = None;
                    if settings.launch_on_startup != prev_startup
                        && let Err(err) =
                            autostart::apply_windows_startup(settings.launch_on_startup)
                        {
                            startup_err = Some(format!("{err:#}"));
                            settings.launch_on_startup = prev_startup;
                        }

                    {
                        let mut core = self.core.lock().unwrap();
                        core.settings = settings.clone();
                        if let Some(err) = startup_err {
                            core.set_notice(NoticeKind::Error, tr!("ui.startup_error", err = err));
                        } else {
                            match settings::save_settings(&core.vault_root, &settings) {
                                Ok(()) => core.set_notice(NoticeKind::Success, t("ui.saved")),
                                Err(err) => core.set_notice(
                                    NoticeKind::Error,
                                    tr!("ui.settings_error", err = format!("{err:#}")),
                                ),
                            }
                        }
                    }
                    self.sync_tray();
                    let _ = self.cmd_tx.send(ControllerCmd::SettingsChanged);
                }
            });
    }

    fn render_log_panel(&mut self, ctx: &egui::Context) {
        let formatted_all = self.core.lock().unwrap().logs.format_all_local();
        let entries: Vec<_> = self
            .core
            .lock()
            .unwrap()
            .logs
            .entries()
            .iter()
            .cloned()
            .collect();

        let response = ui_theme::dialog_frame(
            ctx,
            "activity-log".into(),
            &tr!("ui.log_title", count = crate::numbers::integer(entries.len())),
            640.,
            |ui| {
                if entries.is_empty() {
                    ui.label(
                        RichText::new(t("ui.empty_log"))
                            .size(12.0)
                            .color(ui.visuals().weak_text_color()),
                    );
                } else {
                    for entry in &entries {
                        let ts = entry.timestamp.with_timezone(&Local).format("%H:%M:%S");
                        let color = match entry.level {
                            LogLevel::Info => ui.visuals().text_color(),
                            LogLevel::Success => cockpit::positive(ui),
                            LogLevel::Warn => ui.visuals().warn_fg_color,
                            LogLevel::Error => ui.visuals().error_fg_color,
                        };
                        ui.label(
                            ui_theme::mono(format!(
                                "[{ts}] [{}] {}",
                                entry.level.tag(),
                                entry.message
                            ))
                            .size(12.0)
                            .color(color),
                        );
                    }
                }
            },
            |ui| {
                if ui.add(ui_theme::primary_button(t("ui.copy"))).clicked() {
                    ctx.copy_text(formatted_all);
                }
                if ui.add(ui_theme::danger_button(ui, t("ui.clear"))).clicked() {
                    self.core.lock().unwrap().logs.clear();
                }
                if ui_theme::button(ui, t("ui.hide")).clicked() {
                    self.show_log_panel = false;
                }
            },
        );
        if response.cancelled {
            self.show_log_panel = false;
        }
    }

    fn render_modal(&mut self, ctx: &egui::Context) {
        let mut close_modal = false;
        let mut action_save: Option<(ProviderId, Option<Uuid>, String, Snapshot, bool)> = None;
        let mut action_endpoint: Option<(ProviderId, String, String, String, String)> = None;
        let mut action_edit_profile: Option<(Uuid, String, String, ColorTag)> = None;
        let mut action_delete: Option<(Uuid, String)> = None;
        if self.pre_switch_rx.is_some() {
            if ui_theme::dialog(ctx, "switch_pending".into(), t("ui.pending"), ui_theme::loading_state, |_| {}).cancelled {
                self.pre_switch_rx = None;
                self.desk.auto = None;
            }
            return;
        }
        let mut unsaved = None;
        let mut action_confirm_switch = None;
        let mut rescan = None;
        let mut action_start_login: Option<(ProviderId, LoginMode)> = None;
        let mut action_cancel_login = false;
        let mut wizard=None;
        let mut capture=None;
        let mut action_export: Option<(String, String, String)> = None;
        let mut action_import: Option<(String, String, bool)> = None;

        let owner_hwnd = self.main_hwnd.load(Ordering::SeqCst);
        let login_snapshot = self.login_session.as_ref().map(|s| s.snapshot_state());

        if let Some(modal) = &mut self.modal {
            match modal {
                Modal::Unsaved { pid, id, signature } => {
                    let response = ui_theme::dialog(ctx, "unsaved_login".into(), pid.display_name(), |ui| {
                        ui.label(t("switch.unsaved"));
                    }, |ui| {
                            let save = ui.add(ui_theme::primary_button(t("switch.save"))).clicked()
                                || (ui.input(|i| i.key_pressed(egui::Key::Enter)) && ui.memory(|m| m.focused().is_none()));
                            if save || ui.add(crate::ui_theme::danger_button(ui,t("switch.discard"))).clicked() {
                                unsaved = Some((*pid, *id, SwitchIntent::Confirmed { signature: signature.clone(), save }));
                            }
                            close_modal = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                    });
                    close_modal |= response.cancelled;
                    if close_modal { unsaved = None; }
                }
                Modal::AgySaveError(message) => {
                    let response = ui_theme::dialog(ctx, "agy_save_error".into(), t("ui.agy_save_failed"), |ui| {
                        ui.label(message.as_str());
                    }, |ui| close_modal = crate::ui_theme::button(ui, t("ui.close")).clicked());
                    close_modal |= response.cancelled;
                }
                Modal::Endpoint {
                    provider,
                    name,
                    base_url,
                    key,
                    model,
                } => {
                    let mut submit = false;
                    let response = ui_theme::dialog(ctx, "save".into(), t("ui.add_endpoint"), |ui| {
                            ui.label(t("ui.name"));
                            ui.add(crate::ui_theme::input(ui, name));
                            ui.add_space(4.0);
                            ui.label(t("ui.base_url"));
                            let changed=ui.add(crate::ui_theme::input(ui, base_url)).changed();
                            ui.add_space(4.0);
                            ui.label(t("ui.api_key"));
                            if ui.add(crate::ui_theme::input(ui, key).password(true)).changed()||changed{self.endpoint_draft=Default::default();}
                            self.endpoint_draft.draft(ui,*provider,base_url,key,model);
                            ui.add_space(4.0);
                            ui.label(t("ui.model"));
                            ui.add(crate::ui_theme::input(ui, model));
                            ui.add_space(10.0);
                        }, |ui| {
                            submit = ui.add(ui_theme::primary_button(t("ui.save"))).clicked();
                            close_modal = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                        });
                    close_modal |= response.cancelled;
                    if submit && !close_modal {
                        action_endpoint = Some((
                            *provider,
                            name.clone(),
                            base_url.clone(),
                            key.clone(),
                            model.clone(),
                        ));
                    }
                }
                Modal::SaveCurrent {
                    provider,
                    snapshot,
                    duplicate,
                    activate,
                } => {
                    if let Some((dup_id, dup_name)) = duplicate.as_ref() {
                        let response = ui_theme::dialog(ctx, "save_current".into(), t("ui.save_current"), |ui| {
                            ui.label(tr!("ui.duplicate", dup_name = dup_name));
                        }, |ui| {
                            if ui.add(ui_theme::primary_button(t("ui.update"))).clicked() {
                                action_save = Some((*provider, Some(*dup_id), dup_name.clone(), snapshot.clone(), *activate));
                                close_modal = true;
                            }
                            close_modal |= crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                        });
                        close_modal |= response.cancelled;
                    }
                }
                Modal::EditProfile {
                    id,
                    name,
                    note,
                    color_tag,
                } => {
                    let mut submit = false;
                    let response = ui_theme::dialog(ctx, "save_changes".into(), t("ui.edit_profile"), |ui| {
                            ui.label(t("ui.profile_name"));
                            ui.add(crate::ui_theme::input(ui, name));
                            ui.add_space(6.0);
                            ui.label(t("ui.color_tag"));
                            crate::ui_theme::combo("edit_profile_color_tag")
                                .selected_text(color_tag.label())
                                .show_ui(ui, |ui| {
                                    for tag in ALL_COLOR_TAGS {
                                        ui.selectable_value(color_tag, tag, tag.label());
                                    }
                                });
                            ui.add_space(6.0);
                            ui.label(t("ui.notes"));
                            ui.add(
                                crate::ui_theme::multiline(ui, note)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(t("ui.notes_hint")),
                            );
                            ui.add_space(10.0);
                        }, |ui| {
                            submit = ui.add(ui_theme::primary_button(t("ui.save_changes"))).clicked();
                            close_modal = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                        });
                    close_modal |= response.cancelled;
                    if submit && !close_modal {
                        action_edit_profile = Some((
                            *id,
                            name.clone(),
                            note.clone(),
                            *color_tag,
                        ));
                        close_modal = true;
                    }
                }
                Modal::ConfirmDelete { id, name } => {
                    let mut submit = false;
                    let response = ui_theme::dialog(ctx, "delete_profile".into(), t("ui.confirm_delete"), |ui| {
                            ui.label(tr!("ui.delete_prompt", name = name));
                            ui.add_space(10.0);
                        }, |ui| {
                            submit = ui.add(ui_theme::danger_button(ui, t("ui.delete_profile"))).clicked();
                            let cancel=ui_theme::button(ui,t("ui.cancel"));
                            if ui.memory(|m|m.focused().is_none()) {cancel.request_focus();}
                            close_modal=cancel.clicked();
                        });
                    close_modal |= response.cancelled;
                    if submit && !close_modal {
                        action_delete = Some((*id, name.clone()));
                        close_modal = true;
                    }
                }
                Modal::ConfirmSwitchRunning { request, stage } => {
                    let confirm = *stage == Stage::Confirm;
                    let mut choice = None;
                    let can_close = request.can_close();
                    let target = (request.provider, request.profile_id);
                    let title = if confirm { t("ui.confirm_close") } else { t("ui.switch_title") };
                    let response = ui_theme::dialog_frame(ctx, egui::Id::new(("switch", confirm)), title, 640., |ui| {
                        ui.label(format!("{} → {}", request.provider.display_name(), request.profile_name));
                        ui.small(t("desk.future"));
                        use sessions::process::Kind;
                        if !confirm {
                            ui.label(tr!("ui.live_count", count = crate::numbers::integer(request.running().count())));
                        }
                        for heading in ["ui.proc_cli", "ui.helpers", "ui.proc_desktop", "ui.cannot_close"] {
                            let mut first = true;
                            for p in &mut request.processes {
                                if confirm && !p.checked { continue; }
                                let group = match p.kind {
                                    Kind::Cli => "ui.proc_cli",
                                    Kind::Helper => "ui.helpers",
                                    Kind::Desktop => "ui.proc_desktop",
                                    Kind::Unverified(_) => "ui.cannot_close",
                                };
                                if group != heading { continue; }
                                if first {
                                    ui_theme::section_label(ui, t(heading));
                                    first = false;
                                }
                                ui.horizontal_wrapped(|ui| {
                                    if confirm || matches!(p.kind, Kind::Unverified(_)) {
                                        ui.label(&p.name);
                                    } else {
                                        ui_theme::check(ui, &mut p.checked, p.name.as_str());
                                    }
                                    let muted = ui_theme::palette(ui).text_muted;
                                    ui.label(ui_theme::mono(tr!("ui.pid", pid = p.pid)).color(muted));
                                    if let Kind::Unverified(reason) = p.kind {
                                        ui.colored_label(muted, format!("· {}", t(reason)));
                                    }
                                });
                                if !self.stats.privacy {
                                    for session in request.sessions.iter().filter(|s| s.pid == Some(p.pid)) {
                                        if let Some(dir) = &session.project_dir { ui.small(dir); }
                                    }
                                }
                            }
                        }
                        if !confirm && !self.stats.privacy {
                            for s in request.running().filter(|s| s.pid.is_none()) {
                                if let Some(dir) = &s.project_dir { ui.small(tr!("ui.running_dir", dir = dir)); }
                            }
                        }
                        if request.processes.iter().any(|p| p.kind == Kind::Desktop && (!confirm || p.checked)) {
                            ui.small(t("ui.proc_warning"));
                        }
                        ui.add_space(6.0);
                        if confirm {
                            ui_theme::notice_actions(ui, ui_theme::Tone::Warning, t("ui.close_warning"), None,None);
                        } else if request.scan_failed {
                            ui_theme::notice_actions(ui, ui_theme::Tone::Warning, t("ui.verify_failed"), None,None);
                        }
                    }, |ui| {
                            ui.spacing_mut().button_padding.x = 6.;
                            ui.spacing_mut().item_spacing.x = ui_theme::XS;
                            ui.style_mut().override_font_id = Some(egui::FontId::proportional(ui_theme::SECONDARY));
                            let close_text = if confirm { t("ui.confirm_switch") } else { t("ui.close_switch") };
                            let close_btn = if confirm {
                                ui.add_enabled(can_close, ui_theme::danger_button(ui, close_text))
                            } else {
                                ui_theme::enabled_primary(ui, can_close, close_text)
                            };
                            if close_btn.clicked() {
                                choice = Some(Choice::Close);
                            }
                            if !confirm && crate::ui_theme::button(ui, t("ui.manual_switch")).clicked() {
                                choice = Some(Choice::Now);
                            }
                            if !confirm && ui_theme::button(ui, t("ui.scan_again")).clicked() {
                                rescan = Some(target);
                                choice = Some(Choice::Cancel);
                            }
                            let cancel = crate::ui_theme::button(ui, t("ui.cancel"));
                            if ui.memory(|m| m.focused().is_none()) { cancel.request_focus(); }
                            if cancel.clicked() { choice = Some(Choice::default()); }
                    });
                    if response.cancelled { choice = Some(Choice::Cancel); }
                    if let Some(choice) = choice.filter(|c| *c != Choice::Close || request.can_close()) {
                        *stage = process::choose(*stage, choice);
                        close_modal = *stage != Stage::Confirm;
                        if matches!(*stage, Stage::Switch | Stage::Stop) {
                            action_confirm_switch = Some((request.provider, request.profile_id,
                                (*stage == Stage::Stop).then(|| request.processes.clone())));
                        }
                    }
                }
                Modal::AddAccount { provider } => {
                    let is_running = matches!(login_snapshot.as_ref(), Some(LoginState::Running { .. }));
                    let current=*provider;
                    let response = ui_theme::dialog_frame(ctx, "add_provider".into(), &tr!("ui.add_provider", provider = provider.display_name()), 640., |ui| {
                            let p = ui_theme::palette(ui);

                            if !is_running {
                                ui.horizontal_wrapped(|ui|{
                                    for pid in ALL_PROVIDERS{
                                        ui_theme::segment(ui, provider, pid, pid.display_name());
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    if crate::ui_theme::button(ui, t("ui.save_current")).clicked(){capture=Some(*provider);}
                                    if *provider!=ProviderId::Agy && crate::ui_theme::button(ui, t("ui.add_endpoint")).clicked(){
                                        wizard=Some(Modal::Endpoint{provider:*provider,name:String::new(),base_url:String::new(),key:String::new(),model:String::new()});
                                    }
                                    if crate::ui_theme::button(ui, t("ui.import_action")).clicked(){
                                        wizard=Some(Modal::ImportVault{path:String::new(),passphrase:String::new(),show_passphrase:false,overwrite_duplicates:false,error:None});
                                    }
                                });
                                ui.separator();
                            }
                            ui.label(t(match provider {
                                ProviderId::Codex=>"ui.codex_hint",
                                ProviderId::Claude=>"ui.claude_hint",
                                ProviderId::Agy=>"ui.agy_hint",
                            }));
                            if *provider==ProviderId::Agy {
                                ui_theme::notice_actions(ui,ui_theme::Tone::Info,t("ui.agy_steps"),None,None);
                            }
                            if let Some(state) = &login_snapshot {
                                ui.add_space(10.0);
                                ui.separator();
                                ui.add_space(6.0);
                                match state {
                                    LoginState::Running {
                                        phase,
                                        output_lines,
                                        device_auth,
                                        started_at,
                                        ..
                                    } => {
                                        let elapsed = started_at.elapsed().as_secs();
                                        let (_, _, info_fg) = p.tone(ui_theme::Tone::Info);
                                        ui.label(
                                            RichText::new(format!(
                                                "{phase} ({}:{:02} / 10:00)",
                                                elapsed / 60,
                                                elapsed % 60
                                            ))
                                            .color(info_fg),
                                        );
                                        if device_auth.url.is_some() || device_auth.code.is_some() {
                                            ui.add_space(6.0);
                                            ui.scope(|ui| {
                                                if let Some(url) = &device_auth.url {
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(tr!("ui.url", url = url));
                                                        if crate::ui_theme::button(ui, t("ui.copy_url")).clicked() {
                                                            ctx.copy_text(url.clone());
                                                        }
                                                    });
                                                }
                                                if let Some(code) = &device_auth.code {
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(
                                                            ui_theme::mono(tr!("ui.device_code", code = code))
                                                                .color(p.text_strong),
                                                        );
                                                        if crate::ui_theme::button(ui, t("ui.copy_code")).clicked() {
                                                            ctx.copy_text(code.clone());
                                                        }
                                                    });
                                                }
                                            });
                                        }
                                        if !output_lines.is_empty() {
                                            ui.add_space(6.0);
                                            egui::ScrollArea::vertical()
                                                .max_height(130.0)
                                                .stick_to_bottom(true)
                                                .show(ui, |ui| {
                                                    for line in output_lines {
                                                        ui.label(
                                                            RichText::new(line)
                                                                .size(12.0)
                                                                .color(p.text_muted),
                                                        );
                                                    }
                                                });
                                        }
                                    }
                                    LoginState::Succeeded { .. } => {
                                        let (_, _, ok_fg) = p.tone(ui_theme::Tone::Success);
                                        ui.label(RichText::new(t("ui.sign_success")).color(ok_fg));
                                    }
                                    LoginState::Cancelled => {
                                        ui.label(
                                            RichText::new(t("ui.sign_cancelled"))
                                                .color(ui.visuals().warn_fg_color),
                                        );
                                    }
                                    LoginState::Failed(err) => {
                                        ui.label(
                                            RichText::new(tr!("ui.error", err = err))
                                                .color(ui.visuals().error_fg_color),
                                        );
                                    }
                                }
                            }

                        }, |ui| {
                            if is_running {
                                action_cancel_login = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                            } else {
                                match current {
                                    ProviderId::Codex => {
                                        if ui.add(ui_theme::primary_button(t("ui.browser_login"))).clicked(){
                                            action_start_login=Some((current,LoginMode::CodexBrowser));
                                        }
                                        if ui_theme::button(ui,t("ui.device_login")).clicked(){
                                            action_start_login=Some((current,LoginMode::CodexDeviceAuth));
                                        }
                                    }
                                    ProviderId::Claude => {
                                        if ui.add(ui_theme::primary_button(t("ui.claude_login"))).clicked(){
                                            action_start_login=Some((current,LoginMode::ClaudeAuthLogin));
                                        }
                                    }
                                    ProviderId::Agy=>{}
                                }
                                close_modal = ui_theme::button(ui, t("ui.close")).clicked();
                            }
                        });
                    if response.cancelled {
                        action_cancel_login = is_running;
                        close_modal = !is_running;
                    }
                }
                Modal::ExportVault {
                    path,
                    passphrase,
                    confirm_passphrase,
                    show_passphrase,
                    error,
                } => {
                    let mut submit = false;
                    let response = ui_theme::dialog(ctx, "export_vault".into(), t("ui.export_title"), |ui| {
                            ui.label(t("ui.destination"));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    crate::ui_theme::input(ui, path)
                                        .hint_text(r"C:\...\ai-center-vault.aiswitch"),
                                );
                                if crate::ui_theme::button(ui, t("ui.choose_file")).clicked()
                                    && let Some(p) = vault_crypto::pick_export_file_path(owner_hwnd) {
                                        *path = p.to_string_lossy().into_owned();
                                    }
                            });
                            ui.add_space(6.0);
                            ui.label(t("ui.encrypt_password"));
                            ui.add(
                                crate::ui_theme::input(ui, passphrase)
                                    .password(!*show_passphrase)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(4.0);
                            ui.label(t("ui.confirm_password"));
                            ui.add(
                                crate::ui_theme::input(ui, confirm_passphrase)
                                    .password(!*show_passphrase)
                                    .desired_width(f32::INFINITY),
                            );
                            crate::ui_theme::check(ui, show_passphrase, t("ui.show_password"));
                            if let Some(err) = error.as_deref() {
                                ui.label(
                                    RichText::new(err)
                                        .size(12.0)
                                        .color(ui.visuals().error_fg_color),
                                );
                            }
                            ui.add_space(8.0);
                        }, |ui| {
                            submit = ui.add(ui_theme::primary_button(t("ui.export_vault"))).clicked();
                            close_modal = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                        });
                    close_modal |= response.cancelled;
                    if submit && !close_modal {
                        action_export = Some((
                            path.clone(),
                            passphrase.clone(),
                            confirm_passphrase.clone(),
                        ));
                    }
                }
                Modal::ImportVault {
                    path,
                    passphrase,
                    show_passphrase,
                    overwrite_duplicates,
                    error,
                } => {
                    let mut submit = false;
                    let response = ui_theme::dialog(ctx, "import_vault".into(), t("ui.import_title"), |ui| {
                            ui.label(t("ui.vault_file"));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    crate::ui_theme::input(ui, path)
                                        .hint_text(r"C:\...\ai-center-vault.aiswitch"),
                                );
                                if crate::ui_theme::button(ui, t("ui.choose_file")).clicked()
                                    && let Some(p) = vault_crypto::pick_import_file_path(owner_hwnd) {
                                        *path = p.to_string_lossy().into_owned();
                                    }
                            });
                            ui.add_space(6.0);
                            ui.label(t("ui.decrypt_password"));
                            ui.add(
                                crate::ui_theme::input(ui, passphrase)
                                    .password(!*show_passphrase)
                                    .desired_width(f32::INFINITY),
                            );
                            crate::ui_theme::check(ui, show_passphrase, t("ui.show_password"));
                            crate::ui_theme::check(ui,
                                overwrite_duplicates,
                                t("ui.overwrite"),
                            );
                            if let Some(err) = error.as_deref() {
                                ui.label(
                                    RichText::new(err)
                                        .size(12.0)
                                        .color(ui.visuals().error_fg_color),
                                );
                            }
                            ui.add_space(8.0);
                        }, |ui| {
                            submit = ui.add(ui_theme::primary_button(t("ui.import_vault"))).clicked();
                            close_modal = crate::ui_theme::button(ui, t("ui.cancel")).clicked();
                        });
                    close_modal |= response.cancelled;
                    if submit && !close_modal {
                        action_import = Some((
                            path.clone(),
                            passphrase.clone(),
                            *overwrite_duplicates,
                        ));
                    }
                }
            }
        }

        if let Some((pid, id, intent)) = unsaved {
            self.modal = None;
            self.perform_switch_profile(pid, id, ctx, intent);
            return;
        }
        if let Some(pid)=capture{self.modal=None;self.action_begin_save_current(pid);return}
        if wizard.is_some(){self.endpoint_draft=Default::default();self.modal=wizard;return}
        if close_modal || action_endpoint.is_some() { self.endpoint_draft = Default::default(); }
        if close_modal {
            self.modal = None;
        }
        if let Some((pid, id)) = rescan { self.scan_switch(pid, id, ctx, true); }
        if action_cancel_login
            && let Some(session) = &self.login_session {
                session.cancel();
            }
        if let Some((pid, mode)) = action_start_login {
            self.start_isolated_login(pid, mode, ctx);
        }
        if let Some((pid, profile_id, approved)) = action_confirm_switch {
            if let Some(approved) = approved {
                let (tx, rx) = mpsc::channel();
                self.pre_switch_rx = Some(rx);
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = process::stop_confirmed(pid, &approved);
                    let _ = tx.send(SwitchEvent::Stopped(pid, profile_id, result));
                    ctx.request_repaint();
                });
            } else {
                self.perform_switch_profile(pid, profile_id, ctx, SwitchIntent::Manual);
            }
        }
        if let Some((pid, existing_id, name, snapshot, activate)) = action_save {
            {
                let mut core = self.core.lock().unwrap();
                if (activate && core.provider(pid).capture().ok().as_ref()!=Some(&snapshot))
                    || !matches!(core.vault.duplicate(core.provider(pid),&snapshot),Ok(id) if id==existing_id) {
                    core.set_notice(NoticeKind::Warning,t("fsutil.changed"));
                    return;
                }
                let result = core.save_explicit(pid, existing_id, &name, snapshot, activate);
                core.refresh_provider_status(pid);
                if let Ok(id)=&result{self.desk.new_accounts.push(*id);}
                match result {
                    Ok(_) => core.set_notice(NoticeKind::Success, tr!("ui.profile_saved", name = name)),
                    Err(err) => {
                        if pid == ProviderId::Agy {
                            self.modal = Some(Modal::AgySaveError(tr!("ui.agy_vault_save", error = err)));
                        }
                        core.set_notice(NoticeKind::Error, tr!("ui.save_error", err = format!("{err:#}")));
                    }
                }
            }
            self.sync_tray();
        }
        if let Some((pid, name, url, key, model)) = action_endpoint {
            let result = {
                let mut core = self.core.lock().unwrap();
                let res = (|| -> anyhow::Result<()> {
                    let snapshot = manual_endpoint(pid, &name, &url, &key, &model)?;
                    anyhow::ensure!(
                        core.vault.duplicate(core.provider(pid), &snapshot)?.is_none(),
                        "{}", t("ui.duplicate_endpoint")
                    );
                    core.save_explicit(pid, None, &name, snapshot, false)?;
                    Ok(())
                })();
                match &res {
                    Ok(()) => core.set_notice(NoticeKind::Success, t("ui.endpoint_saved")),
                    Err(e) => core.set_notice(NoticeKind::Error, tr!("ui.endpoint_failed", e = format!("{e:#}"))),
                }
                res
            };
            if result.is_ok() {
                self.modal = None;
                self.sync_tray();
            }
        }
        if let Some((id, name, note, color_tag)) = action_edit_profile {
            {
                let mut core = self.core.lock().unwrap();
                let opt_note = (!note.trim().is_empty()).then_some(note);
                match core.vault.update_metadata(id, &name, opt_note, color_tag) {
                    Ok(()) => {
                        core.refresh_provider_status(ProviderId::Agy);
                        core.set_notice(NoticeKind::Success, tr!("ui.profile_updated", name = name));
                    }
                    Err(err) => core.set_notice(NoticeKind::Error, tr!("ui.update_failed", err = format!("{err:#}"))),
                }
            }
            self.sync_tray();
        }
        if let Some((id, name)) = action_delete {
            {
                let mut core = self.core.lock().unwrap();
                let provider = core.vault.profiles().iter().find(|p| p.id == id).map(|p| p.provider);
                let Some(pid) = provider else { return };
                match core.delete_profile(pid, id) {
                    Ok(()) => {
                        core.refresh_provider_status(pid);
                        core.settings.favorites.remove(&id);
                        core.settings.archived.remove(&id);
                        core.settings.groups.remove(&id);
                        core.settings.project_profiles.retain(|_,v|*v!=id);
                        core.settings.quota_policy.allowed.remove(&id);
                        core.settings.quota_policy.priorities.remove(&id);
                        core.settings.quota_policy.manual_only.remove(&id);
                        if settings::save_settings(&core.vault_root,&core.settings).is_err(){core.log(LogLevel::Warn,t("desk.save_error"));}
                        self.endpoint_checks.remove(&id);
                        core.quotas.remove(pid, id);
                        core.save_quotas();
                        core.set_notice(NoticeKind::Success, tr!("ui.profile_deleted", name = name));
                    }
                    Err(err) => core.set_notice(NoticeKind::Error, tr!("ui.delete_failed", err = format!("{err:#}"))),
                }
            }
            self.sync_tray();
        }
        if let Some((path, pass, confirm)) = action_export {
            let outcome: anyhow::Result<usize> = (|| {
                anyhow::ensure!(!path.trim().is_empty(), "{}", t("ui.choose_destination"));
                anyhow::ensure!(pass == confirm, "{}", t("ui.mismatch"));
                let core = self.core.lock().unwrap();
                vault_crypto::export_vault_to_file(&core.vault, Path::new(path.trim()), &pass)
            })();
            match outcome {
                Ok(count) => {
                    self.core.lock().unwrap().set_notice(
                        NoticeKind::Success,
                        tr!("ui.vault_exported", count = crate::numbers::integer(count)),
                    );
                    self.modal = None;
                }
                Err(err) => {
                    if let Some(Modal::ExportVault { error, .. }) = &mut self.modal {
                        *error = Some(format!("{err:#}"));
                    }
                }
            }
        }
        if let Some((path, pass, overwrite)) = action_import {
            let outcome = (|| -> anyhow::Result<store::ImportSummary> {
                anyhow::ensure!(!path.trim().is_empty(), "{}", t("ui.choose_import"));
                let mut core = self.core.lock().unwrap();
                vault_crypto::import_vault_from_file(
                    &mut core.vault,
                    Path::new(path.trim()),
                    &pass,
                    overwrite,
                )
            })();
            match outcome {
                Ok(summary) => {
                    {
                        let mut core = self.core.lock().unwrap();
                        core.refresh_all_statuses();
                        core.set_notice(
                            NoticeKind::Success,
                            tr!("ui.vault_imported", added = crate::numbers::integer(summary.imported), updated = crate::numbers::integer(summary.updated), skipped = crate::numbers::integer(summary.skipped)),
                        );
                    }
                    self.sync_tray();
                    self.modal = None;
                }
                Err(err) => {
                    if let Some(Modal::ImportVault { error, .. }) = &mut self.modal {
                        *error = Some(format!("{err:#}"));
                    }
                }
            }
        }
    }
}

fn run_controller(
    core: Arc<Mutex<AppCore>>,
    tray: Arc<Mutex<Option<TrayHandle>>>,
    ctx: egui::Context,
    main_hwnd: Arc<AtomicIsize>,
    allow_exit: Arc<AtomicBool>,
    cmd_rx: Receiver<ControllerCmd>,
) {
    let started_at = Instant::now();
    let mut last_scan = Instant::now();
    loop {
        if last_scan.elapsed() >= Duration::from_secs(12) {
            last_scan = Instant::now();
            discovery::poll(&core, &tray, &ctx);
        }
        match cmd_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(ControllerCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(ControllerCmd::SettingsChanged) => {
                if started_at.elapsed() >= Duration::from_secs(5) {
                    run_scheduled_tick(&core, &tray, &ctx);
                }
            }
            Ok(ControllerCmd::CheckQuotaNow) => {
                trigger_all_quota_check(&core, &tray, &ctx);
            }
            Ok(ControllerCmd::Tray(action)) => match action {
                TrayAction::OpenWindow => {
                    tray::show_window_native(main_hwnd.load(Ordering::SeqCst));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
                TrayAction::Quit => {
                    if !core.lock().unwrap().terminals.is_empty(){
                        show_tray_balloon(&tray,"AI Center",t("desk.close_instances"),true);
                        continue;
                    }
                    allow_exit.store(true, Ordering::SeqCst);
                    tray::wake_and_close_window_native(main_hwnd.load(Ordering::SeqCst));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ctx.request_repaint();
                    break;
                }
                TrayAction::SwitchProfile {
                    provider,
                    profile_id,
                } => {
                    let mut guard = core.lock().unwrap();
                    let signature = if guard.settings.switch_policy == Policy::Now {
                        match guard.switch_profile(provider, profile_id, SwitchIntent::Manual) {
                            Ok(switching::SwitchOutcome::Unsaved(signature)) => Some(signature),
                            result => {
                                let model = guard.tray_model();
                                let private = guard.settings.privacy;
                                drop(guard);
                                sync_tray_model(&tray, model);
                                if let Ok(switching::SwitchOutcome::Switched(mut name)) = result {
                                    if private { name = cockpit::alias(profile_id); }
                                    let (title, body) = format_switch_notification(provider, &name);
                                    show_tray_balloon(&tray, &title, &body, false);
                                    quota_worker::after_switch(&core, &tray, &ctx, provider, profile_id);
                                } else {
                                    show_tray_balloon(&tray, t("main.failed"), t("desk.unverified"), true);
                                }
                                continue;
                            }
                        }
                    } else { None };
                    guard.tray_switch = Some((provider, profile_id, signature));
                    drop(guard);
                    tray::show_window_native(main_hwnd.load(Ordering::SeqCst));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                }
                TrayAction::RefreshProviderQuota(pid) => {
                    let target = {
                        let guard = core.lock().unwrap();
                        guard.displayed_active_id(pid).and_then(|id| {
                            guard.vault.profiles().iter().find(|p| p.id == id).cloned()
                        })
                    };
                    if let Some(profile) = target {
                        spawn_quota_fetch(
                            Arc::clone(&core),
                            Arc::clone(&tray),
                            ctx.clone(),
                            profile,
                            false,
                        );
                    } else {
                        show_tray_balloon(
                            &tray,
                            "AI Center",
                            &tr!("main.no_active", tool=pid.display_name()),
                            false,
                        );
                    }
                }
                TrayAction::CheckQuotaNow => {
                    trigger_all_quota_check(&core, &tray, &ctx);
                }
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if started_at.elapsed() >= Duration::from_secs(5) {
                    run_scheduled_tick(&core, &tray, &ctx);
                }
            }
        }
    }
}

fn run_session_worker(
    scan_paths: SessionScanPaths,
    core: Arc<Mutex<AppCore>>,
    tray: Arc<Mutex<Option<TrayHandle>>>,
    state: Arc<Mutex<SessionWorkerState>>,
    control: Arc<remote::SessionControl>,
    ctx: egui::Context,
    cmd_rx: Receiver<SessionWorkerCmd>,
) {
    let mut monitor = SessionMonitor::default();
    refresh_session_worker_once(&scan_paths, &core, &tray, &state, &control, &mut monitor, &ctx);

    loop {
        match cmd_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(SessionWorkerCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            message @ (Ok(SessionWorkerCmd::RefreshNow) | Err(mpsc::RecvTimeoutError::Timeout)) => {
                if message.is_ok() {
                    monitor.cache = Default::default();
                    state.lock().unwrap().selected_loaded_sig = None;
                }
                refresh_session_worker_once(&scan_paths, &core, &tray, &state, &control, &mut monitor, &ctx);
            }
            Ok(SessionWorkerCmd::Select(key)) => {
                let target = {
                    let mut st = state.lock().unwrap();
                    if st.selected_key != key {
                        st.selected_key = key.clone();
                        st.selected_loaded_sig = None;
                        st.selected_events = Arc::default();
                        st.selected_truncated = false;
                        st.event_error = None;
                    }
                    key.and_then(|(t, id)| {
                        st.sessions
                            .iter()
                            .find(|s| s.tool == t && s.scoped_id() == id)
                            .cloned()
                    })
                };
                if let Some(summary) = target {
                    load_selected_into_state(&state, &summary);
                }
                ctx.request_repaint();
            }
        }
    }
}

fn refresh_session_worker_once(
    scan_paths: &SessionScanPaths,
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    state: &Arc<Mutex<SessionWorkerState>>,
    control: &remote::SessionControl,
    monitor: &mut SessionMonitor,
    ctx: &egui::Context,
) {
    let now = Utc::now();
    monitor.record_scan(sessions::process::scan());

    let (history, profiles, wsl_sessions) = {
        let mut guard = core.lock().unwrap();
        *control.status.write().unwrap() = serde_json::Value::Object(ALL_PROVIDERS.into_iter().map(|provider| {
            let label = guard.vault.active(provider).and_then(|id| guard.vault.profiles().iter().find(|profile| profile.id == id)).map(|profile| profile.name.clone());
            (provider.slug().to_owned(), serde_json::json!(label))
        }).collect());
        if let Some(procs) = &monitor.processes {
            for pid in ALL_PROVIDERS {
                guard.running_procs.insert(pid, procs.labels_for(pid));
            }
        }
        (
            guard.vault.switch_history().to_vec(),
            guard.vault.profiles().to_vec(),
            guard.settings.wsl_sessions,
        )
    };

    let inputs = sessions::ScanInputs {
        processes: monitor.processes.as_ref(),
        running: control.running_sessions(),
        history: &history,
        profiles: &profiles,
        ..Default::default()
    };
    let mut scanned = sessions::scan_all_sessions(&mut monitor.cache, scan_paths, inputs, now);
    control.apply_running_sessions(&mut scanned);
    monitor.wsl.refresh(wsl_sessions, &mut scanned);
    let stats = sessions::compute_stats(&scanned);
    let changed={
        let mut c=core.lock().unwrap();
        let attention=scanned.iter().filter(|s|s.activity.attention() && s.status!=SessionStatus::Finished).count();
        let changed=c.running_count!=stats.counts.working || c.attention_count!=attention;
        c.running_count=stats.counts.working;
        c.attention_count=attention;
        changed.then(||c.tray_model())
    };
    if let Some(model)=changed {sync_tray_model(tray,model);}
    let alerts = monitor.update(&scanned, now);

    if !alerts.is_empty() {
        use chrono::Timelike;
        let focused = ctx.input(|input| input.focused);
        let hour = Local::now().hour() as u8;
        for alert in alerts {
            let delivery = {
                let mut guard = core.lock().unwrap();
                let preferences = &guard.settings.session_alerts;
                let enabled = guard.settings.session_notifications_enabled
                    && preferences.allows(&alert, focused, hour);
                let private = guard.settings.privacy || preferences.hide_titles;
                let (title, body, warn) = sessions::format_session_alert(&alert, private);
                let level = if warn { LogLevel::Warn } else { LogLevel::Info };
                // Never duplicate session titles or transcript fragments in the activity log.
                guard.log(level, &title);
                enabled.then_some((title, body, warn))
            };
            if let Some((title, body, warn)) = delivery {
                show_tray_balloon(tray, &title, &body, warn);
            }
        }
    }

    let reload_target = {
        let mut st = state.lock().unwrap();
        st.sessions = Arc::new(scanned);
        *control.sessions.write().unwrap() = st.sessions.clone();
        st.stats = stats;
        st.last_refreshed = Some(now);

        if let Some((t, id)) = st.selected_key.clone() {
            if let Some(summary) = st.sessions.iter().find(|s| s.tool == t && s.scoped_id() == id).cloned() {
                let sig = (summary.log_path.clone(), summary.file_size, summary.last_activity);
                if st.selected_loaded_sig.as_ref() != Some(&sig) {
                    Some(summary)
                } else {
                    None
                }
            } else {
                st.selected_events = Arc::default();
                st.selected_loaded_sig = None;
                None
            }
        } else {
            None
        }
    };

    if let Some(summary) = reload_target {
        load_selected_into_state(state, &summary);
    }
    ctx.request_repaint();
}

fn load_selected_into_state(state: &Arc<Mutex<SessionWorkerState>>, summary: &SessionSummary) {
    let sig = (summary.log_path.clone(), summary.file_size, summary.last_activity);
    match sessions::load_session_events(summary) {
        Ok((events, truncated)) => {
            let mut st = state.lock().unwrap();
            if st.selected_key.as_ref() == Some(&summary.key()) {
                st.selected_events = Arc::new(events);
                st.selected_truncated = truncated;
                st.selected_loaded_sig = Some(sig);
                st.event_error = None;
            }
        }
        Err(err) => {
            let mut st = state.lock().unwrap();
            if st.selected_key.as_ref() == Some(&summary.key()) {
                st.event_error = Some(format!("{err:#}"));
            }
        }
    }
}

fn suggested_profile_name(provider: &dyn Provider, snapshot: &Snapshot) -> String {
    let identity = provider.identity(snapshot);
    let info = providers::profile_info(snapshot);
    if info.auth_kind == "endpoint" {
        let host = info
            .base_url
            .as_deref()
            .and_then(|s| s.split("//").nth(1))
            .and_then(|s| s.split('/').next())
            .unwrap_or("API");
        Some(format!(
            "{} · {host}",
            identity.label.as_deref().unwrap_or(t("main.endpoint"))
        ))
    } else {
        info.email.or_else(|| identity.label.clone())
    }
    .unwrap_or_else(|| tr!("main.new", tool=provider.display_name()))
}

fn format_switch_notification(provider: ProviderId, profile_name: &str) -> (String, String) {
    (
        "AI Center".to_owned(),
        tr!("main.balloon", tool=provider.display_name(), name=profile_name),
    )
}

fn sync_tray_model(tray: &Mutex<Option<TrayHandle>>, model: TrayModel) {
    if let Ok(guard) = tray.lock()
        && let Some(handle) = guard.as_ref() {
            handle.update_model(model);
        }
}

fn show_tray_balloon(
    tray: &Mutex<Option<TrayHandle>>,
    title: &str,
    body: &str,
    is_warning: bool,
) {
    if let Ok(guard) = tray.lock()
        && let Some(handle) = guard.as_ref() {
            handle.show_balloon(title, body, is_warning);
        }
}

fn manual_endpoint(
    pid: ProviderId,
    name: &str,
    url: &str,
    key: &str,
    model: &str,
) -> anyhow::Result<Snapshot> {
    anyhow::ensure!(
        !name.trim().is_empty() && !key.is_empty() && !model.trim().is_empty(),
        t("main.required")
    );
    anyhow::ensure!(
        (url.starts_with("https://") || url.starts_with("http://"))
            && !url.contains(['@', '?', '#', ' ', '\n', '\r']),
        t("main.url")
    );
    let snapshot = if pid == ProviderId::Codex {
        let mut doc = toml_edit::DocumentMut::new();
        doc["model_provider"] = toml_edit::value("aiswitching");
        doc["model"] = toml_edit::value(model);
        doc["model_providers"] = toml_edit::Item::Table(toml_edit::Table::new());
        doc["model_providers"]["aiswitching"] = toml_edit::Item::Table(toml_edit::Table::new());
        doc["model_providers"]["aiswitching"]["name"] = toml_edit::value(name);
        doc["model_providers"]["aiswitching"]["base_url"] = toml_edit::value(url);
        doc["model_providers"]["aiswitching"]["wire_api"] = toml_edit::value("responses");
        doc["model_providers"]["aiswitching"]["requires_openai_auth"] = toml_edit::value(true);
        Snapshot::Endpoint {
            provider: pid,
            auth: Some(serde_json::to_vec(&serde_json::json!({
                "auth_mode": "apikey",
                "OPENAI_API_KEY": key
            }))?),
            config: doc.to_string(),
        }
    } else {
        Snapshot::Endpoint {
            provider: pid,
            auth: None,
            config: serde_json::to_string(&serde_json::json!({
                "ANTHROPIC_BASE_URL": url,
                (if endpoint::anthropic_key(url) {"ANTHROPIC_API_KEY"} else {"ANTHROPIC_AUTH_TOKEN"}): key,
                "ANTHROPIC_MODEL": model
            }))?,
        }
    };
    Ok(snapshot)
}

#[test]
fn tall_dialog_fits_minimum_viewport() {
    let ctx = crate::ui_theme::test_context();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, MIN_WINDOW_SIZE.into());
    // Allow the window to measure its contents before checking the anchored position.
    for frame in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            let window = ui_theme::dialog(ctx, "example".into(), "Add account", |ui| {
                ui.label("https://example.test/".repeat(200));
            }, |ui| { let _ = crate::ui_theme::button(ui, "Close"); });
            if frame == 2 {
                assert!(screen.contains_rect(window.rect));
            }
        });
    }
}

#[test]
fn long_session_badges_stay_inside_the_column() {
    let ctx = crate::ui_theme::test_context();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.set_width(210.0);
            let right = ui.max_rect().right();
            let row = ui.horizontal_wrapped(|ui| {
                for text in ["Claude", "Running", &"account".repeat(60)] {
                    ui_theme::status_pill(ui, ui_theme::Tone::Neutral, text);
                }
            });
            assert!(row.response.rect.right() <= right + 1.0);
        });
    });
}

fn quota_color(ui: &egui::Ui, state: &QuotaState, active: bool) -> Color32 {
    match severity(state, active) {
        Severity::Reminder => ui.visuals().weak_text_color(),
        Severity::Warning => ui.visuals().warn_fg_color,
        Severity::Error => ui.visuals().error_fg_color,
    }
}

fn render_cached_error(ui: &mut egui::Ui, entry: &quota::cache::Entry, pid: ProviderId, active: bool) {
    if let (Some(error), Some(label)) = (&entry.error, entry.error_label(pid, active)) {
        ui.colored_label(quota_color(ui, &error.state, active), label);
    }
}

fn format_local_dt(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%H:%M %d/%m/%Y").to_string()
}

fn format_local_short(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%H:%M %d/%m").to_string()
}

fn configure_fonts_and_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ui_theme::apply_style(ctx, false);

    ui_theme::configure_fonts(ctx);
}

#[cfg(test)]
mod endpoint_form_tests {
    use super::*;
    #[test]
    fn manual_endpoint_validates_and_masks_both_providers() {
        for pid in [ProviderId::Codex, ProviderId::Claude] {
            let snapshot =
                manual_endpoint(pid, "Test", "https://example.test/v1", "secret-1234", "model")
                    .unwrap();
            let info = providers::profile_info(&snapshot);
            assert_eq!(info.base_url.as_deref(), Some("https://example.test/v1"));
            assert_eq!(info.model.as_deref(), Some("model"));
            assert!(!serde_json::to_string(&info).unwrap().contains("secret"));
            assert!(
                manual_endpoint(pid, "Test", "https://user:secret@example.test", "key", "model")
                    .is_err()
            );
        }
    }

    #[test]
    fn switch_notification_formats_message_without_secrets() {
        let (title, body) = format_switch_notification(ProviderId::Codex, "work@example.com");
        assert_eq!(title, "AI Center");
        assert!(body.contains("Codex"));
        assert!(body.contains("work@example.com"));
    }
}
