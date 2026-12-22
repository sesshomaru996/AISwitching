#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
use i18n::{Language, t};
mod accounts;
mod endpoint;
mod cockpit;
mod discovery;
#[cfg(test)]
mod desktop_tests;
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
mod stats;
mod store;
mod tray;
mod ui_theme;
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
use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, RichText, Stroke, Vec2};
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
    ui_theme::inset_box(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            let width = pairing.qr.width();
            let px = ui.ctx().pixels_per_point();
            let cell = (4.0 * px).round().max(1.0) / px;
            let side = (width + 8) as f32 * cell;
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
            ui.painter().rect_filled(rect, 6.0, egui::Color32::WHITE);
            for y in 0..width {
                for x in 0..width {
                    if pairing.qr[(x, y)] == qrcode::Color::Dark {
                        let at = rect.min + egui::vec2((x + 4) as f32, (y + 4) as f32) * cell;
                        ui.painter().rect_filled(egui::Rect::from_min_size(at, egui::Vec2::splat(cell)), 0.0, egui::Color32::BLACK);
                    }
                }
            }
            ui.vertical(|ui| {
                let p = ui_theme::palette(ui);
                ui.label(RichText::new(pairing.url.split('#').next().unwrap_or_default()).monospace().size(12.5).color(p.text_muted));
                ui.label(egui::RichText::new(format!("{} {}", &pairing.code[..4], &pairing.code[4..])).monospace().strong().size(27.0).color(p.text_strong));
                ui.label(RichText::new(format!("{:02}:{:02} · {}", remaining / 60, remaining % 60, t("remote.pair_note"))).size(12.0).color(p.text_muted));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t("remote.copy_pin")).clicked() { ui.ctx().copy_text(pairing.code.clone()); }
                    if ui.button(t("remote.copy_link")).clicked() { ui.ctx().copy_text(pairing.url.clone()); }
                    cancel = ui.add(ui_theme::danger_button(ui, t("remote.pair_cancel"))).clicked();
                });
            });
        });
    });
    cancel
}

fn main() -> eframe::Result<()> {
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
    let recovered = recovery::startup(&paths.vault_root);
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
                let text = format!("{} · {}", recovered.iter().map(|(file, key)| format!("{file}: {}", t(key))).collect::<Vec<_>>().join(" · "), core.notice.text);
                core.set_notice(NoticeKind::Warning, text);
            }
            Ok(Box::new(app))
        }),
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    Overview,
    Provider(ProviderId),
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

    fn can_close(&self) -> bool {
        !self.scan_failed && !self.processes.is_empty() && self.processes.iter().all(|p| p.stoppable)
    }
}

enum SwitchEvent {
    Checked(SwitchRequest),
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
    tray_switch: Option<(ProviderId, Uuid)>,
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
    running_procs: HashMap<ProviderId, Vec<String>>,
    quotas: QuotaCache,
    quota_loading: HashSet<Uuid>,
    agy_tier: Option<(Uuid, Instant, String)>,
    claude_refresh_attempt: Option<Instant>,
    settings: AppSettings,
    scheduler: SchedulerState,
    logs: LogBuffer,
    notice: Notice,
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
                AppSettings::default()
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
            running_procs: HashMap::new(),
            quotas,
            quota_loading: HashSet::new(),
            agy_tier: None,
            claude_refresh_attempt: None,
            settings,
            scheduler: SchedulerState::default(),
            logs,
            notice,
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

