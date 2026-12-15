#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
use i18n::{Language, t};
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
mod scheduler;
mod sessions;
mod settings;
mod stats;
mod store;
mod tray;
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
        EventKind, SessionEvent, SessionMonitor, SessionScanPaths, SessionStats, SessionStatus,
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
        "AISwitching",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, paths, initial_size, settings)))),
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
    Provider(ProviderId),
    Sessions,
    Stats,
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
        self.sessions.iter().filter(|s| s.status == SessionStatus::Running)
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
    sessions: Vec<SessionSummary>,
    stats: SessionStats,
    selected_key: Option<(ProviderId, String)>,
    selected_events: Vec<SessionEvent>,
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
    tray_switch: Option<(ProviderId, Uuid)>,
    vault_root: PathBuf,
    vault: Vault,
    codex: Codex,
    claude: Claude,
    agy: Agy<WindowsCredentials>,
    live_agy_id: Option<Uuid>,
    statuses: HashMap<ProviderId, Status>,
    codex_mode: Option<String>,
    running_procs: HashMap<ProviderId, Vec<String>>,
    quotas: QuotaCache,
    quota_loading: HashSet<Uuid>,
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
            tray_switch: None,
            vault_root: paths.vault_root,
            vault,
            codex,
            claude,
            agy,
            live_agy_id: None,
            statuses: HashMap::new(),
            codex_mode: None,
            running_procs: HashMap::new(),
            quotas,
            quota_loading: HashSet::new(),
            claude_refresh_attempt: None,
            settings,
            scheduler: SchedulerState::default(),
            logs,
            notice,
        };
        core.refresh_all_statuses();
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
        if let Some(live @ Snapshot::Agy { source, possibly_stale, .. }) = snapshot {
            status.label = self.vault.agy_label(&live, status.label);
            if possibly_stale && status.warning.is_none() {
                status.warning = Some(t("providers.agy.stale").into());
            }
            self.live_agy_id = self.vault.match_live_agy(&self.agy, &live);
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
        } else if pid == ProviderId::Agy {
            self.live_agy_id = None;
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
        let Some(status) = self.statuses.get(&ProviderId::Agy) else {
            return false;
        };
        if !status.logged_in {
            return false;
        }
        if let Ok(Some(live)) = self.agy.capture_optional() {
            if let Some(matched) = self.vault.match_live_agy(&self.agy, &live) {
                return matched == id;
            }
            let live_id = self.agy.identity(&live);
            if live_id.key.is_some()
                || live_id.label.as_deref().and_then(providers::agy::email_in).is_some()
            {
                return false;
            }
        }
        self.vault.active(ProviderId::Agy) == Some(id)
    }

    fn live_agy_profile_id(&self) -> Option<Uuid> {
        if !self.statuses.get(&ProviderId::Agy).is_some_and(|s| s.logged_in) {
            return None;
        }
        if let Ok(Some(live)) = self.agy.capture_optional() {
            if let Some(matched) = self.vault.match_live_agy(&self.agy, &live) {
                return Some(matched);
            }
            let live_id = self.agy.identity(&live);
            if live_id.key.is_some()
                || live_id.label.as_deref().and_then(providers::agy::email_in).is_some()
            {
                return None;
            }
        }
        let active = self.vault.active(ProviderId::Agy);
        active.filter(|id| self.is_live_agy_profile(*id))
    }

    fn displayed_active_id(&self, pid: ProviderId) -> Option<Uuid> {
        if pid == ProviderId::Agy {
            if let Some(status) = self.statuses.get(&ProviderId::Agy) {
                if !status.logged_in {
                    return None;
                }
                if self.live_agy_id.is_some() {
                    return self.live_agy_id;
                }
                if let Some(live_email) = status.label.as_deref().and_then(providers::agy::email_in) {
                    let active_matches = self.vault.active(ProviderId::Agy).is_some_and(|id| {
                        self.vault
                            .profiles()
                            .iter()
                            .find(|p| p.id == id && p.provider == ProviderId::Agy)
                            .and_then(|p| p.info.email.as_deref().and_then(providers::agy::email_in))
                            .is_some_and(|e| e.eq_ignore_ascii_case(live_email))
                    });
                    if !active_matches {
                        return None;
                    }
                }
            }
        }
        self.vault.active(pid)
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
        tray::build_tray_model(self.vault.profiles(), &self.active_map(), &self.quotas)
    }

    fn active_profile_name(&self, pid: ProviderId) -> Option<String> {
        let active_id = self.displayed_active_id(pid)?;
        self.vault
            .profiles()
            .iter()
            .find(|p| p.id == active_id && p.provider == pid)
            .map(|p| p.display_name().to_owned())
    }

    fn switch_profile(&mut self, pid: ProviderId, id: Uuid) -> anyhow::Result<String> {
        let profile_name = self
            .vault
            .profiles()
            .iter()
            .find(|p| p.id == id && p.provider == pid)
            .map(|p| p.display_name().to_owned())
            .ok_or_else(|| anyhow::anyhow!(t("main.missing")))?;

        let result = match pid {
            ProviderId::Codex => self.vault.switch(&self.codex, id),
            ProviderId::Claude => self.vault.switch(&self.claude, id),
            ProviderId::Agy => self.vault.switch(&self.agy, id),
        };
        self.refresh_provider_status(pid);
        match result {
            Ok(()) => {
                self.set_notice(
                    NoticeKind::Success,
                    tr!("main.switched", name=&profile_name),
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
    stats: stats::Dashboard,
    logo: egui::TextureHandle,
    core: Arc<Mutex<AppCore>>,
    tray: Arc<Mutex<Option<TrayHandle>>>,
    cmd_tx: Sender<ControllerCmd>,
    controller_thread: Option<std::thread::JoinHandle<()>>,
    sessions_state: Arc<Mutex<SessionWorkerState>>,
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
    session_status_filter: Option<SessionStatus>,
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
            codex_home: paths.codex_home.clone(),
            claude_config: paths.claude_config.clone(),
            gemini_dir: paths.gemini_dir.clone(),
        };

        let stats = stats::Dashboard::new(scan_paths.clone(), paths.vault_root.clone(), cc.egui_ctx.clone());
        let core = Arc::new(Mutex::new(AppCore::new(paths, settings)));
        let initial_model = core.lock().unwrap().tray_model();

        let (cmd_tx, cmd_rx) = mpsc::channel::<ControllerCmd>();
        let (tray_tx, tray_rx) = mpsc::channel::<TrayAction>();

        let tray_handle = TrayHandle::start(initial_model, tray_tx);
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

        let controller_thread = std::thread::Builder::new()
            .name("aiswitching-controller".to_owned())
            .spawn(move || {
                run_controller(core_bg, tray_bg, ctx_bg, hwnd_bg, exit_bg, cmd_rx);
            })
            .ok();

        let sessions_state = Arc::new(Mutex::new(SessionWorkerState::default()));
        let (sessions_tx, sessions_rx) = mpsc::channel::<SessionWorkerCmd>();
        let sessions_core = Arc::clone(&core);
        let sessions_tray = Arc::clone(&tray);
        let sessions_state_bg = Arc::clone(&sessions_state);
        let sessions_ctx = cc.egui_ctx.clone();
        let sessions_thread = std::thread::Builder::new()
            .name("aiswitching-sessions".to_owned())
            .spawn(move || {
                run_session_worker(
                    scan_paths,
                    sessions_core,
                    sessions_tray,
                    sessions_state_bg,
                    sessions_ctx,
                    sessions_rx,
                );
            })
            .ok();

        Self {
            logo: branding::sidebar_logo(&cc.egui_ctx),
            stats,
            core,
            tray,
            cmd_tx,
            controller_thread,
            sessions_state,
            sessions_tx,
            sessions_thread,
            main_hwnd,
            allow_exit,
            hwnd_captured: false,
            startup_hide_applied: false,
            page: ActivePage::Provider(ProviderId::Codex),
            modal: None,
            filter: ProfileFilter::default(),
            session_query: String::new(),
            session_tool_filter: None,
            session_status_filter: None,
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
            name
        };

        let state = Arc::clone(&self.sessions_state);
        let (tx, rx) = mpsc::channel();
        self.pre_switch_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let scan = process::targets(pid);
            let sessions = state.lock().unwrap().sessions.iter()
                .filter(|s| s.tool == pid && (s.status == SessionStatus::Running || s.pid.is_some()))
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
            let res = core.switch_profile(pid, id).map_err(|e| format!("{e:#}"));
            let model = core.tray_model();
            (res, model)
        };
        sync_tray_model(&self.tray, model);
        match res {
            Ok(name) => {
                let (title, body) = format_switch_notification(pid, &name);
                show_tray_balloon(&self.tray, &title, &body, false);
            }
            Err(err) => {
                show_tray_balloon(&self.tray, t("main.failed"), &err, true);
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
        if self.pre_switch_rx.is_none() && self.modal.is_none() {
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
        self.stats.poll(&self.core);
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
            }
        }

        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            self.last_window_size = Some([rect.width(), rect.height()]);
        }

        self.poll_background_events(ctx);

        let (notice, log_count) = {
            let core = self.core.lock().unwrap();
            (core.notice.clone(), core.logs.len())
        };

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
                    if ui.button(t("main.backup")).clicked() {
                        self.open_backup_folder();
                    }
                    let log_btn_label = if self.show_log_panel {
                        tr!("main.hide_logs", count=log_count)
                    } else {
                        tr!("main.logs", count=log_count)
                    };
                    if ui.button(log_btn_label).clicked() {
                        self.show_log_panel = !self.show_log_panel;
                    }
                    let (dot_color, text_color) = match notice.kind {
                        NoticeKind::Info => (branding::CYAN, Color32::from_rgb(205, 212, 224)),
                        NoticeKind::Success => (Color32::from_rgb(76, 195, 130), Color32::from_rgb(185, 238, 205)),
                        NoticeKind::Warning => (Color32::from_rgb(235, 185, 65), Color32::from_rgb(248, 222, 150)),
                        NoticeKind::Error => (Color32::from_rgb(235, 95, 95), Color32::from_rgb(252, 180, 180)),
                    };
                    ui.colored_label(dot_color, "●");
                    ui.add(
                        egui::Label::new(RichText::new(&notice.text).color(text_color).size(12.5))
                            .truncate(),
                    )
                    .on_hover_text(&notice.text);
                });
            });

        if self.show_log_panel {
            self.render_log_panel(ctx);
        }

        // Left sidebar with 3 provider cards + Settings button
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
                egui::ScrollArea::vertical()
                    .id_salt("sidebar")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.image((self.logo.id(), egui::vec2(24.0, 24.0)));
                            ui.label(RichText::new("AISwitching").size(20.0).strong().color(Color32::WHITE));
                        });
                        ui.label(
                            RichText::new(t("main.subtitle"))
                                .size(12.0)
                                .color(Color32::from_rgb(150, 158, 174)),
                        );
                        ui.add_space(12.0);

                        for pid in ALL_PROVIDERS {
                            self.render_sidebar_card(ui, pid);
                            ui.add_space(8.0);
                        }

                        ui.add_space(4.0);
                        self.render_sessions_nav_button(ui);
                        ui.add_space(6.0);
                        if ui.add_sized([ui.available_width(), 36.0], egui::Button::new(t("main.stats")).selected(self.page == ActivePage::Stats)).clicked() {
                            self.page = ActivePage::Stats;
                        }
                        ui.add_space(6.0);
                        self.render_settings_nav_button(ui);

                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(t("main.security"))
                                .size(11.0)
                                .color(Color32::from_rgb(120, 128, 144)),
                        );
                        ui.add_space(6.0);
                        if ui.button(t("main.refresh")).clicked() {
                            let model = {
                                let mut core = self.core.lock().unwrap();
                                core.refresh_all_statuses();
                                core.set_notice(NoticeKind::Info, t("main.refreshed"));
                                core.tray_model()
                            };
                            sync_tray_model(&self.tray, model);
                        }
                    });
            });

        // Main panel
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(Color32::from_rgb(16, 18, 23))
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| match self.page {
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
                ActivePage::Settings => self.render_settings_panel(ui),
            });

        // Modals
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
    fn render_sidebar_card(&mut self, ui: &mut egui::Ui, pid: ProviderId) {
        let selected = self.page == ActivePage::Provider(pid);
        let (display_name, active_name, installed, logged_in, live_label, has_warning, quota) = {
            let core = self.core.lock().unwrap();
            let display_name = core.provider(pid).display_name();
            let active_name = core.active_profile_name(pid);
            let status = core.statuses.get(&pid);
            let installed = status.is_some_and(|s| s.installed);
            let logged_in = status.is_some_and(|s| s.logged_in);
            let live_label = status.and_then(|s| s.label.as_deref()).map(i18n::profile_label);
            let has_warning = status.is_some_and(|s| s.warning.is_some())
                || (pid == ProviderId::Codex
                    && matches!(core.codex_mode.as_deref(), Some("keyring" | "auto")));
            let quota = core.displayed_active_id(pid).and_then(|id| core.quotas.get(pid, id)).cloned();
            (display_name, active_name, installed, logged_in, live_label, has_warning, quota)
        };

        let bg = if selected {
            branding::SELECTED
        } else {
            Color32::from_rgb(28, 31, 39)
        };
        let border = if selected {
            Stroke::new(1.5_f32, branding::VIOLET)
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
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(display_name).size(15.0).strong().color(Color32::WHITE));
                    let (badge, color) = if installed {
                        (t("ui.installed"), Color32::from_rgb(76, 195, 130))
                    } else {
                        (t("ui.missing"), Color32::from_rgb(135, 142, 156))
                    };
                    ui.label(RichText::new(badge).size(11.5).color(color));
                });

                ui.add_space(4.0);
                let live_text = if logged_in {
                    live_label.as_deref().unwrap_or(t("ui.signed_in"))
                } else if pid == ProviderId::Agy {
                    if has_warning { t("ui.agy_unreadable") } else { t("ui.agy_not_found") }
                } else {
                    t("ui.signed_out")
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(tr!("ui.current", live_text = live_text))
                            .size(12.0)
                            .color(if logged_in {
                                Color32::from_rgb(208, 216, 230)
                            } else {
                                Color32::from_rgb(130, 138, 152)
                            }),
                    )
                    .wrap(),
                );

                let active_text = active_name.as_deref().unwrap_or(t("ui.unsaved"));
                ui.add(
                    egui::Label::new(
                        RichText::new(tr!("ui.profile", active_text = active_text))
                            .size(12.0)
                            .color(if active_name.is_some() {
                                branding::CYAN
                            } else {
                                Color32::from_rgb(130, 138, 152)
                            }),
                    )
                    .wrap(),
                );

                if let Some(entry) = quota {
                    let mut summary = RichText::new(entry.summary(pid)).size(12.0);
                    if !matches!(entry.report.state, QuotaState::Ok { .. }) {
                        summary = summary.color(quota_color(&entry.report.state, true));
                    }
                    ui.label(summary);
                    ui.weak(entry.age(Utc::now()));
                    render_cached_error(ui, &entry, pid, true);
                }
                if has_warning && pid != ProviderId::Agy {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(t("ui.check_config"))
                            .size(11.5)
                            .color(Color32::from_rgb(240, 190, 75)),
                    );
                }
            })
            .response
            .interact(egui::Sense::click());

        if resp.clicked() {
            self.page = ActivePage::Provider(pid);
        }
    }

    fn render_sessions_nav_button(&mut self, ui: &mut egui::Ui) {
        let selected = self.page == ActivePage::Sessions;
        let (running_count, total_count) = self
            .sessions_state
            .lock()
            .map(|st| (st.stats.running_sessions, st.stats.total_sessions))
            .unwrap_or((0, 0));

        let badge_text = if running_count > 0 {
            tr!("ui.running", running_count = running_count)
        } else {
            tr!("ui.session_count", total_count = total_count)
        };

        let bg = if selected {
            branding::SELECTED
        } else {
            Color32::from_rgb(28, 31, 39)
        };
        let border = if selected {
            Stroke::new(1.5_f32, branding::VIOLET)
        } else {
            Stroke::new(1.0_f32, Color32::from_rgb(46, 51, 63))
        };

        let resp = egui::Frame::NONE
            .fill(bg)
            .stroke(border)
            .corner_radius(8.0)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(t("ui.sessions")).size(14.5).strong().color(Color32::WHITE));
                    let color = if running_count > 0 {
                        Color32::from_rgb(125, 232, 170)
                    } else {
                        Color32::from_rgb(155, 175, 205)
                    };
                    ui.label(RichText::new(badge_text).size(11.0).color(color));
                });
            })
            .response
            .interact(egui::Sense::click());

        if resp.clicked() {
            self.page = ActivePage::Sessions;
            let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
        }
    }

    fn render_settings_nav_button(&mut self, ui: &mut egui::Ui) {
        let selected = self.page == ActivePage::Settings;
        let auto_summary = {
            let core = self.core.lock().unwrap();
            if core.settings.auto_check_quota {
                tr!("ui.auto_interval", minutes = core.settings.quota_interval_minutes)
            } else {
                t("ui.auto_off").to_owned()
            }
        };

        let bg = if selected {
            branding::SELECTED
        } else {
            Color32::from_rgb(28, 31, 39)
        };
        let border = if selected {
            Stroke::new(1.5_f32, branding::VIOLET)
        } else {
            Stroke::new(1.0_f32, Color32::from_rgb(46, 51, 63))
        };

        let resp = egui::Frame::NONE
            .fill(bg)
            .stroke(border)
            .corner_radius(8.0)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(t("ui.settings")).size(14.5).strong().color(Color32::WHITE));
                    ui.label(
                        RichText::new(auto_summary)
                            .size(11.0)
                            .color(Color32::from_rgb(155, 175, 205)),
                    );
                });
            })
            .response
            .interact(egui::Sense::click());

        if resp.clicked() {
            self.page = ActivePage::Settings;
        }
    }

    fn render_main_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pid: ProviderId) {
        let (display_name, profiles, active_id, codex_mode, status_warning, running_procs, quota_loading, quotas, entries) = {
            let core = self.core.lock().unwrap();
            let display_name = core.provider(pid).display_name();
            let profiles: Vec<Profile> = core
                .vault
                .profiles()
                .iter()
                .filter(|p| p.provider == pid)
                .cloned()
                .collect();
            let active_id = core.displayed_active_id(pid);
            let codex_mode = core.codex_mode.clone();
            let running_procs = core.running_procs.get(&pid).cloned().unwrap_or_default();
            let status_warning = core.statuses.get(&pid).and_then(|s| {
                if pid == ProviderId::Agy && !s.logged_in {
                    Some(agy_read_message(s.warning.as_deref(), !running_procs.is_empty()))
                } else {
                    s.warning.clone()
                }
            });
            let quota_loading = core.quota_loading.clone();
            let mut quotas = HashMap::new();
            let mut entries = HashMap::new();
            for p in &profiles {
                if let Some(entry) = core.quotas.get(pid, p.id) {
                    quotas.insert(p.id, entry.report.clone());
                    entries.insert(p.id, entry.clone());
                }
            }
            (
                display_name,
                profiles,
                active_id,
                codex_mode,
                status_warning,
                running_procs,
                quota_loading,
                quotas,
                entries,
            )
        };

        ui.label(RichText::new(display_name).size(22.0).strong().color(Color32::WHITE));
        ui.horizontal_wrapped(|ui| {
            if !profiles.is_empty() && ui.button(t("ui.check_all")).clicked() {
                for profile in &profiles {
                    self.start_quota_check(profile, ctx);
                }
            }
            if pid != ProviderId::Agy && ui.button(t("ui.add_endpoint")).clicked() {
                self.modal = Some(Modal::Endpoint {
                    provider: pid,
                    name: String::new(),
                    base_url: String::new(),
                    key: String::new(),
                    model: String::new(),
                });
            }
            let add_btn = egui::Button::new(
                RichText::new(t("ui.add_account")).color(Color32::WHITE),
            )
            .fill(branding::VIOLET)
            .corner_radius(6.0);
            if ui.add(add_btn).clicked() {
                self.login_session = None;
                self.login_handled = false;
                self.modal = Some(Modal::AddAccount { provider: pid });
            }
            let save_btn = egui::Button::new(
                RichText::new(t("ui.save_current"))
                    .color(Color32::WHITE)
                    .strong(),
            )
            .fill(branding::PRIMARY)
            .corner_radius(6.0);
            if ui.add(save_btn).clicked() {
                self.action_begin_save_current(pid);
            }
        });

        ui.add_space(6.0);

        egui::Frame::NONE
            .fill(Color32::from_rgb(24, 28, 36))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 48, 60)))
            .corner_radius(6.0)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new(
                        t("ui.login_help"),
                    )
                    .size(12.0)
                    .color(Color32::from_rgb(172, 182, 198)),
                );
            });

        // Codex keyring/auto warning banner
        if pid == ProviderId::Codex {
            if let Some(mode @ ("keyring" | "auto")) = codex_mode.as_deref() {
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
                                RichText::new(tr!("ui.storage_warning", mode = mode))
                                .color(Color32::from_rgb(252, 224, 150))
                                .size(12.5),
                            );
                            if ui.button(t("ui.use_file")).clicked() {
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
        if let Some(warning) = status_warning {
            let skip_dup = pid == ProviderId::Codex
                && matches!(codex_mode.as_deref(), Some("keyring" | "auto"));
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

        // Non-blocking running process / session warning banner
        let running_session_count = self
            .sessions_state
            .lock()
            .map(|st| {
                st.sessions
                    .iter()
                    .filter(|s| s.tool == pid && s.status == SessionStatus::Running)
                    .count()
            })
            .unwrap_or(0);
        if !running_procs.is_empty() || running_session_count > 0 {
            ui.add_space(8.0);
            let msg = match (running_procs.is_empty(), running_session_count) {
                (false, 0) => tr!("ui.procs_warning", processes = running_procs.join(", ")),
                (true, n) => tr!("ui.sessions_warning", n = n),
                (false, n) => tr!("ui.both_warning", processes = running_procs.join(", "), n = n),
            };
            egui::Frame::NONE
                .fill(Color32::from_rgb(52, 42, 22))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(185, 140, 48)))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new(msg)
                            .color(Color32::from_rgb(248, 220, 145))
                            .size(12.0),
                    );
                });
        }

        ui.add_space(10.0);

        if !profiles.is_empty()
            || !self.filter.query.is_empty()
            || self.filter.color_tag.is_some()
        {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.filter.query)
                        .desired_width(210.0)
                        .hint_text(t("ui.search_profiles")),
                );
                if !self.filter.query.is_empty() && ui.button("×").clicked() {
                    self.filter.query.clear();
                }

                let tag_label = self
                    .filter
                    .color_tag
                    .map(|t| t.label())
                    .unwrap_or(t("ui.all_tags"));
                egui::ComboBox::from_id_salt("filter_color_tag")
                    .selected_text(tag_label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.filter.color_tag, None, t("ui.all_tags"));
                        for tag in ALL_COLOR_TAGS {
                            if tag == ColorTag::None {
                                continue;
                            }
                            ui.selectable_value(&mut self.filter.color_tag, Some(tag), tag.label());
                        }
                    });

                egui::ComboBox::from_id_salt("sort_profiles")
                    .selected_text(tr!("ui.sort", sort = self.filter.sort.label()))
                    .show_ui(ui, |ui| {
                        for sort in ProfileSort::ALL {
                            ui.selectable_value(&mut self.filter.sort, sort, sort.label());
                        }
                    });
            });
            ui.add_space(8.0);
        }

        let filtered_profiles: Vec<Profile> =
            store::filter_and_sort_profiles(&profiles, &self.filter, &quotas)
                .into_iter()
                .cloned()
                .collect();

        // Profile list
        let mut pending_switch: Option<Uuid> = None;
        let mut pending_update: Option<(Uuid, String)> = None;
        let mut pending_edit: Option<(Uuid, String, String, ColorTag)> = None;
        let mut pending_delete: Option<(Uuid, String)> = None;
        let mut pending_quota: Option<Profile> = None;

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
                            RichText::new(tr!("ui.no_profiles", display_name = display_name))
                                .size(15.0)
                                .color(Color32::from_rgb(185, 192, 206)),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                t("ui.add_hint"),
                            )
                            .size(12.5)
                            .color(Color32::from_rgb(130, 138, 154)),
                        );
                    });
                });
            return;
        }

        if filtered_profiles.is_empty() {
            egui::Frame::NONE
                .fill(Color32::from_rgb(24, 27, 34))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 58)))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(t("ui.no_matches"))
                                .size(14.0)
                                .color(Color32::from_rgb(185, 192, 206)),
                        );
                        ui.add_space(6.0);
                        if ui.button(t("ui.clear_filters")).clicked() {
                            self.filter.query.clear();
                            self.filter.color_tag = None;
                        }
                    });
                });
            return;
        }

        for profile in &filtered_profiles {
            let is_active = active_id == Some(profile.id);
            let is_loading_quota = quota_loading.contains(&profile.id);
            let quota_entry = entries.get(&profile.id);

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

                    // Keep the name and badges separate from the action row.
                    ui.horizontal_wrapped(|ui| {
                        if let Some((r, g, b)) = profile.color_tag.rgb() {
                            ui.colored_label(Color32::from_rgb(r, g, b), "●");
                        }
                        ui.label(
                            RichText::new(profile.display_name())
                                .size(15.5)
                                .strong()
                                .color(Color32::WHITE),
                        );
                        if let Some((r, g, b)) = profile.color_tag.rgb() {
                            badge(
                                ui,
                                profile.color_tag.label(),
                                Color32::from_rgb(r / 4, g / 4, b / 4),
                                Color32::from_rgb(r, g, b),
                            );
                        }
                        if is_active {
                            badge(ui, t("ui.active"), Color32::from_rgb(30, 74, 52), Color32::from_rgb(125, 232, 170));
                        }
                        if let Some(plan) = profile.plan.as_deref() {
                            badge(ui, plan, Color32::from_rgb(40, 50, 74), Color32::from_rgb(156, 195, 255));
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let switch_btn = egui::Button::new(
                            RichText::new(t("ui.switch")).color(Color32::WHITE).strong(),
                        )
                        .fill(Color32::from_rgb(46, 118, 86))
                        .corner_radius(5.0);
                        if ui.add(switch_btn).clicked() {
                            pending_switch = Some(profile.id);
                        }
                        let quota_label = if is_loading_quota {
                            t("ui.checking")
                        } else {
                            t("ui.check_quota")
                        };
                        if ui
                            .add_enabled(!is_loading_quota, egui::Button::new(quota_label))
                            .clicked()
                        {
                            pending_quota = Some(profile.clone());
                        }
                        if ui.button(t("ui.update_current")).clicked() {
                            pending_update = Some((profile.id, profile.name.clone()));
                        }
                        if ui.button(t("ui.edit")).clicked() {
                            pending_edit = Some((
                                profile.id,
                                profile.name.clone(),
                                profile.note.clone().unwrap_or_default(),
                                profile.color_tag,
                            ));
                        }
                        if ui.button(t("ui.delete")).clicked() {
                            pending_delete = Some((profile.id, profile.name.clone()));
                        }
                    });

                    // Metadata row: email/label & last_used
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let label = if pid == ProviderId::Agy && profile.name != profile.display_name()
                            && !i18n::matches("providers.agy.unknown", &profile.name)
                            && providers::agy::email_in(&profile.name).is_none() {
                            &profile.name
                        } else {
                            profile.label.as_deref().unwrap_or(t("ui.unknown_identity"))
                        };
                        ui.label(RichText::new(i18n::profile_label(label)).size(12.5).color(Color32::from_rgb(185, 194, 210)));
                        ui.label(RichText::new("·").color(Color32::from_rgb(100, 108, 122)));
                        let used_str = match profile.last_used {
                            Some(dt) => tr!("ui.last_used", time = format_local_dt(dt)),
                            None => t("ui.never_used").to_owned(),
                        };
                        ui.label(RichText::new(used_str).size(12.0).color(Color32::from_rgb(138, 146, 162)));
                    });

                    if let Some(note) = profile.note.as_deref() {
                        ui.label(
                            RichText::new(tr!("ui.note", note = note))
                                .size(12.0)
                                .color(Color32::from_rgb(170, 182, 200)),
                        );
                    }

                    if profile.info.auth_kind == "endpoint" {
                        ui.label(tr!("ui.endpoint_info", url = profile.info.base_url.as_deref().unwrap_or("?"), model = profile.info.model.as_deref().unwrap_or("?")));
                    }
                    // Quota section
                    if let Some(entry) = quota_entry {
                        ui.add_space(8.0);
                        render_quota_report(ui, entry, pid, is_active);
                        self.stats.quota(ui, profile.id, &entry.report);
                        render_cached_error(ui, entry, pid, is_active);
                    }
                });
            ui.add_space(8.0);
        }

        if let Some(id) = pending_switch {
            self.action_request_switch(pid, id, ctx);
        }
        if let Some((id, name)) = pending_update {
            self.action_update_from_current(pid, id, &name);
        }
        if let Some((id, name, note, color_tag)) = pending_edit {
            self.modal = Some(Modal::EditProfile {
                id,
                name,
                note,
                color_tag,
            });
        }
        if let Some((id, name)) = pending_delete {
            self.modal = Some(Modal::ConfirmDelete { id, name });
        }
        if let Some(profile) = pending_quota {
            self.start_quota_check(&profile, ctx);
        }
    }

    fn render_sessions_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (
            all_sessions,
            stats,
            selected_key,
            selected_events,
            selected_truncated,
            last_refreshed,
            event_error,
        ) = {
            let st = self.sessions_state.lock().unwrap();
            (
                st.sessions.clone(),
                st.stats.clone(),
                st.selected_key.clone(),
                st.selected_events.clone(),
                st.selected_truncated,
                st.last_refreshed,
                st.event_error.clone(),
            )
        };

        // Header row
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(t("ui.session_title"))
                    .size(22.0)
                    .strong()
                    .color(Color32::WHITE),
            );
            if ui.button(t("ui.refresh_now")).clicked() {
                let _ = self.sessions_tx.send(SessionWorkerCmd::RefreshNow);
            }
            let refresh_text = match last_refreshed {
                Some(ts) => tr!("ui.refresh_interval", time = ts.with_timezone(&Local).format("%H:%M:%S")),
                None => t("ui.scanning").to_owned(),
            };
            ui.label(
                RichText::new(refresh_text)
                    .size(11.5)
                    .color(Color32::from_rgb(142, 152, 170)),
            );
        });
        ui.add_space(6.0);

        // Stats bar (Req 6)
        egui::Frame::NONE
            .fill(Color32::from_rgb(24, 28, 36))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 48, 60)))
            .corner_radius(8.0)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr!("ui.total_sessions", count = stats.total_sessions))
                            .size(13.0)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    badge(
                        ui,
                        &tr!("ui.running_sessions", count = stats.running_sessions),
                        Color32::from_rgb(28, 68, 48),
                        Color32::from_rgb(125, 232, 170),
                    );
                    badge(
                        ui,
                        &tr!("ui.idle_sessions", count = stats.idle_sessions),
                        Color32::from_rgb(66, 56, 26),
                        Color32::from_rgb(245, 205, 100),
                    );
                    badge(
                        ui,
                        &tr!("ui.finished_sessions", count = stats.finished_sessions),
                        Color32::from_rgb(38, 43, 54),
                        Color32::from_rgb(175, 184, 200),
                    );
                    if stats.total_tokens.effective_total() > 0 {
                        ui.label(
                            RichText::new(tr!("ui.tokens_total", count = sessions::format_token_count(stats.total_tokens.effective_total())))
                            .size(12.5)
                            .strong()
                            .color(Color32::from_rgb(155, 200, 255)),
                        );
                    }
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(t("ui.tokens_tool"))
                            .size(11.5)
                            .color(Color32::from_rgb(150, 160, 178)),
                    );
                    for pid in ALL_PROVIDERS {
                        let tok = stats
                            .tokens_by_tool
                            .get(&pid)
                            .map(|t| t.effective_total())
                            .unwrap_or(0);
                        ui.label(
                            RichText::new(format!(
                                "{}: {}",
                                pid.display_name(),
                                sessions::format_token_count(tok)
                            ))
                            .size(11.5)
                            .color(Color32::from_rgb(198, 208, 224)),
                        );
                    }
                });

                if !stats.tokens_by_account.is_empty() {
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(t("ui.tokens_profile"))
                                .size(11.5)
                                .color(Color32::from_rgb(150, 160, 178)),
                        );
                        for (acct, usage) in &stats.tokens_by_account {
                            badge(
                                ui,
                                &format!(
                                    "{acct}: {}",
                                    sessions::format_token_count(usage.effective_total())
                                ),
                                Color32::from_rgb(32, 38, 52),
                                Color32::from_rgb(185, 210, 245),
                            );
                        }
                    });
                }
            });

        ui.add_space(8.0);

        // Search & filters
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.session_query)
                    .desired_width(220.0)
                    .hint_text(t("ui.search_sessions")),
            );
            if !self.session_query.is_empty() && ui.button("×").clicked() {
                self.session_query.clear();
            }

            let tool_text = self
                .session_tool_filter
                .map(|t| t.display_name())
                .unwrap_or(t("ui.all_tools"));
            egui::ComboBox::from_id_salt("session_tool_filter")
                .selected_text(tool_text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.session_tool_filter, None, t("ui.all_tools"));
                    for pid in ALL_PROVIDERS {
                        ui.selectable_value(
                            &mut self.session_tool_filter,
                            Some(pid),
                            pid.display_name(),
                        );
                    }
                });

            let status_text = self
                .session_status_filter
                .map(|s| s.label())
                .unwrap_or(t("ui.all_statuses"));
            egui::ComboBox::from_id_salt("session_status_filter")
                .selected_text(status_text)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.session_status_filter,
                        None,
                        t("ui.all_statuses"),
                    );
                    for st in [
                        SessionStatus::Running,
                        SessionStatus::Idle,
                        SessionStatus::Finished,
                    ] {
                        ui.selectable_value(&mut self.session_status_filter, Some(st), st.label());
                    }
                });
        });

        ui.add_space(8.0);

        let filtered: Vec<SessionSummary> = sessions::filter_sessions(
            &all_sessions,
            &self.session_query,
            self.session_tool_filter,
            self.session_status_filter,
        )
        .into_iter()
        .cloned()
        .collect();

        let selected_summary = selected_key.as_ref().and_then(|(tool, id)| {
            all_sessions
                .iter()
                .find(|s| s.tool == *tool && s.id == *id)
                .cloned()
        });

        let mut next_selected: Option<(ProviderId, String)> = None;
        let avail = ui.available_size();
        let left_width = (avail.x * 0.40).min(335.0);
        let pane_height = avail.y.max(220.0);

        ui.horizontal_top(|ui| {
            // Left column: session list
            ui.allocate_ui_with_layout(
                Vec2::new(left_width, pane_height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("session_list_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if filtered.is_empty() {
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(24, 27, 34))
                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 58)))
                                    .corner_radius(8.0)
                                    .inner_margin(egui::Margin::same(16))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.label(
                                            RichText::new(t("ui.no_sessions"))
                                                .size(12.5)
                                                .color(Color32::from_rgb(160, 168, 184)),
                                        );
                                    });
                                return;
                            }

                            for s in &filtered {
                                let is_selected = selected_key
                                    .as_ref()
                                    .is_some_and(|(t, id)| *t == s.tool && *id == s.id);
                                let bg = if is_selected {
                                    branding::SELECTED
                                } else {
                                    Color32::from_rgb(24, 27, 35)
                                };
                                let border = if is_selected {
                                    Stroke::new(1.5_f32, branding::VIOLET)
                                } else {
                                    Stroke::new(1.0_f32, Color32::from_rgb(43, 48, 60))
                                };

                                let resp = egui::Frame::NONE
                                    .fill(bg)
                                    .stroke(border)
                                    .corner_radius(7.0)
                                    .inner_margin(egui::Margin::same(9))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            badge(
                                                ui,
                                                s.tool.display_name(),
                                                Color32::from_rgb(38, 48, 70),
                                                Color32::from_rgb(172, 206, 255),
                                            );
                                            let (st_fill, st_fg) = status_badge_colors(s.status);
                                            badge(ui, s.status.label(), st_fill, st_fg);
                                            if s.tokens.effective_total() > 0 {
                                                ui.label(
                                                    RichText::new(tr!("ui.tokens_short", count = sessions::format_token_count(
                                                            s.tokens.effective_total()
                                                        )))
                                                    .size(11.0)
                                                    .color(Color32::from_rgb(145, 165, 195)),
                                                );
                                            }
                                        });

                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&s.title)
                                                    .size(13.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .wrap(),
                                        );

                                        let proj_text = s
                                            .project_dir
                                            .as_deref()
                                            .and_then(|p| Path::new(p).file_name().and_then(|n| n.to_str()))
                                            .or(s.project_dir.as_deref())
                                            .unwrap_or(t("ui.unknown_folder"));
                                        let proj_lbl = ui.add(
                                            egui::Label::new(
                                                RichText::new(tr!("ui.project", proj_text = proj_text))
                                                    .size(11.5)
                                                    .color(Color32::from_rgb(172, 182, 198)),
                                            )
                                            .truncate(),
                                        );
                                        if let Some(full) = s.project_dir.as_deref() {
                                            proj_lbl.on_hover_text(full);
                                        }

                                        let last_str = s
                                            .last_activity
                                            .map(format_local_short)
                                            .unwrap_or_else(|| "?".to_owned());
                                        let acct_str =
                                            s.account_label.as_deref().unwrap_or(t("ui.unlinked"));
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!("{last_str} · {acct_str}"))
                                                    .size(11.0)
                                                    .color(Color32::from_rgb(132, 144, 164)),
                                            )
                                            .wrap(),
                                        );

                                        if s.partial_only {
                                            ui.add_space(2.0);
                                            ui.label(
                                                RichText::new(t("ui.agy_limited"))
                                                    .size(10.5)
                                                    .color(Color32::from_rgb(240, 190, 85)),
                                            );
                                        }
                                    })
                                    .response
                                    .interact(egui::Sense::click());

                                if resp.clicked() {
                                    next_selected = Some((s.tool, s.id.clone()));
                                }
                                ui.add_space(6.0);
                            }
                        });
                },
            );

            ui.add_space(10.0);

            // Right column: session details + timeline
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), pane_height),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    let Some(summary) = selected_summary else {
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(22, 25, 32))
                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 58)))
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::same(24))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(
                                            t("ui.select_session"),
                                        )
                                        .size(13.5)
                                        .color(Color32::from_rgb(162, 172, 190)),
                                    );
                                });
                            });
                        return;
                    };

                    // Detail header
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(23, 27, 35))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(44, 50, 62)))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                badge(
                                    ui,
                                    summary.tool.display_name(),
                                    Color32::from_rgb(38, 48, 70),
                                    Color32::from_rgb(172, 206, 255),
                                );
                                let (st_fill, st_fg) = status_badge_colors(summary.status);
                                badge(ui, summary.status.label(), st_fill, st_fg);
                                if let Some(model) = summary.model.as_deref() {
                                    badge(
                                        ui,
                                        model,
                                        Color32::from_rgb(38, 42, 54),
                                        Color32::from_rgb(190, 200, 218),
                                    );
                                }
                                if let Some(acct) = summary.account_label.as_deref() {
                                    badge(
                                        ui,
                                        acct,
                                        Color32::from_rgb(32, 54, 48),
                                        Color32::from_rgb(155, 225, 190),
                                    );
                                }
                            });

                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(&summary.title)
                                    .size(14.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            );

                            let mut meta_parts = vec![tr!("ui.id", id = summary.id)];
                            if let Some(dir) = summary.project_dir.as_deref() {
                                meta_parts.push(tr!("ui.project_dir", dir = dir));
                            }
                            if summary.tokens.effective_total() > 0 {
                                meta_parts.push(tr!("ui.token_detail", total = summary.tokens.effective_total(), input = summary.tokens.input_tokens, output = summary.tokens.output_tokens));
                            }
                            ui.label(
                                RichText::new(meta_parts.join(" · "))
                                    .size(11.5)
                                    .color(Color32::from_rgb(150, 160, 178)),
                            );

                            if summary.tool == ProviderId::Agy && summary.partial_only {
                                ui.add_space(4.0);
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(54, 42, 22))
                                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(185, 140, 48)))
                                    .corner_radius(5.0)
                                    .inner_margin(egui::Margin::symmetric(8, 5))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.label(
                                            RichText::new(
                                                t("ui.agy_transcript"),
                                            )
                                            .size(11.5)
                                            .color(Color32::from_rgb(248, 220, 145)),
                                        );
                                    });
                            }

                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                let has_dir = summary
                                    .project_dir
                                    .as_deref()
                                    .is_some_and(|d| Path::new(d).exists());
                                if ui
                                    .add_enabled(has_dir, egui::Button::new(t("ui.open_folder")))
                                    .clicked()
                                {
                                    if let Some(dir) = summary.project_dir.as_deref() {
                                        if let Err(err) = Command::new("explorer.exe").arg(dir).spawn() {
                                            self.core.lock().unwrap().set_notice(
                                                NoticeKind::Error,
                                                tr!("ui.open_failed", err = err),
                                            );
                                        }
                                    }
                                }

                                let resume_cmd = sessions::resume_command(summary.tool, &summary.id);
                                let resume_btn = ui.add_enabled(
                                    resume_cmd.is_some(),
                                    egui::Button::new(t("ui.copy_resume")),
                                );
                                if resume_btn.clicked() {
                                    if let Some(cmd) = resume_cmd {
                                        ctx.copy_text(cmd.clone());
                                        self.core.lock().unwrap().set_notice(
                                            NoticeKind::Success,
                                            tr!("ui.copied_command", cmd = cmd),
                                        );
                                    }
                                } else if summary.tool == ProviderId::Agy {
                                    resume_btn.on_hover_text(t("ui.no_resume"));
                                }

                                if ui.button(t("ui.export_markdown")).clicked() {
                                    let default_name = format!(
                                        "{}-{}.md",
                                        summary.tool.slug(),
                                        summary.id.chars().take(12).collect::<String>()
                                    );
                                    let owner = self.main_hwnd.load(Ordering::SeqCst);
                                    if let Some(path) =
                                        sessions::pick_markdown_export_path(owner, &default_name)
                                    {
                                        let md = sessions::export_session_markdown(
                                            &summary,
                                            &selected_events,
                                        );
                                        let mut core = self.core.lock().unwrap();
                                        match fsutil::atomic_write(&path, md.as_bytes()) {
                                            Ok(()) => core.set_notice(
                                                NoticeKind::Success,
                                                tr!("ui.exported_markdown", path = path.display()),
                                            ),
                                            Err(err) => core.set_notice(
                                                NoticeKind::Error,
                                                tr!("ui.export_failed", err = format!("{err:#}")),
                                            ),
                                        }
                                    }
                                }

                                let scroll_label = if self.session_auto_scroll {
                                    t("ui.pause_scroll")
                                } else {
                                    t("ui.resume_scroll")
                                };
                                if ui.button(scroll_label).clicked() {
                                    self.session_auto_scroll = !self.session_auto_scroll;
                                }
                            });
                        });

                    if selected_truncated {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(t("ui.large_log"))
                                .size(11.0)
                                .color(Color32::from_rgb(150, 165, 190)),
                        );
                    }
                    if let Some(err) = event_error.as_deref() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(tr!("ui.log_error", err = err))
                                .size(11.5)
                                .color(Color32::from_rgb(245, 130, 130)),
                        );
                    }

                    ui.add_space(6.0);
                    let stick_bottom =
                        self.session_auto_scroll && summary.status == SessionStatus::Running;
                    egui::ScrollArea::vertical()
                        .id_salt(("session_timeline_scroll", summary.tool, &summary.id))
                        .stick_to_bottom(stick_bottom)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if selected_events.is_empty() {
                                ui.label(
                                    RichText::new(t("ui.no_events"))
                                        .size(12.5)
                                        .color(Color32::from_rgb(135, 145, 162)),
                                );
                                return;
                            }
                            for (idx, ev) in selected_events.iter().enumerate() {
                                render_session_timeline_event(ui, idx, ev);
                                ui.add_space(5.0);
                            }
                        });
                },
            );
        });

        if let Some(key) = next_selected {
            let _ = self.sessions_tx.send(SessionWorkerCmd::Select(Some(key)));
        }
    }

    fn render_language(&mut self, ui: &mut egui::Ui) {
        let mut choice = self.core.lock().unwrap().settings.language;
        let original = choice;
        ui.horizontal_wrapped(|ui| {
            ui.strong(t("app.language"));
            ui.radio_value(&mut choice, Language::Auto, t("app.auto"));
            ui.radio_value(&mut choice, Language::En, t("app.english"));
            ui.radio_value(&mut choice, Language::Vi, t("app.vietnamese"));
        });
        if original == choice { return; }
        let mut core = self.core.lock().unwrap();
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
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Title(t("main.title").into()));
        ui.ctx().request_repaint();
    }

    fn render_settings_panel(&mut self, ui: &mut egui::Ui) {
        self.render_language(ui);
        let (mut settings, schedule_snapshot, loading_count) = {
            let core = self.core.lock().unwrap();
            (
                core.settings.clone(),
                core.scheduler.clone(),
                core.quota_loading.len(),
            )
        };
        let original = settings.clone();
        let prev_startup = settings.launch_on_startup;

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t("ui.settings")).size(22.0).strong().color(Color32::WHITE));
            if ui
                .add_enabled(loading_count == 0, egui::Button::new(t("ui.check_now")))
                .clicked()
            {
                let _ = self.cmd_tx.send(ControllerCmd::CheckQuotaNow);
            }
        });
        ui.add_space(10.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            stats::editor(ui, &mut settings.prices);
            ui.separator();
            ui.strong(t("ui.remember"));
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut settings.switch_policy, Policy::Ask, t("ui.ask"));
                ui.radio_value(&mut settings.switch_policy, Policy::Close, t("ui.close_all"));
                ui.radio_value(&mut settings.switch_policy, Policy::Now, t("ui.switch_now"));
            });
            ui.small(t("ui.tray_policy"));
            ui.separator();
            // Section 1: Quota schedule & alerts (V2-3)
            egui::Frame::NONE
                .fill(Color32::from_rgb(25, 28, 36))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 50, 62)))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new(t("ui.quota_settings"))
                            .size(15.5)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.add_space(8.0);

                    ui.label(t("ui.claude_refresh"));
                    ui.horizontal_wrapped(|ui| {
                        for (mode, key) in [
                            (ClaudeRefreshMode::OfficialOnly, "ui.official_only"),
                            (ClaudeRefreshMode::OfficialThenApp, "ui.official_then_app"),
                            (ClaudeRefreshMode::Off, "ui.refresh_off"),
                        ] {
                            ui.radio_value(&mut settings.claude_refresh_mode, mode, t(key));
                        }
                    });
                    ui.weak(t("ui.refresh_note"));
                    if ui.button(t("main.backup")).clicked() {
                        self.open_backup_folder();
                    }
                    ui.add_space(6.0);
                    ui.checkbox(&mut settings.auto_check_quota, t("ui.auto_check"));
                    ui.add_space(6.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("ui.interval"));
                        for mins in ALLOWED_INTERVALS {
                            if ui
                                .selectable_label(
                                    settings.quota_interval_minutes == mins,
                                    tr!("ui.minutes", mins = mins),
                                )
                                .clicked()
                            {
                                settings.quota_interval_minutes = mins;
                            }
                        }
                    });
                    ui.add_space(6.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(t("ui.scope"));
                        ui.radio_value(
                            &mut settings.quota_check_scope,
                            QuotaCheckScope::ActiveOnly,
                            t("ui.active_only"),
                        );
                        ui.radio_value(
                            &mut settings.quota_check_scope,
                            QuotaCheckScope::AllOAuth,
                            t("ui.all_oauth"),
                        );
                    });
                    ui.add_space(6.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut settings.low_quota_alert_enabled, t("ui.low_quota"));
                        let mut threshold = i32::from(settings.low_quota_threshold_percent);
                        let drag = egui::DragValue::new(&mut threshold)
                            .range(1..=95)
                            .suffix("%");
                        if ui.add_enabled(settings.low_quota_alert_enabled, drag).changed() {
                            settings.low_quota_threshold_percent = threshold.clamp(1, 95) as u8;
                        }
                    });

                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            t("ui.safety"),
                        )
                        .size(11.5)
                        .color(Color32::from_rgb(142, 150, 166)),
                    );

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(t("ui.scheduler"))
                            .size(12.5)
                            .strong()
                            .color(Color32::from_rgb(195, 205, 220)),
                    );
                    let now = Utc::now();
                    for pid in ALL_PROVIDERS {
                        let summary = match schedule_snapshot.providers.get(&pid) {
                            None => t("ui.not_run").to_owned(),
                            Some(st) if st.rate_limited_until.is_some_and(|u| u > now) => {
                                let until = st.rate_limited_until.unwrap();
                                tr!("ui.paused", time = until.with_timezone(&Local).format("%H:%M"))
                            }
                            Some(st) if st.consecutive_errors > 0 => {
                                let next = st
                                    .next_allowed_at
                                    .map(|u| u.with_timezone(&Local).format("%H:%M").to_string())
                                    .unwrap_or_else(|| "?".into());
                                tr!("ui.backoff", errors = st.consecutive_errors, time = next)
                            }
                            Some(st) => {
                                let last = st
                                    .last_attempt_at
                                    .map(|u| u.with_timezone(&Local).format("%H:%M").to_string())
                                    .unwrap_or_else(|| t("ui.not_run").into());
                                tr!("ui.last_check", last = last)
                            }
                        };
                        ui.label(
                            RichText::new(format!("• {}: {summary}", pid.display_name()))
                                .size(12.0)
                                .color(Color32::from_rgb(168, 178, 195)),
                        );
                    }
                });

            ui.add_space(12.0);

            // Section 2: System tray & Windows startup (V2-5)
            egui::Frame::NONE
                .fill(Color32::from_rgb(25, 28, 36))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 50, 62)))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new(t("ui.tray_settings"))
                            .size(15.5)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.add_space(8.0);

                    ui.checkbox(
                        &mut settings.minimize_to_tray_on_close,
                        t("ui.minimize"),
                    );
                    ui.add_space(4.0);
                    ui.checkbox(
                        &mut settings.start_minimized_to_tray,
                        t("ui.minimized"),
                    );
                    ui.add_space(4.0);
                    ui.checkbox(&mut settings.launch_on_startup, t("ui.startup"));
                    ui.add_space(4.0);
                    ui.checkbox(
                        &mut settings.session_notifications_enabled,
                        t("ui.notify"),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            t("ui.tray_hint"),
                        )
                        .size(11.5)
                        .color(Color32::from_rgb(142, 150, 166)),
                    );
                });

            ui.add_space(12.0);

            // Section 3: Encrypted Export / Import (V2-6)
            egui::Frame::NONE
                .fill(Color32::from_rgb(25, 28, 36))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 50, 62)))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(
                        RichText::new(t("ui.vault_title"))
                            .size(15.5)
                            .strong()
                            .color(Color32::WHITE),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            t("ui.vault_hint"),
                        )
                        .size(12.0)
                        .color(Color32::from_rgb(162, 172, 188)),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(t("ui.export_action")).clicked() {
                            let default_path = vault_crypto::pick_export_file_path(
                                self.main_hwnd.load(Ordering::SeqCst),
                            )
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
                        if ui.button(t("ui.import_action")).clicked() {
                            let default_path = vault_crypto::pick_import_file_path(
                                self.main_hwnd.load(Ordering::SeqCst),
                            )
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
                    });
                });
        });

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
                    .fill(Color32::from_rgb(17, 19, 25))
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 46, 56)))
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr!("ui.log_title", count = entries.len()))
                            .size(12.5)
                            .strong()
                            .color(Color32::from_rgb(205, 214, 228)),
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
                                    .color(Color32::from_rgb(125, 134, 150)),
                            );
                        } else {
                            for entry in &entries {
                                let ts = entry.timestamp.with_timezone(&Local).format("%H:%M:%S");
                                let color = match entry.level {
                                    LogLevel::Info => Color32::from_rgb(185, 196, 214),
                                    LogLevel::Success => Color32::from_rgb(125, 220, 165),
                                    LogLevel::Warn => Color32::from_rgb(245, 200, 95),
                                    LogLevel::Error => Color32::from_rgb(245, 130, 130),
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
                    egui::Window::new(t("ui.add_endpoint"))
                        .collapsible(false)
                        .vscroll(true)
                        .max_height(ctx.screen_rect().height() - 80.0)
                        .default_width(380.0)
                        .min_width(260.0)
                        .show(ctx, |ui| {
                            ui.label(t("ui.name"));
                            ui.text_edit_singleline(name);
                            ui.label(t("ui.base_url"));
                            ui.text_edit_singleline(base_url);
                            ui.label(t("ui.api_key"));
                            ui.add(egui::TextEdit::singleline(key).password(true));
                            ui.label(t("ui.model"));
                            ui.text_edit_singleline(model);
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(t("ui.save")).clicked() {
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
                    dialog(ctx, t("ui.confirm_delete"), 340.0)
                        .show(ctx, |ui| {
                            ui.label(tr!("ui.delete_prompt", name = name));
                            ui.add_space(10.0);
                            ui.horizontal_wrapped(|ui| {
                                let del_btn = egui::Button::new(
                                    RichText::new(t("ui.delete_profile")).color(Color32::WHITE).strong(),
                                )
                                .fill(Color32::from_rgb(185, 55, 55));
                                if ui.add(del_btn).clicked() {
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
                        ui.label(tr!("ui.live_count", count = request.running().count()));
                        egui::ScrollArea::vertical().max_height(155.0).show(ui, |ui| {
                            for p in &request.processes {
                                let running = request.running().any(|s| s.pid == Some(p.pid));
                                let status = if running { t("ui.yes") } else if request.running().any(|s| s.pid.is_none()) {
                                    t("ui.unknown_pid")
                                } else { t("ui.no") };
                                ui.label(tr!("ui.process", name = p.name, pid = p.pid, status = status, suffix = if !p.stoppable { t("ui.unverified") } else { "" }));
                                for session in request.sessions.iter().filter(|s| s.pid == Some(p.pid)) {
                                    if let Some(dir) = &session.project_dir { ui.small(dir); }
                                }
                            }
                            for s in request.running().filter(|s| s.pid.is_none()) {
                                if let Some(dir) = &s.project_dir { ui.small(tr!("ui.running_dir", dir = dir)); }
                            }
                        });
                        ui.separator();
                        if confirm {
                            ui.colored_label(Color32::YELLOW, t("ui.close_warning"));
                        } else if !request.can_close() {
                            ui.label(t("ui.verify_failed"));
                        }
                        let cancel = ui.button(t("ui.cancel"));
                        if ui.memory(|m| m.focused().is_none()) { cancel.request_focus(); }
                        if cancel.clicked() { choice = Some(Choice::default()); }
                        let close_text = if confirm { t("ui.confirm_switch") } else { t("ui.close_switch") };
                        if ui.add_enabled(request.can_close(), egui::Button::new(close_text)).clicked() {
                            choice = Some(Choice::Close);
                        }
                        if !confirm && ui.button(t("ui.manual_switch")).clicked() {
                            choice = Some(Choice::Now);
                        }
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
                            let is_running =
                                matches!(login_snapshot.as_ref(), Some(LoginState::Running { .. }));

                            match provider {
                                ProviderId::Codex => {
                                    ui.label(
                                        t("ui.codex_hint"),
                                    );
                                    ui.add_space(8.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .add_enabled(
                                                !is_running,
                                                egui::Button::new(t("ui.browser_login")),
                                            )
                                            .clicked()
                                        {
                                            action_start_login =
                                                Some((ProviderId::Codex, LoginMode::CodexBrowser));
                                        }
                                        if ui
                                            .add_enabled(
                                                !is_running,
                                                egui::Button::new(t("ui.device_login")),
                                            )
                                            .clicked()
                                        {
                                            action_start_login =
                                                Some((ProviderId::Codex, LoginMode::CodexDeviceAuth));
                                        }
                                    });
                                }
                                ProviderId::Claude => {
                                    ui.label(
                                        t("ui.claude_hint"),
                                    );
                                    ui.add_space(8.0);
                                    if ui
                                        .add_enabled(
                                            !is_running,
                                            egui::Button::new(t("ui.claude_login")),
                                        )
                                        .clicked()
                                    {
                                        action_start_login =
                                            Some((ProviderId::Claude, LoginMode::ClaudeAuthLogin));
                                    }
                                }
                                ProviderId::Agy => {
                                    ui.label(
                                        t("ui.agy_hint"),
                                    );
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(
                                            t("ui.agy_steps"),
                                        )
                                        .color(Color32::from_rgb(175, 200, 235)),
                                    );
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
                                        ui.label(
                                            RichText::new(format!(
                                                "{phase} ({}:{:02} / 10:00)",
                                                elapsed / 60,
                                                elapsed % 60
                                            ))
                                            .color(Color32::from_rgb(155, 205, 255)),
                                        );
                                        if device_auth.url.is_some() || device_auth.code.is_some() {
                                            ui.add_space(6.0);
                                            egui::Frame::NONE
                                                .fill(Color32::from_rgb(28, 36, 52))
                                                .stroke(Stroke::new(1.0_f32, branding::VIOLET))
                                                .corner_radius(6.0)
                                                .inner_margin(egui::Margin::same(8))
                                                .show(ui, |ui| {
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
                                                                    .color(Color32::WHITE),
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
                                                                .color(Color32::from_rgb(175, 185, 202)),
                                                        );
                                                    }
                                                });
                                        }
                                    }
                                    LoginState::Succeeded { .. } => {
                                        ui.label(
                                            RichText::new(t("ui.sign_success"))
                                                .color(Color32::from_rgb(125, 232, 170)),
                                        );
                                    }
                                    LoginState::Cancelled => {
                                        ui.label(
                                            RichText::new(t("ui.sign_cancelled"))
                                                .color(Color32::from_rgb(235, 195, 95)),
                                        );
                                    }
                                    LoginState::Failed(err) => {
                                        ui.label(
                                            RichText::new(tr!("ui.error", err = err))
                                                .color(Color32::from_rgb(245, 130, 130)),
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
                                        .hint_text(r"C:\...\aiswitching-vault.aiswitch"),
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
                                        .color(Color32::from_rgb(245, 130, 130)),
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
                                        .hint_text(r"C:\...\aiswitching-vault.aiswitch"),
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
                                        .color(Color32::from_rgb(245, 130, 130)),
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
    loop {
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
                        guard.vault.active(pid).and_then(|id| {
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
                            "AISwitching",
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

fn trigger_all_quota_check(
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    ctx: &egui::Context,
) {
    let targets: Vec<Profile> = {
        let mut guard = core.lock().unwrap();
        let profiles = guard.vault.profiles().to_vec();
        let active = guard.active_map();
        let live_agy = guard.live_agy_profile_id();
        let scope = guard.settings.quota_check_scope;

        let mut list = Vec::new();
        for pid in ALL_PROVIDERS {
            let ids = scheduler::select_profiles_for_scheduled_check(
                &profiles, &active, pid, scope, live_agy,
            );
            for id in ids {
                if let Some(p) = profiles.iter().find(|p| p.id == id) {
                    list.push(p.clone());
                }
            }
        }
        if list.is_empty() {
            guard.set_notice(
                NoticeKind::Info,
                t("main.no_oauth"),
            );
        }
        list
    };
    ctx.request_repaint();
    for profile in targets {
        spawn_quota_fetch(
            Arc::clone(core),
            Arc::clone(tray),
            ctx.clone(),
            profile,
            false,
        );
    }
}

fn run_scheduled_tick(
    core: &Arc<Mutex<AppCore>>,
    tray: &Arc<Mutex<Option<TrayHandle>>>,
    ctx: &egui::Context,
) {
    let now = Utc::now();
    let (to_fetch, updated_model) = {
        let mut guard = core.lock().unwrap();
        if !guard.settings.auto_check_quota {
            return;
        }
        let settings = guard.settings.clone();
        let profiles = guard.vault.profiles().to_vec();
        let active = guard.active_map();
        let live_agy = guard.live_agy_profile_id();

        let mut to_fetch = Vec::new();
        let mut touched_state = false;

        for pid in ALL_PROVIDERS {
            if !guard.scheduler.is_provider_due(pid, &settings, now) {
                continue;
            }
            let candidate_ids = scheduler::select_profiles_for_scheduled_check(
                &profiles,
                &active,
                pid,
                settings.quota_check_scope,
                live_agy,
            );

            let mut eligible_for_provider = 0usize;
            for id in candidate_ids {
                if guard.quota_loading.contains(&id) {
                    continue;
                }
                let Ok(snap) = guard.vault.snapshot(id) else {
                    continue;
                };
                if !quota::is_snapshot_oauth(&snap) {
                    continue;
                }
                if quota::is_snapshot_token_expired(&snap, now)
                    && !(pid == ProviderId::Agy && live_agy == Some(id))
                    && !(pid == ProviderId::Claude && active.get(&pid) == Some(&id)
                        && settings.claude_refresh_mode != ClaudeRefreshMode::Off)
                {
                    guard.record_quota(
                        pid, id,
                        QuotaReport::now(QuotaState::Message(quota::expired_message().into())),
                    );
                    touched_state = true;
                    continue;
                }
                if let Some(profile) = profiles.iter().find(|p| p.id == id) {
                    eligible_for_provider += 1;
                    to_fetch.push(profile.clone());
                }
            }

            if eligible_for_provider == 0 {
                guard.scheduler.mark_skipped_cycle(pid, &settings, now);
                touched_state = true;
            }
        }

        let model = touched_state.then(|| guard.tray_model());
        (to_fetch, model)
    };

    if let Some(model) = updated_model {
        sync_tray_model(tray, model);
        ctx.request_repaint();
    }

    for profile in to_fetch {
        spawn_quota_fetch(
            Arc::clone(core),
            Arc::clone(tray),
            ctx.clone(),
            profile,
            true,
        );
    }
}

fn spawn_quota_fetch(
    core: Arc<Mutex<AppCore>>,
    tray: Arc<Mutex<Option<TrayHandle>>>,
    ctx: egui::Context,
    profile: Profile,
    is_scheduled: bool,
) {
    let (snapshot, is_live_agy) = {
        let mut guard = core.lock().unwrap();
        if guard.quota_loading.contains(&profile.id) || !guard.vault.profiles().iter().any(|p| p.id == profile.id && p.provider == profile.provider) {
            return;
        }
        let snapshot = match guard.vault.snapshot(profile.id) {
            Ok(snap) => snap,
            Err(_) => {
                guard.record_quota(
                    profile.provider, profile.id,
                    QuotaReport::now(QuotaState::Error(t("main.snapshot").into())),
                );
                let model = guard.tray_model();
                drop(guard);
                sync_tray_model(&tray, model);
                ctx.request_repaint();
                return;
            }
        };
        let is_live_agy =
            profile.provider == ProviderId::Agy && guard.is_live_agy_profile(profile.id);
        guard.quota_loading.insert(profile.id);
        (snapshot, is_live_agy)
    };
    ctx.request_repaint();

    std::thread::spawn(move || {
        let report = if matches!(snapshot, Snapshot::Claude { .. }) {
            match claude_for_quota(&core, profile.id, snapshot.clone()) {
                Ok(snapshot) => quota::fetch_for_snapshot(&snapshot, false, quota::agy::fetch_live),
                Err(reason) => QuotaReport::now(QuotaState::Warning(t(reason.key()).into())),
            }
        } else {
            quota::fetch_for_snapshot(&snapshot, is_live_agy, quota::agy::fetch_live)
        };
        let (alerts, model) = {
            let mut guard = core.lock().unwrap();
            guard.quota_loading.remove(&profile.id);
            // Deletion can race a background check. Do not resurrect its cache.
            if !guard.vault.profiles().iter().any(|p| p.id == profile.id && p.provider == profile.provider) {
                return;
            }
            if is_live_agy {
                if !guard.is_live_agy_profile(profile.id) {
                    ctx.request_repaint();
                    return;
                }
                let AppCore { vault, agy, .. } = &mut *guard;
                if vault.sync_login(agy, profile.id, &snapshot).is_err() {
                    guard.log(LogLevel::Warn, t("quota.sync_failed"));
                }
            }
            guard.record_quota(profile.provider, profile.id, report.clone());
            if is_scheduled || matches!(report.state, QuotaState::RateLimited(_)) {
                let settings = guard.settings.clone();
                guard
                    .scheduler
                    .record_outcome(profile.provider, &report.state, &settings, Utc::now());
            }
            let settings = guard.settings.clone();
            let alerts = guard
                .scheduler
                .evaluate_low_quota_alerts(&profile, &report, &settings);
            match &report.state {
                QuotaState::Warning(msg) | QuotaState::RateLimited(msg) => {
                    guard.log(
                        LogLevel::Warn,
                        &tr!("main.quota_log", tool=profile.provider.display_name(), name=profile.name, message=msg),
                    );
                }
                QuotaState::Error(err) => {
                    guard.log(
                        LogLevel::Error,
                        &tr!("main.quota_error", tool=profile.provider.display_name(), name=profile.name, error=err),
                    );
                }
                _ => {}
            }
            for alert in &alerts {
                let (_, body) = scheduler::format_low_quota_alert(alert);
                guard.log(LogLevel::Warn, &body);
            }
            let model = guard.tray_model();
            (alerts, model)
        };

        sync_tray_model(&tray, model);
        for alert in alerts {
            let (title, body) = scheduler::format_low_quota_alert(&alert);
            show_tray_balloon(&tray, &title, &body, true);
        }
        ctx.request_repaint();
    });
}

fn claude_for_quota(
    core: &Mutex<AppCore>,
    id: Uuid,
    snapshot: Snapshot,
) -> Result<Snapshot, claude_refresh::Failure> {
    use claude_refresh::{Failure, LiveStore};

    let (_refresh_lock, pending) = {
        let mut guard = core.lock().unwrap();
        let mode = guard.settings.claude_refresh_mode;
        if guard.vault.active(ProviderId::Claude) != Some(id) || mode == ClaudeRefreshMode::Off {
            return Ok(snapshot);
        }
        let AppCore { vault, claude, logs, claude_refresh_attempt, .. } = &mut *guard;
        // Claude documents auth status as a query, not a refresh command.
        // Prefer a Claude-renewed login, without writing the vault before an app exchange.
        let snapshot = vault.snapshot(id).map_err(|_| Failure::Local)?;
        let now = Utc::now();
        let live = if mode == ClaudeRefreshMode::OfficialThenApp {
            claude.capture_optional().map_err(|_| Failure::Local)?
        } else {
            None
        };
        if !live.as_ref().is_some_and(|live| claude_refresh::needs_refresh(live, now)) {
            return match vault.sync_login(claude, id, &snapshot) {
                Ok(live) => Ok(live),
                Err(_) => {
                    logs.push(LogLevel::Warn, t("quota.sync_failed"));
                    Ok(snapshot)
                }
            };
        }
        let refresh_lock = instance::SingleInstance::acquire(claude_refresh::MUTEX_NAME)
            .map_err(|_| Failure::Local)?.ok_or(Failure::Busy)?;
        let mut store = LiveStore { vault, claude, logs, id };
        let Some(pending) = claude_refresh::begin(&mut store, snapshot.clone(), now, Instant::now(), claude_refresh_attempt)?
            else { return Ok(snapshot) };
        store.logs.push(LogLevel::Info, t("quota.claude_refresh.sending"));
        (refresh_lock, pending)
    };
    let response = claude_refresh::send(&claude_refresh::Http, &pending)?;
    let mut guard = core.lock().unwrap();
    let AppCore { vault, claude, logs, .. } = &mut *guard;
    claude_refresh::finish(&mut LiveStore { vault, claude, logs, id }, pending, response)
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
    ctx: egui::Context,
    cmd_rx: Receiver<SessionWorkerCmd>,
) {
    let mut monitor = SessionMonitor::default();
    refresh_session_worker_once(&scan_paths, &core, &tray, &state, &mut monitor, &ctx);

    loop {
        match cmd_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(SessionWorkerCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(SessionWorkerCmd::RefreshNow) | Err(mpsc::RecvTimeoutError::Timeout) => {
                refresh_session_worker_once(&scan_paths, &core, &tray, &state, &mut monitor, &ctx);
            }
            Ok(SessionWorkerCmd::Select(key)) => {
                let target = {
                    let mut st = state.lock().unwrap();
                    if st.selected_key != key {
                        st.selected_key = key.clone();
                        st.selected_loaded_sig = None;
                        st.selected_events.clear();
                        st.selected_truncated = false;
                        st.event_error = None;
                    }
                    key.and_then(|(t, id)| {
                        st.sessions
                            .iter()
                            .find(|s| s.tool == t && s.id == id)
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
    monitor: &mut SessionMonitor,
    ctx: &egui::Context,
) {
    let now = Utc::now();
    let procs = sessions::process::scan_processes();

    let (history, profiles, notif_enabled) = {
        let mut guard = core.lock().unwrap();
        for pid in ALL_PROVIDERS {
            guard.running_procs.insert(pid, procs.labels_for(pid));
        }
        (
            guard.vault.switch_history().to_vec(),
            guard.vault.profiles().to_vec(),
            guard.settings.session_notifications_enabled,
        )
    };

    let scanned = sessions::scan_all_sessions(scan_paths, &procs, &history, &profiles, now);
    let stats = sessions::compute_stats(&scanned);
    let alerts = monitor.update(&scanned, now);

    if !alerts.is_empty() {
        let mut alert_messages = Vec::new();
        {
            let mut guard = core.lock().unwrap();
            for alert in &alerts {
                let (title, body, is_warn) = sessions::format_session_alert(alert);
                let level = if is_warn { LogLevel::Warn } else { LogLevel::Info };
                guard.log(level, &format!("{title}: {body}"));
                alert_messages.push((title, body, is_warn));
            }
        }
        if notif_enabled {
            for (title, body, is_warn) in alert_messages {
                show_tray_balloon(tray, &title, &body, is_warn);
            }
        }
    }

    let reload_target = {
        let mut st = state.lock().unwrap();
        st.sessions = scanned;
        st.stats = stats;
        st.last_refreshed = Some(now);

        if let Some((t, id)) = st.selected_key.clone() {
            if let Some(summary) = st.sessions.iter().find(|s| s.tool == t && s.id == id).cloned() {
                let sig = (summary.log_path.clone(), summary.file_size, summary.last_activity);
                if st.selected_loaded_sig.as_ref() != Some(&sig) {
                    Some(summary)
                } else {
                    None
                }
            } else {
                st.selected_events.clear();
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
            if st.selected_key.as_ref() == Some(&(summary.tool, summary.id.clone())) {
                st.selected_events = events;
                st.selected_truncated = truncated;
                st.selected_loaded_sig = Some(sig);
                st.event_error = None;
            }
        }
        Err(err) => {
            let mut st = state.lock().unwrap();
            if st.selected_key.as_ref() == Some(&(summary.tool, summary.id.clone())) {
                st.event_error = Some(format!("{err:#}"));
            }
        }
    }
}

fn status_badge_colors(status: SessionStatus) -> (Color32, Color32) {
    match status {
        SessionStatus::Running => (Color32::from_rgb(28, 68, 48), Color32::from_rgb(125, 232, 170)),
        SessionStatus::Idle => (Color32::from_rgb(66, 56, 26), Color32::from_rgb(245, 205, 100)),
        SessionStatus::Finished => (Color32::from_rgb(38, 43, 54), Color32::from_rgb(175, 184, 200)),
    }
}

fn render_session_timeline_event(ui: &mut egui::Ui, idx: usize, ev: &SessionEvent) {
    let (bg, border, title_color) = match ev.kind {
        EventKind::User => (
            Color32::from_rgb(24, 34, 52),
            Color32::from_rgb(56, 100, 175),
            Color32::from_rgb(145, 195, 255),
        ),
        EventKind::Assistant => (
            Color32::from_rgb(22, 36, 30),
            Color32::from_rgb(54, 128, 88),
            Color32::from_rgb(138, 228, 178),
        ),
        EventKind::Thinking => (
            Color32::from_rgb(32, 26, 46),
            Color32::from_rgb(104, 78, 165),
            Color32::from_rgb(192, 165, 248),
        ),
        EventKind::ToolCall => (
            Color32::from_rgb(40, 33, 22),
            Color32::from_rgb(146, 108, 44),
            Color32::from_rgb(242, 198, 112),
        ),
        EventKind::ToolResult => (
            Color32::from_rgb(20, 34, 38),
            Color32::from_rgb(48, 112, 124),
            Color32::from_rgb(138, 212, 225),
        ),
        EventKind::System => (
            Color32::from_rgb(26, 29, 36),
            Color32::from_rgb(64, 70, 84),
            Color32::from_rgb(176, 184, 200),
        ),
    };

    let ts = ev
        .time
        .map(|t| t.with_timezone(&Local).format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "--:--:--".to_owned());
    let header_title = match ev.tool_name.as_deref() {
        Some(tool) => format!("[{ts}] {} · {tool}", ev.kind.label()),
        None => format!("[{ts}] {}", ev.kind.label()),
    };

    egui::Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if matches!(ev.kind, EventKind::Thinking | EventKind::ToolResult) {
                egui::CollapsingHeader::new(
                    RichText::new(header_title).size(12.0).strong().color(title_color),
                )
                .id_salt(("session_ev", idx))
                .default_open(false)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&ev.text)
                                .size(12.0)
                                .color(Color32::from_rgb(212, 220, 232)),
                        )
                        .wrap(),
                    );
                });
            } else {
                ui.label(RichText::new(header_title).size(12.0).strong().color(title_color));
                if !ev.text.is_empty() {
                    ui.add_space(3.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(&ev.text)
                                .size(12.0)
                                .color(Color32::from_rgb(220, 226, 236)),
                        )
                        .wrap(),
                    );
                }
            }
        });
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
        "AISwitching".to_owned(),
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
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .min_width(width)
        .default_width(width)
        .vscroll(true)
        .max_height(ctx.screen_rect().height() - 80.0)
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
                "ANTHROPIC_AUTH_TOKEN": key,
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
        assert_eq!(title, "AISwitching");
        assert!(body.contains("Codex"));
        assert!(body.contains("work@example.com"));
    }
}

fn quota_color(state: &QuotaState, active: bool) -> Color32 {
    match severity(state, active) {
        Severity::Reminder => Color32::from_rgb(165, 175, 190),
        Severity::Warning => Color32::from_rgb(235, 195, 95),
        Severity::Error => Color32::LIGHT_RED,
    }
}

fn render_cached_error(ui: &mut egui::Ui, entry: &quota::cache::Entry, pid: ProviderId, active: bool) {
    if let (Some(error), Some(label)) = (&entry.error, entry.error_label(pid, active)) {
        ui.colored_label(quota_color(&error.state, active), label);
    }
}

fn render_quota_report(ui: &mut egui::Ui, entry: &quota::cache::Entry, pid: ProviderId, active: bool) {
    let checked = entry.age(Utc::now());
    let report = &entry.report;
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
                    ui.horizontal_wrapped(|ui| {
                        let title = match plan {
                            Some(p) => tr!("main.plan", plan=p),
                            None => t("main.quota").to_owned(),
                        };
                        ui.label(
                            RichText::new(title)
                                .size(12.0)
                                .strong()
                                .color(Color32::from_rgb(200, 208, 224)),
                        );
                        if *limit_reached {
                            badge(
                                ui,
                                t("main.limit"),
                                Color32::from_rgb(95, 32, 32),
                                Color32::from_rgb(255, 165, 165),
                            );
                        }
                        ui.label(
                            RichText::new(checked)
                                .size(11.0)
                                .color(Color32::from_rgb(125, 134, 150)),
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
                        ui.colored_label(quota_color(state, active), message(state, pid, active));
                        ui.weak(checked);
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
            .map(|dt| tr!("main.reset", time=format_local_short(dt)))
            .unwrap_or_default();
        let disabled_tag = if window.disabled { t("main.disabled") } else { "" };
        ui.label(
            RichText::new(format!("{}{disabled_tag}", i18n::relocalize(&window.label)))
                .size(12.0)
                .color(Color32::from_rgb(198, 206, 220)),
        );
        ui.label(
            RichText::new(tr!("main.remaining", percent=format!("{pct:.0}"), reset=reset_text))
                .size(11.5)
                .color(Color32::from_rgb(165, 175, 192)),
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
    let mut visuals = egui::Visuals::dark();
    visuals.selection.bg_fill = branding::PRIMARY;
    visuals.selection.stroke.color = Color32::WHITE;
    visuals.hyperlink_color = branding::CYAN;
    ctx.set_visuals(visuals);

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
