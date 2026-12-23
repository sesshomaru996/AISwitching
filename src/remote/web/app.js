(function () {
  'use strict';
  const { t: tr, labels, node, formatNumber, formatDecimal } = window.RemoteUI;

  const REFRESH_INTERVAL_MS = 5000;
  const THINKING_CLAMP_CHARS = 600;
  const SCROLL_BOTTOM_THRESHOLD = 80;
  const TERMINAL_RUN_STATES = new Set(['done', 'failed', 'cancelled']);
  const ACTIVE_RUN_STATES = new Set(['queued', 'running']);

  const TOOL_LABELS = {
    claude: 'Claude',
    codex: 'Codex',
    agy: 'Antigravity',
  };

  const PROVIDER_ORDER = ['codex', 'claude', 'agy'];

  const PROVIDER_NAMES = {
    codex: 'Codex',
    claude: 'Claude Code',
    agy: 'Antigravity',
  };

  const VALID_PAGES = new Set(['quota', 'sessions', 'stats', 'settings']);

  const interruptedLabel = tr('Dừng giữa chừng', 'Stopped mid-turn');
  const STATUS_LABELS = {
    uncertain: tr('Không rõ', 'Unclear'),
    running: tr('Đang chạy', 'Running'),
    waiting: tr('Chờ phản hồi', 'Waiting'),
    completed: tr('Đã hoàn thành', 'Completed'),
    idle: tr('Rảnh', 'Idle'),
    error: tr('Lỗi', 'Error'),
    finished: tr('Đã kết thúc', 'Finished'),
  };

  const RUN_STATE_LABELS = {
    queued: tr('Đang xếp hàng', 'Queued'),
    running: tr('Đang chạy', 'Running'),
    done: tr('Hoàn tất', 'Complete'),
    failed: tr('Thất bại', 'Failed'),
    cancelled: tr('Đã dừng', 'Stopped'),
  };

  const state = {
    currentPage: 'quota',
    statusInfo: null,
    overview: null,
    overviewLoadedOnce: false,
    accountFilter: { provider: '', q: '' },
    quotaBusy: new Set(),
    switchModal: null, // { provider, profile, pending, conflictReason, forceAllowed, error }
    stats: null,
    settings: null,
    settingsDraft: null,
    settingsDirty: false,
    settingsSaving: false,
    sessions: [],
    filters: { tool: '', statuses: ['working'], q: '' },
    selectedKey: null, // { tool, scopedId }
    selectedSession: null,
    transcriptEtag: null,
    transcriptBlocks: [],
    transcriptTruncated: false,
    activeRun: null,
    pendingConflict: null, // { text, reason }
    newRun: null,
    newTool: 'claude',
    folderBrowser: { current: '', parent: null, folders: [], recent: [], allowedRoots: [] },
    uiExpanded: {
      tools: new Set(),
      thinkingOpen: new Map(),
      thinkingFull: new Set(),
    },
    authExpired: false,
    sessionsLoadedOnce: false,
  };

  let sessionEventSource = null;
  let sessionRetry;
  let runEventSource = null;
  let runWatch = 0;
  let refreshTimer = null;
  let newRunPollTimer = null;
  let quotaRefreshTimers = [];
  let transcriptReqSeq = 0;
  let searchDebounceTimer = null;
  let pullStartY = null;
  let pullTriggered = false;

  const $ = (id) => document.getElementById(id);

  const dom = {
    app: $('app'),
    globalAuthBanner: $('global-auth-banner'),
    navBadgeSessions: $('nav-badge-sessions'),
    statusPill: $('status-pill'),

    // Overview
    btnOverviewCheckAll: $('btn-overview-check-all'),
    btnOverviewRefresh: $('btn-quota-refresh'),
    overviewBanner: $('overview-banner'),
    overviewKpi: $('overview-kpi'),
    overviewProviders: $('overview-providers'),

    // Accounts
    accountSearch: $('account-search'),
    btnClearAccountSearch: $('btn-clear-account-search'),
    // Stats
    btnStatsRefresh: $('btn-stats-refresh'),
    statsBanner: $('stats-banner'),
    statsContent: $('stats-content'),

    // Settings
    btnSettingsRefresh: $('btn-settings-refresh'),
    btnSettingsSave: $('btn-settings-save'),
    btnSettingsReset: $('btn-settings-reset'),
    btnSettingsSubmit: $('btn-settings-submit'),
    settingsBanner: $('settings-banner'),
    settingsForm: $('settings-form'),
    settingsSections: $('settings-sections'),
    settingsActions: $('settings-actions'),

    // Confirm Switch Modal
    modalConfirm: $('modal-confirm'),
    btnConfirmClose: $('btn-confirm-close'),
    confirmDesc: $('confirm-desc'),
    confirmConflict: $('confirm-conflict'),
    confirmConflictText: $('confirm-conflict-text'),
    confirmConflictHint: $('confirm-conflict-hint'),
    btnConfirmCancel: $('btn-confirm-cancel'),
    btnConfirmForce: $('btn-confirm-force'),
    btnConfirmOk: $('btn-confirm-ok'),

    // Sessions (existing)
    btnRefresh: $('btn-refresh'),
    btnNewSession: $('btn-new-session'),
    btnEmptyNew: $('btn-empty-new'),
    searchInput: $('search-input'),
    btnClearSearch: $('btn-clear-search'),
    pullIndicator: $('pull-indicator'),
    listBanner: $('list-banner'),
    sessionList: $('session-list'),

    sessionEmpty: $('session-empty'),
    sessionActive: $('session-active'),
    btnBack: $('btn-back'),
    sessionTitle: $('session-title'),
    sessionMeta: $('session-meta'),
    sseStatus: $('sse-status'),
    transcriptWrap: $('transcript-wrap'),
    transcriptTruncated: $('transcript-truncated'),
    transcriptBlocks: $('transcript-blocks'),
    btnScrollBottom: $('btn-scroll-bottom'),

    runBanner: $('run-banner'),
    runBannerText: $('run-banner-text'),
    btnRunDismiss: $('btn-run-dismiss'),
    runBannerLog: $('run-banner-log'),
    conflictBanner: $('conflict-banner'),
    conflictReason: $('conflict-reason'),
    btnForceSend: $('btn-force-send'),
    btnCancelConflict: $('btn-cancel-conflict'),
    composerForm: $('composer-form'),
    promptInput: $('prompt-input'),
    btnStop: $('btn-stop'),
    btnSend: $('btn-send'),

    viewNew: $('view-new'),
    btnNewClose: $('btn-new-close'),
    btnNewCancel: $('btn-new-cancel'),
    newSessionForm: $('new-session-form'),
    newToolGroup: $('new-tool-group'),
    newCwd: $('new-cwd'),
    recentFoldersWrap: $('recent-folders-wrap'),
    recentFolders: $('recent-folders'),
    btnFolderUp: $('btn-folder-up'),
    folderCurrent: $('folder-current'),
    folderStatus: $('folder-status'),
    folderList: $('folder-list'),
    newPrompt: $('new-prompt'),
    newError: $('new-error'),
    newRunPanel: $('new-run-panel'),
    newRunStatus: $('new-run-status'),
    btnNewStop: $('btn-new-stop'),
    newRunOutput: $('new-run-output'),
    btnNewStart: $('btn-new-start'),
  };

  /* -------------------- Safe Markdown -------------------- */

  const markdown = window.markdownit({ html: false, linkify: true }).use(window.markdownitFootnote);

  const renderImage = markdown.renderer.rules.image;
  markdown.renderer.rules.image = (tokens, idx, options, env, renderer) => {
    const token = tokens[idx];
    const src = token.attrGet('src');
    token.attrs = token.attrs.filter(([name]) => name !== 'src');
    if (/^https?:\/\//i.test(src)) token.attrSet('data-src', src);
    return renderImage(tokens, idx, options, env, renderer);
  };

  const markdownSources = new WeakMap();
  let markdownDocumentId = 0;

  function renderMarkdown(element, text) {
    if (markdownSources.get(element) === text) return;
    markdownSources.set(element, text);
    element.innerHTML = markdown.render(text, { docId: ++markdownDocumentId });

    for (const link of element.querySelectorAll('a[href]')) {
      const href = link.getAttribute('href');
      if (link.parentElement.classList.contains('footnote-ref') || link.classList.contains('footnote-backref')) {
        link.onclick = event => {
          event.preventDefault();
          const target = document.getElementById(href.slice(1));
          if (!target || !element.contains(target)) return;
          target.tabIndex = -1;
          target.focus();
        };
      } else if (/^(https?:\/\/|mailto:)/i.test(href)) {
        link.target = '_blank';
        link.rel = 'noopener noreferrer';
      } else {
        link.title = href;
        link.removeAttribute('href');
      }
    }

    for (const img of element.querySelectorAll('img')) {
      const label = img.alt || tr('Hình ảnh', 'Image');
      const src = img.dataset.src;
      if (!src) {
        img.replaceWith(label);
        continue;
      }
      const preview = makeButton(tr('Hiện ảnh: ', 'Show image: ') + label, 'btn btn-sm', () => {
        img.referrerPolicy = 'no-referrer';
        img.src = src;
        preview.replaceWith(img);
      });
      img.replaceWith(preview);
    }

    for (const table of element.querySelectorAll('table')) {
      const scroll = document.createElement('div');
      scroll.className = 'md-table';
      scroll.tabIndex = 0;
      scroll.setAttribute('role', 'region');
      scroll.setAttribute('aria-label', tr('Bảng', 'Table'));
      table.before(scroll);
      scroll.appendChild(table);
    }

    for (const item of element.querySelectorAll('li')) {
      const first = item.firstElementChild?.tagName === 'P' ? item.firstElementChild.firstChild : item.firstChild;
      if (first?.nodeType !== Node.TEXT_NODE) continue;
      const marker = /^\[([ xX])\][ \t]+/.exec(first.data);
      if (!marker) continue;
      first.deleteData(0, marker[0].length);
      const checkbox = document.createElement('input');
      checkbox.type = 'checkbox';
      checkbox.disabled = true;
      checkbox.checked = marker[1] !== ' ';
      checkbox.setAttribute('aria-label', checkbox.checked ? tr('Đã hoàn thành', 'Completed') : tr('Chưa hoàn thành', 'Not completed'));
      item.classList.add('md-task');
      first.before(checkbox);
    }

    for (const code of element.querySelectorAll('pre > code')) {
      const raw = code.textContent;
      const lang = [...code.classList].find(name => name.startsWith('language-'))?.slice(9) || '';
      const pre = code.parentElement;
      pre.classList.add('md-pre');
      const header = document.createElement('div');
      header.className = 'chat-code-head';
      header.append(lang, copyButton(raw, tr('Sao chép mã', 'Copy code')));
      pre.before(header);
      highlightCode(code, raw, lang);
    }
  }

  /* -------------------- Formatting & Path Helpers -------------------- */

  function normTool(tool) {
    return String(tool || '').toLowerCase();
  }

  function toolLabel(tool) {
    const key = normTool(tool);
    return TOOL_LABELS[key] || String(tool || 'Tool');
  }

  function normStatus(status) {
    return String(status || '').toLowerCase();
  }

  function sessionStatus(s) {
    return normStatus(s.filter_status || s.status);
  }

  function sessionKeyOf(session) {
    const tool = normTool(session.tool);
    const scopedId = session.scoped_id || session.id || '';
    return { tool, scopedId };
  }

  function sameKey(a, b) {
    return Boolean(a && b && a.tool === b.tool && a.scopedId === b.scopedId);
  }

  function folderBasename(pathStr) {
    if (!pathStr) return '';
    const trimmed = String(pathStr).replace(/[\\/]+$/, '');
    if (!trimmed) return String(pathStr);
    const parts = trimmed.split(/[\\/]/);
    return parts[parts.length - 1] || trimmed;
  }

  function joinPath(base, name) {
    if (!base) return name;
    const sep = base.includes('\\') || /^[A-Za-z]:/.test(base) ? '\\' : '/';
    const cleanedBase = base.replace(/[\\/]+$/, '');
    if (/^[A-Za-z]:$/.test(cleanedBase)) {
      return cleanedBase + '\\' + name;
    }
    return cleanedBase + sep + name;
  }

  function parentPath(pathStr) {
    if (!pathStr) return null;
    const trimmed = String(pathStr).replace(/[\\/]+$/, '');
    if (!trimmed || /^[A-Za-z]:$/.test(trimmed)) return null;
    const idx = Math.max(trimmed.lastIndexOf('\\'), trimmed.lastIndexOf('/'));
    if (idx < 0) return null;
    if (idx === 0) return '/';
    const head = trimmed.slice(0, idx);
    return /^[A-Za-z]:$/.test(head) ? head + '\\' : head;
  }

  function formatRelativeTime(iso) {
    if (!iso) return '';
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return '';
    const diffSec = Math.max(0, Math.floor((Date.now() - date.getTime()) / 1000));
    if (diffSec < 60) return tr('Vừa xong', 'Just now');
    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return diffMin + tr(' phút trước', ' min ago');
    const diffHour = Math.floor(diffMin / 60);
    if (diffHour < 24) return diffHour + tr(' giờ trước', ' h ago');
    const diffDay = Math.floor(diffHour / 24);
    if (diffDay < 7) return diffDay + tr(' ngày trước', ' d ago');
    return date.toLocaleDateString(document.documentElement.lang);
  }

  function formatClockTime(iso) {
    if (!iso) return '';
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return '';
    return date.toLocaleTimeString(document.documentElement.lang, { hour: '2-digit', minute: '2-digit' });
  }

  function autoResizeTextarea(el) {
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = Math.min(el.scrollHeight, 160) + 'px';
  }

  function sessionBaseUrl(tool, scopedId) {
    return '/api/sessions/' + encodeURIComponent(tool) + '/' + encodeURIComponent(scopedId);
  }

  /* -------------------- API Layer -------------------- */

  function showAuthBanner() {
    document.querySelectorAll('dialog[open]').forEach(el => el.close());
    state.authExpired = true;
    clearDrafts();
    stopRefreshLoop();
    clearQuotaRefreshTimers();
    closeSessionStream();
    closeRunStream();
    closeNewRunWatchers();
    setStatusPill(tr('Cần đăng nhập', 'Login required'), 'err');

    const populateAuth = (el) => {
      if (!el) return;
      el.hidden = false;
      el.className = el === dom.globalAuthBanner ? 'banner global-banner' : 'banner';
      el.replaceChildren();
      const msg = document.createElement('span');
      msg.textContent = tr('Phiên đăng nhập hết hạn hoặc thiếu token.', 'Your login has expired or the token is missing.');
      const link = document.createElement('a');
      link.href = '/login' + location.hash;
      link.textContent = tr('Đăng nhập', 'Sign in');
      el.append(msg, link);
    };

    populateAuth(dom.globalAuthBanner);
    populateAuth(dom.listBanner);
  }

  function showListError(message) {
    if (state.authExpired) return;
    if (!message) {
      dom.listBanner.hidden = true;
      dom.listBanner.replaceChildren();
      return;
    }
    dom.listBanner.hidden = false;
    dom.listBanner.replaceChildren();
    const msg = document.createElement('span');
    msg.textContent = message;
    dom.listBanner.appendChild(msg);
  }

  function setStatusPill(text, kind) {
    const cls = 'status-pill' + (kind ? ' ' + kind : '');
    if (dom.statusPill) {
      dom.statusPill.textContent = text;
      dom.statusPill.className = cls;
    }
    document.querySelectorAll('[data-status-pill]').forEach((el) => {
      el.textContent = text;
      const isMobile = el.classList.contains('mobile-status-pill');
      el.className = cls + (isMobile ? ' mobile-status-pill' : '');
    });
  }

  async function apiFetch(url, options) {
    const opts = Object.assign({ credentials: 'same-origin' }, options || {});
    const headers = new Headers(opts.headers || {});
    if (!headers.has('Accept')) headers.set('Accept', 'application/json');
    opts.headers = headers;

    const res = await fetch(url, opts);
    if (res.status === 401) {
      showAuthBanner();
      const err = new Error('Unauthorized');
      err.status = 401;
      throw err;
    }
    return res;
  }

  async function readJsonSafe(res) {
    const text = await res.text();
    if (!text) return null;
    try {
      return JSON.parse(text);
    } catch (_e) {
      return { message: text };
    }
  }

  function roleLabels() {
    return {viewer:tr('Chỉ xem', 'Viewer'), chat:'Chat', operator:tr('Điều hành', 'Operator'), full:tr('Toàn quyền', 'Full access')};
  }

  async function devices(method = 'GET', change) {
    if (state.statusInfo?.role !== 'full') return;
    try {
      const res = await apiFetch('/api/devices', {method, headers:{'Content-Type':'application/json'}, body:JSON.stringify(change)});
      if (!res.ok) throw Error();
      const rows = await res.json();
      const list = $('paired-devices');
      list.replaceChildren();
      for (const device of rows) {
        if (device.current) continue;
        const line = document.createElement('div');
        line.className = 'device-row report-filters';
        const name = device.name + ' · ' + device.id.slice(0, 8);
        const info = document.createElement('label');
        info.textContent = name + ' · ' + new Date(device.last_seen * 1000).toLocaleString();
        const select = document.createElement('select');
        for (const [value, label] of Object.entries(roleLabels())) select.add(new Option(label, value));
        select.value = device.role;
        select.onchange = () => {
          const role = select.value;
          select.value = device.role;
          if (confirm(name + ' → ' + roleLabels()[role] + '?')) devices('PUT', {id:device.id, role});
        };
        info.append(select);
        const revoke = tr('Thu hồi', 'Revoke');
        line.append(info, makeButton(revoke, 'btn btn-danger btn-sm', () => {
          if (confirm(revoke + ' · ' + name + '?')) devices('DELETE', {id:device.id});
        }));
        list.append(line);
      }
      $('device-admin').hidden = !list.childElementCount;
    } catch {
      showPageBanner(dom.settingsBanner, tr('Không thể cập nhật thiết bị.', 'Could not refresh paired browsers.'), 'error');
    }
  }

  async function fetchStatus() {
    try {
      const res = await apiFetch('/api/status');
      if (!res.ok) return;
      const data = await readJsonSafe(res);
      if (data) {
        if (state.statusInfo && state.statusInfo.role === data.role) return;
        state.statusInfo = data;
        const role = data.role || 'viewer';
        if (role !== 'full') $('budget-dialog')?.close();
        document.body.dataset.access = role;
        if (!['full','operator'].includes(role)) closeSwitchConfirm(true);
        if (role === 'viewer' && !state.newRun && dom.viewNew.open) closeNewSessionModal();
        if (role !== 'viewer' && location.hash === '#new' && !dom.viewNew.open) openNewSessionModal();
        $('settings-form').inert = role !== 'full';
        const label = roleLabels();
        if (state.currentPage === 'settings') devices();
        if (state.currentPage === 'sessions' && role === 'full') refreshLiveTerminals();
        $('device-role').textContent = [data.device, label[role],
          ['chat', 'operator'].includes(role) ? tr('Chỉ lập kế hoạch', 'Plan only') : ''].filter(Boolean).join(' · ');
        if (state.selectedKey) buildComposer(false);
        if (dom.viewNew.open) buildComposer(true);
        $('btn-session-terminal').textContent = terminalLabel('open', 'Open terminal');
        $('btn-new-terminal').textContent = terminalLabel('open', 'Open terminal');
        $('btn-type-terminal').textContent = terminalLabel('type', 'Type in terminal');
        $('live-terminals-title').textContent = terminalLabel('list', 'Live terminals');
        setStatusPill(tr('Sẵn sàng', 'Ready'), 'ok');
      }
    } catch (_err) {
      // /api/status may not be implemented yet; keep UI functional
    }
  }

  const pageSize = 50;
  let sessionPage = 0;
  const pins = { sessions: new Set(), projects: new Set() };
  try {
    const saved = JSON.parse(localStorage.getItem('aisw-pins'));
    if (saved) {
      pins.sessions = new Set(saved.sessions);
      pins.projects = new Set(saved.projects);
    }
  } catch {}

  function sessionRef(key) {
    return key.tool + ':' + key.scopedId;
  }

  function pinButton(set, id) {
    const button = document.createElement('button');
    const pinned = set.has(id);
    button.type = 'button';
    button.className = 'chat-pin';
    button.ariaPressed = String(pinned);
    button.textContent = pinned ? '★' : '☆';
    button.title = pinned ? tr('Bỏ ghim', 'Unpin') : tr('Ghim', 'Pin');
    button.setAttribute('aria-label', button.title + ' · ' + id);
    button.onclick = () => {
      if (!pinned && set.size >= 40) {
        showListError(tr('Chỉ ghim được tối đa 40 mục.', 'You can pin up to 40 items.'));
        return;
      }
      if (pinned) set.delete(id);
      else set.add(id);
      try {
        localStorage.setItem('aisw-pins', JSON.stringify({ sessions: [...pins.sessions], projects: [...pins.projects] }));
      } catch {
        showListError(tr('Trình duyệt không lưu được ghim.', 'Browser could not save your pins.'));
      }
      updateProjectOptions();
      if ($('session-order').value === 'pinned' || set === pins.projects) refreshFirstPage();
      else renderSessionList();
    };
    return button;
  }

  function updateProjectOptions() {
    const select = $('session-order');
    const active = select.value;
    for (const opt of select.querySelectorAll('[data-project]')) opt.remove();
    for (const path of pins.projects) {
      const option = new Option('★ ' + folderBasename(path), 'project:' + path);
      option.dataset.project = path;
      option.title = path;
      select.add(option);
      if (option.value === active) select.value = active;
    }
  }

  function refreshFirstPage() {
    sessionPage = 0;
    dom.sessionList.scrollTop = 0;
    fetchSessions(false);
  }

  function setupSessionList() {
    updateProjectOptions();
    $('session-order').onchange = refreshFirstPage;
    for (const delta of [-1, 1]) {
      $(delta < 0 ? 'prev-sessions' : 'next-sessions').onclick = () => {
        sessionPage = Math.max(0, sessionPage + delta);
        dom.sessionList.scrollTop = 0;
        fetchSessions(false);
      };
    }
  }

  function buildSessionsQueryUrl() {
    const params = new URLSearchParams();
    params.set('tool', state.filters.tool);
    params.set('status', state.filters.statuses.join(','));
    params.set('q', state.filters.q);
    const view = $('session-order').value;
    params.set('limit', String(pageSize + 1));
    params.set('offset', String(sessionPage * pageSize));
    if (view === 'pinned') params.set('ids', [...pins.sessions].join(',') || 'none');
    if (view.startsWith('project:')) params.set('project', view.slice(8));
    return '/api/sessions?' + params.toString();
  }

  async function fetchSessions(silent) {
    if (state.authExpired) return;
    try {
      const url = buildSessionsQueryUrl();
      const res = await apiFetch(url);
      if (url !== buildSessionsQueryUrl()) return;
      if (!res.ok) {
        if (!silent) showListError(tr('Không tải được danh sách phiên (', 'Cannot load sessions (') + res.status + ').');
        setStatusPill(tr('Lỗi tải', 'Load failed'), 'err');
        return;
      }
      const data = await res.json();
      if (url !== buildSessionsQueryUrl()) return;
      const rows = Array.isArray(data) ? data : (data && Array.isArray(data.sessions) ? data.sessions : []);
      if (!rows.length && sessionPage > 0) {
        sessionPage--;
        return fetchSessions(silent);
      }
      $('session-page').textContent = String(sessionPage + 1);
      $('prev-sessions').disabled = sessionPage === 0;
      $('next-sessions').disabled = rows.length <= pageSize;
      state.sessions = rows.slice(0, pageSize);
      state.sessionsLoadedOnce = true;
      showListError('');
      setStatusPill(tr('Trực tuyến', 'Online'), 'ok');
      renderSessionList();
      syncSelectedSessionSummary();
      refreshLiveTerminals();
      refreshPendingRuns();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill(tr('Mất kết nối', 'Disconnected'), 'err');
      if (!silent) showListError(tr('Không thể kết nối tới máy chủ.', 'Cannot reach server.'));
    }
  }

  function filterSessionsClientSide(sessions) {
    const toolFilter = state.filters.tool;
    const statuses = state.filters.statuses;
    const query = state.filters.q.trim().toLowerCase();

    return sessions.filter((s) => {
      if (toolFilter && normTool(s.tool) !== toolFilter) return false;
      const st = normStatus(s.status);
      if (statuses.includes('working')) {
        if (s.tab !== 'working') return false;
      } else if (statuses.includes('recent')) {
        const ts = s.last_activity ? new Date(s.last_activity).getTime() : 0;
        const recentWindowMs = 24 * 60 * 60 * 1000;
        if (st !== 'running' && st !== 'uncertain' && (!ts || Date.now() - ts > recentWindowMs)) return false;
      } else if (statuses.length && !statuses.includes(sessionStatus(s)) && !(st === 'uncertain' && statuses.includes(st))) return false;
      if (query) {
        const hay = [
          s.title,
          s.project_dir,
          s.model,
          s.account_label,
          s.id,
          s.scoped_id,
        ]
          .filter(Boolean)
          .join(' ')
          .toLowerCase();
        if (!hay.includes(query)) return false;
      }
      return true;
    });
  }

  function renderSessionList() {
    const filtered = filterSessionsClientSide(state.sessions);
    const grouped = $('session-order').value === 'grouped';
    const ref = s => sessionRef(sessionKeyOf(s));
    filtered.sort((a, b) => {
      if (grouped) {
        const byProject = Number(pins.projects.has(b.project_dir)) - Number(pins.projects.has(a.project_dir)) ||
          String(a.project_dir || '').localeCompare(b.project_dir || '');
        if (byProject) return byProject;
      }
      return Number(pins.sessions.has(ref(b))) - Number(pins.sessions.has(ref(a)));
    });
    const before = dom.sessionList.scrollTop;
    dom.sessionList.replaceChildren();

    if (filtered.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = state.sessionsLoadedOnce
        ? tr('Không có phiên nào phù hợp bộ lọc.', 'No sessions match your filters.')
        : tr('Đang tải danh sách phiên…', 'Loading sessions…');
      dom.sessionList.appendChild(empty);
      return;
    }

    const frag = document.createDocumentFragment();
    for (let i = 0; i < filtered.length; i += 1) {
      const s = filtered[i];
      const key = sessionKeyOf(s);
      const card = document.createElement('button');
      card.type = 'button';
      card.className = 'session-card' + (sameKey(key, state.selectedKey) ? ' selected' : '');
      const row = document.createElement('div');
      row.className = 'chat-row';
      row.setAttribute('role', 'listitem');
      if (grouped && (i === 0 || s.project_dir !== filtered[i - 1].project_dir)) {
        const heading = document.createElement('div');
        heading.className = 'project-heading';
        const project = document.createElement('span');
        project.textContent = s.project_dir || tr('Không có thư mục', 'No directory');
        project.title = project.textContent;
        heading.append(project);
        if (s.project_dir) heading.append(pinButton(pins.projects, s.project_dir));
        frag.append(heading);
      }
      card.addEventListener('click', () => openSession(key, s));

      const top = document.createElement('div');
      top.className = 'session-card-top';

      const left = document.createElement('div');
      left.className = 'session-card-left';

      const dot = document.createElement('span');
      const status = sessionStatus(s);
      dot.className = 'status-dot ' + (status || 'finished');
      dot.title = s.activity === 'Interrupted' ? interruptedLabel : STATUS_LABELS[status] || status;

      const badge = document.createElement('span');
      badge.className = 'tool-badge tool-' + key.tool;
      badge.textContent = toolLabel(s.tool) + (s.origin ? " · WSL · " + s.origin : "");

      const title = document.createElement('span');
      title.className = 'session-card-title';
      title.textContent = s.title || s.id || tr('Phiên không tiêu đề', 'Untitled session');

      left.append(dot, badge, title);

      const time = document.createElement('span');
      time.className = 'session-card-time';
      time.textContent = formatRelativeTime(s.last_activity);

      top.append(left, time);

      const meta = document.createElement('div');
      meta.className = 'session-card-meta';

      const folder = folderBasename(s.project_dir);
      if (folder) {
        const folderEl = document.createElement('span');
        folderEl.className = 'meta-pill';
        folderEl.textContent = folder;
        folderEl.title = s.project_dir;
        meta.appendChild(folderEl);
      }

      if (s.model) {
        const modelEl = document.createElement('span');
        modelEl.className = 'meta-pill';
        modelEl.textContent = s.model;
        meta.appendChild(modelEl);
      }

      if (s.account_label) {
        const accEl = document.createElement('span');
        accEl.className = 'meta-pill';
        accEl.textContent = s.account_label;
        meta.appendChild(accEl);
      }

      if (s.owned_run && s.owned_run.state && ACTIVE_RUN_STATES.has(s.owned_run.state)) {
        const runEl = document.createElement('span');
        runEl.className = 'meta-pill run-pill';
        runEl.textContent = RUN_STATE_LABELS[s.owned_run.state] || s.owned_run.state;
        meta.appendChild(runEl);
      }

      card.append(top, meta);
      if (s.execution) {
        const activity = document.createElement('span');
        activity.className = 'execution-preview';
        activity.title = activity.textContent = s.execution;
        card.appendChild(activity);
      }
      row.append(card, pinButton(pins.sessions, ref(s)));
      frag.append(row);
    }

    dom.sessionList.appendChild(frag);
    dom.sessionList.scrollTop = before;
  }

  function syncSelectedSessionSummary() {
    if (!state.selectedKey) return;
    const key = state.selectedKey;
    const match = state.sessions.find((s) => sameKey(sessionKeyOf(s), key));
    if (!match) {
      apiFetch('/api/sessions?ids=' + encodeURIComponent(sessionRef(key)) + '&limit=1')
        .then(res => res.ok ? res.json() : [])
        .then(rows => {
          if (!sameKey(key, state.selectedKey)) return;
          state.selectedSession = rows[0] || null;
          renderSessionHeader();
        }).catch(() => {});
    }
    if (!match) return;
    state.selectedSession = match;
    if (match.owned_run) {
      state.activeRun = match.owned_run;
    } else if (state.activeRun && TERMINAL_RUN_STATES.has(state.activeRun.state)) {
      // keep terminal banner until dismissed or replaced
    }
    renderSessionHeader();
    renderRunState();
  }

  /* -------------------- Session Detail & Transcript -------------------- */

  function openSession(key, summaryOpt) {
    const isSame = sameKey(state.selectedKey, key);
    state.selectedKey = key;
    if (summaryOpt) {
      state.selectedSession = summaryOpt;
    } else {
      state.selectedSession = state.sessions.find((s) => sameKey(sessionKeyOf(s), key)) || null;
    }

    if (!isSame) {
      closeRunStream();
      composerError();
      restoreDraft(key, dom.promptInput);
      buildComposer(false);
      $('sync-state').hidden = true;
      state.transcriptEtag = null;
      state.transcriptBlocks = [];
      state.transcriptTruncated = false;
      state.activeRun = state.selectedSession && state.selectedSession.owned_run ? state.selectedSession.owned_run : null;
      state.pendingConflict = null;
      state.uiExpanded.tools.clear();
      $('activity-search').value = '';
      $('activity-type').value = '';
      $('follow-activity').checked = true;
      activitySelection = undefined;
      state.uiExpanded.thinkingOpen.clear();
      state.uiExpanded.thinkingFull.clear();
      dom.transcriptBlocks.replaceChildren();
    }

    dom.app.classList.add('mode-session');
    dom.sessionEmpty.hidden = true;
    dom.sessionActive.hidden = false;

    const targetHash = '#session/' + encodeURIComponent(key.tool) + '/' + encodeURIComponent(key.scopedId);
    if (window.location.hash !== targetHash) {
      history.pushState(null, '', targetHash);
    }

    renderSessionList();
    renderSessionHeader();
    renderConflictBanner();
    renderRunState();
    fetchTranscript(true);
    openSessionStream(key);
  }

  function closeSessionView(opts) {
    state.selectedKey = null;
    state.selectedSession = null;
    closeSessionStream();
    closeRunStream();
    dom.app.classList.remove('mode-session');
    dom.sessionActive.hidden = true;
    dom.sessionEmpty.hidden = false;
    if (!(opts && opts.skipHash) && window.location.hash.startsWith('#session/')) {
      window.location.hash = '#sessions';
    }
    renderSessionList();
  }

  function renderSessionHeader() {
    const s = state.selectedSession;
    const key = state.selectedKey;
    if (!key) return;

    dom.sessionTitle.textContent = (s && s.title) || key.scopedId || tr('Phiên làm việc', 'Session');
    dom.sessionMeta.replaceChildren();
    const extra = $('session-extra');
    extra.replaceChildren();
    const meta = $('session-actions').popover ? extra : dom.sessionMeta;

    const badge = document.createElement('span');
    badge.className = 'tool-badge tool-' + key.tool;
    badge.textContent = toolLabel(key.tool) + (s?.origin ? " · WSL · " + s.origin : "");
    $('btn-session-terminal').disabled = Boolean(s?.origin);
    dom.composerForm.hidden = Boolean(s?.origin);
    $('chat-options').hidden = Boolean(s?.origin);
    if (s?.origin) {
      const reason = document.createElement('small');
      reason.textContent = s.send_block_reason;
      meta.appendChild(reason);
    }
    dom.sessionMeta.appendChild(badge);

    if (s && s.status) {
      const stWrap = document.createElement('span');
      stWrap.className = 'meta-pill';
      const dot = document.createElement('span');
      const status = sessionStatus(s);
      dot.className = 'status-dot ' + status;
      const txt = document.createElement('span');
      txt.textContent = s.activity === 'Interrupted' ? interruptedLabel : STATUS_LABELS[status] || status;
      stWrap.append(dot, txt);
      dom.sessionMeta.appendChild(stWrap);
    }

    if (s?.agents?.length) {
      const agents = document.createElement('select');
      agents.className = 'meta-pill';
      const label = tr('Tác nhân con', 'Subagents') + ' (' + formatNumber(s.agents.length) + ')';
      agents.setAttribute('aria-label', label);
      agents.add(new Option(label, ''));
      for (const agent of s.agents) agents.add(new Option(agent.label, agent.scoped_id));
      agents.onchange = () => {
        if (agents.value) {
          closeSessionActions();
          openSession({tool: key.tool, scopedId: agents.value});
          syncSelectedSessionSummary();
        }
      };
      meta.appendChild(agents);
    }
    const folder = s && folderBasename(s.project_dir);
    if (folder) {
      const folderEl = document.createElement('span');
      folderEl.className = 'meta-pill';
      folderEl.textContent = folder;
      folderEl.title = s.project_dir;
      meta.appendChild(folderEl);
    }

    if (s && s.account_label) {
      const accEl = document.createElement('span');
      accEl.className = 'meta-pill';
      accEl.textContent = s.account_label;
      meta.appendChild(accEl);
    }

    if (s?.affinity?.mismatch) {
      const note = document.createElement('span');
      note.className = 'meta-pill';
      note.textContent = affinityText(s);
      meta.appendChild(note);
      if (['full', 'operator'].includes(state.statusInfo?.role)) {
        for (const option of s.affinity.options || []) {
          const button = document.createElement('button');
          button.type = 'button';
          button.className = 'btn btn-sm';
          button.dataset.operation = 'switch';
          button.textContent = tr('Chuyển CLI: ', 'Switch CLI: ') + option.label;
          button.addEventListener('click', () => openSwitchConfirm(key.tool, option));
          meta.appendChild(button);
        }
      }
    }
    if (s && s.model) {
      const modelEl = document.createElement('span');
      modelEl.className = 'meta-pill';
      modelEl.textContent = s.model;
      meta.appendChild(modelEl);
    }
    if (s?.tokens?.total) {
      const tokens = document.createElement('span');
      tokens.className = 'meta-pill';
      tokens.textContent = formatNumber(s.tokens.total) + ' tokens';
      meta.append(tokens);
    }
  }

  function isTranscriptNearBottom() {
    const el = dom.transcriptWrap;
    return el.scrollHeight - el.scrollTop - el.clientHeight < SCROLL_BOTTOM_THRESHOLD;
  }

  function scrollTranscriptToBottom() {
    dom.transcriptWrap.scrollTop = dom.transcriptWrap.scrollHeight;
    dom.btnScrollBottom.hidden = true;
  }

  async function fetchTranscript(scrollOnInitial) {
    if (!state.selectedKey || state.authExpired) return;
    const key = state.selectedKey;
    const seq = ++transcriptReqSeq;
    const url = sessionBaseUrl(key.tool, key.scopedId) + '/transcript';
    const headers = {};
    if (state.transcriptEtag) {
      headers['If-None-Match'] = state.transcriptEtag;
    }

    try {
      const res = await apiFetch(url, { headers });
      if (seq !== transcriptReqSeq || !sameKey(state.selectedKey, key)) return;
      if (res.status === 304) return;

      if (!res.ok) {
        if (state.transcriptBlocks.length === 0) {
          dom.transcriptBlocks.replaceChildren();
          const errEl = document.createElement('div');
          errEl.className = 'block-system';
          errEl.textContent = tr('Không tải được nội dung phiên (', 'Cannot load transcript (') + res.status + ').';
          dom.transcriptBlocks.appendChild(errEl);
        }
        return;
      }

      const data = await res.json();
      if (seq !== transcriptReqSeq || !sameKey(state.selectedKey, key)) return;

      const wasEmpty = state.transcriptBlocks.length === 0;
      const shouldStickBottom = wasEmpty || scrollOnInitial || isTranscriptNearBottom();

      const notice = $('sync-state');
      notice.hidden = !data.syncing && data.saved !== false;
      notice.textContent = data.saved === false
        ? tr('Không thể lưu bản khôi phục trên máy tính.', 'Could not save recovery data on desktop.')
        : tr('Đang dùng bản khôi phục trong khi chờ lịch sử gốc.', 'Using recovery data while waiting for native history.');
      state.transcriptEtag = (data && data.etag) || res.headers.get('ETag') || null;
      state.transcriptBlocks = Array.isArray(data && data.blocks) ? data.blocks : [];
      state.transcriptTruncated = Boolean(data && data.truncated);

      renderTranscript();
      renderTimeline();
      const inspected = $('activity-inspector').dataset.liveCall;
      if (inspected && $('activity-inspector').open) {
        for (const block of state.transcriptBlocks) {
          const update = block.items?.find(item => item.call_id === inspected);
          if (update && update.status !== 'running') {
            inspectActivity(update);
            break;
          }
        }
      }
      renderStream(state.activeRun);

      if (shouldStickBottom) {
        scrollTranscriptToBottom();
      } else {
        dom.btnScrollBottom.hidden = false;
      }
    } catch (err) {
      if (err && err.status === 401) return;
    }
  }

  function renderTranscript() {
    dom.transcriptTruncated.hidden = !state.transcriptTruncated;
    const expanded = new Set([...dom.transcriptBlocks.querySelectorAll('.system-events[open]')]
      .map(group => group.dataset.start));
    dom.transcriptBlocks.replaceChildren();

    if (state.transcriptBlocks.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'block-system';
      empty.textContent = tr('Chưa có nội dung hội thoại nào trong phiên này.', 'This session has no messages yet.');
      dom.transcriptBlocks.appendChild(empty);
      return;
    }

    const frag = document.createDocumentFragment();
    for (let i = 0; i < state.transcriptBlocks.length; i += 1) {
      const block = state.transcriptBlocks[i];
      if (!block || !block.type) continue;
      const isContext = b => (b?.type === 'system' || b?.presentation?.kind === 'context') &&
        !/^(?:Remote: (?:failed|cancelled|interrupted)|error:|<turn_aborted>)/i.test(b.text?.trim());
      if (!isContext(block)) {
        frag.appendChild(createBlockElement(block, i));
        continue;
      }

      const group = document.createElement('details');
      const summary = document.createElement('summary');
      group.className = 'system-events';
      group.dataset.start = String(i);
      group.open = expanded.has(group.dataset.start);
      group.appendChild(summary);
      let count = 0;
      while (isContext(state.transcriptBlocks[i])) {
        const event = document.createElement('div');
        event.className = 'block-system';
        event.textContent = state.transcriptBlocks[i++].text || '';
        group.appendChild(event);
        count++;
      }
      i--;
      summary.textContent = tr('Thông tin hệ thống', 'System activity') + ' · ' + formatNumber(count);
      frag.appendChild(group);
    }
    dom.transcriptBlocks.appendChild(frag);
  }

  function copyButton(text, label) {
    const copy = makeButton('', 'btn btn-ghost btn-xs chat-copy', async event => {
      const button = event.currentTarget;
      try {
        if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(text);
        else {
          // Clipboard API is unavailable over plain HTTP on LAN.
          const area = document.createElement('textarea');
          area.className = 'copy-buffer';
          area.value = text;
          button.parentNode.append(area);
          try {
            area.select();
            if (!document.execCommand('copy')) throw new Error();
          } finally { area.remove(); }
        }
        button.textContent = tr('Đã sao chép', 'Copied');
      } catch {
        button.textContent = tr('Không sao chép được', 'Copy failed');
      }
      setTimeout(() => { button.textContent = ''; }, 1800);
    });
    copy.title = label;
    copy.setAttribute('aria-label', label);
    return copy;
  }

  function highlightCode(code, text, lang) {
    if (text.length > 80000) return;
    const diff = /^(diff|patch)$/i.test(lang);
    const pattern = diff
      ? /^(?:[+\-@]|\*\*\* ).*$/gm
      : /\/\/[^\n]*|#[^\n]*|"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|\b(?:const|let|var|function|class|if|else|return|import|export|fn|pub|def|async|await|try|catch|use|true|false|null|None|Self|for|in|while|match|struct|enum|interface|type|\d+)\b/g;
    const fragment = document.createDocumentFragment();
    let index = 0;
    for (const match of text.matchAll(pattern)) {
      const token = match[0];
      fragment.append(text.slice(index, match.index));
      const span = document.createElement('span');
      span.className = diff ? (token[0] === '+' ? 'code-add' : token[0] === '-' ? 'code-remove' : 'code-key')
        : /^(#|\/\/)/.test(token) ? 'code-comment' : /^["']/.test(token) ? 'code-add' : 'code-key';
      span.textContent = token;
      fragment.append(span);
      index = match.index + token.length;
    }
    fragment.append(text.slice(index));
    code.replaceChildren(fragment);
  }

  function toolContent(container, text) {
    const raw = String(text);
    let patch = raw;
    if (raw.startsWith('{')) {
      try {
        const data = JSON.parse(raw);
        if (data.file_path && typeof data.old_string === 'string' && typeof data.new_string === 'string') {
          patch = '--- ' + data.file_path + '\n+++ ' + data.file_path +
            '\n-' + data.old_string.replaceAll('\n', '\n-') + '\n+' + data.new_string.replaceAll('\n', '\n+');
        } else if (typeof data.patch === 'string') patch = data.patch;
      } catch {}
    }
    container.textContent = patch;
    if (/^(\*\*\* (Update|Add|Delete) File:|diff --git |--- |@@)/m.test(patch)) {
      highlightCode(container, patch, 'diff');
    }
    return copyButton(patch, tr('Sao chép', 'Copy'));
  }

  const activityKinds = {
    read: ['⌕', 'Khảo sát', 'Explore'], edit: ['✎', 'Chỉnh sửa', 'Edit'],
    command: ['›_', 'Chạy lệnh', 'Command'], verify: ['✓', 'Kiểm tra', 'Verify'],
    web: ['◎', 'Duyệt web', 'Browse'], plan: ['≡', 'Kế hoạch', 'Plan'],
    agent: ['⑂', 'Tác tử', 'Agent'], wait: ['◷', 'Chờ', 'Wait'],
    other: ['◇', 'Công cụ', 'Tool'], thinking: ['◌', 'Suy nghĩ', 'Thinking'],
    system: ['◆', 'Hệ thống', 'System'], user: ['●', 'Bạn', 'You'], assistant: ['●', 'AI', 'AI'],
  };

  function activityName(item) {
    const [icon, vi, en] = activityKinds[item.category || item.type] || activityKinds.other;
    return icon + ' ' + tr(vi, en);
  }

  function activityTitle(item) {
    return item.type ? activityName(item) + ' · ' + (item.text || '').slice(0, 160)
      : item.label || [item.name, item.input_preview || item.result_preview].filter(Boolean).join(' · ') || activityName(item);
  }

  function activityState(item) {
    if (item.is_error || item.status === 'failed') return 'failed';
    return item.type ? '' : item.status || (item.result == null ? 'unknown' : 'completed');
  }

  function activityInfo(item) {
    const status = {
      failed: tr('✕ Lỗi', '✕ Failed'), running: tr('◌ Đang chạy', '◌ Running'),
      completed: tr('✓ Xong', '✓ Done'), unknown: tr('? Chưa rõ', '? Unknown'),
    }[activityState(item)];
    const ms = item.duration_ms;
    const duration = Number.isFinite(ms) ? (ms < 1000 ? ms + ' ms' : formatDecimal(ms / 1000, 1) + ' s') : '';
    return [status, duration].filter(Boolean).join(' · ');
  }

  function activitySpan(text, className) {
    const span = document.createElement('span');
    span.className = className;
    span.textContent = text;
    return span;
  }

  function inspectActivity(item) {
    const panel = $('activity-inspector');
    const body = $('activity-body');
    panel.dataset.liveCall = item.status === 'running' ? item.call_id || '' : '';
    $('activity-title').textContent = activityTitle(item);
    body.replaceChildren(activitySpan([item.name, item.time && new Date(item.time).toLocaleString(document.documentElement.lang),
      activityInfo(item), item.parent_id && ('↳ ' + item.parent_id)].filter(Boolean).join(' · '), 'activity-meta ' + activityState(item)));
    function section(title, text) {
      if (text == null) return;
      const heading = activitySpan(title, 'tool-section-label');
      const code = document.createElement('pre');
      code.className = 'tool-code';
      heading.append(toolContent(code, text));
      body.append(heading, code);
    }
    if (item.type) section(activityName(item), item.text);
    else {
      section(tr('Đầu vào', 'Input'), item.input);
      section(tr('Kết quả', 'Output'), item.result);
      if (item.truncated) body.append(activitySpan(tr('Kết quả đã bị cắt bớt (> 20 KB).', 'Result truncated (> 20 KB).'), 'tool-truncated-note'));
    }
    const details = document.createElement('details');
    const title = document.createElement('summary');
    title.textContent = tr('Dữ liệu nhận được', 'Raw payload');
    const pre = document.createElement('pre');
    pre.className = 'tool-code';
    details.append(title, pre);
    details.ontoggle = () => {
      if (details.open && !pre.textContent) {
        pre.textContent = JSON.stringify(item, null, 2);
        title.append(copyButton(pre.textContent, tr('Sao chép', 'Copy')));
      }
    };
    body.append(details);
    if (!panel.open) panel.showModal();
    body.scrollTop = 0;
  }

  function activityRow(item) {
    const row = makeButton('', 'tool-item-btn ' + activityState(item), () => inspectActivity(item));
    row.dataset.kind = item.category || item.type || 'other';
    row.title = activityTitle(item);
    row.append(activitySpan((item.parent_id ? '↳ ' : '') + row.title, 'tool-preview'),
      activitySpan(activityInfo(item), 'activity-meta'));
    return row;
  }

  function toolGroup(block, idx) {
    const items = block.items || [];
    const first = items[0] || {};
    const key = first.call_id || 'tools:' + idx;
    const wrap = document.createElement('div');
    wrap.className = 'block-tools';
    wrap.dataset.kind = first.category || 'other';
    const errors = items.filter(item => activityState(item) === 'failed').length;
    const running = items.filter(item => item.status === 'running').length;
    const list = document.createElement('div');
    list.className = 'tools-items';
    const summary = makeButton('', 'tools-summary-btn', () => {
      if (list.hidden) state.uiExpanded.tools.add(key);
      else state.uiExpanded.tools.delete(key);
      expand();
    });
    const label = activitySpan('', 'tools-summary-main');
    summary.append(label);
    if (errors) summary.append(activitySpan(formatNumber(errors) + tr(' lỗi', ' failed'), 'tools-error-tag'));
    if (running) summary.append(activitySpan('◌ ' + formatNumber(running) + tr(' đang chạy', ' running'), 'activity-meta running'));
    if (items.length === 1 && !running && !errors) summary.append(activitySpan(activityInfo(first), 'activity-meta'));
    function expand() {
      const open = state.uiExpanded.tools.has(key);
      summary.setAttribute('aria-expanded', String(open));
      const caption = items.length === 1 ? activityTitle(first) : formatNumber(items.length) + ' · ' + activityTitle(first);
      label.textContent = activityName(first) + ' · ' + caption;
      summary.title = label.textContent;
      list.hidden = !open;
      if (open && !list.childElementCount) for (const item of items) list.append(activityRow(item));
    }
    expand();
    wrap.append(summary, list);
    return wrap;
  }

  // Compress only idle gaps in duration mode, retaining overlaps from parallel calls.
  function projectActivity(items, mode) {
    let end = 0;
    const spans = items.map((item, index) => {
      const start = mode === 'sequence' ? index : Date.parse(item.time);
      const duration = mode === 'sequence' ? 1 : item.duration_ms || 0;
      return { start, duration, index };
    }).filter(span => Number.isFinite(span.start)).sort((a, b) => a.start - b.start);
    const origin = spans[0]?.start;
    let offset = origin;
    for (const span of spans) {
      if (mode === 'duration') offset += Math.max(0, span.start - offset - end);
      span.start -= offset;
      end = Math.max(end, span.start + span.duration);
    }
    return { spans, end, origin };
  }

  let activitySelection;
  function renderTimeline() {
    if (!$('timeline').open) return;
    const filter = $('activity-type').value;
    const query = $('activity-search').value.trim().toLowerCase();
    const items = state.transcriptBlocks.flatMap(block => block.items || block).filter(item => {
      if (filter && filter !== (item.category || item.type) && !(filter === 'failed' && activityState(item) === 'failed')) return false;
      return !query || [item.label, item.name, item.text, item.input, item.result].some(text => text?.toLowerCase().includes(query));
    });
    const list = $('activity-list');
    const chart = $('activity-chart');
    const follow = $('follow-activity');
    const mode = $('activity-mode').value;
    const { spans, end, origin } = projectActivity(items, mode);
    const missing = items.length - spans.length;
    $('activity-count').textContent = formatNumber(items.length) + tr(' hoạt động', ' activities')
      + (missing ? ' · ' + formatNumber(missing) + tr(' thiếu mốc giờ', ' untimed') : '')
      + (state.transcriptTruncated ? tr(' · Đã cắt bớt', ' · Partial history') : '');
    const previousScroll = list.scrollTop;
    const lanes = [tr('Nội bộ', 'Internal'), tr('Tin nhắn', 'Messages'), tr('Công cụ', 'Tools')].map(label => {
      const lane = document.createElement('div');
      lane.append(activitySpan(label, 'lane-name'));
      return lane;
    });
    chart.replaceChildren(...lanes);
    if (spans.length) {
      const axis = document.createElement('footer');
      for (const tick of [0, end]) {
        const label = mode === 'actual' ? new Date(origin + tick).toLocaleTimeString(document.documentElement.lang)
          : mode === 'duration' ? formatDecimal(tick / 1000, 2) + ' s' : '#' + formatNumber(tick || 1);
        axis.append(activitySpan(label, 'activity-time'));
      }
      chart.append(axis);
    }
    const bars = [];
    const keys = items.map((item, i) => item.call_id || [item.time, activityTitle(item), i].join(':'));
    let selected = -1;
    function select(index, scroll) {
      bars[selected]?.classList.remove('current');
      list.children[selected]?.removeAttribute('aria-current');
      selected = index;
      activitySelection = keys[index];
      bars[index]?.classList.add('current');
      const row = list.children[index];
      row.setAttribute('aria-current', 'true');
      if (scroll) row.scrollIntoView({ block: 'center' });
    }
    const rows = document.createDocumentFragment();
    for (const [i, item] of items.entries()) {
      const row = activityRow(item);
      const time = item.time ? new Date(item.time).toLocaleTimeString(document.documentElement.lang, {hour12:false}) : '—';
      row.prepend(activitySpan(time, 'activity-time'));
      row.onclick = () => { follow.checked = false; select(i, false); inspectActivity(item); };
      rows.append(row);
    }
    list.replaceChildren(rows);
    for (const { index, start, duration } of spans) {
      const item = items[index];
      const lane = !item.type ? 2 : ['user', 'assistant'].includes(item.type) ? 1 : 0;
      const bar = makeButton('', 'activity-bar ' + activityState(item), () => {
        follow.checked = false;
        select(index, true);
        list.children[index].focus({preventScroll:true});
      });
      bar.tabIndex = -1;
      bar.title = [activityTitle(item), activityInfo(item)].filter(Boolean).join(' · ');
      bar.setAttribute('aria-label', bar.title);
      bar.dataset.kind = item.category || item.type || 'other';
      bar.style.left = 100 * start / (end || 1) + '%';
      bar.style.width = 100 * duration / (end || 1) + '%';
      lanes[lane].append(bar);
      bars[index] = bar;
    }
    const errorButton = $('next-error');
    errorButton.disabled = !items.some(item => activityState(item) === 'failed');
    errorButton.onclick = () => {
      follow.checked = false;
      for (let n = 1; n <= items.length; n++) {
        const i = (selected + n) % items.length;
        if (activityState(items[i]) === 'failed') { select(i, true); return; }
      }
    };
    const index = follow.checked ? items.length - 1 : keys.indexOf(activitySelection);
    if (index >= 0) select(index, follow.checked);
    if (!follow.checked) list.scrollTop = previousScroll;
    list.onscroll = () => {
      if (list.scrollHeight - list.scrollTop - list.clientHeight > 10) follow.checked = false;
    };
  }

  function closeSessionActions() {
    const panel = $('session-actions');
    if (panel.matches(':popover-open')) {
      panel.hidePopover();
      $('session-more').focus();
    }
  }

  function bindTimeline() {
    const panel = $('session-actions');
    const phone = matchMedia('(max-width: 759px)');
    function layoutActions() {
      panel.popover = phone.matches ? 'auto' : null;
      renderSessionHeader();
    }
    phone.addEventListener('change', layoutActions);
    layoutActions();
    panel.ontoggle = () => {
      if (panel.matches(':popover-open')) panel.querySelector('select,button:not(:disabled)').focus();
    };
    panel.onkeydown = event => {
      if (!panel.matches(':popover-open') || event.target.matches('select')) return;
      if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
      event.preventDefault();
      const items = [...panel.querySelectorAll('select,button:enabled')].filter(el => el.getClientRects().length);
      const step = event.key === 'ArrowDown' ? 1 : -1;
      items[(items.indexOf(event.target) + step + items.length) % items.length].focus();
    };
    panel.addEventListener('click', event => {
      if (event.target.closest('button')) closeSessionActions();
    }, true);
    const dialog = $('timeline');
    const types = $('activity-type');
    types.add(new Option(tr('Tất cả', 'All'), ''));
    types.add(new Option(tr('Lỗi', 'Errors'), 'failed'));
    for (const category of Object.keys(activityKinds)) types.add(new Option(activityName({category}), category));
    $('btn-timeline').onclick = () => {
      dialog.showModal();
      renderTimeline();
    };
    $('activity-mode').onchange = types.onchange = $('activity-search').oninput = $('follow-activity').onchange = renderTimeline;
    dialog.onclose = () => {
      $('activity-list').replaceChildren();
      $('activity-chart').replaceChildren();
      $('next-error').onclick = null;
    };
    $('activity-inspector').onclose = () => $('activity-body').replaceChildren();
  }

  function createBlockElement(block, idx) {
    const type = block.type;
    if (type === 'system' || block.presentation?.kind === 'context') {
      const alert = document.createElement('div');
      alert.className = 'block-system';
      alert.textContent = block.text.startsWith('<turn_aborted>') ? tr('Đã ngắt lượt', 'Turn interrupted') : block.text;
      return alert;
    }
    if (type === 'user') {
      const view = block.presentation;
      const task = view?.kind === 'task';
      const wrap = document.createElement(task ? 'details' : 'div');
      wrap.className = task ? 'task-event' : 'block-user';
      if (task || view?.kind === 'wake') {
        const label = document.createElement(task ? 'summary' : 'strong');
        label.textContent = task
          ? tr('Tác vụ nền', 'Background task') + ' · ' + view.status
          : tr('Tin nhắn đến', 'Incoming message');
        wrap.append(label);
      }
      const txt = document.createElement('div');
      const message = task ? view.summary : view?.message || block.text || '';
      txt.className = 'md-body prompt-body';
      renderMarkdown(txt, message);
      wrap.append(txt, copyButton(message, tr('Sao chép', 'Copy')));
      if (view) {
        const details = document.createElement('details');
        details.className = 'prompt-details';
        const label = document.createElement('summary');
        label.textContent = tr('Dữ liệu gốc', 'Original input');
        const raw = document.createElement('div');
        raw.textContent = block.text;
        details.append(label, raw);
        wrap.append(details);
      }
      const t = formatClockTime(block.time);
      if (t) {
        const timeEl = document.createElement('div');
        timeEl.className = 'block-time';
        timeEl.textContent = t;
        wrap.appendChild(timeEl);
      }
      return wrap;
    }

    if (type === 'assistant') {
      const wrap = document.createElement('div');
      wrap.className = 'block-assistant';
      const md = document.createElement('div');
      md.className = 'md-body';
      const response = block.citations?.body ?? block.text ?? '';
      renderMarkdown(md, response);
      wrap.append(md, copyButton(response, tr('Sao chép phản hồi', 'Copy response')));
      if (block.citations) {
        const details = document.createElement('details');
        details.className = 'prompt-details';
        const label = document.createElement('summary');
        label.textContent = tr('Nguồn bộ nhớ', 'Memory sources') + ' · ' + formatNumber(block.citations.entries.length);
        details.append(label);
        for (const {source, note} of block.citations.entries) {
          const line = document.createElement('div');
          line.textContent = [source, note].filter(Boolean).join(' — ');
          details.append(line);
        }
        for (const id of block.citations.rollout_ids) {
          const code = document.createElement('code');
          code.textContent = id;
          details.append(code, document.createElement('br'));
        }
        wrap.append(details);
      }
      const t = formatClockTime(block.time);
      if (t) {
        const timeEl = document.createElement('div');
        timeEl.className = 'block-time';
        timeEl.textContent = t;
        wrap.appendChild(timeEl);
      }
      return wrap;
    }

    if (type === 'thinking') {
      const blockKey = 'thinking:' + idx;
      const isOpen = state.uiExpanded.thinkingOpen.has(blockKey)
        ? state.uiExpanded.thinkingOpen.get(blockKey)
        : true; // open by default
      const text = block.text || '';
      const isLong = text.length > THINKING_CLAMP_CHARS;
      const isFull = state.uiExpanded.thinkingFull.has(blockKey);

      const wrap = document.createElement('div');
      wrap.className = 'block-thinking';

      const toggle = document.createElement('button');
      toggle.type = 'button';
      toggle.className = 'thinking-toggle';
      toggle.setAttribute('aria-expanded', String(isOpen));
      toggle.textContent = tr('Suy nghĩ', 'Thinking');

      const body = document.createElement('div');
      body.className = 'thinking-body' + (isLong && !isFull ? ' thinking-clamped' : '');
      body.textContent = text;
      body.hidden = !isOpen;

      let moreBtn = null;
      if (isLong) {
        moreBtn = document.createElement('button');
        moreBtn.type = 'button';
        moreBtn.className = 'btn-show-more';
        moreBtn.textContent = isFull ? tr('Thu gọn', 'Collapse') : tr('Xem thêm', 'Show more');
        moreBtn.hidden = !isOpen;
        moreBtn.addEventListener('click', () => {
          const nextFull = !state.uiExpanded.thinkingFull.has(blockKey);
          if (nextFull) state.uiExpanded.thinkingFull.add(blockKey);
          else state.uiExpanded.thinkingFull.delete(blockKey);
          body.className = 'thinking-body' + (nextFull ? '' : ' thinking-clamped');
          moreBtn.textContent = nextFull ? tr('Thu gọn', 'Collapse') : tr('Xem thêm', 'Show more');
        });
      }

      toggle.addEventListener('click', () => {
        const current = state.uiExpanded.thinkingOpen.has(blockKey)
          ? state.uiExpanded.thinkingOpen.get(blockKey)
          : true;
        const next = !current;
        state.uiExpanded.thinkingOpen.set(blockKey, next);
        toggle.setAttribute('aria-expanded', String(next));
        body.hidden = !next;
        if (moreBtn) moreBtn.hidden = !next;
      });

      wrap.append(toggle, body);
      if (moreBtn) wrap.appendChild(moreBtn);
      return wrap;
    }

    if (type === 'tools') return toolGroup(block, idx);

    return document.createTextNode(block.text || '');
  }

  /* -------------------- SSE Streams -------------------- */

  function setSseBadge(text, mode) {
    dom.sseStatus.textContent = text;
    dom.sseStatus.className = 'sse-badge' + (mode ? ' ' + mode : '');
  }

  function closeSessionStream() {
    clearTimeout(sessionRetry);
    if (sessionEventSource) {
      sessionEventSource.close();
      sessionEventSource = null;
    }
    setSseBadge(tr('Đang chờ', 'Waiting'), '');
  }

  function openSessionStream(key) {
    closeSessionStream();
    if (state.authExpired) return;
    const url = sessionBaseUrl(key.tool, key.scopedId) + '/stream';
    const es = new EventSource(url);
    sessionEventSource = es;
    setSseBadge(tr('Đang kết nối…', 'Connecting…'), 'reconnecting');

    es.onopen = () => {
      if (sessionEventSource !== es) return;
      setSseBadge(tr('Trực tiếp', 'Live'), 'live');
    };

    es.onerror = () => {
      if (sessionEventSource !== es) return;
      if (es.readyState === EventSource.CLOSED) {
        // A restarting desktop may not have indexed the native transcript yet.
        sessionRetry = setTimeout(() => {
          if (sessionEventSource === es && sameKey(key, state.selectedKey) && !state.authExpired) openSessionStream(key);
        }, 5000);
      }
      setSseBadge(tr('Đang kết nối lại…', 'Reconnecting…'), 'reconnecting');
    };

    es.addEventListener('transcript', (ev) => {
      if (sessionEventSource !== es) return;
      let nextEtag = null;
      try {
        const payload = JSON.parse(ev.data);
        nextEtag = payload && payload.etag ? payload.etag : null;
      } catch (_e) {
        nextEtag = ev.data || null;
      }
      if (!nextEtag || nextEtag !== state.transcriptEtag) {
        fetchTranscript(false);
      }
    });

    es.addEventListener('run', (ev) => {
      if (sessionEventSource !== es) return;
      try {
        const runData = JSON.parse(ev.data);
        handleRunUpdate(runData);
      } catch (_e) {
        // ignore malformed chunk
      }
    });

    es.onmessage = (ev) => {
      if (sessionEventSource !== es) return;
      try {
        const payload = JSON.parse(ev.data);
        if (payload && payload.etag && payload.etag !== state.transcriptEtag) {
          fetchTranscript(false);
        } else if (payload && payload.state) {
          handleRunUpdate(payload);
        }
      } catch (_e) {
        fetchTranscript(false);
      }
    };
  }

  function closeRunStream() {
    if (runEventSource) {
      runEventSource.close();
      runEventSource = null;
    }
  }

  function subscribeRunStream(runId) {
    closeRunStream();
    if (!runId || state.authExpired) return;
    const es = new EventSource('/api/runs/' + encodeURIComponent(runId) + '/stream');
    runEventSource = es;

    const handlePayload = (raw) => {
      if (runEventSource !== es) return;
      try {
        const data = JSON.parse(raw);
        if (data && (data.state || data.run_id || data.output || data.stderr || data.error)) {
          const merged = Object.assign({}, state.activeRun || { run_id: runId }, data);
          if (data.chunk && !data.output) {
            merged.output = ((state.activeRun && state.activeRun.output) || '') + data.chunk;
          }
          handleRunUpdate(merged);
        }
      } catch (_e) {
        if (raw) {
          const merged = Object.assign({}, state.activeRun || { run_id: runId }, {
            output: ((state.activeRun && state.activeRun.output) || '') + raw,
          });
          handleRunUpdate(merged);
        }
      }
    };

    es.onmessage = (ev) => handlePayload(ev.data);
    es.addEventListener('run', (ev) => handlePayload(ev.data));
    es.addEventListener('output', (ev) => handlePayload(ev.data));
    es.onerror = () => {
      if (state.activeRun && TERMINAL_RUN_STATES.has(state.activeRun.state)) {
        closeRunStream();
      }
    };
  }

  function handleRunUpdate(runData) {
    if (!runData) return;
    const current = state.activeRun;
    // Session SSE and direct run SSE can arrive in different orders.
    if (current?.run_id && runData.run_id && current.run_id !== runData.run_id &&
        ACTIVE_RUN_STATES.has(current.state) && TERMINAL_RUN_STATES.has(runData.state)) return;
    if (current?.run_id === runData.run_id && TERMINAL_RUN_STATES.has(current?.state) &&
        ACTIVE_RUN_STATES.has(runData.state)) return;
    const prevState = state.activeRun ? state.activeRun.state : null;
    state.activeRun = runData;
    renderRunState();

    if (runData.state && TERMINAL_RUN_STATES.has(runData.state)) {
      if (!TERMINAL_RUN_STATES.has(prevState)) {
        fetchTranscript(false);
        fetchSessions(true);
      }
      closeRunStream();
    }
  }

  /* -------------------- Composer, Send, 409 Force, Cancel -------------------- */

  function terminalLabel(key, fallback) {
    return labels[key] || state.statusInfo?.terminal?.[key] || fallback;
  }

  async function refreshLiveTerminals() {
    if (state.statusInfo?.role !== 'full') return;
    try {
      const res = await apiFetch('/api/pty');
      if (!res.ok) return;
      const terminals = await res.json();
      $('live-terminals').hidden = terminals.length === 0;
      $('live-terminal-links').replaceChildren(...terminals.map(({ pty_id, session }) => {
        const link = document.createElement('a');
        link.href = '/terminal#id=' + encodeURIComponent(pty_id);
        link.textContent = toolLabel(session.tool) + ' · ' + (folderBasename(session.cwd) || pty_id.slice(-8));
        link.title = session.cwd || '';
        return link;
      }));
    } catch (_err) {
      // Terminal listing is independent of transcript refresh.
    }
  }

  async function openTerminal(button, body, draft, onError) {
    if (state.statusInfo?.role !== 'full') return;
    button.disabled = true;
    try {
      const res = await apiFetch('/api/pty', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });
      const data = await readJsonSafe(res);
      if (!res.ok || !data?.pty_id) throw new Error(data?.error || 'Could not open terminal');
      if (draft) {
        try { sessionStorage.setItem('terminal-draft:' + data.pty_id, draft); }
        catch {
          onError(tr('Đã mở terminal nhưng không thể chuyển bản nháp. Mở terminal và dán trực tiếp.', 'Terminal started; could not transfer draft. Open the terminal and paste manually.'));
          return;
        }
      }
      location.assign('/terminal#id=' + encodeURIComponent(data.pty_id));
    } catch (error) {
      if (error?.status !== 401) onError(error.message);
    } finally {
      button.disabled = false;
    }
  }

  function openSessionTerminal(button, draft) {
    const key = state.selectedKey;
    if (!key) return;
    openTerminal(button, { tool: key.tool, resume_id: key.scopedId }, draft,
      composerError);
  }

  function renderConflictBanner() {
    const conflict = state.pendingConflict;
    if (!conflict) {
      dom.conflictBanner.hidden = true;
      return;
    }
    dom.conflictBanner.hidden = false;
    dom.conflictReason.textContent = conflict.reason || tr('Phiên đang chạy ở terminal khác.', 'Session already running in another terminal.');
    dom.btnForceSend.hidden = !conflict.forceAllowed;
    $('btn-type-terminal').hidden = !conflict.terminal;
  }

  function composerError(message = '') {
    $('composer-error').hidden = !message;
    $('composer-error').textContent = message;
  }

  function draftKey(key) {
    return 'aisw-draft:' + (key ? sessionRef(key) : 'new');
  }

  function saveDraft(key, text) {
    try {
      if (text) sessionStorage.setItem(draftKey(key), text);
      else sessionStorage.removeItem(draftKey(key));
    } catch {
      composerError(tr('Không thể lưu bản nháp trong trình duyệt.', 'Could not save the draft in this browser.'));
    }
  }

  function restoreDraft(key, input) {
    try { input.value = sessionStorage.getItem(draftKey(key)) || ''; }
    catch { input.value = ''; }
    if (key) autoResizeTextarea(input);
  }

  function clearDrafts() {
    try {
      for (const k of Object.keys(sessionStorage)) {
        if (k.startsWith('aisw-draft:') || k.startsWith('terminal-draft:')) sessionStorage.removeItem(k);
      }
    } catch {}
    dom.promptInput.value = dom.newPrompt.value = '';
    $('new-options').replaceChildren();
    $('chat-options').replaceChildren();
  }

  function makeButton(label, className, handler) {
    const button = document.createElement('button');
    button.type = 'button';
    button.className = className;
    button.textContent = label;
    button.onclick = handler;
    return button;
  }

  function attachmentSummary(file, label) {
    label.textContent = file.files.length ? Array.from(file.files, f => f.name).join(' · ') : '';
    label.hidden = !file.files.length;
  }

  function localCommand(isNew, command) {
    if (!command.startsWith('/')) return false;
    const node = $(isNew ? 'new-options' : 'chat-options');
    const input = isNew ? dom.newPrompt : dom.promptInput;
    const target = {
      '/model': '.chat-model',
      '/permissions': '.chat-permission',
      '/plan': '.chat-plan',
      '/effort': '.chat-effort',
    }[command];
    if (command !== '/terminal' && (!target || !node.querySelector(target))) return false;
    input.value = '';
    input.dispatchEvent(new Event('input'));
    if (command === '/terminal') {
      $(isNew ? 'btn-new-terminal' : 'btn-session-terminal').click();
    } else {
      const field = node.querySelector(target);
      if (field.disabled) node.querySelector('.chat-plan')?.click();
      if (field.tagName === 'BUTTON') field.click();
      field.focus();
      if (field.tagName === 'SELECT') {
        try { field.showPicker?.(); } catch {}
      }
    }
    return true;
  }

  function buildComposer(isNew) {
    const tool = isNew ? state.newTool : state.selectedKey?.tool;
    const node = $(isNew ? 'new-options' : 'chat-options');
    const prompt = isNew ? dom.newPrompt : dom.promptInput;
    const cap = state.statusInfo?.capabilities?.[tool];
    node.replaceChildren();
    if (!cap) return;
    const row = document.createElement('div');
    row.className = 'chat-controls';
    const commands = document.createElement('div');
    commands.className = 'chat-commands';
    commands.hidden = true;
    const commandNames = new Set();
    if (!isNew) commandNames.add('/new');
    if (cap.model) commandNames.add('/model');
    if (cap.effort?.length) commandNames.add('/effort');
    if (state.statusInfo.role === 'full' && cap.permissions?.length) commandNames.add('/permissions');
    if (cap.plan) commandNames.add('/plan');
    if (state.statusInfo.role === 'full') commandNames.add('/terminal');
    const builtins = [...commandNames];
    for (const name of cap.commands || []) commandNames.add('/' + name.replace(/^\//, ''));
    let lastCommandSync = 0;
    const refresh = () => {
      commands.replaceChildren();
      const prefix = prompt.value.trimStart();
      if (/^\/\S*$/.test(prefix)) {
        // Claude and agy advertise additional commands only after the first turn.
        if (tool !== 'codex' && Date.now() - lastCommandSync > 30000) {
          lastCommandSync = Date.now();
          apiFetch('/api/status').then(res => res.ok ? res.json() : null).then(data => {
            const names = data?.capabilities?.[tool]?.commands;
            if (!names || prompt.oninput !== refresh) return;
            cap.commands = names;
            commandNames.clear();
            for (const name of builtins) commandNames.add(name);
            for (const name of names) commandNames.add('/' + name.replace(/^\//, ''));
            refresh();
          }).catch(() => {});
        }
        for (const name of commandNames) {
          if (!name.startsWith(prefix)) continue;
          commands.append(makeButton(name, 'chip', () => {
            if (localCommand(isNew, name)) return;
            prompt.value = name + ' ';
            prompt.dispatchEvent(new Event('input'));
            prompt.focus();
            commands.hidden = true;
          }));
        }
      }
      commands.hidden = !commands.childElementCount;
    };
    prompt.oninput = refresh;
    prompt.onkeydown = event => {
      if (event.key === 'Tab' && !event.shiftKey && !commands.hidden) {
        event.preventDefault();
        commands.firstChild.click();
      }
      if (event.key === 'Escape' && !commands.hidden) {
        commands.hidden = true;
        event.stopPropagation();
      }
    };
    if (commandNames.size) {
      const slash = makeButton('/', 'btn btn-sm chat-slash', () => {
        if (!prompt.value.trim()) {
          prompt.value = '/';
          prompt.dispatchEvent(new Event('input'));
        } else if (prompt.value.startsWith('/')) refresh();
        prompt.focus();
      });
      slash.setAttribute('aria-label', tr('Lệnh gạch chéo', 'Slash commands'));
      row.append(slash);
    }
    node.append(commands, row);
    if (cap.attachments) {
      const file = document.createElement('input');
      file.type = 'file';
      file.accept = 'image/png,image/jpeg,image/gif,image/webp,text/*,.md,.json,.js,.ts,.rs,.py,.yaml,.yml,.toml,.csv,.log,.diff,.patch';
      file.multiple = true;
      file.hidden = true;
      const attach = makeButton('', 'btn btn-sm chat-add', () => file.click());
      attach.title = tr('Đính kèm ảnh hoặc văn bản (tối đa 4 tệp, 8 MiB)', 'Attach images or text (up to 4 files, 8 MiB)');
      attach.setAttribute('aria-label', attach.title);
      const files = makeButton('', 'chat-files', () => {
        file.value = '';
        attachmentSummary(file, files);
      });
      files.hidden = true;
      files.title = tr('Bỏ tệp đính kèm', 'Remove attachments');
      file.onchange = () => attachmentSummary(file, files);
      row.prepend(attach, file);
      node.append(files);
    }

    if (cap.model) {
      const model = document.createElement('input');
      model.type = 'text';
      model.autocomplete = 'off';
      model.className = 'chat-model';
      model.maxLength = 128;
      model.placeholder = isNew ? 'Model' : state.selectedSession?.model || 'Model';
      model.title = tr('Mã model · để trống dùng mặc định', 'Model ID · leave blank for default');
      model.setAttribute('aria-label', model.title);
      const models = new Set(cap.models || []);
      for (const s of state.sessions) if (s.tool === tool && s.model) models.add(s.model);
      if (models.size) {
        const list = document.createElement('datalist');
        list.id = node.id + '-models';
        for (const id of models) list.append(new Option(id, id));
        model.setAttribute('list', list.id);
        row.append(list);
      }
      row.append(model);
    }
    for (const [field, label, values] of [
      ['effort', 'Effort', cap.effort],
      ['permission', tr('Quyền', 'Permissions'), cap.permissions],
    ]) {
      if (!values?.length) continue;
      const select = document.createElement('select');
      select.className = 'chat-' + field;
      select.setAttribute('aria-label', label);
      select.add(new Option(label, ''));
      for (const option of values) {
        if (option !== 'plan' || !cap.plan) select.add(new Option(option, option));
      }
      row.append(select);
    }
    if (cap.plan) {
      const plan = makeButton('Plan', 'btn btn-sm chat-plan', () => {
        plan.ariaPressed = plan.ariaPressed === 'true' ? 'false' : 'true';
        const permission = row.querySelector('.chat-permission');
        if (permission) permission.disabled = plan.ariaPressed === 'true';
      });
      plan.disabled = Boolean(state.statusInfo.role && state.statusInfo.role !== 'full');
      plan.ariaPressed = String(plan.disabled);
      plan.title = tr('Chỉ lập kế hoạch', 'Plan only');
      row.append(plan);
    }
    refresh();
  }

  async function requestOptions(isNew) {
    const node = $(isNew ? 'new-options' : 'chat-options');
    const options = {};
    for (const key of ['model', 'effort', 'permission']) {
      const input = node.querySelector('.chat-' + key);
      if (input && !input.disabled && input.value.trim()) options[key] = input.value.trim();
    }
    if (node.querySelector('.chat-plan')?.ariaPressed === 'true') options.plan = true;
    if (['bypassPermissions', 'danger-full-access'].includes(options.permission) &&
        !confirm(tr('Chạy với quyền mở rộng trên máy tính?', 'Run with elevated access to this computer?'))) return null;
    const files = Array.from(node.querySelector('input[type=file]')?.files || []);
    if (files.length) {
      if (files.length > 4 || files.reduce((total, f) => total + f.size, 0) > 8 * 1024 * 1024) {
        throw new Error(tr('Chọn tối đa 4 tệp, tổng dung lượng 8 MiB.', 'Choose at most 4 files totalling 8 MiB.'));
      }
      options.attachments = await Promise.all(files.map(async file => {
        const image = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'].includes(file.type);
        if (!image) {
          try {
            const text = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
            if (text.includes('\0')) throw new Error();
          } catch {
            throw new Error(tr('Chỉ nhận ảnh PNG, JPEG, GIF, WebP hoặc văn bản UTF-8.', 'Only PNG, JPEG, GIF, WebP and UTF-8 text are supported.'));
          }
        }
        const data = await new Promise((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(reader.result.split(',')[1]);
          reader.onerror = () => reject(reader.error);
          reader.readAsDataURL(file);
        });
        return { name: file.name, mime: image ? file.type : 'text/plain', data };
      }));
    }
    return options;
  }

  function clearAttachments(isNew) {
    const node = $(isNew ? 'new-options' : 'chat-options');
    const file = node.querySelector('input[type=file]');
    if (file) {
      file.value = '';
      attachmentSummary(file, node.querySelector('.chat-files'));
    }
    const commands = node.querySelector('.chat-commands');
    if (commands) {
      commands.hidden = true;
      commands.replaceChildren();
    }
  }

  async function runCommand(run, action, body) {
    const res = await apiFetch('/api/runs/' + encodeURIComponent(run.run_id) + '/' + action, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });
    if (!res.ok) throw new Error((await readJsonSafe(res))?.error || res.statusText || String(res.status));
  }

  function renderApproval(run, panel) {
    const approval = ACTIVE_RUN_STATES.has(run?.state) ? run.approval : null;
    const id = approval ? run.run_id + ':' + approval.request_id : '';
    if (id === panel.dataset.request) return;
    panel.dataset.request = id;
    panel.hidden = !approval;
    panel.replaceChildren();
    if (!approval) return;
    const title = document.createElement('strong');
    title.textContent = approval.title || tr('Đang chờ xác nhận', 'Waiting for approval');
    const detail = document.createElement('pre');
    detail.textContent = typeof approval.detail === 'string' ? approval.detail : JSON.stringify(approval.detail || '', null, 2);
    detail.hidden = !detail.textContent;
    panel.append(title, detail);
    const questions = [];
    for (const q of approval.questions || []) {
      const label = document.createElement('label');
      label.textContent = q.question;
      const input = document.createElement(q.options?.length ? 'select' : 'input');
      if (q.options?.length) {
        input.add(new Option(tr('Chọn câu trả lời…', 'Choose an answer…'), ''));
        for (const value of q.options) input.add(new Option(value, value));
      } else {
        input.type = 'text';
        input.autocomplete = 'off';
      }
      label.append(input);
      panel.append(label);
      questions.push([q.id, input]);
    }
    const actions = document.createElement('div');
    actions.className = 'approval-actions';
    const status = document.createElement('span');
    status.setAttribute('role', 'status');
    const respond = async decision => {
      const entries = questions.map(([key, input]) => [key, input.value.trim()]);
      if (decision !== 'deny' && entries.some(([, value]) => !value)) {
        status.textContent = tr('Vui lòng trả lời các câu hỏi.', 'Please answer each question.');
        return;
      }
      for (const button of actions.children) button.disabled = true;
      try {
        const body = { request_id: approval.request_id, decision };
        if (decision !== 'deny' && entries.length) body.answers = Object.fromEntries(entries);
        await runCommand(run, 'approve', body);
        status.textContent = tr('Đã gửi', 'Sent');
      } catch (err) {
        status.textContent = err.message;
        for (const button of actions.children) button.disabled = false;
      }
    };
    actions.append(makeButton(tr('Từ chối', 'Deny'), 'btn btn-sm', () => respond('deny')));
    if (approval.allow_session && !questions.length) {
      actions.append(makeButton(tr('Cho phép cả phiên', 'Allow for session'), 'btn btn-sm', () => respond('session')));
    }
    actions.append(makeButton(questions.length ? tr('Trả lời', 'Answer') : tr('Cho phép lần này', 'Allow once'),
      'btn btn-sm btn-primary', () => respond('allow')));
    panel.append(actions, status);
  }

  function setSteer(run, button, input, onError) {
    button.hidden = !run?.can_steer || run.state !== 'running' || !!run.approval;
    if (button.hidden) return;
    button.onclick = async () => {
      const text = input.value.trim();
      if (!text) { input.focus(); return; }
      button.disabled = true;
      onError('');
      try {
        await runCommand(run, 'steer', { text });
        if (input.value.trim() === text && (input !== dom.promptInput || state.activeRun?.run_id === run.run_id)) {
          input.value = '';
          input.dispatchEvent(new Event('input'));
        }
      } catch (err) {
        onError(err.message);
      } finally {
        button.disabled = false;
      }
    };
  }

  function renderNewRunControls(run) {
    renderApproval(run, $('new-approval'));
    const row = $('new-steer');
    const button = row.querySelector('button');
    const input = row.querySelector('input');
    if (!run) input.value = '';
    setSteer(run, button, input, setNewError);
    row.hidden = button.hidden;
    input.onkeydown = event => {
      if (event.key === 'Enter' && !event.isComposing) {
        event.preventDefault();
        button.click();
      }
    };
  }

  function renderStream(run) {
    const stream = $('stream-response');
    const text = run && ['running', 'done'].includes(run.state) ? run.output : '';
    const last = state.transcriptBlocks.findLast(block => block.type === 'assistant' || block.type === 'user');
    const showing = Boolean(text && !(last?.type === 'assistant' && last.text?.trim().endsWith(text.trim())));
    if (stream.hidden === !showing && markdownSources.get(stream) === (showing ? text : '')) return;
    const atBottom = isTranscriptNearBottom();
    stream.hidden = !showing;
    renderMarkdown(stream, showing ? text : '');
    if (atBottom) scrollTranscriptToBottom();
    else if (showing) dom.btnScrollBottom.hidden = false;
  }

  function renderRunState() {
    const run = state.activeRun;
    renderApproval(run, $('run-approval'));
    setSteer(run, $('btn-steer'), dom.promptInput, composerError);
    renderStream(run);
    if (!run || !run.state) {
      dom.runBanner.hidden = true;
      dom.btnStop.hidden = true;
      return;
    }

    const st = run.state;
    const isActive = ACTIVE_RUN_STATES.has(st);
    dom.btnStop.hidden = !isActive;

    const queuedCount = Number(run.queued_count ?? run.queued ?? 0);
    let label = RUN_STATE_LABELS[st] || st;
    if (st === 'running') label = tr('Đang chạy…', 'Running…');
    if (queuedCount > 0) label += tr(' (hàng đợi: ', ' (queued: ') + formatNumber(queuedCount) + ')';
    if (st === 'failed' && run.exit_code !== undefined && run.exit_code !== null) {
      label += tr(' (mã thoát ', ' (exit code ') + run.exit_code + ')';
    }
    if (run.error) {
      label += ' — ' + run.error;
    }

    dom.runBanner.hidden = false;
    dom.runBanner.className = 'run-banner ' + (isActive ? 'running' : st === 'failed' ? 'failed' : 'done');
    if (run.adapter) label += ' · ' + run.adapter;
    if (run.model) label += ' · ' + run.model;
    if (run.usage?.total) label += ' · ' + formatNumber(run.usage.total) + ' tokens';
    if (run.usage?.context) label += ' · Context: ' + formatNumber(run.usage.context);
    dom.runBannerText.textContent = label;
    dom.btnRunDismiss.hidden = isActive;

    const logText = run.stderr || run.output || '';
    if (st === 'failed' && logText) {
      const lines = String(logText).trim().split('\n').slice(-8).join('\n');
      dom.runBannerLog.hidden = false;
      dom.runBannerLog.textContent = lines;
    } else {
      dom.runBannerLog.hidden = true;
      dom.runBannerLog.textContent = '';
    }
  }

  function affinityText(s) {
    return [tr('CLI hiện tại: ', 'Current CLI: ') + (s.affinity.current || '?'),
      s.account_label && tr('Trước đây (ước tính): ', 'Previous (estimated): ') + s.account_label,
      s.affinity.preferred && tr('Ưu tiên dự án: ', 'Project preference: ') + s.affinity.preferred].filter(Boolean).join(' · ');
  }

  async function sendPrompt(text, force) {
    if (document.body.dataset.access === 'viewer' || state.selectedSession?.origin || !state.selectedKey || !text.trim() || state.authExpired || dom.btnSend.disabled) return;
    const key = state.selectedKey;
    if (!force && state.selectedSession?.affinity?.mismatch &&
        !window.confirm(affinityText(state.selectedSession) + '\n' + tr('Tiếp tục với CLI hiện tại?', 'Continue using the current CLI?'))) return;
    const url = sessionBaseUrl(key.tool, key.scopedId) + '/prompt';
    composerError();
    dom.btnSend.disabled = true;
    dom.btnForceSend.disabled = true;

    try {
      const options = await requestOptions(false);
      if (!options || !sameKey(key, state.selectedKey)) return;
      const body = { text, force, ...options };
      const res = await apiFetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });

      const data = await readJsonSafe(res);
      if (!sameKey(key, state.selectedKey)) {
        if (res.ok) {
          try {
            if (sessionStorage.getItem(draftKey(key)) === text) saveDraft(key, '');
          } catch {}
        }
        return;
      }

      if (res.status === 409) {
        const reason =
          (data && (data.reason || data.send_block_reason || data.error || data.message)) ||
          tr('Phiên đang chạy ở terminal khác.', 'Session already running in another terminal.');
        state.pendingConflict = {
          text, reason, forceAllowed: data?.force_allowed === true,
          terminal: ['terminal_required', 'terminal_active'].includes(data?.code),
        };
        renderConflictBanner();
        return;
      }

      if (!res.ok) {
        const msg = (data && (data.error || data.message)) || (tr('Lỗi gửi yêu cầu (', 'Send failed (') + res.status + ').');
        composerError(msg);
        return;
      }

      state.pendingConflict = null;
      renderConflictBanner();
      if (dom.promptInput.value === text) {
        dom.promptInput.value = '';
        saveDraft(key, '');
        clearAttachments(false);
        autoResizeTextarea(dom.promptInput);
      }

      const runId = data && data.run_id ? data.run_id : null;
      handleRunUpdate({
        run_id: runId,
        state: (data && data.state) || 'running',
        queued_count: data && data.queued_count,
      });
      if (runId) {
        subscribeRunStream(runId);
      }
      fetchSessions(true);
    } catch (err) {
      if (err && err.status === 401) return;
      if (sameKey(key, state.selectedKey)) composerError(err.message || tr('Không thể gửi yêu cầu tới máy chủ.', 'Cannot send request to server.'));
    } finally {
      dom.btnSend.disabled = false;
      dom.btnForceSend.disabled = false;
    }
  }

  async function cancelRun(runId) {
    if (!runId || state.authExpired) return;
    try {
      await apiFetch('/api/runs/' + encodeURIComponent(runId) + '/cancel', { method: 'POST' });
    } catch (_err) {
      // ignore; SSE/poll will update state
    }
  }

  /* -------------------- New Session Modal & Folder Browser -------------------- */

  function setNewError(msg) {
    if (!msg) {
      dom.newError.hidden = true;
      dom.newError.textContent = '';
    } else {
      dom.newError.hidden = false;
      dom.newError.textContent = msg;
    }
  }

  async function refreshPendingRuns() {
    try {
      const response = await apiFetch('/api/runs');
      if (!response.ok) return;
      const {runs, saved} = await response.json();
      const panel = $('pending-runs');
      panel.hidden = !runs.length && saved;
      panel.querySelector('summary').textContent = saved
        ? tr('Chưa liên kết phiên', 'Unlinked runs') + ' · ' + formatNumber(runs.length)
        : tr('Không thể lưu bản khôi phục', 'Recovery storage unavailable');
      $('pending-links').replaceChildren(...runs.map(run => {
        const link = document.createElement('a');
        link.href = '#run/' + run.run_id;
        link.textContent = [TOOL_LABELS[run.tool], RUN_STATE_LABELS[run.state] || run.state,
          new Date(run.time).toLocaleString()].join(' · ');
        return link;
      }));
    } catch { /* The session list reports connection errors. */ }
  }

  function closeNewRunWatchers() {
    runWatch++;
    clearTimeout(newRunPollTimer);
    newRunPollTimer = null;
  }

  function openNewSessionModal() {
    if (document.body.dataset.access === 'viewer') return;
    setNewError('');
    state.newRun = null;
    renderNewRunControls(null);
    dom.newSessionForm.classList.remove('watching');
    $('new-modal-title').textContent = tr('Phiên mới', 'New session');
    $('btn-new-cancel').textContent = tr('Hủy', 'Cancel');
    closeNewRunWatchers();
    dom.newRunPanel.hidden = true;
    dom.newRunOutput.hidden = true;
    renderMarkdown(dom.newRunOutput, '');
    $('new-run-prompt').hidden = true;
    dom.btnNewStop.hidden = true;
    dom.btnNewStart.disabled = false;

    if (!dom.newCwd.value && !state.selectedSession?.origin && state.selectedSession?.project_dir) {
      dom.newCwd.value = state.selectedSession.project_dir;
    }

    if (!dom.newPrompt.value) restoreDraft(null, dom.newPrompt);
    buildComposer(true);
    if (!dom.viewNew.open) dom.viewNew.showModal();
    loadFolders(dom.newCwd.value.trim());
  }

  function closeNewSessionModal() {
    closeNewRunWatchers();
    dom.viewNew.close();
    state.newRun = null;
    if (window.location.hash === '#new' || location.hash.startsWith('#run/')) {
      window.location.hash = state.selectedKey
        ? '#session/' + encodeURIComponent(state.selectedKey.tool) + '/' + encodeURIComponent(state.selectedKey.scopedId)
        : '#sessions';
    }
  }

  function collectRecentDirs(apiRecent) {
    const seen = new Set();
    const out = [];
    const pushDir = (dir) => {
      if (!dir) return;
      const clean = String(dir).trim();
      if (!clean || seen.has(clean)) return;
      seen.add(clean);
      out.push(clean);
    };
    if (Array.isArray(apiRecent)) apiRecent.forEach(pushDir);
    for (let i = 0; i < state.sessions.length; i += 1) {
      pushDir(state.sessions[i].project_dir);
    }
    return out.slice(0, 10);
  }

  async function loadFolders(pathQuery) {
    if (state.authExpired) return;
    dom.folderStatus.hidden = false;
    dom.folderStatus.textContent = tr('Đang tải danh sách thư mục…', 'Loading folders…');

    try {
      const url = '/api/folders?path=' + encodeURIComponent(pathQuery || '');
      const res = await apiFetch(url);
      const data = await readJsonSafe(res);
      if (data?.privacy) {
        dom.folderStatus.textContent = tr('Chế độ riêng tư · Nhập đường dẫn thủ công', 'Privacy mode · Enter the path manually');
        dom.folderList.replaceChildren();
        $('folder-current').textContent = '';
        renderRecentFolders([]);
        return;
      }
      if (!res.ok) {
        dom.folderStatus.textContent = (data && (data.error || data.message)) || tr('Không đọc được thư mục.', 'Cannot read folder.');
        dom.folderList.replaceChildren();
        renderRecentFolders(collectRecentDirs([]));
        return;
      }

      const current = (data && (data.current || data.path)) || pathQuery || '';
      const parent = data && data.parent !== undefined ? data.parent : parentPath(current);
      const folders = Array.isArray(data && (data.folders || data.dirs || data.entries))
        ? (data.folders || data.dirs || data.entries)
        : [];
      const recent = collectRecentDirs(data && data.recent);

      state.folderBrowser = {
        current,
        parent,
        folders,
        recent,
        allowedRoots: (data && data.allowed_roots) || [],
      };

      if (current && !dom.newCwd.value.trim()) {
        dom.newCwd.value = current;
      }

      renderRecentFolders(recent);
      renderFolderBrowser();
    } catch (err) {
      if (err && err.status === 401) return;
      dom.folderStatus.textContent = tr('Lỗi kết nối khi duyệt thư mục.', 'Lost connection while browsing folders.');
    }
  }

  function renderRecentFolders(recent) {
    dom.recentFolders.replaceChildren();
    if (!recent || recent.length === 0) {
      dom.recentFoldersWrap.hidden = true;
      return;
    }
    dom.recentFoldersWrap.hidden = false;
    for (let i = 0; i < recent.length; i += 1) {
      const dir = recent[i];
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'recent-folder-btn';
      btn.textContent = folderBasename(dir) || dir;
      btn.title = dir;
      btn.addEventListener('click', () => {
        dom.newCwd.value = dir;
        loadFolders(dir);
      });
      dom.recentFolders.appendChild(btn);
    }
  }

  function renderFolderBrowser() {
    const { current, parent, folders } = state.folderBrowser;
    dom.folderCurrent.textContent = current || tr('(Thư mục gốc)', '(Root)');
    dom.btnFolderUp.disabled = !parent && !parentPath(current);
    dom.folderList.replaceChildren();

    if (!folders || folders.length === 0) {
      dom.folderStatus.hidden = false;
      dom.folderStatus.textContent = tr('Không có thư mục con.', 'No subfolders.');
      return;
    }

    dom.folderStatus.hidden = true;
    const frag = document.createDocumentFragment();
    for (let i = 0; i < folders.length; i += 1) {
      const entry = folders[i];
      const name = typeof entry === 'string' ? entry : (entry && (entry.name || entry.path)) || '';
      const full = typeof entry === 'object' && entry && entry.path ? entry.path : joinPath(current, name);
      if (!name) continue;

      const row = document.createElement('button');
      row.type = 'button';
      row.className = 'folder-row';
      row.textContent = '📁 ' + name;
      row.title = full;
      row.addEventListener('click', () => {
        dom.newCwd.value = full;
        loadFolders(full);
      });
      frag.appendChild(row);
    }
    dom.folderList.appendChild(frag);
  }

  async function startNewSession(e) {
    e.preventDefault();
    if (document.body.dataset.access === 'viewer' || state.authExpired || dom.btnNewStart.disabled) return;
    setNewError('');

    const watch = runWatch;
    const tool = state.newTool;
    const cwd = dom.newCwd.value.trim();
    const text = dom.newPrompt.value.trim();
    if (localCommand(true, text)) return;

    if (!cwd) {
      setNewError(tr('Vui lòng chọn hoặc nhập thư mục làm việc.', 'Select or enter a working directory.'));
      return;
    }
    if (!text) {
      setNewError(tr('Vui lòng nhập yêu cầu đầu tiên.', 'Enter the first prompt.'));
      return;
    }

    dom.btnNewStart.disabled = true;

    try {
      const options = await requestOptions(true);
      if (watch !== runWatch) return;
      if (!options) { dom.btnNewStart.disabled = false; return; }
      const res = await apiFetch('/api/sessions/new', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ tool, cwd, text, ...options }),
      });

      const data = await readJsonSafe(res);
      if (!res.ok) {
        setNewError((data && (data.error || data.message)) || (tr('Không tạo được phiên (', 'Cannot start session (') + res.status + ').'));
        dom.btnNewStart.disabled = false;
        return;
      }

      const runId = data && data.run_id;
      if (!runId) {
        setNewError(tr('Máy chủ không trả về run_id.', 'Server did not return a run ID.'));
        dom.btnNewStart.disabled = false;
        return;
      }

      if (watch !== runWatch) {
        refreshPendingRuns();
        return;
      }
      if (dom.newPrompt.value.trim() === text) {
        dom.newPrompt.value = '';
        saveDraft(null, '');
        clearAttachments(true);
      }
      if (dom.viewNew.open) {
        history.replaceState(null, '', '#run/' + runId);
        watchNewSessionRun(runId);
      }
      refreshPendingRuns();
    } catch (err) {
      if (err && err.status === 401) return;
      setNewError(err.message || tr('Không thể kết nối tới máy chủ.', 'Cannot reach server.'));
      dom.btnNewStart.disabled = false;
    }
  }

  function watchNewSessionRun(runId) {
    closeNewRunWatchers();
    const watch = runWatch;
    state.newRun = { run_id: runId };
    dom.newSessionForm.classList.add('watching');
    dom.btnNewStart.disabled = true;
    if (!dom.viewNew.open) dom.viewNew.showModal();
    dom.newRunPanel.hidden = false;
    dom.newRunOutput.hidden = true;
    $('new-run-prompt').hidden = true;
    dom.btnNewStop.hidden = true;
    $('new-modal-title').textContent = tr('Theo dõi phiên', 'Session progress');
    $('btn-new-cancel').textContent = tr('Đóng', 'Close');
    dom.newRunStatus.textContent = tr('Đang đồng bộ…', 'Syncing…');
    setNewError('');
    renderNewRunControls(null);

    const poll = async () => {
      try {
        const res = await apiFetch('/api/runs/' + encodeURIComponent(runId));
        const data = await readJsonSafe(res);
        if (watch !== runWatch) return;
        if (res.status === 404) {
          setNewError(tr('Không tìm thấy lượt chạy. Hãy kiểm tra danh sách phiên.', 'Run not found. Check your sessions.'));
          return;
        }
        if (!res.ok || !data) throw new Error();
        state.newRun = data;
        const id = data.scoped_id || data.session_id;
        if (id) {
          closeNewRunWatchers();
          dom.viewNew.close();
          state.newRun = null;
          const key = { tool: data.tool, scopedId: id };
          history.replaceState(null, '', '#session/' + encodeURIComponent(key.tool) + '/' + encodeURIComponent(id));
          openSession(key);
          handleRunUpdate(data);
          if (ACTIVE_RUN_STATES.has(data.state)) fetchSessions(true);
          return;
        }
        setNewError('');
        renderNewRunControls(data);
        dom.btnNewStop.hidden = !ACTIVE_RUN_STATES.has(data.state);
        dom.newRunStatus.textContent = TOOL_LABELS[data.tool] + ' · ' + (RUN_STATE_LABELS[data.state] || data.state);
        const prompt = $('new-run-prompt');
        prompt.hidden = !data.prompt;
        renderMarkdown(prompt, data.prompt || '');
        renderMarkdown(dom.newRunOutput, data.output || '');
        dom.newRunOutput.hidden = !data.output;
        if (!ACTIVE_RUN_STATES.has(data.state)) {
          setNewError(data.error || tr('Chưa nhận được ID phiên gốc. Kết quả vẫn ở đây, không tự gửi lại.',
            'No native session ID. The result stays here; nothing was resubmitted.'));
          return;
        }
        if (data.saved === false) setNewError(tr('Không thể lưu bản khôi phục.', 'Recovery data could not be saved.'));
      } catch {
        if (watch !== runWatch || state.authExpired) return;
        dom.newRunStatus.textContent = tr('Đang kết nối lại…', 'Reconnecting…');
      }
      if (watch === runWatch) newRunPollTimer = setTimeout(poll, 1000);
    };
    poll();
  }

  /* -------------------- Shared Helpers for Desktop Pages -------------------- */

  function providerDisplayName(slug) {
    const norm = normTool(slug);
    return PROVIDER_NAMES[norm] || String(slug || tr('Công cụ', 'Tool'));
  }

  function formatResetTime(iso) {
    if (!iso) return '';
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return '';

    const now = new Date();
    const sameDay =
      date.getFullYear() === now.getFullYear() &&
      date.getMonth() === now.getMonth() &&
      date.getDate() === now.getDate();

    const clock = date.toLocaleTimeString(document.documentElement.lang, { hour: '2-digit', minute: '2-digit' });
    const dayStr = sameDay
      ? clock
      : date.toLocaleDateString(document.documentElement.lang, { day: '2-digit', month: '2-digit' }) + ' ' + clock;

    const diffMs = date.getTime() - Date.now();
    if (diffMs <= 0) return dayStr + tr(' (đã qua)', ' (elapsed)');

    const totalMin = Math.floor(diffMs / 60000);
    if (totalMin < 1) return dayStr + tr(' (còn < 1 phút)', ' (< 1 min remaining)');
    const days = Math.floor(totalMin / (60 * 24));
    const hours = Math.floor((totalMin % (60 * 24)) / 60);
    const mins = totalMin % 60;

    let rel = '';
    if (days > 0) {
      rel = days + tr(' ngày', ' d') + (hours > 0 ? ' ' + hours + tr(' giờ', ' h') : '');
    } else if (hours > 0) {
      rel = hours + tr(' giờ', ' h') + (mins > 0 ? ' ' + mins + tr(' phút', ' min') : '');
    } else {
      rel = mins + tr(' phút', ' min');
    }
    return dayStr + tr(' (còn ', ' (remaining: ') + rel + ')';
  }

  function showPageBanner(el, message, kind) {
    if (!el || state.authExpired) return;
    if (!message) {
      el.hidden = true;
      el.replaceChildren();
      return;
    }
    el.hidden = false;
    window.RemoteUI.toast(message);
    el.className = 'banner page-banner' + (kind ? ' banner-' + kind : '');
    el.replaceChildren();
    const msg = document.createElement('span');
    msg.textContent = message;
    el.appendChild(msg);
  }

  function clearQuotaRefreshTimers() {
    for (let i = 0; i < quotaRefreshTimers.length; i += 1) {
      clearTimeout(quotaRefreshTimers[i]);
    }
    quotaRefreshTimers = [];
  }

  function scheduleQuotaRefreshes() {
    clearQuotaRefreshTimers();
    const refreshQuota = () => {
      if (state.authExpired) return;
      if (state.currentPage === 'quota') fetchOverview(true);
    };
    quotaRefreshTimers.push(setTimeout(refreshQuota, 2000));
    quotaRefreshTimers.push(setTimeout(refreshQuota, 5000));
  }

  function updateSessionsNavBadge(runningCount) {
    if (!dom.navBadgeSessions) return;
    const count = Number(runningCount);
    if (Number.isFinite(count) && count > 0) {
      dom.navBadgeSessions.hidden = false;
      dom.navBadgeSessions.textContent = formatNumber(count);
    } else {
      dom.navBadgeSessions.hidden = true;
      dom.navBadgeSessions.textContent = '';
    }
  }

  /* -------------------- Quota -------------------- */

  async function fetchOverview(silent) {
    if (state.authExpired) return;
    try {
      const res = await apiFetch('/api/overview');
      const data = await readJsonSafe(res);
      if (res.status === 503) {
        setStatusPill(tr('Đang khởi động', 'Starting'), 'err');
        if (!silent) {
          showPageBanner(dom.overviewBanner, tr('Ứng dụng desktop đang khởi động hoặc chưa sẵn sàng dữ liệu (503).', 'Desktop is starting or data is unavailable (503).'), 'warning');
        }
        return;
      }
      if (!res.ok) {
        setStatusPill(tr('Lỗi tải', 'Load failed'), 'err');
        if (!silent) {
          showPageBanner(dom.overviewBanner, (data && data.error) || (tr('Không tải được tổng quan (', 'Cannot load overview (') + res.status + ').'));
        }
        return;
      }
      const dialog = $('quota-details');
      if (dialog.open) {
        const current = Object.values(data?.providers || {}).flat().find(p => p.id === dialog.dataset.profile);
        if (!current || $('detail-name').textContent !== (current.label || current.id)) dialog.close();
      }
      state.overview = data || { providers: {}, running: 0, attention: 0 };
      state.overviewLoadedOnce = true;
      updateSessionsNavBadge(data && data.running);
      setStatusPill(tr('Trực tuyến', 'Online'), 'ok');
      if (!silent) showPageBanner(dom.overviewBanner, '');
      if (!dialog.open && !dom.modalConfirm.open) renderOverview();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill(tr('Mất kết nối', 'Disconnected'), 'err');
      if (!silent) showPageBanner(dom.overviewBanner, tr('Không thể kết nối tới máy chủ.', 'Cannot reach server.'));
    }
  }

  function renderOverview() {
    const ov = state.overview;
    const selected = state.accountFilter.provider;
    dom.btnOverviewCheckAll.disabled = state.quotaBusy.has(selected ? 'provider:' + selected : 'all');
    dom.btnOverviewCheckAll.textContent = selected ? labels.check + ' · ' + providerDisplayName(selected) : labels.all;
    dom.overviewKpi.replaceChildren();

    if (!ov) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = state.overviewLoadedOnce ? tr('Chưa có dữ liệu tổng quan.', 'No overview yet.') : tr('Đang tải tổng quan…', 'Loading overview…');
      dom.overviewProviders.replaceChildren(empty);
      return;
    }

    const providersMap = ov.providers || {};
    let totalProfiles = 0;
    let activeCount = 0;
    let providerCount = 0;

    const keys = collectProviderKeys(providersMap);
    for (let i = 0; i < keys.length; i += 1) {
      const list = Array.isArray(providersMap[keys[i]]) ? providersMap[keys[i]] : [];
      if (list.length > 0) providerCount += 1;
      totalProfiles += list.length;
      for (let j = 0; j < list.length; j += 1) {
        if (list[j] && list[j].active) activeCount += 1;
      }
    }

    const kpis = [
      {
        label: tr('Phiên đang làm', 'Working sessions'),
        value: formatNumber(ov.running ?? 0),
        sub: tr('Nhấn để mở danh sách phiên', 'Open session list'),
        accent: Number(ov.running) > 0 ? 'accent-success' : '',
        onClick: () => switchPage('sessions'),
      },
      {
        label: tr('Cần chú ý', 'Needs attention'),
        value: formatNumber(ov.attention ?? 0),
        sub: Number(ov.attention) > 0 ? tr('Có mục cần kiểm tra', 'Check pending items') : tr('Không có cảnh báo', 'No alerts'),
        accent: Number(ov.attention) > 0 ? 'accent-warning' : '',
      },
      {
        label: tr('Tài khoản đang dùng', 'Active accounts'),
        value: formatNumber(activeCount) + ' / ' + formatNumber(providerCount),
        sub: tr('Theo công cụ có hồ sơ', 'Across configured tools'),
        accent: 'accent-cyan',
      },
      {
        label: tr('Tổng hồ sơ AI', 'AI profiles'),
        value: formatNumber(totalProfiles),
        sub: tr('Đã lưu (không gồm lưu trữ)', 'Excludes archived profiles'),
        accent: '',
      },
    ];

    for (let i = 0; i < kpis.length; i += 1) {
      const item = kpis[i];
      const card = document.createElement(item.onClick ? 'button' : 'div');
      if (item.onClick) {
        card.type = 'button';
        card.addEventListener('click', item.onClick);
      }
      card.className =
        'kpi-card' +
        (item.onClick ? ' is-clickable' : '');

      const lbl = document.createElement('div');
      lbl.className = 'kpi-label';
      lbl.textContent = item.label;

      const val = document.createElement('div');
      val.className = 'kpi-value' + (item.accent ? ' ' + item.accent : '');
      val.textContent = item.value;

      card.title = item.sub;
      card.setAttribute('aria-description', item.sub);
      card.append(val, lbl);
      dom.overviewKpi.appendChild(card);
    }

    window.RemoteUI.quotaSummary(providersMap, ov.pools, openSwitchConfirm, ov.inventory);
    renderProviderGroups(dom.overviewProviders, providersMap, state.accountFilter, dom.overviewBanner);
  }

  function collectProviderKeys(providersMap) {
    const keys = [];
    for (let i = 0; i < PROVIDER_ORDER.length; i += 1) {
      const slug = PROVIDER_ORDER[i];
      if (Object.prototype.hasOwnProperty.call(providersMap, slug)) {
        keys.push(slug);
      }
    }
    const extra = Object.keys(providersMap || {});
    for (let i = 0; i < extra.length; i += 1) {
      if (!keys.includes(extra[i])) keys.push(extra[i]);
    }
    return keys;
  }

  function renderProviderGroups(container, providersMap, filterOpts, bannerEl) {
    const collapsed = new Set([...container.querySelectorAll('[aria-expanded=false]')].map(el => el.dataset.provider));
    const focused = document.activeElement?.dataset.quotaFocus;
    container.replaceChildren();
    const filterProvider = normTool(filterOpts && filterOpts.provider);
    const query = String((filterOpts && filterOpts.q) || '').trim().toLowerCase();
    const keys = collectProviderKeys(providersMap);

    let renderedGroups = 0;
    const frag = document.createDocumentFragment();

    for (let i = 0; i < keys.length; i += 1) {
      const slug = keys[i];
      const normSlug = normTool(slug);
      if (filterProvider && normSlug !== filterProvider) continue;

      const rawList = Array.isArray(providersMap[slug]) ? providersMap[slug] : [];
      const filtered = rawList.filter((p) => {
        if (!p) return false;
        if (!query) return true;
        const hay = [p.label, p.plan, p.id].filter(Boolean).join(' ').toLowerCase();
        return hay.includes(query);
      });

      if (query && filtered.length === 0) continue;

      // Sort active profile first while keeping original relative order
      const sorted = filtered.slice().sort((a, b) => Number(Boolean(b.active)) - Number(Boolean(a.active)));

      const group = document.createElement('section');
      group.className = 'provider-group';

      const head = document.createElement('div');
      head.className = 'provider-group-head';

      const titleWrap = makeButton(providerDisplayName(normSlug), 'provider-toggle', () => {
        rows.hidden = !rows.hidden;
        titleWrap.setAttribute('aria-expanded', String(!rows.hidden));
      });
      const rows = node('div', 'profile-rows');
      rows.hidden = !query && collapsed.has(normSlug);
      titleWrap.dataset.provider = normSlug;
      titleWrap.dataset.quotaFocus = normSlug;
      titleWrap.setAttribute('aria-expanded', String(!rows.hidden));
      const countEl = document.createElement('span');
      countEl.className = 'provider-count';
      countEl.textContent = formatNumber(sorted.length) + (sorted.length === 1 ? ' ' + labels.account : tr(' tài khoản', ' accounts'));

      titleWrap.append(countEl);

      const providerBusyKey = 'provider:' + normSlug;
      const checkBtn = document.createElement('button');
      checkBtn.type = 'button';
      checkBtn.dataset.quotaFocus = providerBusyKey;
      checkBtn.className = 'btn btn-ghost btn-xs';
      checkBtn.disabled = state.quotaBusy.has(providerBusyKey) ||
        !sorted.some(p => !p.checking && !p.blocked_until && p.eligible !== false);
      checkBtn.textContent = state.quotaBusy.has(providerBusyKey) ? tr('Đang kiểm tra…', 'Checking…') : tr('Kiểm tra quota', 'Check quota');
      checkBtn.addEventListener('click', () => {
        triggerQuotaCheck({ provider: normSlug }, bannerEl);
      });

      head.append(titleWrap, checkBtn);
      group.append(head, rows);

      if (sorted.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'quota-empty';
        empty.textContent = tr('Chưa có hồ sơ nào cho công cụ này.', 'No profiles for this tool.');
        rows.appendChild(empty);
      } else {
        for (const profile of sorted) rows.append(profileRow(normSlug, profile, bannerEl));
      }

      frag.appendChild(group);
      renderedGroups += 1;
    }

    if (renderedGroups === 0) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = query
        ? tr('Không tìm thấy tài khoản nào khớp từ khóa.', 'No accounts match your search.')
        : tr('Chưa có tài khoản AI nào được lưu.', 'No accounts saved yet.');
      container.appendChild(empty);
      return;
    }

    container.append(axisHeader(), frag);
    if (focused) {
      [...container.querySelectorAll('[data-quota-focus]')].find(el => el.dataset.quotaFocus === focused)?.focus({preventScroll:true});
    }
  }

  function meter(bucket, threshold, title, detail = false) {
    const row = node('div', 'quota-row');
    const head = node('div', 'quota-head');
    const pct = bucket?.remaining_percent;
    const valid = !bucket?.disabled && Number.isFinite(pct);
    const low = valid && bucket.counted === true && pct < threshold;
    const value = valid ? Math.max(0, Math.min(100, pct)) : 0;
    const text = bucket?.disabled ? tr('Đã tắt', 'Disabled') : valid ? Math.round(value) + '%' : '—';
    head.append(node('span','quota-label',title), node('span',low ? 'quota-pct alert-value' : 'quota-pct',text));
    const track = node('div','quota-track');
    const fill = node('div', 'quota-fill ' + (low ? 'low' : bucket?.counted === false ? 'disabled' : 'high'));
    fill.style.width = value + '%';
    track.append(fill);
    const reset = formatResetTime(bucket?.reset_at);
    const stamp = node('small', 'quota-reset', reset ? (detail ? reset : reset.split(' (')[0]) : '—');
    stamp.title = reset;
    row.append(head,track,stamp);
    return row;
  }

  function axisHeader() {
    const header = node('div', 'axis-header');
    const axis = node('div', 'reset-axis');
    const today = new Date();
    for (let i = 0; i < 7; i++) {
      const date = new Date(today);
      date.setDate(date.getDate() + i);
      const tick = node('span','',date.toLocaleDateString(document.documentElement.lang,{weekday:'short'}));
      if (!i) tick.setAttribute('aria-current','date');
      tick.append(node('small','',date.getDate()));
      axis.append(tick);
    }
    header.append(axis);
    return header;
  }

  function resetAxis(weekly, active, threshold) {
    const axis = node('div', 'reset-grid');
    const today = new Date();
    const at = new Date(weekly?.reset_at);
    const day = date => Date.UTC(date.getFullYear(),date.getMonth(),date.getDate()) / 86400000;
    const start = (today.getHours() + today.getMinutes()/60)/24;
    axis.style.setProperty('--now', 100 * start / 7 + '%');
    axis.setAttribute('role','img');
    axis.setAttribute('aria-label', labels.days + ': ' + (formatResetTime(weekly?.reset_at) || '—'));
    axis.title = labels.days;
    if (!weekly?.disabled && weekly?.reset_at && Number.isFinite(+at)) {
      const end = day(at) - day(today) + (at.getHours() + at.getMinutes()/60)/24;
      const bar = node('div', 'reset-bar' + (active ? ' active' : ''));
      if (weekly.counted === true && weekly.remaining_percent < threshold) bar.classList.add('low');
      bar.style.left = 'var(--now)';
      bar.style.width = 100 * Math.max(0, Math.min(7,end) - start) / 7 + '%';
      axis.append(bar);
    }
    return axis;
  }

  function profileRow(providerSlug, profile, bannerEl) {
    const card = node('article', 'profile-row');
    const name = profile.label || profile.id || tr('Tài khoản', 'Account');
    const top = node('div','profile-info');
    const details = makeButton(name, 'profile-label', () => {
      const dialog = $('quota-details');
      $('detail-name').textContent = name;
      const limits = $('detail-limits');
      limits.replaceChildren(checkedEl.cloneNode(true));
      for (const b of buckets) {
        const label = b.kind === 'FiveHour' ? labels.short : b.kind === 'Weekly' ? labels.weekly : b.label;
        const row = meter(b, threshold, [b.group, label].filter(Boolean).join(' · '), true);
        if (b.description) row.append(node('small','',b.description));
        if (b.group !== buckets[0].group && b.counted === false) row.append(node('small','display-only',labels.shown));
        window.RemoteUI.quotaHistory(row, b, threshold);
        limits.append(row);
      }
      if (!buckets.length) limits.append(quotaList.cloneNode(true));
      dialog.dataset.profile = profile.id;
      dialog.showModal();
    });
    details.dataset.quotaFocus = 'details:' + profile.id;
    details.setAttribute('aria-label', labels.details + ': ' + name);
    details.setAttribute('aria-haspopup','dialog');
    const badges = node('span','profile-badges');
    if (profile.active) badges.append(node('span','badge badge-active',tr('Đang dùng', 'Active')));
    if (profile.stale) badges.append(node('span','badge',tr('Cũ','Stale')));
    details.append(badges);
    top.append(details);
    card.append(top);
    if (profile.error || profile.blocked_until) {
      const errEl = document.createElement('div');
      errEl.className = 'profile-error';
      const reasons = {
        rate_limited: tr('Nhà cung cấp giới hạn yêu cầu.', 'Rate limited by provider.'),
        inactive: tr('Cần chuyển sang tài khoản này để kiểm tra.', 'Switch to this account to check quota.'),
        expired: tr('Phiên đăng nhập đã hết hạn.', 'Login expired.'),
      };
      errEl.textContent = profile.blocked_until
        ? tr('Tạm dừng kiểm tra đến ', 'Checks paused until ') + new Date(profile.blocked_until).toLocaleString(document.documentElement.lang)
        : reasons[profile.error] || tr('Kiểm tra quota thất bại.', 'Quota check failed.');
      top.append(errEl);
    }

    const buckets = (profile.quota_buckets || []).filter(Boolean);
    const primary = buckets.filter(b => b.group === buckets[0].group);
    const limit = kind => primary.filter(b => b.kind === kind).sort((a,b) =>
      Number(Boolean(a.disabled)) - Number(Boolean(b.disabled)) || a.remaining_percent - b.remaining_percent)[0];
    const weekly = limit('Weekly');
    const short = limit('FiveHour');
    const threshold = profile.threshold ?? state.overview.low_quota_threshold ?? 20;
    const quotaList = node('div','quota-list');
    if (primary.length) {
      quotaList.append(meter(short, threshold, labels.short), meter(weekly, threshold, labels.weekly));
    } else {
      quotaList.append(node('div','quota-empty',profile.eligible === false
        ? tr('Kiểm tra quota cần tài khoản OAuth.', 'Quota checks require OAuth.')
        : tr('Chưa có dữ liệu quota.', 'No quota data yet.')));
    }
    card.append(quotaList, resetAxis(weekly, profile.active, threshold));

    const checkedEl = document.createElement('span');
    checkedEl.className = 'profile-checked';
    const relChecked = formatRelativeTime(profile.checked_at);
    checkedEl.textContent = [profile.plan, relChecked ? labels.checked + ' ' + relChecked.toLocaleLowerCase(document.documentElement.lang) : tr('Chưa kiểm tra', 'Not checked')].filter(Boolean).join(' · ');

    const actions = document.createElement('div');
    actions.className = 'profile-actions';

    const busyKey = 'profile:' + profile.id;
    const btnCheck = document.createElement('button');
    btnCheck.type = 'button';
    btnCheck.dataset.quotaFocus = busyKey;
    btnCheck.className = 'btn btn-ghost btn-xs';
    const checking = profile.checking || state.quotaBusy.has(busyKey);
    btnCheck.disabled = Boolean(checking || profile.blocked_until || profile.eligible === false);
    btnCheck.textContent = checking ? tr('Đang kiểm tra…', 'Checking…') : labels.check;
    btnCheck.addEventListener('click', () => {
      triggerQuotaCheck({ provider: providerSlug, profileId: profile.id }, bannerEl);
    });
    actions.appendChild(btnCheck);

    if (!profile.active) {
      const btnSwitch = document.createElement('button');
      btnSwitch.type = 'button';
      btnSwitch.className = 'btn btn-xs';
      btnSwitch.textContent = labels.switch;
      btnSwitch.dataset.quotaFocus = 'switch:' + profile.id;
      btnSwitch.addEventListener('click', () => {
        openSwitchConfirm(providerSlug, profile);
      });
      actions.appendChild(btnSwitch);
    }

    details.after(checkedEl);
    card.append(actions);

    return card;
  }

  async function triggerQuotaCheck(opts, bannerEl) {
    if (state.authExpired || !['full','operator'].includes(state.statusInfo?.role)) return;
    const payload = {};
    let busyKey = 'all';
    if (opts && opts.provider) {
      payload.provider = opts.provider;
      busyKey = 'provider:' + opts.provider;
    }
    if (opts && opts.profileId) {
      payload.profile_id = opts.profileId;
      busyKey = 'profile:' + opts.profileId;
    }

    state.quotaBusy.add(busyKey);
    if (state.currentPage === 'quota') renderOverview();

    try {
      const res = await apiFetch('/api/quota/check', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload),
      });
      const data = await readJsonSafe(res);

      if (res.status === 202) {
        const accepted = data && data.accepted;
        const msg =
          accepted === 'eligible profiles'
            ? tr('Đã gửi yêu cầu kiểm tra quota cho các tài khoản OAuth hợp lệ.', 'Requested quota checks for eligible OAuth accounts.')
            : tr('Đã gửi yêu cầu kiểm tra quota (', 'Requested quota checks (') + formatNumber(accepted ?? 0) + (accepted === 1 ? tr(' tài khoản).', ' account).') : tr(' tài khoản).', ' accounts).'));
        showPageBanner(bannerEl, msg, 'info');
        scheduleQuotaRefreshes();
      } else if (res.status === 503) {
        showPageBanner(bannerEl, tr('Desktop không phản hồi kịp thời (503). Hãy kiểm tra lại sau.', 'Desktop timed out (503). Check again later.'), 'warning');
      } else {
        showPageBanner(bannerEl, (data && data.error) || (tr('Không kiểm tra được quota (', 'Quota check failed (') + res.status + ').'));
      }
    } catch (err) {
      if (err && err.status === 401) return;
      showPageBanner(bannerEl, tr('Không thể kết nối tới máy chủ để kiểm tra quota.', 'Cannot reach quota service.'));
    } finally {
      state.quotaBusy.delete(busyKey);
      if (state.currentPage === 'quota') renderOverview();
    }
  }

  /* -------------------- Switch Account Confirmation & 409 -------------------- */

  function openSwitchConfirm(provider, profile) {
    if (!['full','operator'].includes(state.statusInfo?.role)) return;
    state.switchModal = {
      provider,
      profile,
      pending: false,
      conflictReason: '',
      forceAllowed: false,
      error: '',
    };
    renderSwitchModal();
    dom.modalConfirm.showModal();
  }

  function closeSwitchConfirm(forceClose) {
    if (state.switchModal && state.switchModal.pending && !forceClose) return;
    state.switchModal = null;
    dom.modalConfirm.close();
  }

  function renderSwitchModal() {
    const m = state.switchModal;
    if (!m) return;

    const toolName = providerDisplayName(m.provider);
    const label = (m.profile && m.profile.label) || (m.profile && m.profile.id) || '';
    const plan = m.profile && m.profile.plan ? ' (' + m.profile.plan + ')' : '';

    dom.confirmDesc.textContent =
      tr('Bạn có muốn chuyển ', 'Switch ') + toolName + tr(' sang tài khoản "', ' to account "') + label + '"' + plan + '?';

    if (m.conflictReason || m.error) {
      dom.confirmConflict.hidden = false;
      dom.confirmConflictText.textContent = m.conflictReason || m.error;
      if (m.conflictReason && !m.forceAllowed) {
        dom.confirmConflictHint.hidden = false;
        dom.confirmConflictHint.textContent =
          tr('Vui lòng xử lý đóng tiến trình đang chạy trên ứng dụng desktop nếu chính sách yêu cầu.', 'Close running processes on the desktop if required by policy.');
      } else {
        dom.confirmConflictHint.hidden = true;
        dom.confirmConflictHint.textContent = '';
      }
    } else {
      dom.confirmConflict.hidden = true;
      dom.confirmConflictText.textContent = '';
      dom.confirmConflictHint.hidden = true;
      dom.confirmConflictHint.textContent = '';
    }

    dom.btnConfirmCancel.disabled = m.pending;
    dom.btnConfirmClose.disabled = m.pending;

    if (m.conflictReason) {
      dom.btnConfirmOk.hidden = true;
      dom.btnConfirmForce.hidden = !m.forceAllowed;
      dom.btnConfirmForce.disabled = m.pending;
      dom.btnConfirmForce.textContent = m.pending ? tr('Đang chuyển…', 'Switching…') : tr('Vẫn chuyển', 'Switch anyway');
    } else {
      dom.btnConfirmForce.hidden = true;
      dom.btnConfirmOk.hidden = false;
      dom.btnConfirmOk.disabled = m.pending;
      dom.btnConfirmOk.textContent = m.pending ? tr('Đang chuyển…', 'Switching…') : tr('Xác nhận chuyển', 'Confirm switch');
    }
  }

  async function submitSwitch(force) {
    const m = state.switchModal;
    if (!m || !m.profile || m.pending || state.authExpired || !['full','operator'].includes(state.statusInfo?.role)) return;

    m.pending = true;
    m.error = '';
    if (!force) {
      m.conflictReason = '';
      m.forceAllowed = false;
    }
    renderSwitchModal();

    const url = '/api/profiles/' + encodeURIComponent(m.profile.id) + '/switch';

    try {
      const res = await apiFetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ force: Boolean(force) }),
      });
      const data = await readJsonSafe(res);

      if (res.ok && data && data.switched) {
        const switchedLabel = m.profile.label || m.profile.id;
        const switchedTool = providerDisplayName(m.provider);
        closeSwitchConfirm(true);
        if (state.selectedKey) fetchSessions(true);
        showPageBanner(
          dom.overviewBanner,
          tr('Đã chuyển ', 'Switched ') + switchedTool + tr(' sang "', ' to "') + switchedLabel + '".',
          'success'
        );
        fetchOverview(true);
        return;
      }

      if (res.status === 409) {
        m.pending = false;
        m.conflictReason =
          (data && (data.reason || data.error)) || tr('Không thể chuyển tài khoản ngay (409).', 'Cannot switch accounts right now (409).');
        m.forceAllowed = Boolean(data && data.force_allowed);
        renderSwitchModal();
        return;
      }

      if (res.status === 503) {
        m.pending = false;
        m.error =
          tr('Desktop không phản hồi kịp thời (503). Đừng vội thử lại — đang tải lại trạng thái hiện tại.', 'Desktop timed out (503). Checking current status before retrying.');
        renderSwitchModal();
        fetchOverview(true);
        return;
      }

      m.pending = false;
      m.error = (data && (data.error || data.reason)) || (tr('Chuyển tài khoản thất bại (', 'Account switch failed (') + res.status + ').');
      renderSwitchModal();
    } catch (err) {
      if (err && err.status === 401) {
        closeSwitchConfirm(true);
        return;
      }
      m.pending = false;
      m.error = tr('Không thể kết nối tới máy chủ để chuyển tài khoản.', 'Cannot reach server to switch accounts.');
      renderSwitchModal();
    }
  }

  /* -------------------- Generic Statistics Page -------------------- */

  function isPlainObject(v) {
    return Boolean(v && typeof v === 'object' && !Array.isArray(v));
  }

  function formatGenericScalar(v) {
    if (v === null || v === undefined) return tr('Chưa sẵn sàng', 'Not available');
    if (typeof v === 'boolean') return v ? tr('Có', 'Yes') : tr('Không', 'No');
    if (typeof v === 'number') return formatNumber(v);
    return String(v);
  }

  let statsRequest = 0;
  let lastReport = 0;
  async function fetchStats(silent) {
    if (state.authExpired || (silent && state.stats?.report && Date.now() - lastReport < 60000)) return;
    const seq = ++statsRequest;
    try {
      const res = await apiFetch('/api/stats/report', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(window.RemoteUI.query()),
      });
      const data = await readJsonSafe(res);
      if (seq !== statsRequest) return;
      if (!res.ok || !data || !Object.hasOwn(data, 'report')) {
        state.stats = null;
        dom.statsContent.replaceChildren();
        setStatusPill(tr('Lỗi tải', 'Load failed'), 'err');
        showPageBanner(dom.statsBanner, res.status === 503
          ? tr('Desktop chưa sẵn sàng. Đang thử lại…', 'Desktop unavailable. Retrying…')
          : tr('Không tải được thống kê. Thử đổi bộ lọc.', 'Cannot load usage. Try changing filters.'));
        return;
      }
      state.stats = data;
      lastReport = Date.now();
      setStatusPill(tr('Trực tuyến', 'Online'), 'ok');
      showPageBanner(dom.statsBanner, '');
      window.RemoteUI.renderReport(data.report);
    } catch (err) {
      if (err?.status === 401 || seq !== statsRequest) return;
      setStatusPill(tr('Mất kết nối', 'Disconnected'), 'err');
      if (!silent) {
        state.stats = null;
        dom.statsContent.replaceChildren();
        showPageBanner(dom.statsBanner, tr('Không thể kết nối tới máy chủ.', 'Cannot reach server.'));
      }
    }
  }

  /* -------------------- Settings Page (Only API-returned fields) -------------------- */

  const SETTINGS_SECTIONS = [
    {
      title: tr('Giao diện & Chung', 'General'),
      fields: [
        {
          key: 'language',
          type: 'select',
          label: tr('Ngôn ngữ (desktop)', 'Language (desktop)'),
          desc: tr('Ngôn ngữ hiển thị của ứng dụng desktop', 'Desktop app language'),
          options: [
            { value: 'auto', label: tr('Tự động (Windows)', 'Automatic (Windows)') },
            { value: 'en', label: 'English' },
            { value: 'vi', label: 'Tiếng Việt' },
          ],
        },
        {
          key: 'theme',
          type: 'select',
          label: tr('Giao diện (desktop)', 'Theme (desktop)'),
          desc: tr('Chế độ sáng/tối trên ứng dụng desktop', 'Desktop appearance'),
          options: [
            { value: 'System', label: tr('Theo hệ thống', 'System') },
            { value: 'Light', label: tr('Sáng', 'Light') },
            { value: 'Dark', label: tr('Tối', 'Dark') },
          ],
        },
        {
          key: 'privacy',
          type: 'bool',
          label: tr('Chế độ riêng tư', 'Privacy mode'),
          desc: tr('Ẩn tên tài khoản và thông tin nhận diện', 'Hide account names and identifying details'),
        },
        {
          key: 'compact',
          type: 'bool',
          label: tr('Giao diện thu gọn', 'Compact layout'),
          desc: tr('Giảm khoảng cách các phần tử trên desktop', 'Reduce spacing on the desktop'),
        },
      ],
    },
    {
      title: tr('Kiểm tra quota & Cảnh báo', 'Quota checks & alerts'),
      fields: [
        {
          key: 'auto_check_quota',
          type: 'bool',
          label: tr('Tự động kiểm tra quota', 'Automatic quota checks'),
          desc: tr('Chạy kiểm tra định kỳ ở chế độ nền', 'Run periodic background checks'),
        },
        {
          key: 'quota_interval_minutes',
          type: 'select-number',
          label: tr('Chu kỳ kiểm tra quota', 'Check interval'),
          desc: tr('Khoảng thời gian giữa các lần kiểm tra', 'Time between checks'),
          options: [
            { value: 5, label: tr('5 phút', '5 min') },
            { value: 15, label: tr('15 phút', '15 min') },
            { value: 30, label: tr('30 phút', '30 min') },
            { value: 60, label: tr('60 phút', '60 min') },
          ],
        },
        {
          key: 'quota_check_scope',
          type: 'select',
          label: tr('Phạm vi kiểm tra quota', 'Check scope'),
          desc: tr('Áp dụng khi kiểm tra tự động hoặc kiểm tra tất cả', 'Used for automatic and bulk checks'),
          options: [
            { value: 'active_only', label: tr('Chỉ tài khoản đang dùng', 'Active accounts only') },
            { value: 'all_o_auth', label: tr('Tất cả tài khoản OAuth', 'All OAuth accounts') },
          ],
        },
        {
          key: 'low_quota_alert_enabled',
          type: 'bool',
          label: tr('Cảnh báo quota thấp', 'Low quota alert'),
          desc: tr('Thông báo khi hạn mức xuống dưới ngưỡng', 'Notify when remaining quota is low'),
        },
        {
          key: 'low_quota_threshold_percent',
          type: 'number',
          min: 1,
          max: 95,
          label: tr('Ngưỡng cảnh báo quota thấp (%)', 'Low quota threshold (%)'),
          desc: tr('Giá trị hợp lệ từ 1 đến 95', 'Enter a value between 1 and 95'),
        },
        {
          key: 'weekly_reminder',
          type: 'bool',
          label: tr('Nhắc khi hạn mức tuần còn nhiều', 'Remind me about unused weekly quota'),
          desc: tr('Một lần trước mỗi kỳ đặt lại', 'Once before each reset'),
        },
        {
          key: 'weekly_remaining_percent',
          type: 'number',
          min: 10,
          max: 90,
          label: tr('Còn ít nhất (%)', 'Minimum remaining (%)'),
          desc: tr('Giá trị hợp lệ từ 10 đến 90', 'Enter a value between 10 and 90'),
        },
        {
          key: 'weekly_hours',
          type: 'number',
          min: 6,
          max: 72,
          label: tr('Số giờ trước khi đặt lại', 'Hours before reset'),
          desc: tr('Giá trị hợp lệ từ 6 đến 72', 'Enter a value between 6 and 72'),
        },
      ],
    },
    {
      title: tr('Chuyển tài khoản', 'Account switching'),
      fields: [
        {
          key: 'quota_strategy',
          type: 'select',
          label: tr('Chọn tài khoản thay thế', 'Choose an alternative account'),
          desc: tr('Chính sách riêng của nhóm trên desktop được ưu tiên.', 'Desktop group policies override this default.'),
          options: [
            { value: 'balanced', label: tr('Cân bằng', 'Balanced') },
            { value: 'smart_reset', label: tr('Ưu tiên kỳ đặt lại tuần gần nhất', 'Earliest weekly reset first') },
            { value: 'pace', label: tr('Nhịp dùng theo tuần', 'Weekly pace') },
            { value: 'priority', label: tr('Thứ tự ưu tiên', 'Priority order') },
            { value: 'least_used', label: tr('Ít dùng nhất', 'Least used') },
            { value: 'round_robin', label: tr('Luân phiên', 'Round robin') },
          ],
        },
        {
          key: 'switch_policy',
          type: 'select',
          label: tr('Chính sách khi có tiến trình đang chạy', 'Running processes'),
          desc: tr('Cách xử lý tiến trình CLI khi đổi tài khoản', 'How to handle active CLI processes'),
          options: [
            { value: 'ask', label: tr('Hỏi trước khi chuyển', 'Ask first') },
            { value: 'close', label: tr('Đóng tiến trình đang chạy', 'Close running processes') },
            { value: 'now', label: tr('Luôn chuyển ngay', 'Always switch immediately') },
          ],
        },
      ],
    },
    {
      title: tr('Thông báo phiên', 'Session alerts'),
      fields: [
        {
          key: 'session_notifications_enabled',
          type: 'bool',
          label: tr('Bật thông báo phiên', 'Enable session alerts'),
          desc: tr('Thông báo trên desktop khi phiên thay đổi trạng thái', 'Notify on desktop when session status changes'),
        },
      ],
      nestedKey: 'session_alerts',
      nestedFields: [
        { key: 'background_only', type: 'bool', label: tr('Chỉ báo khi chạy nền', 'Background only'), desc: tr('Không báo khi cửa sổ đang được mở', 'Suppress while desktop has focus') },
        { key: 'hide_titles', type: 'bool', label: tr('Ẩn tiêu đề phiên', 'Hide titles'), desc: tr('Che tiêu đề hội thoại trong thông báo', 'Hide conversation names in notifications') },
        { key: 'completed', type: 'bool', label: tr('Báo khi hoàn thành', 'On completion'), desc: tr('Thông báo khi phiên kết thúc', 'Notify when a session finishes') },
        { key: 'stalled', type: 'bool', label: tr('Báo khi nghi treo', 'On possible stall'), desc: tr('Thông báo khi phiên không có hoạt động mới', 'Notify when sessions have no new activity') },
        { key: 'errors', type: 'bool', label: tr('Báo khi có lỗi', 'On error'), desc: tr('Thông báo khi phiên ghi nhận lỗi', 'Notify when a session reports an error') },
        { key: 'waiting', type: 'bool', label: tr('Báo khi chờ phản hồi', 'Awaiting response'), desc: tr('Thông báo khi cần cấp quyền hoặc nhập liệu', 'Notify when approval or input is needed') },
        { key: 'min_minutes', type: 'number', min: 0, max: 65535, label: tr('Độ dài tối thiểu báo hoàn thành (phút)', 'Minimum session length (minutes)'), desc: tr('0 = báo mọi phiên', '0 = all sessions') },
        { key: 'quiet_start', type: 'number', min: 0, max: 23, label: tr('Giờ yên lặng bắt đầu (0–23)', 'Quiet hours start (0–23)'), desc: tr('Giờ địa phương', 'Local time') },
        { key: 'quiet_end', type: 'number', min: 0, max: 23, label: tr('Giờ yên lặng kết thúc (0–23)', 'Quiet hours end (0–23)'), desc: tr('Trùng giờ bắt đầu = tắt', 'Same as start = off') },
      ],
    },
    {
      title: tr('Điều khiển từ xa', 'Remote access'),
      nestedKey: 'remote',
      nestedFields: [
        {
          key: 'claude_permission_mode',
          type: 'select',
          label: tr('Quyền Claude Code', 'Claude Code permissions'),
          desc: tr('Chế độ permission mặc định khi chạy từ xa', 'Default remote permission mode'),
          options: [
            { value: 'default', label: tr('Mặc định (default)', 'Default') },
            { value: 'acceptEdits', label: tr('Chấp nhận sửa tệp (acceptEdits)', 'Accept edits') },
            { value: 'plan', label: tr('Lập kế hoạch (plan)', 'Plan') },
            { value: 'bypassPermissions', label: tr('Bỏ qua quyền (bypassPermissions)', 'Bypass permissions') },
          ],
        },
        {
          key: 'codex_sandbox',
          type: 'select',
          label: 'Codex sandbox',
          desc: tr('Mức giới hạn sandbox của Codex khi chạy từ xa', 'Codex sandbox level for remote runs'),
          options: [
            { value: 'read-only', label: tr('Chỉ đọc (read-only)', 'Read only') },
            { value: 'workspace-write', label: tr('Ghi trong workspace (workspace-write)', 'Write to workspace') },
            { value: 'danger-full-access', label: tr('Toàn quyền (danger-full-access)', 'Full access') },
          ],
        },
        {
          key: 'agy_mode',
          type: 'select',
          label: tr('Chế độ Antigravity', 'Antigravity mode'),
          desc: tr('Chế độ thực thi của Antigravity khi chạy từ xa', 'Default remote execution mode'),
          options: [
            { value: 'accept-edits', label: tr('Chấp nhận sửa tệp (accept-edits)', 'Accept edits') },
            { value: 'auto', label: tr('Tự động (auto)', 'Automatic') },
            { value: 'plan', label: tr('Lập kế hoạch (plan)', 'Plan') },
          ],
        },
      ],
    },
  ];

  function deepClone(obj) {
    return JSON.parse(JSON.stringify(obj));
  }

  function hasOwn(obj, key) {
    return Boolean(obj && Object.prototype.hasOwnProperty.call(obj, key));
  }

  async function fetchSettings(silent) {
    if (state.authExpired || state.settingsSaving) return;
    devices();
    const draft = JSON.stringify(state.settingsDraft);
    try {
      const res = await apiFetch('/api/settings');
      const data = await readJsonSafe(res);
      if (state.settingsSaving || JSON.stringify(state.settingsDraft) !== draft) return;
      if (res.status === 503) {
        setStatusPill(tr('Đang khởi động', 'Starting'), 'err');
        if (!silent) {
          showPageBanner(dom.settingsBanner, tr('Ứng dụng desktop đang khởi động hoặc chưa sẵn sàng dữ liệu (503).', 'Desktop is starting or data is unavailable (503).'), 'warning');
        }
        return;
      }
      if (!res.ok || !isPlainObject(data)) {
        setStatusPill(tr('Lỗi tải', 'Load failed'), 'err');
        if (!silent) {
          showPageBanner(dom.settingsBanner, (data && data.error) || (tr('Không tải được cài đặt (', 'Cannot load settings (') + res.status + ').'));
        }
        return;
      }
      state.settings = deepClone(data);
      state.settingsDraft = deepClone(data);
      state.settingsDirty = false;
      setStatusPill(tr('Trực tuyến', 'Online'), 'ok');
      if (!silent) showPageBanner(dom.settingsBanner, '');
      renderSettings();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill(tr('Mất kết nối', 'Disconnected'), 'err');
      if (!silent) showPageBanner(dom.settingsBanner, tr('Không thể kết nối tới máy chủ.', 'Cannot reach server.'));
    }
  }

  function computeSettingsPatch(original, draft) {
    if (!isPlainObject(original) || !isPlainObject(draft)) return {};
    const patch = {};
    const topKeys = Object.keys(original);
    for (let i = 0; i < topKeys.length; i += 1) {
      const key = topKeys[i];
      if (key === 'session_alerts' || key === 'remote') {
        if (isPlainObject(original[key]) && isPlainObject(draft[key])) {
          const subPatch = {};
          const subKeys = Object.keys(original[key]);
          for (let j = 0; j < subKeys.length; j += 1) {
            const subKey = subKeys[j];
            if (draft[key][subKey] !== original[key][subKey]) {
              subPatch[subKey] = draft[key][subKey];
            }
          }
          if (Object.keys(subPatch).length > 0) {
            patch[key] = subPatch;
          }
        }
      } else if (draft[key] !== original[key]) {
        patch[key] = draft[key];
      }
    }
    return patch;
  }

  function syncSettingsActionButtons() {
    const patch = computeSettingsPatch(state.settings, state.settingsDraft);
    state.settingsDirty = Object.keys(patch).length > 0;
    const disableSave = !state.settingsDirty || state.settingsSaving;
    dom.btnSettingsSave.disabled = disableSave;
    dom.btnSettingsSubmit.disabled = disableSave;
    dom.btnSettingsReset.disabled = !state.settingsDirty || state.settingsSaving;
    dom.btnSettingsRefresh.disabled = state.settingsSaving;
    dom.settingsSections.inert = state.settingsSaving;
    dom.btnSettingsSave.textContent = state.settingsSaving ? tr('Đang lưu…', 'Saving…') : tr('Lưu thay đổi', 'Save changes');
    dom.btnSettingsSubmit.textContent = state.settingsSaving ? tr('Đang lưu…', 'Saving…') : tr('Lưu thay đổi', 'Save changes');
  }

  function createSettingControlRow(spec, targetObj, key) {
    const row = document.createElement('div');
    row.className = 'setting-row';

    const info = document.createElement('div');
    info.className = 'setting-info';

    const inputId = 'setting-' + key + '-' + spec.key;
    const lbl = document.createElement('label');
    lbl.className = 'setting-label';
    lbl.htmlFor = inputId;
    lbl.textContent = spec.label;

    info.appendChild(lbl);
    if (spec.desc) {
      const desc = document.createElement('div');
      desc.className = 'setting-desc';
      desc.textContent = spec.desc;
      info.appendChild(desc);
    }

    const ctrlWrap = document.createElement('div');
    ctrlWrap.className = 'setting-control';

    const currentVal = targetObj[spec.key];

    if (spec.type === 'bool') {
      const input = document.createElement('input');
      input.id = inputId;
      input.type = 'checkbox';
      input.className = 'toggle-switch';
      input.checked = Boolean(currentVal);
      input.addEventListener('change', () => {
        targetObj[spec.key] = input.checked;
        syncSettingsActionButtons();
      });
      ctrlWrap.appendChild(input);
    } else if (spec.type === 'select' || spec.type === 'select-number') {
      const select = document.createElement('select');
      select.id = inputId;
      select.className = 'select-input';
      const hasCurrent = spec.options.some((opt) => String(opt.value) === String(currentVal));
      for (let i = 0; i < spec.options.length; i += 1) {
        const optSpec = spec.options[i];
        const opt = document.createElement('option');
        opt.value = String(optSpec.value);
        opt.textContent = optSpec.label;
        select.appendChild(opt);
      }
      if (!hasCurrent && currentVal !== undefined && currentVal !== null) {
        const extraOpt = document.createElement('option');
        extraOpt.value = String(currentVal);
        extraOpt.textContent = String(currentVal);
        select.appendChild(extraOpt);
      }
      select.value = String(currentVal);
      select.addEventListener('change', () => {
        targetObj[spec.key] = spec.type === 'select-number' ? Number(select.value) : select.value;
        syncSettingsActionButtons();
      });
      ctrlWrap.appendChild(select);
    } else if (spec.type === 'number') {
      const input = document.createElement('input');
      input.id = inputId;
      input.type = 'number';
      input.className = 'number-input';
      if (spec.min !== undefined) input.min = String(spec.min);
      if (spec.max !== undefined) input.max = String(spec.max);
      input.step = '1';
      input.value = currentVal !== undefined && currentVal !== null ? String(currentVal) : '';
      input.addEventListener('input', () => {
        const parsed = Number(input.value);
        if (input.value.trim() !== '' && Number.isFinite(parsed)) {
          targetObj[spec.key] = Math.trunc(parsed);
        } else {
          targetObj[spec.key] = NaN;
        }
        syncSettingsActionButtons();
      });
      ctrlWrap.appendChild(input);
    } else {
      const span = document.createElement('span');
      span.className = 'settings-readonly-val';
      span.textContent = formatGenericScalar(currentVal);
      ctrlWrap.appendChild(span);
    }

    row.append(info, ctrlWrap);
    return row;
  }

  function renderSettings() {
    dom.settingsSections.replaceChildren();
    const draft = state.settingsDraft;
    if (!isPlainObject(draft)) {
      dom.settingsActions.hidden = true;
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = tr('Đang tải cài đặt…', 'Loading settings…');
      dom.settingsSections.appendChild(empty);
      syncSettingsActionButtons();
      return;
    }

    const handledTop = new Set();
    const frag = document.createDocumentFragment();

    for (let sIdx = 0; sIdx < SETTINGS_SECTIONS.length; sIdx += 1) {
      const sec = SETTINGS_SECTIONS[sIdx];
      const rows = [];

      if (Array.isArray(sec.fields)) {
        for (let fIdx = 0; fIdx < sec.fields.length; fIdx += 1) {
          const spec = sec.fields[fIdx];
          if (!hasOwn(draft, spec.key)) continue;
          handledTop.add(spec.key);
          rows.push(createSettingControlRow(spec, draft, 'top'));
        }
      }

      if (sec.nestedKey && isPlainObject(draft[sec.nestedKey])) {
        handledTop.add(sec.nestedKey);
        const nestedObj = draft[sec.nestedKey];
        const handledSub = new Set();
        for (let fIdx = 0; fIdx < sec.nestedFields.length; fIdx += 1) {
          const spec = sec.nestedFields[fIdx];
          if (!hasOwn(nestedObj, spec.key)) continue;
          handledSub.add(spec.key);
          rows.push(createSettingControlRow(spec, nestedObj, sec.nestedKey));
        }
        // Any extra subkey returned by API -> read-only
        const extraSubs = Object.keys(nestedObj);
        for (let eIdx = 0; eIdx < extraSubs.length; eIdx += 1) {
          const k = extraSubs[eIdx];
          if (handledSub.has(k)) continue;
          rows.push(createSettingControlRow({ key: k, type: 'readonly', label: k }, nestedObj, sec.nestedKey));
        }
      }

      if (rows.length > 0) {
        const card = document.createElement('details');
        card.open = true;
        card.className = 'settings-section';
        const summary = document.createElement('summary');
        summary.className = 'settings-section-title';
        summary.textContent = sec.title;
        const list = document.createElement('div');
        list.className = 'settings-rows';
        for (let r = 0; r < rows.length; r += 1) list.appendChild(rows[r]);
        card.append(summary, list);
        frag.appendChild(card);
      }
    }

    // Any extra top-level key returned by API -> read-only
    const extraKeys = Object.keys(draft).filter((k) => !handledTop.has(k));
    if (extraKeys.length > 0) {
      const card = document.createElement('details');
      card.open = true;
      card.className = 'settings-section';
      const summary = document.createElement('summary');
      summary.className = 'settings-section-title';
      summary.textContent = tr('Trường khác từ API', 'Other API fields');
      const list = document.createElement('div');
      list.className = 'settings-rows';
      for (let i = 0; i < extraKeys.length; i += 1) {
        const k = extraKeys[i];
        list.appendChild(createSettingControlRow({ key: k, type: 'readonly', label: k }, draft, 'extra'));
      }
      card.append(summary, list);
      frag.appendChild(card);
    }

    dom.settingsSections.appendChild(frag);
    dom.settingsActions.hidden = false;
    syncSettingsActionButtons();
  }

  function validateSettingsPatch(patch) {
    if (hasOwn(patch, 'quota_interval_minutes') && ![5, 15, 30, 60].includes(patch.quota_interval_minutes)) {
      return tr('Chu kỳ kiểm tra quota phải là 5, 15, 30 hoặc 60 phút.', 'Select a quota check interval of 5, 15, 30 or 60 minutes.');
    }
    if (hasOwn(patch, 'low_quota_threshold_percent')) {
      const v = patch.low_quota_threshold_percent;
      if (!Number.isInteger(v) || v < 1 || v > 95) {
        return tr('Ngưỡng cảnh báo quota thấp phải là số nguyên từ 1 đến 95.', 'Enter an integer between 1 and 95 for the quota threshold.');
      }
    }
    for (const [key, min, max] of [['weekly_remaining_percent', 10, 90], ['weekly_hours', 6, 72]]) {
      if (hasOwn(patch, key) && (!Number.isInteger(patch[key]) || patch[key] < min || patch[key] > max)) {
        return tr('Nhắc hạn mức tuần: nhập số nguyên từ ', 'Weekly reminder: enter an integer from ') + min + tr(' đến ', ' to ') + max + '.';
      }
    }
    if (isPlainObject(patch.session_alerts)) {
      const sa = patch.session_alerts;
      if (hasOwn(sa, 'min_minutes') && (!Number.isInteger(sa.min_minutes) || sa.min_minutes < 0 || sa.min_minutes > 65535)) {
        return tr('Độ dài tối thiểu báo hoàn thành phải là số nguyên >= 0.', 'Minimum session length must be a non-negative integer.');
      }
      for (const hk of ['quiet_start', 'quiet_end']) {
        if (hasOwn(sa, hk) && (!Number.isInteger(sa[hk]) || sa[hk] < 0 || sa[hk] > 23)) {
          return tr('Giờ yên lặng phải là số nguyên từ 0 đến 23.', 'Quiet hours must be integers from 0 to 23.');
        }
      }
    }
    return '';
  }

  async function saveSettings() {
    if (state.statusInfo?.role !== 'full' || state.authExpired || state.settingsSaving || !state.settings || !state.settingsDraft) return;
    const patch = computeSettingsPatch(state.settings, state.settingsDraft);
    if (Object.keys(patch).length === 0) return;

    const validationErr = validateSettingsPatch(patch);
    if (validationErr) {
      showPageBanner(dom.settingsBanner, validationErr);
      return;
    }

    if ((patch.remote?.claude_permission_mode === 'bypassPermissions' || patch.remote?.codex_sandbox === 'danger-full-access')
        && !window.confirm(tr('Chế độ này cho phép AI chạy lệnh với ít hạn chế hơn trên máy tính. Bạn có muốn tiếp tục?', 'This lets AI run commands with fewer restrictions on your computer. Continue?'))) return;

    state.settingsSaving = true;
    syncSettingsActionButtons();
    showPageBanner(dom.settingsBanner, '');

    try {
      const res = await apiFetch('/api/settings', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(patch),
      });
      const data = await readJsonSafe(res);

      if (res.status === 503) {
        showPageBanner(dom.settingsBanner, tr('Desktop chưa xác nhận lưu (503). Bản nháp vẫn được giữ. Tải lại để kiểm tra cài đặt trên máy tính.', 'Desktop has not confirmed the save (503). Your draft is preserved. Reload to verify settings.'), 'warning');
        return;
      }

      if (!res.ok) {
        showPageBanner(dom.settingsBanner, (data && data.error) || (tr('Lưu cài đặt thất bại (', 'Save failed (') + res.status + ').'));
        return;
      }

      if (isPlainObject(data)) {
        state.settings = deepClone(data);
        state.settingsDraft = deepClone(data);
      } else {
        state.settings = deepClone(state.settingsDraft);
      }
      state.settingsDirty = false;
      renderSettings();
      showPageBanner(dom.settingsBanner, tr('Đã lưu cài đặt.', 'Settings saved.'), 'success');
    } catch (err) {
      if (err && err.status === 401) return;
      showPageBanner(dom.settingsBanner, tr('Không thể kết nối tới máy chủ để lưu cài đặt.', 'Cannot reach server to save settings.'));
    } finally {
      state.settingsSaving = false;
      syncSettingsActionButtons();
    }
  }

  /* -------------------- Polling, Pull-to-refresh, Navigation -------------------- */

  function switchPage(page, opts) {
    const target = VALID_PAGES.has(page) ? page : 'quota';
    state.currentPage = target;

    document.querySelectorAll('.page-view').forEach((sec) => {
      sec.hidden = sec.getAttribute('data-page') !== target;
    });

    document.querySelectorAll('[data-nav]').forEach((btn) => {
      const active = btn.getAttribute('data-nav') === target;
      btn.classList.toggle('active', active);
      if (active) btn.setAttribute('aria-current', 'page');
      else btn.removeAttribute('aria-current');
    });

    if (!(opts && opts.skipHash)) {
      const desiredHash = target === 'sessions' && state.selectedKey
        ? '#session/' + encodeURIComponent(state.selectedKey.tool) + '/' + encodeURIComponent(state.selectedKey.scopedId)
        : '#' + target;
      if (window.location.hash !== desiredHash) {
        window.location.hash = desiredHash;
        return; // hashchange loads the target page.
      }
    }

    if (target === 'quota') {
      fetchOverview(state.overviewLoadedOnce);
    } else if (target === 'sessions') {
      fetchSessions(state.sessionsLoadedOnce);
    } else if (target === 'stats') {
      fetchStats(false);
    } else if (target === 'settings') {
      if (!state.settingsDirty) {
        fetchSettings(Boolean(state.settings));
      }
    }
  }

  function refreshActivePage(silent) {
    if (state.authExpired) return;
    if (state.currentPage === 'quota') fetchOverview(silent);
    else if (state.currentPage === 'sessions') fetchSessions(silent);
    else if (state.currentPage === 'stats') fetchStats(silent);
  }

  function startRefreshLoop() {
    stopRefreshLoop();
    refreshTimer = setInterval(() => {
      if (document.visibilityState === 'visible' && !state.authExpired) {
        refreshActivePage(true);
      }
    }, REFRESH_INTERVAL_MS);
  }

  function stopRefreshLoop() {
    if (refreshTimer) {
      clearInterval(refreshTimer);
      refreshTimer = null;
    }
  }

  function applyHashRoute() {
    $('activity-inspector').close();
    $('timeline').close();
    $('quota-details').close();
    const hash = window.location.hash || '';
    const run = /^#run\/([0-9a-f-]{36})$/i.exec(hash);
    if (run) {
      switchPage('sessions', { skipHash: true });
      watchNewSessionRun(run[1]);
      return;
    }
    if (dom.viewNew.open && hash !== '#new') closeNewSessionModal();
    if (hash === '#new') {
      switchPage('sessions', { skipHash: true });
      openNewSessionModal();
      return;
    }
    if (hash.startsWith('#session/')) {
      const rest = hash.slice('#session/'.length);
      const slashIdx = rest.indexOf('/');
      if (slashIdx > 0) {
        let tool, scopedId;
        try {
          tool = normTool(decodeURIComponent(rest.slice(0, slashIdx)));
          scopedId = decodeURIComponent(rest.slice(slashIdx + 1));
        } catch { /* Invalid deep link; fall back to overview. */ }
        if (PROVIDER_ORDER.includes(tool) && scopedId) {
          switchPage('sessions', { skipHash: true });
          openSession({ tool, scopedId });
          return;
        }
      }
    }
    const bare = ['#overview', '#accounts'].includes(hash) ? 'quota' : hash.replace(/^#/, '');
    if (VALID_PAGES.has(bare)) {
      if (bare === 'sessions' && state.selectedKey) {
        closeSessionView({ skipHash: true });
      }
      switchPage(bare, { skipHash: true });
      return;
    }
    if (state.selectedKey) {
      closeSessionView({ skipHash: true });
    }
    switchPage('quota', { skipHash: true });
  }

  function bindEvents() {
    // Primary navigation (bottom tabs / wide sidebar)
    document.querySelectorAll('[data-nav]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const target = btn.getAttribute('data-nav') || 'quota';
        if (target === 'sessions' && state.currentPage === 'sessions' && state.selectedKey) {
          closeSessionView();
          return;
        }
        switchPage(target);
      });
    });

    // Overview actions
    dom.btnOverviewCheckAll.addEventListener('click', () => {
      const provider = state.accountFilter.provider;
      triggerQuotaCheck(provider ? {provider} : {}, dom.overviewBanner);
    });
    dom.btnOverviewRefresh.addEventListener('click', () => fetchOverview(false));

    document.querySelectorAll('[data-account-provider]').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.accountFilter.provider = btn.getAttribute('data-account-provider') || '';
        document.querySelectorAll('[data-account-provider]').forEach((b) => {
          b.classList.toggle('active', b === btn);
          b.setAttribute('aria-pressed', String(b === btn));
        });
        renderOverview();
      });
    });
    dom.accountSearch.addEventListener('input', () => {
      const val = dom.accountSearch.value;
      dom.btnClearAccountSearch.hidden = !val;
      state.accountFilter.q = val;
      renderOverview();
    });
    dom.btnClearAccountSearch.addEventListener('click', () => {
      dom.accountSearch.value = '';
      dom.btnClearAccountSearch.hidden = true;
      state.accountFilter.q = '';
      renderOverview();
      dom.accountSearch.focus();
    });

    // Switch Confirmation modal
    dom.btnConfirmClose.addEventListener('click', () => closeSwitchConfirm(false));
    dom.btnConfirmCancel.addEventListener('click', () => closeSwitchConfirm(false));
    dom.modalConfirm.addEventListener('click', (e) => {
      if (e.target === dom.modalConfirm) closeSwitchConfirm(false);
    });
    dom.btnConfirmOk.addEventListener('click', () => submitSwitch(false));
    dom.btnConfirmForce.addEventListener('click', () => submitSwitch(true));

    // Stats actions
    dom.btnStatsRefresh.addEventListener('click', () => fetchStats(false));

    // Settings actions
    dom.btnSettingsRefresh.addEventListener('click', () => {
      if (!state.settingsDirty || window.confirm(tr('Bỏ các thay đổi chưa lưu và tải lại cài đặt?', 'Discard unsaved changes and reload settings?'))) fetchSettings(false);
    });
    document.querySelector('#logout').addEventListener('submit', (event) => {
      if (state.settingsDirty && !window.confirm(tr('Bỏ các thay đổi chưa lưu và đăng xuất?', 'Discard unsaved changes and sign out?'))) event.preventDefault();
      else clearDrafts();
    });
    dom.btnSettingsSave.addEventListener('click', () => saveSettings());
    dom.settingsForm.addEventListener('submit', (e) => {
      e.preventDefault();
      saveSettings();
    });
    dom.btnSettingsReset.addEventListener('click', () => {
      if (!state.settings) return;
      state.settingsDraft = deepClone(state.settings);
      state.settingsDirty = false;
      showPageBanner(dom.settingsBanner, '');
      renderSettings();
    });

    setupSessionList();

    // Filter chips (Sessions)
    document.querySelectorAll('[data-filter-tool]').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.filters.tool = btn.getAttribute('data-filter-tool') || '';
        document.querySelectorAll('[data-filter-tool]').forEach((b) => {
          b.classList.toggle('active', b === btn);
        });
        refreshFirstPage();
      });
    });

    const statusMenu = $('session-status');
    const summary = statusMenu.querySelector('summary');
    const choices = {
      working: tr('Đang làm', 'Working'),
      '': tr('Tất cả trạng thái', 'All statuses'),
      recent: tr('Gần đây', 'Recent'),
      ...STATUS_LABELS,
    };
    const boxes = [];
    for (const [value, title] of Object.entries(choices)) {
      const label = document.createElement('label');
      const box = document.createElement('input');
      box.type = 'checkbox';
      box.value = value;
      boxes.push(box);
      label.append(box, title);
      statusMenu.querySelector('div').append(label);
    }
    function updateStatusMenu() {
      const selected = state.filters.statuses;
      for (const box of boxes) box.checked = selected.length ? selected.includes(box.value) : !box.value;
      summary.textContent = selected.length > 1
        ? tr(formatNumber(selected.length) + ' trạng thái', formatNumber(selected.length) + ' statuses')
        : choices[selected[0] || ''];
      summary.title = selected.map(key => choices[key]).join(', ') || choices[''];
    }
    updateStatusMenu();
    statusMenu.addEventListener('change', event => {
      const { value, checked } = event.target;
      // Open, Recent and All are shortcuts, not individual statuses.
      state.filters.statuses = value in STATUS_LABELS
        ? boxes.filter(box => box.checked && box.value in STATUS_LABELS).map(box => box.value)
        : checked && value ? [value] : [];
      updateStatusMenu();
      refreshFirstPage();
    });
    document.addEventListener('click', event => {
      if (!statusMenu.contains(event.target)) statusMenu.open = false;
    });
    statusMenu.addEventListener('keydown', event => {
      if (event.key === 'Escape') {
        statusMenu.open = false;
        summary.focus();
      }
    });

    // Search (Sessions)
    dom.searchInput.addEventListener('input', () => {
      const val = dom.searchInput.value.trim();
      dom.btnClearSearch.hidden = !val;
      state.filters.q = val;
      renderSessionList();
      clearTimeout(searchDebounceTimer);
      searchDebounceTimer = setTimeout(refreshFirstPage, 250);
    });

    dom.btnClearSearch.addEventListener('click', () => {
      clearTimeout(searchDebounceTimer);
      dom.searchInput.value = '';
      dom.btnClearSearch.hidden = true;
      state.filters.q = '';
      refreshFirstPage();
      dom.searchInput.focus();
    });

    dom.btnRefresh.addEventListener('click', () => fetchSessions(false));
    dom.btnNewSession.addEventListener('click', openNewSessionModal);
    dom.btnEmptyNew.addEventListener('click', openNewSessionModal);
    dom.btnBack.addEventListener('click', closeSessionView);

    // Pull to refresh on mobile session list
    dom.sessionList.addEventListener('touchstart', (e) => {
      if (dom.sessionList.scrollTop === 0 && e.touches.length === 1) {
        pullStartY = e.touches[0].clientY;
        pullTriggered = false;
      } else {
        pullStartY = null;
      }
    }, { passive: true });

    dom.sessionList.addEventListener('touchmove', (e) => {
      if (pullStartY === null || e.touches.length !== 1) return;
      const delta = e.touches[0].clientY - pullStartY;
      if (delta > 56 && dom.sessionList.scrollTop === 0) {
        pullTriggered = true;
        dom.pullIndicator.hidden = false;
      }
    }, { passive: true });

    dom.sessionList.addEventListener('touchend', () => {
      if (pullTriggered) {
        fetchSessions(false).finally(() => {
          dom.pullIndicator.hidden = true;
        });
      } else {
        dom.pullIndicator.hidden = true;
      }
      pullStartY = null;
      pullTriggered = false;
    });

    // Transcript scroll tracking
    dom.transcriptWrap.addEventListener('scroll', () => {
      if (isTranscriptNearBottom()) {
        dom.btnScrollBottom.hidden = true;
      }
    }, { passive: true });

    dom.btnScrollBottom.addEventListener('click', scrollTranscriptToBottom);

    // Composer
    $('btn-session-terminal').addEventListener('click', (event) => openSessionTerminal(event.currentTarget, ''));
    $('btn-type-terminal').addEventListener('click', (event) => openSessionTerminal(event.currentTarget, state.pendingConflict?.text));
    $('btn-new-terminal').addEventListener('click', (event) => {
      const cwd = dom.newCwd.value.trim();
      if (!cwd) { dom.newCwd.reportValidity(); return; }
      openTerminal(event.currentTarget, { tool: state.newTool, cwd }, dom.newPrompt.value.trim(), setNewError);
    });
    dom.newPrompt.addEventListener('input', () => saveDraft(null, dom.newPrompt.value));
    dom.promptInput.addEventListener('input', () => {
      autoResizeTextarea(dom.promptInput);
      if (state.selectedKey) saveDraft(state.selectedKey, dom.promptInput.value);
    });
    dom.promptInput.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
        e.preventDefault();
        dom.composerForm.requestSubmit();
      }
    });

    dom.composerForm.addEventListener('submit', (e) => {
      e.preventDefault();
      const text = dom.promptInput.value;
      if (!text.trim()) return;
      if (localCommand(false, text.trim())) return;
      if (text.trim() === '/new') {
        const tool = state.selectedKey && state.selectedKey.tool;
        const option = dom.newToolGroup.querySelector('[data-tool="' + tool + '"]');
        if (option) option.click();
        if (state.selectedSession && state.selectedSession.project_dir) dom.newCwd.value = state.selectedSession.project_dir;
        dom.promptInput.value = '';
        if (state.selectedKey) saveDraft(state.selectedKey, '');
        dom.newPrompt.value = '';
        openNewSessionModal();
        return;
      }
      sendPrompt(text, false);
    });

    dom.btnStop.addEventListener('click', () => {
      if (state.activeRun && state.activeRun.run_id) {
        cancelRun(state.activeRun.run_id);
      }
    });

    dom.btnRunDismiss.addEventListener('click', () => {
      state.activeRun = null;
      renderRunState();
    });

    dom.btnForceSend.addEventListener('click', () => {
      if (!state.pendingConflict) return;
      sendPrompt(state.pendingConflict.text, true);
    });

    dom.btnCancelConflict.addEventListener('click', () => {
      state.pendingConflict = null;
      renderConflictBanner();
    });

    // New session modal
    dom.btnNewClose.addEventListener('click', closeNewSessionModal);
    dom.btnNewCancel.addEventListener('click', closeNewSessionModal);
    dom.viewNew.addEventListener('click', (e) => {
      if (e.target === dom.viewNew) closeNewSessionModal();
    });

    dom.newToolGroup.querySelectorAll('.tool-option').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.newTool = btn.getAttribute('data-tool') || 'claude';
        buildComposer(true);
        dom.newToolGroup.querySelectorAll('.tool-option').forEach((b) => {
          const active = b === btn;
          b.classList.toggle('active', active);
          b.setAttribute('aria-checked', active ? 'true' : 'false');
        });
      });
    });

    dom.btnFolderUp.addEventListener('click', () => {
      const up = state.folderBrowser.parent || parentPath(state.folderBrowser.current);
      if (!up) return;
      dom.newCwd.value = up;
      loadFolders(up);
    });

    dom.newSessionForm.addEventListener('submit', startNewSession);
    dom.btnNewStop.addEventListener('click', () => {
      if (state.newRun && state.newRun.run_id) {
        cancelRun(state.newRun.run_id);
      }
    });

    // Global lifecycle
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible' && !state.authExpired) {
        refreshActivePage(true);
        if (state.currentPage === 'sessions' && state.selectedKey) fetchTranscript(false);
      }
    });

    // Native modal dialogs restore the opener; keep Tab inside even at the browser chrome boundary.
    document.addEventListener('keydown', event => {
      if (event.key !== 'Tab' || event.defaultPrevented) return;
      const dialog = event.target.closest?.('dialog[open]');
      if (!dialog) return;
      const controls = [...dialog.querySelectorAll('button,input,textarea,select,summary,a[href],[tabindex]')]
        .filter(el => !el.disabled && el.tabIndex >= 0 && el.getClientRects().length);
      if (event.target === (event.shiftKey ? controls[0] : controls.at(-1))) {
        event.preventDefault();
        (event.shiftKey ? controls.at(-1) : controls[0]).focus();
      }
    });
    dom.modalConfirm.oncancel = e => { e.preventDefault(); closeSwitchConfirm(false); };
    dom.viewNew.oncancel = e => { e.preventDefault(); closeNewSessionModal(); };

    window.addEventListener('hashchange', applyHashRoute);
  }

  function init() {
    window.RemoteUI.setup(apiFetch, state, fetchStats);
    bindEvents();
    bindTimeline();
    fetchStatus();
    setInterval(() => {
      if (!document.hidden && !state.authExpired) fetchStatus();
    }, 30000);
    applyHashRoute();
    startRefreshLoop();
  }

  init();
})();