    fn refresh_provider_status(&mut self, pid: ProviderId) {
        let (mut status, snapshot) = self.provider(pid).detect();
        self.observe(pid, snapshot.as_ref());
        if let Some(live @ Snapshot::Agy { source, possibly_stale, .. }) = snapshot {
            status.label = self.vault.agy_label(&live, status.label);
            if possibly_stale && status.warning.is_none() {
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
        self.notice = Notice { kind, text };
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
        model.running=self.running_count;
        model.attention=self.attention_count;
        model.warning=self.settings.tray_alert_icon && (self.attention_count>0 || active.into_iter().any(|(pid,id)|{
            self.quotas.get(pid,id).is_some_and(|e|e.error.is_none() && !quota::cache::stale(&e.report,Utc::now())
                && matches!(&e.report.state,QuotaState::Ok{windows,limit_reached,..} if *limit_reached || windows.iter().any(|w|!w.disabled && w.remaining_percent<self.settings.threshold(id))))
        }));
        model
    }

    fn switch_profile(&mut self, pid: ProviderId, id: Uuid) -> anyhow::Result<String> {
        let profile_name = self
            .vault
            .profiles()
            .iter()
            .find(|p| p.id == id && p.provider == pid)
            .map(|p| p.display_name().to_owned())
            .ok_or_else(|| anyhow::anyhow!(t("main.missing")))?;

        self.record_decision(pid, Some(id), "route.requested");
        let result = match pid {
            ProviderId::Codex => self.vault.switch(&self.codex, id),
            ProviderId::Claude => self.vault.switch(&self.claude, id),
            ProviderId::Agy => self.vault.switch(&self.agy, id),
        };
        self.refresh_provider_status(pid);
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
    endpoint_live: HashMap<Uuid, endpoint::Check>,
    endpoint_draft:endpoint::Check,
    desk: cockpit::Desk,
    stats: stats::Dashboard,
    logo: egui::TextureHandle,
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
            endpoint_live: HashMap::new(),
            endpoint_draft:Default::default(),
            logo: branding::sidebar_logo(&cc.egui_ctx),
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
            page: ActivePage::Overview,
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
                        installed: providers::executable(pid.slug()).is_some(),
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
            let AppCore {
                vault,
                codex,
                claude,
                agy,
                ..
            } = &mut *core;
            let result = match pid {
                ProviderId::Codex => vault.save(codex, None, &suggested_name, live),
                ProviderId::Claude => vault.save(claude, None, &suggested_name, live),
                ProviderId::Agy => vault.save(agy, None, &suggested_name, live),
            };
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
            }));
            ctx.request_repaint();
        });
    }

    fn perform_switch_profile(&self, pid: ProviderId, id: Uuid, ctx: &egui::Context) {
        let (res, model) = {
            let mut core = self.core.lock().unwrap();
            if core.settings.archived.contains(&id){return}
            let res = core.switch_profile(pid, id).map_err(|e| format!("{e:#}"));
            let model = core.tray_model();
            (res, model)
        };
        sync_tray_model(&self.tray, model);
        match res {
            Ok(name) => {
                quota_worker::after_switch(&self.core, &self.tray, ctx, pid, id);
                let (title, body) = format_switch_notification(pid, if self.core.lock().unwrap().settings.privacy { "•••" } else { &name });
                show_tray_balloon(&self.tray, &title, &body, false);
            }
            Err(err) => {
                show_tray_balloon(&self.tray, t("main.failed"), if self.stats.privacy {t("desk.unverified")}else{&err}, true);
            }
        }
        spawn_process_check(Arc::clone(&self.core), pid, ctx.clone());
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
            if let Some((pid, id)) = pending {
                self.action_request_switch(pid, id, ctx);
            }
        }
        if let Some(rx) = &self.pre_switch_rx {
            match rx.try_recv() {
                Ok(SwitchEvent::Checked(request)) => {
                    self.pre_switch_rx = None;
                    let policy = self.core.lock().unwrap().settings.switch_policy;
                    let active = request.scan_failed || !request.processes.is_empty() || request.running().next().is_some();
                    if let Some(from)=self.desk.auto.take(){
                        let mut c=self.core.lock().unwrap();
                        c.refresh_provider_status(request.provider);
                        let protected = self.session_control.sessions.read().unwrap().iter().any(|s|
                            s.origin.is_none() && s.tool == request.provider && s.instance.is_none() && s.status != SessionStatus::Finished
                            && s.project_dir.as_deref().is_some_and(|path| c.settings.protected_projects.contains(&launch::project_key(s.tool, path))));
                        if protected || active || !request.sessions.is_empty() || c.vault.active(request.provider)!=Some(from)
                            || c.settings.switch_mode(from)!=scheduler::SwitchMode::Automatic
                            || !quota_worker::eligible_auto(&c,request.provider,from,request.profile_id)
                            || !quota_worker::recommendation(&c,request.provider).is_some_and(|s|s.from==from && s.to==request.profile_id){
                            let reason = if protected { "aff.protected" } else if request.scan_failed { "route.scan" }
                                else if active || !request.sessions.is_empty() { "route.busy" }
                                else { "route.changed" };
                            c.record_decision(request.provider, Some(request.profile_id), reason);
                            c.set_notice(NoticeKind::Warning,t("desk.skipped"));
                            return;
                        }
                        drop(c);
                        self.perform_switch_profile(request.provider,request.profile_id,ctx);
                        return;
                    }
                    let stage = process::start(policy, active, request.can_close());
                    if stage == Stage::Switch {
                        self.perform_switch_profile(request.provider, request.profile_id, ctx);
                    } else {
                        self.modal = Some(Modal::ConfirmSwitchRunning { request, stage });
                    }
                }
                Ok(SwitchEvent::Stopped(pid, id, result)) => {
                    self.pre_switch_rx = None;
                    match result {
                        Ok(()) => self.perform_switch_profile(pid, id, ctx),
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
                            let AppCore {
                                vault,
                                codex,
                                claude,
                                agy,
                                ..
                            } = &mut *core;
                            let result = match provider {
                                ProviderId::Codex => {
                                    vault.save_with_active(codex, None, &suggested_name, snapshot, false)
                                }
                                ProviderId::Claude => {
                                    vault.save_with_active(claude, None, &suggested_name, snapshot, false)
                                }
                                ProviderId::Agy => {
                                    vault.save_with_active(agy, None, &suggested_name, snapshot, false)
                                }
                            };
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
        if !cfg!(test) {
            for check in self.endpoint_checks.values_mut().chain(self.endpoint_live.values_mut()) { check.poll(); }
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

        let (notice, log_count) = {
            let core = self.core.lock().unwrap();
            (if core.settings.privacy { Notice { kind:core.notice.kind, text:t("desk.privacy").into() } } else { core.notice.clone() }, core.logs.len())
        };

        // Bottom status bar
        let bar_p = ui_theme::Palette::from_dark(ctx.style().visuals.dark_mode);
        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::NONE
                    .fill(bar_p.surface)
                    .stroke(Stroke::new(1.0_f32, bar_p.border))
                    .inner_margin(egui::Margin::symmetric(14, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let dot_color = match notice.kind {
                        NoticeKind::Info => ui.visuals().hyperlink_color,
                        NoticeKind::Success => cockpit::positive(ui),
                        NoticeKind::Warning => ui.visuals().warn_fg_color,
                        NoticeKind::Error => ui.visuals().error_fg_color,
                    };
                    ui.colored_label(dot_color, "●");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let log_btn_label = if self.show_log_panel {
                            tr!("main.hide_logs", count=log_count)
                        } else {
                            tr!("main.logs", count=log_count)
                        };
                        if ui.add_enabled(!self.stats.privacy, egui::Button::new(log_btn_label)).clicked() {
                            self.show_log_panel = !self.show_log_panel;
                        }
                        if ui.button(t("main.backup")).clicked() {
                            self.open_backup_folder();
                        }
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&notice.text).size(12.5).color(bar_p.text))
                                    .truncate(),
                            )
                            .on_hover_text(&notice.text);
                        });
                    });
                });
            });

        if self.show_log_panel && !self.stats.privacy {
            self.render_log_panel(ctx);
        }

        self.sidebar(ctx);

        // Main panel
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| match self.page {
                ActivePage::Overview => self.overview(ui,ctx),
                ActivePage::Provider(pid) => {
                    egui::ScrollArea::vertical()
                        .id_salt(("profiles", pid))
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.render_main_panel(ui, ctx, pid));
                }
                ActivePage::Sessions => {
                    egui::ScrollArea::vertical()
                        .id_salt("sessions")
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.render_sessions_panel(ui, ctx));
                }
                ActivePage::Stats => self.stats.show(ui, &self.core),
                ActivePage::Remote => {
                    egui::ScrollArea::vertical().id_salt("remote").auto_shrink([false, false])
                        .show(ui, |ui| self.render_remote(ui));
                }
                ActivePage::Settings => self.render_settings_panel(ui),
            });

        self.desktop_actions(ctx);
        // Modals
        if self.stats.privacy && !matches!(self.modal,None|Some(Modal::ConfirmSwitchRunning{..})){
            if let Some(session)=self.login_session.take(){session.cancel();}
            self.modal=None;
        }
        self.render_modal(ctx);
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
        if let Ok(mut guard) = self.tray.lock() {
            if let Some(mut tray) = guard.take() {
                tray.shutdown();
            }
        }
    }
}

impl App {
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
            ui.heading(t("remote.title"));
            ui_theme::status_pill(ui, status_tone, status_text);
            if self.remote_server.is_some() && ui.add(ui_theme::danger_button(ui, t("remote.stop")))
                .on_hover_text(t("remote.stop_hint")).clicked() {
                settings.remote.enabled = false;
            }
        });
        ui.add_space(6.0);

        let clients = self.session_control.clients.load(Ordering::Relaxed);
        let last = self.session_control.last_request.load(Ordering::Relaxed);
        let last = chrono::DateTime::from_timestamp(last as i64, 0)
            .filter(|_| last != 0)
            .map(|v| v.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_else(|| "-".into());
        let remote_error = self.remote_error.clone();
        let listening_addr = self.remote_server.as_ref().map(|s| s.address);

        ui_theme::section_card(
            ui,
            Some('\u{E774}'),
            t("remote.server_title"),
            Some(t("remote.server_sub")),
            |_| {},
            |ui| {
                let remote = &mut settings.remote;
                ui_theme::toggle_row(ui, &mut remote.enabled, t("remote.enabled"), None);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(t("remote.bind"));
                    ui.add(egui::TextEdit::singleline(&mut remote.bind).desired_width(130.0));
                    ui.label(t("remote.port"));
                    ui.add(egui::DragValue::new(&mut remote.port).range(1..=65535));
                    if remote.bind != "0.0.0.0" && ui.button(t("remote.bind_all")).clicked() {
                        remote.bind = "0.0.0.0".into();
                    }
                });
                ui.add_space(8.0);
                if let Some(error) = &remote_error {
                    ui_theme::banner(
                        ui,
                        ui_theme::Tone::Danger,
                        &format!("{}: {error}", t("remote.error")),
                        |_| {},
                    );
                    ui.add_space(6.0);
                }
                ui_theme::inset_box(ui, |ui| {
                    let p = ui_theme::palette(ui);
                    ui.horizontal_wrapped(|ui| {
                        if let Some(addr) = listening_addr {
                            ui.label(RichText::new(format!("{}:", t("remote.listening"))).color(p.text_muted));
                            ui.label(RichText::new(addr.to_string()).monospace().strong().color(p.text_strong));
                        } else {
                            ui.label(RichText::new(t("remote.off")).color(p.text_muted));
                        }
                    });
                    ui.label(
                        RichText::new(format!("{}: {clients}  ·  {}: {last}", t("remote.clients"), t("remote.last")))
                            .size(12.0)
                            .color(p.text_muted),
                    );
                });
            },
        );

        if let Some(server) = &mut self.remote_server {
            ui.add_space(10.0);
            ui_theme::section_card(
                ui,
                Some('\u{E8CC}'),
                t("remote.pair_title"),
                Some(t("remote.devices_sub")),
                |_| {},
                |ui| {
                    let p = ui_theme::palette(ui);
                    ui.strong(t("devices.title"));
                    ui.label(RichText::new(t("devices.help")).size(12.0).color(p.text_muted));
                    ui.add_space(6.0);
                    server.devices.lock().unwrap().show(ui);
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("devices.permission"));
                        server.pair_role.select(ui, "pair-role");
                    });
                    ui.label(RichText::new(t("remote.network_note")).size(12.0).color(p.text_muted));
                    let endpoints = remote::endpoints(server.address, ui.ctx());
                    if endpoints.is_none() {
                        ui.spinner();
                    } else if endpoints.as_ref().is_some_and(Vec::is_empty) {
                        ui.add_space(4.0);
                        ui_theme::banner(ui, ui_theme::Tone::Warning, t("remote.no_address"), |_| {});
                    }
                    ui.add_space(6.0);
                    let mut pairing = server.pairing.lock().unwrap();
                    for (kind, addr) in endpoints.unwrap_or_default() {
                        let url = format!("http://{addr}/");
                        ui_theme::inset_box(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                let label = match kind {
                                    remote::Network::Tailscale => "Tailscale",
                                    remote::Network::Lan => "LAN",
                                    remote::Network::Other => "IP",
                                };
                                ui_theme::status_pill(
                                    ui,
                                    if kind == remote::Network::Tailscale {
                                        ui_theme::Tone::Success
                                    } else {
                                        ui_theme::Tone::Info
                                    },
                                    label,
                                );
                                ui.monospace(&url);
                                if ui.button(t("remote.copy")).clicked() {
                                    ui.ctx().copy_text(url.clone());
                                }
                                if ui.add(ui_theme::primary_button(t("remote.pair"))).clicked() {
                                    let mut new = remote::auth::Pairing::new(&url, Instant::now());
                                    new.role = server.pair_role;
                                    *pairing = Some(new);
                                }
                            });
                        });
                        ui.add_space(4.0);
                    }
                    if let Some(code) = pairing.as_ref() {
                        ui.add_space(4.0);
                        ui.label(format!("{}: {}", t("devices.permission"), code.role.label()));
                        let remaining = code.expires.saturating_duration_since(Instant::now()).as_millis().div_ceil(1000) as u64;
                        if remaining == 0 || show_pairing(ui, code, remaining) {
                            *pairing = None;
                        }
                    }
                },
            );
        }

        ui.add_space(10.0);
        ui_theme::section_card(
            ui,
            Some('\u{E72E}'),
            t("remote.security_title"),
            Some(t("remote.security_sub")),
            |_| {},
            |ui| {
                let remote = &mut settings.remote;
                ui_theme::setting_row(ui, t("remote.token"), None, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut remote.token).password(true).interactive(false));
                    if ui.button(t("remote.copy")).clicked() {
                        ui.ctx().copy_text(remote.token.clone());
                    }
                    if ui.button(t("remote.regenerate")).clicked() {
                        remote.token = remote::auth::generate_token();
                    }
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                for (label, id, value, choices) in [
                    ("Claude", "remote_claude", &mut remote.claude_permission_mode, &["default", "acceptEdits", "plan", "bypassPermissions"][..]),
                    ("Codex", "remote_codex", &mut remote.codex_sandbox, &["read-only", "workspace-write", "danger-full-access"][..]),
                    (ProviderId::Agy.display_name(), "remote_agy", &mut remote.agy_mode, &["accept-edits", "auto", "plan"][..]),
                ] {
                    ui.horizontal(|ui| {
                        ui.add_sized([96.0, ui.spacing().interact_size.y], egui::Label::new(RichText::new(label).strong()));
                        egui::ComboBox::from_id_salt(id)
                            .selected_text(value.as_str())
                            .show_ui(ui, |ui| {
                                for choice in choices {
                                    ui.selectable_value(value, (*choice).to_owned(), *choice);
                                }
                            });
                    });
                }
            },
        );

        if settings.remote != original {
            let mut core = self.core.lock().unwrap();
            match settings::save_settings(&core.vault_root, &settings) {
                Ok(()) => core.settings = settings,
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
        ui.horizontal(|ui| {
            ui.heading(t("ui.settings"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(loading_count == 0, ui_theme::primary_button(t("ui.check_now")))
                    .clicked()
                {
                    let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
                }
            });
        });
        ui.add_space(6.0);

        ui_theme::inset_box(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (zone, key) in [
                    (cockpit::SettingsZone::All, "settings.zone.all"),
                    (cockpit::SettingsZone::General, "settings.zone.general"),
                    (cockpit::SettingsZone::Accounts, "settings.zone.accounts"),
                    (cockpit::SettingsZone::Quota, "settings.zone.quota"),
                    (cockpit::SettingsZone::Notifications, "settings.zone.notifications"),
                    (cockpit::SettingsZone::Data, "settings.zone.data"),
                ] {
                    ui_theme::segmented_pill(ui, &mut self.desk.settings_zone, zone, t(key));
                }
            });
        });
        ui.add_space(8.0);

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
        let zone = self.desk.settings_zone;
        let show_zone = |z| zone == cockpit::SettingsZone::All || zone == z;

        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if show_zone(cockpit::SettingsZone::General) {
                    ui_theme::section_card(
                        ui,
                        Some('\u{E713}'),
                        t("settings.general_title"),
                        Some(t("settings.general_sub")),
                        |_| {},
                        |ui| {
                            ui_theme::setting_row(ui, t("app.language"), None, |ui| {
                                for (val, key) in [
                                    (Language::Auto, "app.auto"),
                                    (Language::En, "app.english"),
                                    (Language::Vi, "app.vietnamese"),
                                ] {
                                    ui_theme::segmented_pill(ui, &mut lang_choice, val, t(key));
                                }
                            });
                            ui.add_space(6.0);
                            ui_theme::setting_row(ui, t("desk.theme"), None, |ui| {
                                for (mode, label) in [
                                    (settings::Theme::System, t("desk.system")),
                                    (settings::Theme::Light, t("desk.light")),
                                    (settings::Theme::Dark, t("desk.dark")),
                                ] {
                                    ui_theme::segmented_pill(ui, &mut settings.theme, mode, label);
                                }
                            });
                            ui.add_space(6.0);
                            ui_theme::toggle_row(ui, &mut settings.compact, t("desk.compact"), None);
                            ui.add_space(4.0);
                            ui_theme::toggle_row(ui, &mut settings.privacy, t("desk.privacy"), None);
                            ui.add_space(6.0);
                            ui.separator();
                            ui_theme::section_eyebrow(ui, t("settings.tray_section"));
                            ui.add_space(4.0);
                            ui_theme::toggle_row(ui, &mut settings.minimize_to_tray_on_close, t("ui.minimize"), None);
                            ui.add_space(4.0);
                            ui_theme::toggle_row(ui, &mut settings.start_minimized_to_tray, t("ui.minimized"), None);
                            ui.add_space(4.0);
                            ui_theme::toggle_row(ui, &mut settings.launch_on_startup, t("ui.startup"), None);
                            ui.add_space(4.0);
                            ui_theme::toggle_row(ui, &mut settings.tray_alert_icon, t("desk.tray_alert"), None);
                            ui.add_space(6.0);
                            ui.label(RichText::new(t("ui.tray_hint")).size(11.5).color(ui_theme::palette(ui).text_muted));
                        },
                    );
                    ui.add_space(10.0);
                }

                if show_zone(cockpit::SettingsZone::Accounts) {
                    ui_theme::section_card(
                        ui,
                        Some('\u{E77B}'),
                        t("settings.accounts_title"),
                        Some(t("settings.accounts_sub")),
                        |_| {},
                        |ui| {
                            ui_theme::setting_row(ui, t("desk.local"), Some(t("desk.local_hint")), |ui| {
                                for (mode, label) in [
                                    (settings::Detection::Off, t("desk.off")),
                                    (settings::Detection::Ask, t("desk.ask")),
                                    (settings::Detection::Auto, t("desk.auto")),
                                ] {
                                    ui_theme::segmented_pill(ui, &mut settings.detection, mode, label);
                                }
                            });
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);
                            ui_theme::setting_row(ui, t("settings.process_policy"), Some(t("ui.tray_policy")), |ui| {
                                for (pol, label) in [
                                    (Policy::Ask, t("ui.ask")),
                                    (Policy::Close, t("ui.close_all")),
                                    (Policy::Now, t("ui.switch_now")),
                                ] {
                                    ui_theme::segmented_pill(ui, &mut settings.switch_policy, pol, label);
                                }
                            });
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);
                            scheduler::settings_ui(ui, &mut settings, &profiles);
                        },
                    );
                    ui.add_space(10.0);
                }

                if show_zone(cockpit::SettingsZone::Quota) {
                    ui_theme::section_card(
                        ui,
                        Some('\u{E9D9}'),
                        t("ui.quota_settings"),
                        Some(t("settings.quota_sub")),
                        |_| {},
                        |ui| {
                            let p = ui_theme::palette(ui);
                            ui_theme::toggle_row(ui, &mut settings.auto_check_quota, t("ui.auto_check"), None);
                            ui.add_space(6.0);
                            ui_theme::setting_row(ui, t("ui.interval"), None, |ui| {
                                for mins in ALLOWED_INTERVALS {
                                    ui_theme::segmented_pill(
                                        ui,
                                        &mut settings.quota_interval_minutes,
                                        mins,
                                        &tr!("ui.minutes", mins = mins),
                                    );
                                }
                            });
                            ui.add_space(6.0);
                            ui_theme::setting_row(ui, t("ui.scope"), None, |ui| {
                                ui_theme::segmented_pill(
                                    ui,
                                    &mut settings.quota_check_scope,
                                    QuotaCheckScope::ActiveOnly,
                                    t("ui.active_only"),
                                );
                                ui_theme::segmented_pill(
                                    ui,
                                    &mut settings.quota_check_scope,
                                    QuotaCheckScope::AllOAuth,
                                    t("ui.all_oauth"),
                                );
                            });
                            ui.add_space(6.0);
                            ui_theme::setting_row(ui, t("ui.low_quota"), None, |ui| {
                                ui_theme::toggle_switch(ui, &mut settings.low_quota_alert_enabled);
                                let mut threshold = i32::from(settings.low_quota_threshold_percent);
                                let drag = egui::DragValue::new(&mut threshold).range(1..=95).suffix("%");
                                if ui.add_enabled(settings.low_quota_alert_enabled, drag).changed() {
                                    settings.low_quota_threshold_percent = threshold.clamp(1, 95) as u8;
                                }
                            });
                            ui.add_space(8.0);
                            ui.separator();
                            ui.add_space(6.0);
                            ui_theme::setting_row(ui, t("ui.claude_refresh"), Some(t("ui.refresh_note")), |ui| {
                                for (mode, key) in [
                                    (ClaudeRefreshMode::OfficialOnly, "ui.official_only"),
                                    (ClaudeRefreshMode::OfficialThenApp, "ui.official_then_app"),
                                    (ClaudeRefreshMode::Off, "ui.refresh_off"),
                                ] {
                                    ui_theme::segmented_pill(ui, &mut settings.claude_refresh_mode, mode, t(key));
                                }
                            });
                            ui.add_space(6.0);
                            ui.label(RichText::new(t("ui.safety")).size(11.5).color(p.text_muted));
                            ui.add_space(8.0);
                            ui_theme::inset_box(ui, |ui| {
                                ui.label(RichText::new(t("ui.scheduler")).size(12.5).strong().color(p.text_strong));
                                ui.add_space(4.0);
                                let now = Utc::now();
                                for pid in ALL_PROVIDERS {
                                    let (dot_tone, summary) = match schedule_snapshot.providers.get(&pid) {
                                        None => (ui_theme::Tone::Neutral, t("ui.not_run").to_owned()),
                                        Some(st) if st.rate_limited_until.is_some_and(|u| u > now) => {
                                            let until = st.rate_limited_until.unwrap();
                                            (
                                                ui_theme::Tone::Warning,
                                                tr!("ui.paused", time = until.with_timezone(&Local).format("%H:%M")),
                                            )
                                        }
                                        Some(st) if st.consecutive_errors > 0 => {
                                            let next = st
                                                .next_allowed_at
                                                .map(|u| u.with_timezone(&Local).format("%H:%M").to_string())
                                                .unwrap_or_else(|| "?".into());
                                            (
                                                ui_theme::Tone::Danger,
                                                tr!("ui.backoff", errors = st.consecutive_errors, time = next),
                                            )
                                        }
                                        Some(st) => {
                                            let last = st
                                                .last_attempt_at
                                                .map(|u| u.with_timezone(&Local).format("%H:%M").to_string())
                                                .unwrap_or_else(|| t("ui.not_run").into());
                                            (ui_theme::Tone::Success, tr!("ui.last_check", last = last))
                                        }
                                    };
                                    let (_, _, dot_fg) = p.tone(dot_tone);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.colored_label(dot_fg, "●");
                                        ui.strong(pid.display_name());
                                        ui.label(RichText::new(summary).size(12.0).color(p.text_muted));
                                    });
                                }
                            });
                        },
                    );
                    ui.add_space(10.0);
                }

                if show_zone(cockpit::SettingsZone::Notifications) {
                    ui_theme::section_card(
                        ui,
                        Some('\u{EA8F}'),
                        t("settings.notifications_title"),
                        Some(t("settings.notifications_sub")),
                        |_| {},
                        |ui| {
                            ui_theme::toggle_row(ui, &mut settings.wsl_sessions, t("sx.wsl"), Some(t("sx.wsl_hint")));
                            ui_theme::toggle_row(ui, &mut settings.session_notifications_enabled, t("ui.notify"), None);
                            ui.add_space(6.0);
                            self.render_notification_options(ui, &mut settings);
                        },
                    );
                    ui.add_space(10.0);
                }

                if show_zone(cockpit::SettingsZone::Data) {
                    let stats = &mut self.stats;
                    let inventory = &mut self.inventory;
                    ui_theme::section_card(
                        ui,
                        Some('\u{E8B7}'),
                        t("settings.data_title"),
                        Some(t("settings.data_sub")),
                        |_| {},
                        |ui| {
                            let p = ui_theme::palette(ui);
                            ui.strong(t("ui.vault_title"));
                            ui.label(RichText::new(t("ui.vault_hint")).size(12.0).color(p.text_muted));
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.add_enabled(!settings.privacy, egui::Button::new(t("ui.export_action"))).clicked() {
                                    open_export = true;
                                }
                                if ui.add_enabled(!settings.privacy, egui::Button::new(t("ui.import_action"))).clicked() {
                                    open_import = true;
                                }
                                if ui.button(t("main.backup")).clicked() {
                                    open_backup = true;
                                }
                            });
                            if settings.privacy {
                                ui.add_space(4.0);
                                ui.label(RichText::new(t("ui.vault_private")).size(12.0).color(p.text_muted));
                            }
                            ui.add_space(8.0);
                            ui_theme::inset_box(ui, |ui| {
                                ui.collapsing(RichText::new(t("desk.pricing")).strong().color(ui.visuals().hyperlink_color), |ui| {
                                    stats.price_editor(ui, &mut settings.prices, &mut settings.auto_refresh_prices);
                                });
                            });
                            if !settings.privacy {
                                ui.add_space(6.0);
                                ui_theme::inset_box(ui, |ui| {
                                    inventory.show(ui);
                                });
                            }
                        },
                    );
                }
            });

        if open_backup {
            self.open_backup_folder();
        }
        if open_export {
            let default_path = vault_crypto::pick_export_file_path(self.main_hwnd.load(Ordering::SeqCst))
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
            let default_path = vault_crypto::pick_import_file_path(self.main_hwnd.load(Ordering::SeqCst))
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
            if settings.launch_on_startup != prev_startup {
                if let Err(err) = autostart::apply_windows_startup(settings.launch_on_startup) {
                    startup_err = Some(format!("{err:#}"));
                    settings.launch_on_startup = prev_startup;
                }
            }

            {
                let mut core = self.core.lock().unwrap();
                core.settings = settings.clone();
                if let Some(err) = startup_err {
                    core.set_notice(
                        NoticeKind::Error,
                        tr!("ui.startup_error", err = err),
                    );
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

        egui::TopBottomPanel::bottom("log_panel")
            .resizable(true)
            .default_height(170.0)
            .min_height(100.0)
            .max_height((ctx.available_rect().height() * 0.45).min(360.0))
            .frame(
                egui::Frame::NONE
                    .fill(ctx.style().visuals.faint_bg_color)
                    .stroke(ctx.style().visuals.widgets.noninteractive.bg_stroke)
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr!("ui.log_title", count = entries.len()))
                            .size(12.5)
                            .strong()
                            .color(ui.visuals().strong_text_color()),
                    );
                    if ui.button(t("ui.hide")).clicked() {
                        self.show_log_panel = false;
                    }
                    if ui.button(t("ui.clear")).clicked() {
                        self.core.lock().unwrap().logs.clear();
                    }
                    if ui.button(t("ui.copy")).clicked() {
                        ctx.copy_text(formatted_all.clone());
                    }
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .min_scrolled_height(0.0)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if entries.is_empty() {
                            ui.label(
                                RichText::new(t("ui.empty_log"))
                                    .size(11.5)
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
                                    RichText::new(format!(
                                        "[{ts}] [{}] {}",
                                        entry.level.tag(),
                                        entry.message
                                    ))
                                    .size(11.5)
                                    .color(color),
                                );
                            }
                        }
                    });
            });
    }

    fn render_modal(&mut self, ctx: &egui::Context) {
        let mut close_modal = false;
        let mut action_save: Option<(ProviderId, Option<Uuid>, String, Snapshot, bool)> = None;
        let mut action_endpoint: Option<(ProviderId, String, String, String, String)> = None;
        let mut action_edit_profile: Option<(Uuid, String, String, ColorTag)> = None;
        let mut action_delete: Option<(Uuid, String)> = None;
        if self.pre_switch_rx.is_some() {
            egui::Modal::new("switch_pending".into()).show(ctx, |ui| {
                ui.spinner();
                ui.label(t("ui.pending"));
            });
            return;
        }
        let mut action_confirm_switch = None;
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
                Modal::AgySaveError(message) => {
                    let response = egui::Modal::new("agy_save_error".into()).show(ctx, |ui| {
                        ui.set_width(400.0);
                        ui.heading(t("ui.agy_save_failed"));
                        ui.label(message.as_str());
                        close_modal = ui.button(t("ui.close")).clicked();
                    });
                    close_modal |= response.should_close();
                }
                Modal::Endpoint {
                    provider,
                    name,
                    base_url,
                    key,
                    model,
                } => {
                    dialog(ctx, t("ui.add_endpoint"), 400.0)
                        .show(ctx, |ui| {
                            ui.label(t("ui.name"));
                            ui.text_edit_singleline(name);
                            ui.add_space(4.0);
                            ui.label(t("ui.base_url"));
                            let changed=ui.text_edit_singleline(base_url).changed();
                            ui.add_space(4.0);
                            ui.label(t("ui.api_key"));
                            if ui.add(egui::TextEdit::singleline(key).password(true)).changed()||changed{self.endpoint_draft=Default::default();}
                            self.endpoint_draft.draft(ui,*provider,base_url,key,model);
                            ui.add_space(4.0);
                            ui.label(t("ui.model"));
                            ui.text_edit_singleline(model);
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.add(ui_theme::primary_button(t("ui.save"))).clicked() {
                                    action_endpoint = Some((
                                        *provider,
                                        name.clone(),
                                        base_url.clone(),
                                        key.clone(),
                                        model.clone(),
                                    ));
                                }
                                if ui.button(t("ui.cancel")).clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
                Modal::SaveCurrent {
                    provider,
                    snapshot,
                    duplicate,
                    activate,
                } => {
                    dialog(ctx, t("ui.save_current"), 380.0)
                        .show(ctx, |ui| {
                            if let Some((dup_id, dup_name)) = duplicate.as_ref() {
                                ui.label(tr!("ui.duplicate", dup_name = dup_name));
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(t("ui.update")).clicked() {
                                        action_save = Some((
                                            *provider,
                                            Some(*dup_id),
                                            dup_name.clone(),
                                            snapshot.clone(),
                                            *activate,
                                        ));
                                        close_modal = true;
                                    }
                                    if ui.button(t("ui.cancel")).clicked() {
                                        close_modal = true;
                                    }
                                });
                            }
                        });
                }
                Modal::EditProfile {
                    id,
                    name,
                    note,
                    color_tag,
                } => {
                    dialog(ctx, t("ui.edit_profile"), 380.0)
                        .show(ctx, |ui| {
                            ui.label(t("ui.profile_name"));
                            ui.text_edit_singleline(name);
                            ui.add_space(6.0);
                            ui.label(t("ui.color_tag"));
                            egui::ComboBox::from_id_salt("edit_profile_color_tag")
                                .selected_text(color_tag.label())
                                .show_ui(ui, |ui| {
                                    for tag in ALL_COLOR_TAGS {
                                        ui.selectable_value(color_tag, tag, tag.label());
                                    }
                                });
                            ui.add_space(6.0);
                            ui.label(t("ui.notes"));
                            ui.add(
                                egui::TextEdit::multiline(note)
                                    .desired_rows(3)
                                    .desired_width(f32::INFINITY)
                                    .hint_text(t("ui.notes_hint")),
                            );
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(t("ui.save_changes")).clicked() {
                                    action_edit_profile = Some((
                                        *id,
                                        name.clone(),
                                        note.clone(),
                                        *color_tag,
                                    ));
                                    close_modal = true;
                                }
                                if ui.button(t("ui.cancel")).clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
                Modal::ConfirmDelete { id, name } => {
                    dialog(ctx, t("ui.confirm_delete"), 350.0)
                        .show(ctx, |ui| {
                            ui.label(tr!("ui.delete_prompt", name = name));
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.add(ui_theme::danger_button(ui, t("ui.delete_profile"))).clicked() {
                                    action_delete = Some((*id, name.clone()));
                                    close_modal = true;
                                }
                                if ui.button(t("ui.cancel")).clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
                Modal::ConfirmSwitchRunning { request, stage } => {
                    let confirm = *stage == Stage::Confirm;
                    let mut choice = None;
                    let response = egui::Modal::new(egui::Id::new(("switch", confirm))).show(ctx, |ui| {
                        ui.set_width(470.0);
                        ui.heading(if confirm { t("ui.confirm_close") } else { t("ui.switch_title") });
                        ui.label(format!("{} → {}", request.provider.display_name(), request.profile_name));
                        ui.small(t("desk.future"));
                        ui.label(tr!("ui.live_count", count = request.running().count()));
                        ui_theme::inset_box(ui, |ui| {
                            egui::ScrollArea::vertical().max_height(155.0).show(ui, |ui| {
                                for p in &request.processes {
                                    let running = request.running().any(|s| s.pid == Some(p.pid));
                                    let status = if running { t("ui.yes") } else if request.running().any(|s| s.pid.is_none()) {
                                        t("ui.unknown_pid")
                                    } else { t("ui.no") };
                                    ui.label(tr!("ui.process", name = p.name, pid = p.pid, status = status, suffix = if !p.stoppable { t("ui.unverified") } else { "" }));
                                    for session in request.sessions.iter().filter(|s| s.pid == Some(p.pid)) {
                                        if !self.stats.privacy && let Some(dir) = &session.project_dir { ui.small(dir); }
                                    }
                                }
                                for s in request.running().filter(|s| s.pid.is_none()) {
                                    if !self.stats.privacy && let Some(dir) = &s.project_dir { ui.small(tr!("ui.running_dir", dir = dir)); }
                                }
                            });
                        });
                        ui.add_space(6.0);
                        if confirm {
                            ui_theme::banner(ui, ui_theme::Tone::Warning, t("ui.close_warning"), |_| {});
                        } else if !request.can_close() {
                            ui_theme::banner(ui, ui_theme::Tone::Warning, t("ui.verify_failed"), |_| {});
                        }
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            let cancel = ui.button(t("ui.cancel"));
                            if ui.memory(|m| m.focused().is_none()) { cancel.request_focus(); }
                            if cancel.clicked() { choice = Some(Choice::default()); }
                            let close_text = if confirm { t("ui.confirm_switch") } else { t("ui.close_switch") };
                            let close_btn = if confirm {
                                ui_theme::danger_button(ui, close_text)
                            } else {
                                ui_theme::primary_button(close_text)
                            };
                            if ui.add_enabled(request.can_close(), close_btn).clicked() {
                                choice = Some(Choice::Close);
                            }
                            if !confirm && ui.button(t("ui.manual_switch")).clicked() {
                                choice = Some(Choice::Now);
                            }
                        });
                    });
                    if response.should_close() { choice = Some(Choice::Cancel); }
                    if let Some(choice) = choice {
                        *stage = process::choose(*stage, choice);
                        close_modal = *stage != Stage::Confirm;
                        if matches!(*stage, Stage::Switch | Stage::Stop) {
                            action_confirm_switch = Some((request.provider, request.profile_id,
                                (*stage == Stage::Stop).then(|| request.processes.clone())));
                        }
                    }
                }
                Modal::AddAccount { provider } => {
                    dialog(ctx, tr!("ui.add_provider", provider = provider.display_name()), 440.0)
                        .show(ctx, |ui| {
                            let p = ui_theme::palette(ui);
                            let is_running =
                                matches!(login_snapshot.as_ref(), Some(LoginState::Running { .. }));

                            if !is_running {
                                ui.horizontal_wrapped(|ui|{
                                    for pid in ALL_PROVIDERS{
                                        ui_theme::segmented_pill(ui, provider, pid, pid.display_name());
                                    }
                                });
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(t("ui.save_current")).clicked(){capture=Some(*provider);}
                                    if *provider!=ProviderId::Agy && ui.button(t("ui.add_endpoint")).clicked(){
                                        wizard=Some(Modal::Endpoint{provider:*provider,name:String::new(),base_url:String::new(),key:String::new(),model:String::new()});
                                    }
                                    if ui.button(t("ui.import_action")).clicked(){
                                        wizard=Some(Modal::ImportVault{path:String::new(),passphrase:String::new(),show_passphrase:false,overwrite_duplicates:false,error:None});
                                    }
                                });
                                ui.separator();
                            }
                            match provider {
                                ProviderId::Codex => {
                                    ui.label(t("ui.codex_hint"));
                                    ui.add_space(8.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .add_enabled(!is_running, ui_theme::primary_button(t("ui.browser_login")))
                                            .clicked()
                                        {
                                            action_start_login =
                                                Some((ProviderId::Codex, LoginMode::CodexBrowser));
                                        }
                                        if ui
                                            .add_enabled(!is_running, egui::Button::new(t("ui.device_login")))
                                            .clicked()
                                        {
                                            action_start_login =
                                                Some((ProviderId::Codex, LoginMode::CodexDeviceAuth));
                                        }
                                    });
                                }
                                ProviderId::Claude => {
                                    ui.label(t("ui.claude_hint"));
                                    ui.add_space(8.0);
                                    if ui
                                        .add_enabled(!is_running, ui_theme::primary_button(t("ui.claude_login")))
                                        .clicked()
                                    {
                                        action_start_login =
                                            Some((ProviderId::Claude, LoginMode::ClaudeAuthLogin));
                                    }
                                }
                                ProviderId::Agy => {
                                    ui.label(t("ui.agy_hint"));
                                    ui.add_space(6.0);
                                    ui_theme::banner(ui, ui_theme::Tone::Info, t("ui.agy_steps"), |_| {});
                                }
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
                                            ui_theme::inset_box(ui, |ui| {
                                                if let Some(url) = &device_auth.url {
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(tr!("ui.url", url = url));
                                                        if ui.button(t("ui.copy_url")).clicked() {
                                                            ctx.copy_text(url.clone());
                                                        }
                                                    });
                                                }
                                                if let Some(code) = &device_auth.code {
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(
                                                            RichText::new(tr!("ui.device_code", code = code))
                                                                .strong()
                                                                .color(p.text_strong),
                                                        );
                                                        if ui.button(t("ui.copy_code")).clicked() {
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
                                                                .size(11.5)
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

                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                if is_running {
                                    if ui.button(t("ui.cancel")).clicked() {
                                        action_cancel_login = true;
                                    }
                                } else if ui.button(t("ui.close")).clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
                Modal::ExportVault {
                    path,
                    passphrase,
                    confirm_passphrase,
                    show_passphrase,
                    error,
                } => {
                    dialog(ctx, t("ui.export_title"), 430.0)
                        .show(ctx, |ui| {
                            ui.label(t("ui.destination"));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(path)
                                        .desired_width(310.0)
                                        .hint_text(r"C:\...\ai-center-vault.aiswitch"),
                                );
                                if ui.button(t("ui.choose_file")).clicked() {
                                    if let Some(p) = vault_crypto::pick_export_file_path(owner_hwnd) {
                                        *path = p.to_string_lossy().into_owned();
                                    }
                                }
                            });
                            ui.add_space(6.0);
                            ui.label(t("ui.encrypt_password"));
                            ui.add(
                                egui::TextEdit::singleline(passphrase)
                                    .password(!*show_passphrase)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(4.0);
                            ui.label(t("ui.confirm_password"));
                            ui.add(
                                egui::TextEdit::singleline(confirm_passphrase)
                                    .password(!*show_passphrase)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.checkbox(show_passphrase, t("ui.show_password"));
                            if let Some(err) = error.as_deref() {
                                ui.label(
                                    RichText::new(err)
                                        .size(12.0)
                                        .color(ui.visuals().error_fg_color),
                                );
                            }
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(t("ui.export_vault")).clicked() {
                                    action_export = Some((
                                        path.clone(),
                                        passphrase.clone(),
                                        confirm_passphrase.clone(),
                                    ));
                                }
                                if ui.button(t("ui.cancel")).clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
                Modal::ImportVault {
                    path,
                    passphrase,
                    show_passphrase,
                    overwrite_duplicates,
                    error,
                } => {
                    dialog(ctx, t("ui.import_title"), 430.0)
                        .show(ctx, |ui| {
                            ui.label(t("ui.vault_file"));
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(path)
                                        .desired_width(310.0)
                                        .hint_text(r"C:\...\ai-center-vault.aiswitch"),
                                );
                                if ui.button(t("ui.choose_file")).clicked() {
                                    if let Some(p) = vault_crypto::pick_import_file_path(owner_hwnd) {
                                        *path = p.to_string_lossy().into_owned();
                                    }
                                }
                            });
                            ui.add_space(6.0);
                            ui.label(t("ui.decrypt_password"));
                            ui.add(
                                egui::TextEdit::singleline(passphrase)
                                    .password(!*show_passphrase)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.checkbox(show_passphrase, t("ui.show_password"));
                            ui.checkbox(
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
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(t("ui.import_vault")).clicked() {
                                    action_import = Some((
                                        path.clone(),
                                        passphrase.clone(),
                                        *overwrite_duplicates,
                                    ));
                                }
                                if ui.button(t("ui.cancel")).clicked() {
                                    close_modal = true;
                                }
                            });
                        });
                }
            }
        }

        if let Some(pid)=capture{self.modal=None;self.action_begin_save_current(pid);return}
        if wizard.is_some(){self.endpoint_draft=Default::default();self.modal=wizard;return}
        if close_modal || action_endpoint.is_some() { self.endpoint_draft = Default::default(); }
        if close_modal {
            self.modal = None;
        }
        if action_cancel_login {
            if let Some(session) = &self.login_session {
                session.cancel();
            }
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
                self.perform_switch_profile(pid, profile_id, ctx);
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
                let AppCore {
                    vault,
                    codex,
                    claude,
                    agy,
                    ..
                } = &mut *core;
                let result = match pid {
                    ProviderId::Codex => {
                        vault.save_with_active(codex, existing_id, &name, snapshot, activate)
                    }
                    ProviderId::Claude => {
                        vault.save_with_active(claude, existing_id, &name, snapshot, activate)
                    }
                    ProviderId::Agy => {
                        vault.save_with_active(agy, existing_id, &name, snapshot, activate)
                    }
                };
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
                    let AppCore {
                        vault,
                        codex,
                        claude,
                        ..
                    } = &mut *core;
                    let provider: &dyn Provider = if pid == ProviderId::Codex { codex } else { claude };
                    anyhow::ensure!(
                        vault.duplicate(provider, &snapshot)?.is_none(),
                        "{}", t("ui.duplicate_endpoint")
                    );
                    vault.save_with_active(provider, None, &name, snapshot, false)?;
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
                match core.vault.delete(id) {
                    Ok(()) => {
                        if let Some(pid) = provider {
                            if let Some(key)=core.discovery.fingerprints.get(&pid).cloned(){core.discovery.ignored.insert(pid,key);}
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
                        }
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
                        tr!("ui.vault_exported", count = count),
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
                            tr!("ui.vault_imported", added = summary.imported, updated = summary.updated, skipped = summary.skipped),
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
                    core.lock().unwrap().tray_switch = Some((provider, profile_id));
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

fn spawn_process_check(core: Arc<Mutex<AppCore>>, provider: ProviderId, ctx: egui::Context) {
    std::thread::spawn(move || {
        let procs = sessions::process::scan_processes().labels_for(provider);
        {
            let mut guard = core.lock().unwrap();
            guard.running_procs.insert(provider, procs);
        }
        ctx.request_repaint();
    });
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
    monitor.record_scan(sessions::process::scan(true));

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
    if let Ok(guard) = tray.lock() {
        if let Some(handle) = guard.as_ref() {
            handle.update_model(model);
        }
    }
}

fn show_tray_balloon(
    tray: &Mutex<Option<TrayHandle>>,
    title: &str,
    body: &str,
    is_warning: bool,
) {
    if let Ok(guard) = tray.lock() {
        if let Some(handle) = guard.as_ref() {
            handle.show_balloon(title, body, is_warning);
        }
    }
}

fn dialog(
    ctx: &egui::Context,
    title: impl Into<egui::WidgetText>,
    width: f32,
) -> egui::Window<'static> {
    let p = ui_theme::Palette::from_dark(ctx.style().visuals.dark_mode);
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .min_width(width)
        .default_width(width)
        .vscroll(true)
        .max_height(ctx.screen_rect().height() - 80.0)
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(p.surface)
                .stroke(Stroke::new(1.0_f32, p.border_strong))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::same(16)),
        )
}

fn badge(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    // Allocate the badge as one widget so wrapping moves its background too.
    ui.add(
        egui::Button::new(RichText::new(text).size(11.5).color(fg))
            .sense(egui::Sense::hover())
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(4.0)
            .truncate(),
    )
    .on_hover_text(text);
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
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, MIN_WINDOW_SIZE.into());
    // Allow the window to measure its contents before checking the anchored position.
    for frame in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            let window = dialog(ctx, "Add account", 440.0)
                .show(ctx, |ui| {
                    ui.label("https://example.test/".repeat(200));
                    let _ = ui.button("Close");
                })
                .unwrap();
            if frame == 2 {
                assert!(screen.contains_rect(window.response.rect));
            }
        });
    }
}

#[test]
fn long_session_badges_stay_inside_the_column() {
    let ctx = egui::Context::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.set_width(210.0);
            let right = ui.max_rect().right();
            let row = ui.horizontal_wrapped(|ui| {
                for text in ["Claude", "Running", &"account".repeat(60)] {
                    badge(ui, text, Color32::BLACK, Color32::WHITE);
                }
            });
            assert!(row.response.rect.right() <= right + 1.0);
        });
    });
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

fn render_quota_report(ui: &mut egui::Ui, entry: &quota::cache::Entry, pid: ProviderId, active: bool) {
    let checked = entry.age(Utc::now());
    let report = &entry.report;
    let p = ui_theme::palette(ui);
    ui_theme::inset_box(ui, |ui| {
        match &report.state {
            QuotaState::Ok {
                plan,
                windows,
                limit_reached,
            } => {
                ui.horizontal_wrapped(|ui| {
                    let title = match plan {
                        Some(plan) => tr!("main.plan", plan=plan),
                        None => t("main.quota").to_owned(),
                    };
                    ui.label(
                        RichText::new(title)
                            .size(12.0)
                            .strong()
                            .color(p.text_strong),
                    );
                    if *limit_reached {
                        ui_theme::status_pill(ui, ui_theme::Tone::Danger, t("main.limit"));
                    }
                    ui.label(
                        RichText::new(checked)
                            .size(11.0)
                            .color(p.text_muted),
                    );
                });
                ui.add_space(4.0);
                for window in windows {
                    render_quota_bar(ui, window);
                    ui.add_space(3.0);
                }
            }
            state => {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(quota_color(ui, state, active), message(state, pid, active));
                    ui.label(RichText::new(checked).size(11.0).color(p.text_muted));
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

    ui.horizontal_wrapped(|ui| {
        let reset_text = window
            .reset_at
            .map(|dt| tr!("main.reset", time=format!("{} · {}",format_local_short(dt),quota::history::countdown(dt))))
            .unwrap_or_default();
        let disabled_tag = if window.disabled { t("main.disabled") } else { "" };
        ui.label(
            RichText::new(format!("{}{disabled_tag}", i18n::relocalize(&window.label)))
                .size(12.0)
                .color(ui.visuals().text_color()),
        );
        ui.label(
            RichText::new(tr!("main.remaining", percent=format!("{pct:.0}"), reset=reset_text))
                .size(11.5)
                .color(ui.visuals().text_color()),
        );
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
    ctx.set_theme(egui::ThemePreference::Dark);
    ui_theme::apply_style(ctx, false);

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
    for (name, file) in [("mdl2", "segmdl2.ttf"), ("symbols", "seguisym.ttf")] {
        if let Ok(bytes) = std::fs::read(Path::new(r"C:\Windows\Fonts").join(file)) {
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            fonts.families.entry(FontFamily::Proportional).or_default().push(name.into());
        }
    }
    ctx.set_fonts(fonts);
}
