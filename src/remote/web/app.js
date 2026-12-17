(function () {
  'use strict';

  const REFRESH_INTERVAL_MS = 5000;
  const THINKING_CLAMP_CHARS = 600;
  const SCROLL_BOTTOM_THRESHOLD = 80;
  const TERMINAL_RUN_STATES = new Set(['done', 'failed', 'cancelled']);
  const ACTIVE_RUN_STATES = new Set(['queued', 'running']);

  const TOOL_LABELS = {
    claude: 'Claude',
    codex: 'Codex',
    agy: 'agy',
  };

  const PROVIDER_ORDER = ['codex', 'claude', 'agy'];

  const PROVIDER_NAMES = {
    codex: 'Codex',
    claude: 'Claude Code',
    agy: 'Antigravity',
  };

  const VALID_PAGES = new Set(['overview', 'accounts', 'sessions', 'stats', 'settings']);

  const STATUS_LABELS = {
    running: 'Đang chạy',
    idle: 'Chờ',
    finished: 'Đã xong',
  };

  const RUN_STATE_LABELS = {
    queued: 'Đang xếp hàng',
    running: 'Đang chạy',
    done: 'Hoàn tất',
    failed: 'Thất bại',
    cancelled: 'Đã dừng',
  };

  const state = {
    currentPage: 'overview',
    statusInfo: null,
    overview: null,
    overviewLoadedOnce: false,
    profiles: null,
    profilesLoadedOnce: false,
    accountFilter: { provider: '', q: '' },
    quotaBusy: new Set(),
    switchModal: null, // { provider, profile, pending, conflictReason, forceAllowed, error }
    stats: null,
    statsLoadedOnce: false,
    settings: null,
    settingsDraft: null,
    settingsDirty: false,
    settingsSaving: false,
    sessions: [],
    filters: { tool: '', status: '', q: '' },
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
      toolItems: new Set(),
      thinkingOpen: new Map(),
      thinkingFull: new Set(),
    },
    authExpired: false,
    sessionsLoadedOnce: false,
  };

  let sessionEventSource = null;
  let runEventSource = null;
  let newRunEventSource = null;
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
    btnOverviewRefresh: $('btn-overview-refresh'),
    overviewBanner: $('overview-banner'),
    overviewKpi: $('overview-kpi'),
    overviewProviders: $('overview-providers'),

    // Accounts
    btnAccountsCheckAll: $('btn-accounts-check-all'),
    btnAccountsRefresh: $('btn-accounts-refresh'),
    accountSearch: $('account-search'),
    btnClearAccountSearch: $('btn-clear-account-search'),
    accountsBanner: $('accounts-banner'),
    accountsList: $('accounts-list'),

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

  /* -------------------- Escape HTML & Safe Markdown -------------------- */

  function escapeHtml(str) {
    return String(str)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function isSafeUrl(url) {
    const trimmed = String(url || '').trim();
    if (!trimmed || /[\s"'<>]/.test(trimmed)) return false;
    return /^(https?:\/\/|mailto:)/i.test(trimmed);
  }

  function renderInlineMarkdown(rawText) {
    const parts = String(rawText || '').split(/(`[^`\n]+`)/g);
    let out = '';

    for (let i = 0; i < parts.length; i += 1) {
      const part = parts[i];
      if (!part) continue;
      if (part.startsWith('`') && part.endsWith('`') && part.length >= 2) {
        out += '<code>' + escapeHtml(part.slice(1, -1)) + '</code>';
        continue;
      }

      let safe = escapeHtml(part);

      // Links: [label](url) — `safe` is already HTML-escaped so attribute breakout cannot occur.
      safe = safe.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, function (match, label, url) {
        if (!isSafeUrl(url)) {
          return label + ' (' + url + ')';
        }
        return '<a href="' + url + '" target="_blank" rel="noopener noreferrer">' + label + '</a>';
      });

      // Bold (**text** or __text__)
      safe = safe.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
      safe = safe.replace(/__([^_]+)__/g, '<strong>$1</strong>');

      // Italic (*text* or _text_)
      safe = safe.replace(/(^|[^*])\*([^*\n]+)\*(?!\*)/g, '$1<em>$2</em>');
      safe = safe.replace(/(^|[^\w])_([^_\n]+)_(?!\w)/g, '$1<em>$2</em>');

      out += safe;
    }

    return out;
  }

  function renderMarkdownLines(rawSegment) {
    const lines = rawSegment.split('\n');
    const html = [];
    let i = 0;

    while (i < lines.length) {
      const line = lines[i];
      const trimmed = line.trim();

      if (!trimmed) {
        i += 1;
        continue;
      }

      if (/^([-*_])\1{2,}$/.test(trimmed)) {
        html.push('<hr>');
        i += 1;
        continue;
      }

      const headingMatch = line.match(/^(#{1,4})\s+(.+)$/);
      if (headingMatch) {
        const level = headingMatch[1].length;
        html.push('<h' + level + '>' + renderInlineMarkdown(headingMatch[2].trim()) + '</h' + level + '>');
        i += 1;
        continue;
      }

      if (trimmed.startsWith('>')) {
        const quoteLines = [];
        while (i < lines.length && lines[i].trim().startsWith('>')) {
          quoteLines.push(renderInlineMarkdown(lines[i].trim().replace(/^>\s?/, '')));
          i += 1;
        }
        html.push('<blockquote><p>' + quoteLines.join('<br>') + '</p></blockquote>');
        continue;
      }

      if (/^\s*[-*+]\s+/.test(line)) {
        const items = [];
        while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i])) {
          items.push('<li>' + renderInlineMarkdown(lines[i].replace(/^\s*[-*+]\s+/, '')) + '</li>');
          i += 1;
        }
        html.push('<ul>' + items.join('') + '</ul>');
        continue;
      }

      if (/^\s*\d+\.\s+/.test(line)) {
        const items = [];
        while (i < lines.length && /^\s*\d+\.\s+/.test(lines[i])) {
          items.push('<li>' + renderInlineMarkdown(lines[i].replace(/^\s*\d+\.\s+/, '')) + '</li>');
          i += 1;
        }
        html.push('<ol>' + items.join('') + '</ol>');
        continue;
      }

      const paraLines = [];
      while (i < lines.length) {
        const cur = lines[i];
        const curTrim = cur.trim();
        if (
          !curTrim ||
          /^#{1,4}\s+/.test(cur) ||
          /^([-*_])\1{2,}$/.test(curTrim) ||
          curTrim.startsWith('>') ||
          /^\s*[-*+]\s+/.test(cur) ||
          /^\s*\d+\.\s+/.test(cur)
        ) {
          break;
        }
        paraLines.push(renderInlineMarkdown(cur));
        i += 1;
      }
      if (paraLines.length > 0) {
        html.push('<p>' + paraLines.join('<br>') + '</p>');
      }
    }

    return html.join('');
  }

  function renderSafeMarkdown(rawText) {
    const normalized = String(rawText || '').replace(/\r\n?/g, '\n');
    const lines = normalized.split('\n');
    const out = [];
    let buffer = [];
    let inFence = false;
    let fenceLang = '';
    let fenceLines = [];

    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      const fenceMatch = line.match(/^```([a-zA-Z0-9_+-]*)\s*$/);
      if (!inFence && fenceMatch) {
        if (buffer.length > 0) {
          out.push(renderMarkdownLines(buffer.join('\n')));
          buffer = [];
        }
        inFence = true;
        fenceLang = fenceMatch[1] || '';
        fenceLines = [];
      } else if (inFence && /^```\s*$/.test(line)) {
        const cls = fenceLang ? ' data-lang="' + escapeHtml(fenceLang) + '"' : '';
        out.push('<pre class="md-pre"><code' + cls + '>' + escapeHtml(fenceLines.join('\n')) + '</code></pre>');
        inFence = false;
        fenceLang = '';
        fenceLines = [];
      } else if (inFence) {
        fenceLines.push(line);
      } else {
        buffer.push(line);
      }
    }

    if (inFence) {
      out.push('<pre class="md-pre"><code>' + escapeHtml(fenceLines.join('\n')) + '</code></pre>');
    } else if (buffer.length > 0) {
      out.push(renderMarkdownLines(buffer.join('\n')));
    }

    return out.join('');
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

  function statusLabel(status) {
    const key = normStatus(status);
    return STATUS_LABELS[key] || String(status || '');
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
    if (diffSec < 60) return 'Vừa xong';
    const diffMin = Math.floor(diffSec / 60);
    if (diffMin < 60) return diffMin + ' phút trước';
    const diffHour = Math.floor(diffMin / 60);
    if (diffHour < 24) return diffHour + ' giờ trước';
    const diffDay = Math.floor(diffHour / 24);
    if (diffDay < 7) return diffDay + ' ngày trước';
    return date.toLocaleDateString('vi-VN');
  }

  function formatClockTime(iso) {
    if (!iso) return '';
    const date = new Date(iso);
    if (Number.isNaN(date.getTime())) return '';
    return date.toLocaleTimeString('vi-VN', { hour: '2-digit', minute: '2-digit' });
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
    state.authExpired = true;
    stopRefreshLoop();
    clearQuotaRefreshTimers();
    closeSessionStream();
    closeRunStream();
    closeNewRunWatchers();
    setStatusPill('Cần đăng nhập', 'err');

    const populateAuth = (el) => {
      if (!el) return;
      el.hidden = false;
      el.className = el === dom.globalAuthBanner ? 'banner global-banner' : 'banner';
      el.replaceChildren();
      const msg = document.createElement('span');
      msg.textContent = 'Phiên đăng nhập hết hạn hoặc thiếu token.';
      const link = document.createElement('a');
      link.href = '/login';
      link.textContent = 'Đăng nhập';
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

  async function fetchStatus() {
    try {
      const res = await apiFetch('/api/status');
      if (!res.ok) return;
      const data = await readJsonSafe(res);
      if (data) {
        state.statusInfo = data;
        $('btn-session-terminal').textContent = terminalLabel('open', 'Open terminal');
        $('btn-new-terminal').textContent = terminalLabel('open', 'Open terminal');
        $('btn-type-terminal').textContent = terminalLabel('type', 'Type in terminal');
        $('live-terminals-title').textContent = terminalLabel('list', 'Live terminals');
        setStatusPill('Sẵn sàng', 'ok');
      }
    } catch (_err) {
      // /api/status may not be implemented yet; keep UI functional
    }
  }

  function buildSessionsQueryUrl() {
    const params = new URLSearchParams();
    params.set('tool', state.filters.tool);
    params.set('status', state.filters.status);
    params.set('q', state.filters.q);
    params.set('limit', '200');
    return '/api/sessions?' + params.toString();
  }

  async function fetchSessions(silent) {
    if (state.authExpired) return;
    try {
      const res = await apiFetch(buildSessionsQueryUrl());
      if (!res.ok) {
        if (!silent) showListError('Không tải được danh sách phiên (' + res.status + ').');
        setStatusPill('Lỗi tải', 'err');
        return;
      }
      const data = await res.json();
      state.sessions = Array.isArray(data) ? data : (data && Array.isArray(data.sessions) ? data.sessions : []);
      state.sessionsLoadedOnce = true;
      showListError('');
      setStatusPill('Trực tuyến', 'ok');
      renderSessionList();
      syncSelectedSessionSummary();
      refreshLiveTerminals();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill('Mất kết nối', 'err');
      if (!silent) showListError('Không thể kết nối tới máy chủ.');
    }
  }

  function filterSessionsClientSide(sessions) {
    const toolFilter = state.filters.tool;
    const statusFilter = state.filters.status;
    const query = state.filters.q.trim().toLowerCase();

    return sessions.filter((s) => {
      if (toolFilter && normTool(s.tool) !== toolFilter) return false;
      const st = normStatus(s.status);
      if (statusFilter === 'running' && st !== 'running') return false;
      if (statusFilter === 'recent') {
        const ts = s.last_activity ? new Date(s.last_activity).getTime() : 0;
        const recentWindowMs = 24 * 60 * 60 * 1000;
        if (st !== 'running' && (!ts || Date.now() - ts > recentWindowMs)) return false;
      }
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
    dom.sessionList.replaceChildren();

    if (filtered.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = state.sessionsLoadedOnce
        ? 'Không có phiên nào phù hợp bộ lọc.'
        : 'Đang tải danh sách phiên…';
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
      card.setAttribute('role', 'listitem');
      card.addEventListener('click', () => openSession(key, s));

      const top = document.createElement('div');
      top.className = 'session-card-top';

      const left = document.createElement('div');
      left.className = 'session-card-left';

      const dot = document.createElement('span');
      dot.className = 'status-dot ' + (normStatus(s.status) || 'finished');
      dot.title = statusLabel(s.status);

      const badge = document.createElement('span');
      badge.className = 'tool-badge tool-' + key.tool;
      badge.textContent = toolLabel(s.tool);

      const title = document.createElement('span');
      title.className = 'session-card-title';
      title.textContent = s.title || s.id || 'Phiên không tiêu đề';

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
      frag.appendChild(card);
    }

    dom.sessionList.appendChild(frag);
  }

  function syncSelectedSessionSummary() {
    if (!state.selectedKey) return;
    const match = state.sessions.find((s) => sameKey(sessionKeyOf(s), state.selectedKey));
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
      state.transcriptEtag = null;
      state.transcriptBlocks = [];
      state.transcriptTruncated = false;
      state.activeRun = state.selectedSession && state.selectedSession.owned_run ? state.selectedSession.owned_run : null;
      state.pendingConflict = null;
      state.uiExpanded.tools.clear();
      state.uiExpanded.toolItems.clear();
      state.uiExpanded.thinkingOpen.clear();
      state.uiExpanded.thinkingFull.clear();
      dom.transcriptBlocks.replaceChildren();
    }

    dom.app.classList.add('mode-session');
    dom.sessionEmpty.hidden = true;
    dom.sessionActive.hidden = false;

    const targetHash = '#session/' + encodeURIComponent(key.tool) + '/' + encodeURIComponent(key.scopedId);
    if (window.location.hash !== targetHash) {
      window.location.hash = targetHash;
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

    dom.sessionTitle.textContent = (s && s.title) || key.scopedId || 'Phiên làm việc';
    dom.sessionMeta.replaceChildren();

    const badge = document.createElement('span');
    badge.className = 'tool-badge tool-' + key.tool;
    badge.textContent = toolLabel(key.tool);
    dom.sessionMeta.appendChild(badge);

    if (s && s.status) {
      const stWrap = document.createElement('span');
      stWrap.className = 'meta-pill';
      const dot = document.createElement('span');
      dot.className = 'status-dot ' + normStatus(s.status);
      const txt = document.createElement('span');
      txt.textContent = statusLabel(s.status);
      stWrap.append(dot, txt);
      dom.sessionMeta.appendChild(stWrap);
    }

    const folder = s && folderBasename(s.project_dir);
    if (folder) {
      const folderEl = document.createElement('span');
      folderEl.className = 'meta-pill';
      folderEl.textContent = folder;
      folderEl.title = s.project_dir;
      dom.sessionMeta.appendChild(folderEl);
    }

    if (s && s.account_label) {
      const accEl = document.createElement('span');
      accEl.className = 'meta-pill';
      accEl.textContent = s.account_label;
      dom.sessionMeta.appendChild(accEl);
    }

    if (s && s.model) {
      const modelEl = document.createElement('span');
      modelEl.className = 'meta-pill';
      modelEl.textContent = s.model;
      dom.sessionMeta.appendChild(modelEl);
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
          errEl.textContent = 'Không tải được nội dung phiên (' + res.status + ').';
          dom.transcriptBlocks.appendChild(errEl);
        }
        return;
      }

      const data = await res.json();
      if (seq !== transcriptReqSeq || !sameKey(state.selectedKey, key)) return;

      const wasEmpty = state.transcriptBlocks.length === 0;
      const shouldStickBottom = wasEmpty || scrollOnInitial || isTranscriptNearBottom();

      state.transcriptEtag = (data && data.etag) || res.headers.get('ETag') || null;
      state.transcriptBlocks = Array.isArray(data && data.blocks) ? data.blocks : [];
      state.transcriptTruncated = Boolean(data && data.truncated);

      renderTranscript();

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
    dom.transcriptBlocks.replaceChildren();

    if (state.transcriptBlocks.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'block-system';
      empty.textContent = 'Chưa có nội dung hội thoại nào trong phiên này.';
      dom.transcriptBlocks.appendChild(empty);
      return;
    }

    const frag = document.createDocumentFragment();
    for (let i = 0; i < state.transcriptBlocks.length; i += 1) {
      const block = state.transcriptBlocks[i];
      if (!block || !block.type) continue;
      frag.appendChild(createBlockElement(block, i));
    }
    dom.transcriptBlocks.appendChild(frag);
  }

  function createBlockElement(block, idx) {
    const type = block.type;
    if (type === 'user') {
      const wrap = document.createElement('div');
      wrap.className = 'block-user';
      const txt = document.createElement('div');
      txt.className = 'block-user-text';
      txt.textContent = block.text || '';
      wrap.appendChild(txt);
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
      // Markdown renderer escapes all raw HTML before formatting and restricts links to http/https/mailto.
      md.innerHTML = renderSafeMarkdown(block.text || '');
      wrap.appendChild(md);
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
      toggle.textContent = (isOpen ? '▾ ' : '▸ ') + 'Suy nghĩ';

      const body = document.createElement('div');
      body.className = 'thinking-body' + (isLong && !isFull ? ' thinking-clamped' : '');
      body.textContent = text;
      body.hidden = !isOpen;

      let moreBtn = null;
      if (isLong) {
        moreBtn = document.createElement('button');
        moreBtn.type = 'button';
        moreBtn.className = 'btn-show-more';
        moreBtn.textContent = isFull ? 'Thu gọn' : 'Xem thêm';
        moreBtn.hidden = !isOpen;
        moreBtn.addEventListener('click', () => {
          const nextFull = !state.uiExpanded.thinkingFull.has(blockKey);
          if (nextFull) state.uiExpanded.thinkingFull.add(blockKey);
          else state.uiExpanded.thinkingFull.delete(blockKey);
          body.className = 'thinking-body' + (nextFull ? '' : ' thinking-clamped');
          moreBtn.textContent = nextFull ? 'Thu gọn' : 'Xem thêm';
        });
      }

      toggle.addEventListener('click', () => {
        const current = state.uiExpanded.thinkingOpen.has(blockKey)
          ? state.uiExpanded.thinkingOpen.get(blockKey)
          : true;
        const next = !current;
        state.uiExpanded.thinkingOpen.set(blockKey, next);
        toggle.textContent = (next ? '▾ ' : '▸ ') + 'Suy nghĩ';
        body.hidden = !next;
        if (moreBtn) moreBtn.hidden = !next;
      });

      wrap.append(toggle, body);
      if (moreBtn) wrap.appendChild(moreBtn);
      return wrap;
    }

    if (type === 'tools') {
      const items = Array.isArray(block.items) ? block.items : [];
      const groupKey = 'tools:' + idx;
      const isOpen = state.uiExpanded.tools.has(groupKey); // collapsed by default

      const wrap = document.createElement('div');
      wrap.className = 'block-tools';

      const names = [];
      let hasError = false;
      for (let i = 0; i < items.length; i += 1) {
        const it = items[i];
        if (it.is_error) hasError = true;
        const n = it.name || 'Tool';
        if (!names.includes(n) && names.length < 4) names.push(n);
      }
      const namesLabel = names.join(', ') + (items.length > names.length ? '…' : '');
      const summaryLabel = items.length + ' công cụ' + (namesLabel ? ' · ' + namesLabel : '');

      const summaryBtn = document.createElement('button');
      summaryBtn.type = 'button';
      summaryBtn.className = 'tools-summary-btn';

      const summaryMain = document.createElement('span');
      summaryMain.className = 'tools-summary-main';
      summaryMain.textContent = (isOpen ? '▾ ' : '▸ ') + summaryLabel;
      summaryBtn.appendChild(summaryMain);

      if (hasError) {
        const errTag = document.createElement('span');
        errTag.className = 'tools-error-tag';
        errTag.textContent = 'Lỗi';
        summaryBtn.appendChild(errTag);
      }

      const listEl = document.createElement('div');
      listEl.className = 'tools-items';
      listEl.hidden = !isOpen;

      for (let j = 0; j < items.length; j += 1) {
        const item = items[j];
        const itemKey = groupKey + ':' + j;
        const itemOpen = state.uiExpanded.toolItems.has(itemKey);

        const itemWrap = document.createElement('div');
        itemWrap.className = 'tool-item';

        const itemBtn = document.createElement('button');
        itemBtn.type = 'button';
        itemBtn.className = 'tool-item-btn';

        const caret = document.createElement('span');
        caret.className = 'tool-caret';
        caret.textContent = itemOpen ? '▾' : '▸';

        const nameEl = document.createElement('span');
        nameEl.className = 'tool-name' + (item.is_error ? ' is-error' : '');
        nameEl.textContent = item.name || 'Tool';

        const previewEl = document.createElement('span');
        previewEl.className = 'tool-preview';
        previewEl.textContent = item.input_preview || item.result_preview || '';

        itemBtn.append(caret, nameEl, previewEl);

        const detailEl = document.createElement('div');
        detailEl.className = 'tool-detail';
        detailEl.hidden = !itemOpen;

        if (item.input) {
          const inLbl = document.createElement('div');
          inLbl.className = 'tool-section-label';
          inLbl.textContent = 'Đầu vào';
          const inPre = document.createElement('pre');
          inPre.className = 'tool-code';
          inPre.textContent = item.input;
          detailEl.append(inLbl, inPre);
        }

        if (item.result !== null && item.result !== undefined) {
          const resLbl = document.createElement('div');
          resLbl.className = 'tool-section-label';
          resLbl.textContent = item.is_error ? 'Kết quả (Lỗi)' : 'Kết quả';
          const resPre = document.createElement('pre');
          resPre.className = 'tool-code' + (item.is_error ? ' is-error' : '');
          resPre.textContent = item.result;
          detailEl.append(resLbl, resPre);
        }

        if (item.truncated) {
          const note = document.createElement('div');
          note.className = 'tool-truncated-note';
          note.textContent = 'Kết quả đã bị cắt bớt (> 20 KB).';
          detailEl.appendChild(note);
        }

        itemBtn.addEventListener('click', () => {
          const openNow = state.uiExpanded.toolItems.has(itemKey);
          if (openNow) state.uiExpanded.toolItems.delete(itemKey);
          else state.uiExpanded.toolItems.add(itemKey);
          caret.textContent = openNow ? '▸' : '▾';
          detailEl.hidden = openNow;
        });

        itemWrap.append(itemBtn, detailEl);
        listEl.appendChild(itemWrap);
      }

      summaryBtn.addEventListener('click', () => {
        const openNow = state.uiExpanded.tools.has(groupKey);
        if (openNow) state.uiExpanded.tools.delete(groupKey);
        else state.uiExpanded.tools.add(groupKey);
        summaryMain.textContent = (openNow ? '▸ ' : '▾ ') + summaryLabel;
        listEl.hidden = openNow;
      });

      wrap.append(summaryBtn, listEl);
      return wrap;
    }

    const sys = document.createElement('div');
    sys.className = 'block-system';
    sys.textContent = block.text || '';
    return sys;
  }

  /* -------------------- SSE Streams -------------------- */

  function setSseBadge(text, mode) {
    dom.sseStatus.textContent = text;
    dom.sseStatus.className = 'sse-badge' + (mode ? ' ' + mode : '');
  }

  function closeSessionStream() {
    if (sessionEventSource) {
      sessionEventSource.close();
      sessionEventSource = null;
    }
    setSseBadge('Đang chờ', '');
  }

  function openSessionStream(key) {
    closeSessionStream();
    if (state.authExpired) return;
    const url = sessionBaseUrl(key.tool, key.scopedId) + '/stream';
    const es = new EventSource(url);
    sessionEventSource = es;
    setSseBadge('Đang kết nối…', 'reconnecting');

    es.onopen = () => {
      if (sessionEventSource !== es) return;
      setSseBadge('Trực tiếp', 'live');
    };

    es.onerror = () => {
      if (sessionEventSource !== es) return;
      setSseBadge('Đang kết nối lại…', 'reconnecting');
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
    return state.statusInfo?.terminal?.[key] || fallback;
  }

  async function refreshLiveTerminals() {
    try {
      const res = await apiFetch('/api/pty');
      if (!res.ok) return;
      const terminals = await res.json();
      $('live-terminals').hidden = terminals.length === 0;
      $('live-terminal-links').replaceChildren(...terminals.map(({ pty_id, session }) => {
        const link = document.createElement('a');
        link.href = '/terminal#id=' + encodeURIComponent(pty_id);
        link.textContent = toolLabel(session.tool) + ' · ' + (folderBasename(session.cwd) || session.cwd);
        link.title = session.cwd;
        return link;
      }));
    } catch (_err) {
      // Terminal listing is independent of transcript refresh.
    }
  }

  async function openTerminal(button, body, draft, onError) {
    button.disabled = true;
    try {
      const res = await apiFetch('/api/pty', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });
      const data = await readJsonSafe(res);
      if (!res.ok || !data?.pty_id) throw new Error(data?.error || 'Could not open terminal');
      if (draft) sessionStorage.setItem('terminal-draft:' + data.pty_id, draft);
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
      error => handleRunUpdate({ state: 'failed', error }));
  }

  function renderConflictBanner() {
    const conflict = state.pendingConflict;
    if (!conflict) {
      dom.conflictBanner.hidden = true;
      return;
    }
    dom.conflictBanner.hidden = false;
    dom.conflictReason.textContent = conflict.reason || 'Phiên đang chạy ở terminal khác.';
    dom.btnForceSend.hidden = !conflict.forceAllowed;
    $('btn-type-terminal').hidden = !conflict.terminal;
  }

  function renderRunState() {
    const run = state.activeRun;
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
    if (st === 'running') label = 'Đang chạy…';
    if (queuedCount > 0) label += ' (hàng đợi: ' + queuedCount + ')';
    if (st === 'failed' && run.exit_code !== undefined && run.exit_code !== null) {
      label += ' (mã thoát ' + run.exit_code + ')';
    }
    if (run.error) {
      label += ' — ' + run.error;
    }

    dom.runBanner.hidden = false;
    dom.runBanner.className = 'run-banner ' + (isActive ? 'running' : st === 'failed' ? 'failed' : 'done');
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

  async function sendPrompt(text, force) {
    if (!state.selectedKey || !text.trim() || state.authExpired) return;
    const key = state.selectedKey;
    const url = sessionBaseUrl(key.tool, key.scopedId) + '/prompt';
    const body = force ? { text, force: true } : { text };

    dom.btnSend.disabled = true;
    dom.btnForceSend.disabled = true;

    try {
      const res = await apiFetch(url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(body),
      });

      const data = await readJsonSafe(res);

      if (res.status === 409) {
        const reason =
          (data && (data.reason || data.send_block_reason || data.error || data.message)) ||
          'Phiên đang chạy ở terminal khác.';
        state.pendingConflict = {
          text, reason, forceAllowed: data?.force_allowed === true,
          terminal: ['terminal_required', 'terminal_active'].includes(data?.code),
        };
        renderConflictBanner();
        return;
      }

      if (!res.ok) {
        const msg = (data && (data.error || data.message)) || ('Lỗi gửi yêu cầu (' + res.status + ').');
        handleRunUpdate({ state: 'failed', error: msg });
        return;
      }

      state.pendingConflict = null;
      renderConflictBanner();
      dom.promptInput.value = '';
      autoResizeTextarea(dom.promptInput);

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
      handleRunUpdate({ state: 'failed', error: 'Không thể gửi yêu cầu tới máy chủ.' });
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

  function closeNewRunWatchers() {
    if (newRunEventSource) {
      newRunEventSource.close();
      newRunEventSource = null;
    }
    if (newRunPollTimer) {
      clearInterval(newRunPollTimer);
      newRunPollTimer = null;
    }
  }

  function openNewSessionModal() {
    setNewError('');
    state.newRun = null;
    closeNewRunWatchers();
    dom.newRunPanel.hidden = true;
    dom.newRunOutput.hidden = true;
    dom.newRunOutput.textContent = '';
    dom.btnNewStop.hidden = true;
    dom.btnNewStart.disabled = false;

    if (!dom.newCwd.value && state.selectedSession && state.selectedSession.project_dir) {
      dom.newCwd.value = state.selectedSession.project_dir;
    }

    dom.viewNew.hidden = false;
    loadFolders(dom.newCwd.value.trim());
  }

  function closeNewSessionModal() {
    closeNewRunWatchers();
    dom.viewNew.hidden = true;
    if (window.location.hash === '#new') {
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
    dom.folderStatus.textContent = 'Đang tải danh sách thư mục…';

    try {
      const url = '/api/folders?path=' + encodeURIComponent(pathQuery || '');
      const res = await apiFetch(url);
      const data = await readJsonSafe(res);
      if (!res.ok) {
        dom.folderStatus.textContent = (data && (data.error || data.message)) || 'Không đọc được thư mục.';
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
      dom.folderStatus.textContent = 'Lỗi kết nối khi duyệt thư mục.';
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
    dom.folderCurrent.textContent = current || '(Thư mục gốc)';
    dom.btnFolderUp.disabled = !parent && !parentPath(current);
    dom.folderList.replaceChildren();

    if (!folders || folders.length === 0) {
      dom.folderStatus.hidden = false;
      dom.folderStatus.textContent = 'Không có thư mục con.';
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
    if (state.authExpired) return;
    setNewError('');

    const tool = state.newTool;
    const cwd = dom.newCwd.value.trim();
    const text = dom.newPrompt.value.trim();

    if (!cwd) {
      setNewError('Vui lòng chọn hoặc nhập thư mục làm việc.');
      return;
    }
    if (!text) {
      setNewError('Vui lòng nhập yêu cầu đầu tiên.');
      return;
    }

    dom.btnNewStart.disabled = true;

    try {
      const res = await apiFetch('/api/sessions/new', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ tool, cwd, text }),
      });

      const data = await readJsonSafe(res);
      if (!res.ok) {
        setNewError((data && (data.error || data.message)) || ('Không tạo được phiên (' + res.status + ').'));
        dom.btnNewStart.disabled = false;
        return;
      }

      const immediateId = data && (data.scoped_id || data.session_id);
      if (immediateId) {
        dom.newPrompt.value = '';
        closeNewSessionModal();
        await fetchSessions(true);
        openSession({ tool, scopedId: immediateId });
        return;
      }

      const runId = data && data.run_id;
      if (!runId) {
        setNewError('Máy chủ không trả về run_id.');
        dom.btnNewStart.disabled = false;
        return;
      }

      state.newRun = { run_id: runId, tool, state: 'running', output: '' };
      dom.newRunPanel.hidden = false;
      dom.newRunStatus.textContent = 'Đang khởi chạy phiên mới…';
      dom.btnNewStop.hidden = false;
      watchNewSessionRun(runId, tool);
    } catch (err) {
      if (err && err.status === 401) return;
      setNewError('Không thể kết nối tới máy chủ.');
      dom.btnNewStart.disabled = false;
    }
  }

  function watchNewSessionRun(runId, tool) {
    closeNewRunWatchers();

    const applyRunData = async (data) => {
      if (!data) return;
      if (data.output || data.stderr) {
        const text = data.output || data.stderr;
        dom.newRunOutput.hidden = false;
        dom.newRunOutput.textContent = text;
      }

      const detectedId = data.scoped_id || data.session_id;
      if (detectedId) {
        closeNewRunWatchers();
        dom.newPrompt.value = '';
        closeNewSessionModal();
        await fetchSessions(true);
        openSession({ tool, scopedId: detectedId });
        return;
      }

      if (data.state && TERMINAL_RUN_STATES.has(data.state)) {
        closeNewRunWatchers();
        dom.btnNewStop.hidden = true;
        dom.btnNewStart.disabled = false;
        dom.newRunStatus.textContent = RUN_STATE_LABELS[data.state] || data.state;
        if (data.state === 'failed') {
          setNewError(data.error || 'Khởi chạy phiên mới thất bại.');
        } else if (data.state === 'done') {
          await fetchSessions(true);
          closeNewSessionModal();
        }
      } else if (data.state) {
        dom.newRunStatus.textContent = (RUN_STATE_LABELS[data.state] || data.state) + '…';
      }
    };

    const es = new EventSource('/api/runs/' + encodeURIComponent(runId) + '/stream');
    newRunEventSource = es;
    es.onmessage = (ev) => {
      try {
        applyRunData(JSON.parse(ev.data));
      } catch (_e) {
        if (ev.data) {
          dom.newRunOutput.hidden = false;
          dom.newRunOutput.textContent += ev.data;
        }
      }
    };

    const pollRun = async () => {
      if (state.authExpired) {
        closeNewRunWatchers();
        return;
      }
      try {
        const res = await apiFetch('/api/runs/' + encodeURIComponent(runId));
        if (!res.ok) return;
        const data = await readJsonSafe(res);
        await applyRunData(data);
      } catch (_err) {
        // ignore transient poll errors
      }
    };

    newRunPollTimer = setInterval(pollRun, 1500);
    pollRun();
  }

  /* -------------------- Shared Helpers for Desktop Pages -------------------- */

  function safeProviderSlug(slug) {
    const norm = normTool(slug);
    return PROVIDER_ORDER.includes(norm) ? norm : 'other';
  }

  function providerDisplayName(slug) {
    const norm = normTool(slug);
    return PROVIDER_NAMES[norm] || String(slug || 'Công cụ');
  }

  function formatNumber(val) {
    const num = Number(val);
    if (!Number.isFinite(num)) return String(val);
    return num.toLocaleString('vi-VN');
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

    const clock = date.toLocaleTimeString('vi-VN', { hour: '2-digit', minute: '2-digit' });
    const dayStr = sameDay
      ? clock
      : date.toLocaleDateString('vi-VN', { day: '2-digit', month: '2-digit' }) + ' ' + clock;

    const diffMs = date.getTime() - Date.now();
    if (diffMs <= 0) return dayStr + ' (đã qua)';

    const totalMin = Math.floor(diffMs / 60000);
    if (totalMin < 1) return dayStr + ' (còn < 1 phút)';
    const days = Math.floor(totalMin / (60 * 24));
    const hours = Math.floor((totalMin % (60 * 24)) / 60);
    const mins = totalMin % 60;

    let rel = '';
    if (days > 0) {
      rel = days + ' ngày' + (hours > 0 ? ' ' + hours + ' giờ' : '');
    } else if (hours > 0) {
      rel = hours + ' giờ' + (mins > 0 ? ' ' + mins + ' phút' : '');
    } else {
      rel = mins + ' phút';
    }
    return dayStr + ' (còn ' + rel + ')';
  }

  function showPageBanner(el, message, kind) {
    if (!el || state.authExpired) return;
    if (!message) {
      el.hidden = true;
      el.replaceChildren();
      return;
    }
    el.hidden = false;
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
    const refreshBoth = () => {
      if (state.authExpired) return;
      if (state.currentPage === 'overview') fetchOverview(true);
      else if (state.currentPage === 'accounts') fetchProfiles(true);
    };
    quotaRefreshTimers.push(setTimeout(refreshBoth, 2000));
    quotaRefreshTimers.push(setTimeout(refreshBoth, 5000));
  }

  function updateSessionsNavBadge(runningCount) {
    if (!dom.navBadgeSessions) return;
    const count = Number(runningCount);
    if (Number.isFinite(count) && count > 0) {
      dom.navBadgeSessions.hidden = false;
      dom.navBadgeSessions.textContent = String(count);
    } else {
      dom.navBadgeSessions.hidden = true;
      dom.navBadgeSessions.textContent = '';
    }
  }

  /* -------------------- Overview & Accounts Pages -------------------- */

  async function fetchOverview(silent) {
    if (state.authExpired) return;
    try {
      const res = await apiFetch('/api/overview');
      const data = await readJsonSafe(res);
      if (res.status === 503) {
        setStatusPill('Đang khởi động', 'err');
        if (!silent) {
          showPageBanner(dom.overviewBanner, 'Ứng dụng desktop đang khởi động hoặc chưa sẵn sàng dữ liệu (503).', 'warning');
        }
        return;
      }
      if (!res.ok) {
        setStatusPill('Lỗi tải', 'err');
        if (!silent) {
          showPageBanner(dom.overviewBanner, (data && data.error) || ('Không tải được tổng quan (' + res.status + ').'));
        }
        return;
      }
      state.overview = data || { providers: {}, running: 0, attention: 0 };
      state.overviewLoadedOnce = true;
      if (data && data.providers) {
        state.profiles = data.providers;
        state.profilesLoadedOnce = true;
      }
      updateSessionsNavBadge(data && data.running);
      setStatusPill('Trực tuyến', 'ok');
      if (!silent) showPageBanner(dom.overviewBanner, '');
      renderOverview();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill('Mất kết nối', 'err');
      if (!silent) showPageBanner(dom.overviewBanner, 'Không thể kết nối tới máy chủ.');
    }
  }

  async function fetchProfiles(silent) {
    if (state.authExpired) return;
    try {
      const res = await apiFetch('/api/profiles');
      const data = await readJsonSafe(res);
      if (res.status === 503) {
        setStatusPill('Đang khởi động', 'err');
        if (!silent) {
          showPageBanner(dom.accountsBanner, 'Ứng dụng desktop đang khởi động hoặc chưa sẵn sàng dữ liệu (503).', 'warning');
        }
        return;
      }
      if (!res.ok) {
        setStatusPill('Lỗi tải', 'err');
        if (!silent) {
          showPageBanner(dom.accountsBanner, (data && data.error) || ('Không tải được danh sách tài khoản (' + res.status + ').'));
        }
        return;
      }
      state.profiles = data || {};
      state.profilesLoadedOnce = true;
      setStatusPill('Trực tuyến', 'ok');
      if (!silent) showPageBanner(dom.accountsBanner, '');
      renderAccounts();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill('Mất kết nối', 'err');
      if (!silent) showPageBanner(dom.accountsBanner, 'Không thể kết nối tới máy chủ.');
    }
  }

  function renderOverview() {
    const ov = state.overview;
    dom.overviewKpi.replaceChildren();
    dom.overviewProviders.replaceChildren();

    if (!ov) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = state.overviewLoadedOnce ? 'Chưa có dữ liệu tổng quan.' : 'Đang tải tổng quan…';
      dom.overviewProviders.appendChild(empty);
      return;
    }

    const providersMap = (ov && ov.providers) || {};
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
        label: 'Phiên đang chạy',
        value: formatNumber(ov.running ?? 0),
        sub: 'Nhấn để mở danh sách phiên',
        accent: Number(ov.running) > 0 ? 'accent-success' : '',
        onClick: () => switchPage('sessions'),
      },
      {
        label: 'Cần chú ý',
        value: formatNumber(ov.attention ?? 0),
        sub: Number(ov.attention) > 0 ? 'Có mục cần kiểm tra' : 'Không có cảnh báo',
        accent: Number(ov.attention) > 0 ? 'accent-warning' : '',
        warn: Number(ov.attention) > 0,
      },
      {
        label: 'Tài khoản đang dùng',
        value: formatNumber(activeCount) + ' / ' + formatNumber(providerCount),
        sub: 'Theo công cụ có hồ sơ',
        accent: 'accent-cyan',
      },
      {
        label: 'Tổng hồ sơ AI',
        value: formatNumber(totalProfiles),
        sub: 'Đã lưu (không gồm lưu trữ)',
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
        (item.onClick ? ' is-clickable' : '') +
        (item.warn ? ' has-warn' : '');

      const lbl = document.createElement('div');
      lbl.className = 'kpi-label';
      lbl.textContent = item.label;

      const val = document.createElement('div');
      val.className = 'kpi-value' + (item.accent ? ' ' + item.accent : '');
      val.textContent = item.value;

      const sub = document.createElement('div');
      sub.className = 'kpi-sub';
      sub.textContent = item.sub;

      card.append(lbl, val, sub);
      dom.overviewKpi.appendChild(card);
    }

    renderProviderGroups(dom.overviewProviders, providersMap, { provider: '', q: '' }, dom.overviewBanner);
  }

  function renderAccounts() {
    dom.accountsList.replaceChildren();
    if (!state.profiles) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = state.profilesLoadedOnce ? 'Chưa có dữ liệu tài khoản.' : 'Đang tải danh sách tài khoản…';
      dom.accountsList.appendChild(empty);
      return;
    }
    renderProviderGroups(dom.accountsList, state.profiles, state.accountFilter, dom.accountsBanner);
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

      const titleWrap = document.createElement('div');
      titleWrap.className = 'provider-group-title';

      const badge = document.createElement('span');
      badge.className = 'tool-badge tool-' + safeProviderSlug(normSlug);
      badge.textContent = providerDisplayName(normSlug);

      const heading = document.createElement('h2');
      heading.className = 'provider-group-name';
      heading.textContent = providerDisplayName(normSlug);

      const countEl = document.createElement('span');
      countEl.className = 'provider-count';
      countEl.textContent = sorted.length + ' tài khoản';

      titleWrap.append(badge, heading, countEl);

      const providerBusyKey = 'provider:' + normSlug;
      const checkBtn = document.createElement('button');
      checkBtn.type = 'button';
      checkBtn.className = 'btn btn-xs';
      checkBtn.disabled = state.quotaBusy.has(providerBusyKey) || sorted.length === 0;
      checkBtn.textContent = state.quotaBusy.has(providerBusyKey) ? 'Đang kiểm tra…' : 'Kiểm tra quota';
      checkBtn.addEventListener('click', () => {
        triggerQuotaCheck({ provider: normSlug }, bannerEl);
      });

      head.append(titleWrap, checkBtn);
      group.appendChild(head);

      if (sorted.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'quota-empty';
        empty.textContent = 'Chưa có hồ sơ nào cho công cụ này.';
        group.appendChild(empty);
      } else {
        const grid = document.createElement('div');
        grid.className = 'profile-grid';
        for (let j = 0; j < sorted.length; j += 1) {
          grid.appendChild(createProfileCard(normSlug, sorted[j], bannerEl));
        }
        group.appendChild(grid);
      }

      frag.appendChild(group);
      renderedGroups += 1;
    }

    if (renderedGroups === 0) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = query
        ? 'Không tìm thấy tài khoản nào khớp từ khóa.'
        : 'Chưa có tài khoản AI nào được lưu.';
      container.appendChild(empty);
      return;
    }

    container.appendChild(frag);
  }

  function createProfileCard(providerSlug, profile, bannerEl) {
    const card = document.createElement('article');
    card.className = 'profile-card' + (profile.active ? ' is-active' : '');

    // Top row: label + badges
    const top = document.createElement('div');
    top.className = 'profile-card-top';

    const labelWrap = document.createElement('div');
    labelWrap.className = 'profile-label-wrap';

    const labelEl = document.createElement('div');
    labelEl.className = 'profile-label';
    labelEl.textContent = profile.label || profile.id || 'Tài khoản';
    labelWrap.appendChild(labelEl);

    const badges = document.createElement('div');
    badges.className = 'profile-badges';

    if (profile.active) {
      const activeBadge = document.createElement('span');
      activeBadge.className = 'badge badge-active';
      activeBadge.textContent = 'Đang dùng';
      badges.appendChild(activeBadge);
    }

    if (profile.plan) {
      const planBadge = document.createElement('span');
      planBadge.className = 'badge badge-plan';
      planBadge.textContent = String(profile.plan);
      badges.appendChild(planBadge);
    }

    if (profile.stale) {
      const staleBadge = document.createElement('span');
      staleBadge.className = 'badge badge-stale';
      staleBadge.textContent = 'Cũ';
      badges.appendChild(staleBadge);
    }

    top.append(labelWrap, badges);
    card.appendChild(top);

    // Profile error (if any)
    if (profile.error) {
      const errEl = document.createElement('div');
      errEl.className = 'profile-error';
      errEl.textContent = String(profile.error);
      card.appendChild(errEl);
    }

    // Quota buckets
    const buckets = Array.isArray(profile.quota_buckets) ? profile.quota_buckets : [];
    const quotaList = document.createElement('div');
    quotaList.className = 'quota-list';

    if (buckets.length === 0) {
      const emptyQuota = document.createElement('div');
      emptyQuota.className = 'quota-empty';
      emptyQuota.textContent = 'Chưa có dữ liệu quota.';
      quotaList.appendChild(emptyQuota);
    } else {
      for (let i = 0; i < buckets.length; i += 1) {
        const b = buckets[i];
        if (!b) continue;
        const row = document.createElement('div');
        row.className = 'quota-row';

        const head = document.createElement('div');
        head.className = 'quota-head';

        const qLabel = document.createElement('span');
        qLabel.className = 'quota-label';
        qLabel.textContent = b.label || 'Hạn mức';

        const rawPct = Number(b.remaining_percent);
        const clampedPct = Number.isFinite(rawPct) ? Math.max(0, Math.min(100, rawPct)) : 0;

        const qPct = document.createElement('span');
        qPct.className = 'quota-pct';
        qPct.textContent = b.disabled
          ? 'Đã tắt'
          : (Number.isFinite(rawPct) ? Math.round(clampedPct) + '%' : '—');

        head.append(qLabel, qPct);

        const track = document.createElement('div');
        track.className = 'quota-track';

        const fill = document.createElement('div');
        let level = 'high';
        if (b.disabled) level = 'disabled';
        else if (clampedPct < 20) level = 'low';
        else if (clampedPct < 50) level = 'mid';
        fill.className = 'quota-fill ' + level;
        fill.style.width = (b.disabled ? 0 : clampedPct) + '%';
        track.appendChild(fill);

        row.append(head, track);

        const resetStr = formatResetTime(b.reset_at);
        if (resetStr) {
          const resetEl = document.createElement('div');
          resetEl.className = 'quota-reset';
          resetEl.textContent = 'Đặt lại: ' + resetStr;
          row.appendChild(resetEl);
        }

        quotaList.appendChild(row);
      }
    }

    card.appendChild(quotaList);

    // Footer: checked_at + actions
    const footer = document.createElement('div');
    footer.className = 'profile-footer';

    const checkedEl = document.createElement('span');
    checkedEl.className = 'profile-checked';
    const relChecked = formatRelativeTime(profile.checked_at);
    checkedEl.textContent = relChecked ? 'Kiểm tra: ' + relChecked : 'Chưa kiểm tra';

    const actions = document.createElement('div');
    actions.className = 'profile-actions';

    const busyKey = 'profile:' + profile.id;
    const btnCheck = document.createElement('button');
    btnCheck.type = 'button';
    btnCheck.className = 'btn btn-xs';
    btnCheck.disabled = state.quotaBusy.has(busyKey);
    btnCheck.textContent = state.quotaBusy.has(busyKey) ? 'Đang kiểm tra…' : 'Kiểm tra quota';
    btnCheck.addEventListener('click', () => {
      triggerQuotaCheck({ provider: providerSlug, profileId: profile.id }, bannerEl);
    });
    actions.appendChild(btnCheck);

    if (!profile.active) {
      const btnSwitch = document.createElement('button');
      btnSwitch.type = 'button';
      btnSwitch.className = 'btn btn-primary btn-xs';
      btnSwitch.textContent = 'Đổi tài khoản';
      btnSwitch.addEventListener('click', () => {
        openSwitchConfirm(providerSlug, profile);
      });
      actions.appendChild(btnSwitch);
    }

    footer.append(checkedEl, actions);
    card.appendChild(footer);

    return card;
  }

  async function triggerQuotaCheck(opts, bannerEl) {
    if (state.authExpired) return;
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
    if (state.currentPage === 'overview') renderOverview();
    else if (state.currentPage === 'accounts') renderAccounts();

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
            ? 'Đã gửi yêu cầu kiểm tra quota cho các tài khoản OAuth hợp lệ.'
            : 'Đã gửi yêu cầu kiểm tra quota (' + formatNumber(accepted ?? 0) + ' tài khoản).';
        showPageBanner(bannerEl, msg, 'info');
        scheduleQuotaRefreshes();
      } else if (res.status === 503) {
        showPageBanner(bannerEl, 'Desktop không phản hồi kịp thời (503). Hãy kiểm tra lại sau.', 'warning');
      } else {
        showPageBanner(bannerEl, (data && data.error) || ('Không kiểm tra được quota (' + res.status + ').'));
      }
    } catch (err) {
      if (err && err.status === 401) return;
      showPageBanner(bannerEl, 'Không thể kết nối tới máy chủ để kiểm tra quota.');
    } finally {
      state.quotaBusy.delete(busyKey);
      if (state.currentPage === 'overview') renderOverview();
      else if (state.currentPage === 'accounts') renderAccounts();
    }
  }

  /* -------------------- Switch Account Confirmation & 409 -------------------- */

  function openSwitchConfirm(provider, profile) {
    state.switchModal = {
      provider,
      profile,
      pending: false,
      conflictReason: '',
      forceAllowed: false,
      error: '',
    };
    renderSwitchModal();
    dom.modalConfirm.hidden = false;
  }

  function closeSwitchConfirm(forceClose) {
    if (state.switchModal && state.switchModal.pending && !forceClose) return;
    state.switchModal = null;
    dom.modalConfirm.hidden = true;
  }

  function renderSwitchModal() {
    const m = state.switchModal;
    if (!m) return;

    const toolName = providerDisplayName(m.provider);
    const label = (m.profile && m.profile.label) || (m.profile && m.profile.id) || '';
    const plan = m.profile && m.profile.plan ? ' (' + m.profile.plan + ')' : '';

    dom.confirmDesc.textContent =
      'Bạn có muốn chuyển ' + toolName + ' sang tài khoản "' + label + '"' + plan + '?';

    if (m.conflictReason || m.error) {
      dom.confirmConflict.hidden = false;
      dom.confirmConflictText.textContent = m.conflictReason || m.error;
      if (m.conflictReason && !m.forceAllowed) {
        dom.confirmConflictHint.hidden = false;
        dom.confirmConflictHint.textContent =
          'Vui lòng xử lý đóng tiến trình đang chạy trên ứng dụng desktop nếu chính sách yêu cầu.';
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
      dom.btnConfirmForce.textContent = m.pending ? 'Đang chuyển…' : 'Vẫn chuyển';
    } else {
      dom.btnConfirmForce.hidden = true;
      dom.btnConfirmOk.hidden = false;
      dom.btnConfirmOk.disabled = m.pending;
      dom.btnConfirmOk.textContent = m.pending ? 'Đang chuyển…' : 'Xác nhận chuyển';
    }
  }

  async function submitSwitch(force) {
    const m = state.switchModal;
    if (!m || !m.profile || m.pending || state.authExpired) return;

    m.pending = true;
    m.error = '';
    if (!force) {
      m.conflictReason = '';
      m.forceAllowed = false;
    }
    renderSwitchModal();

    const activeBanner = state.currentPage === 'accounts' ? dom.accountsBanner : dom.overviewBanner;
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
        showPageBanner(
          activeBanner,
          'Đã chuyển ' + switchedTool + ' sang "' + switchedLabel + '".',
          'success'
        );
        fetchOverview(true);
        fetchProfiles(true);
        return;
      }

      if (res.status === 409) {
        m.pending = false;
        m.conflictReason =
          (data && (data.reason || data.error)) || 'Không thể chuyển tài khoản ngay (409).';
        m.forceAllowed = Boolean(data && data.force_allowed);
        renderSwitchModal();
        return;
      }

      if (res.status === 503) {
        m.pending = false;
        m.error =
          'Desktop không phản hồi kịp thời (503). Đừng vội thử lại — đang tải lại trạng thái hiện tại.';
        renderSwitchModal();
        fetchOverview(true);
        fetchProfiles(true);
        return;
      }

      m.pending = false;
      m.error = (data && (data.error || data.reason)) || ('Chuyển tài khoản thất bại (' + res.status + ').');
      renderSwitchModal();
    } catch (err) {
      if (err && err.status === 401) {
        closeSwitchConfirm(true);
        return;
      }
      m.pending = false;
      m.error = 'Không thể kết nối tới máy chủ để chuyển tài khoản.';
      renderSwitchModal();
    }
  }

  /* -------------------- Generic Statistics Page -------------------- */

  const STATS_LABELS = {
    today_tokens: 'Token hôm nay',
    week: '7 ngày gần nhất',
    month: '30 ngày gần nhất',
    total_tokens: 'Tổng token',
    input_tokens: 'Token đầu vào',
    output_tokens: 'Token đầu ra',
    cache_read_tokens: 'Đọc bộ nhớ đệm',
    cache_write_tokens: 'Ghi bộ nhớ đệm',
    sessions: 'Số phiên',
    session_count: 'Tổng số phiên',
    cost: 'Chi phí ước tính',
    estimated_cost: 'Chi phí ước tính',
    api_cost: 'Ước tính giá API',
    total_cost: 'Tổng chi phí',
    providers: 'Theo công cụ',
    models: 'Theo mô hình',
    accounts: 'Theo tài khoản',
    profiles: 'Theo hồ sơ',
    projects: 'Theo dự án',
    daily: 'Theo ngày',
    by_provider: 'Theo công cụ',
    by_model: 'Theo mô hình',
    by_account: 'Theo tài khoản',
    by_day: 'Theo ngày',
    updated_at: 'Cập nhật lúc',
  };

  function statsFieldLabel(key) {
    if (Object.prototype.hasOwnProperty.call(STATS_LABELS, key)) {
      return STATS_LABELS[key];
    }
    const cleaned = String(key || '').replace(/_/g, ' ').trim();
    if (!cleaned) return '';
    return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
  }

  function isPlainObject(v) {
    return Boolean(v && typeof v === 'object' && !Array.isArray(v));
  }

  function isScalarValue(v) {
    return v === null || v === undefined || typeof v === 'number' || typeof v === 'string' || typeof v === 'boolean';
  }

  function formatGenericScalar(v) {
    if (v === null || v === undefined) return 'Chưa sẵn sàng';
    if (typeof v === 'boolean') return v ? 'Có' : 'Không';
    if (typeof v === 'number') return formatNumber(v);
    return String(v);
  }

  async function fetchStats(silent) {
    if (state.authExpired) return;
    try {
      const res = await apiFetch('/api/stats');
      const data = await readJsonSafe(res);
      if (res.status === 503) {
        setStatusPill('Đang khởi động', 'err');
        if (!silent) {
          showPageBanner(dom.statsBanner, 'Ứng dụng desktop đang khởi động hoặc chưa sẵn sàng dữ liệu (503).', 'warning');
        }
        return;
      }
      if (!res.ok) {
        setStatusPill('Lỗi tải', 'err');
        if (!silent) {
          showPageBanner(dom.statsBanner, (data && data.error) || ('Không tải được thống kê (' + res.status + ').'));
        }
        return;
      }
      state.stats = data;
      state.statsLoadedOnce = true;
      setStatusPill('Trực tuyến', 'ok');
      if (!silent) showPageBanner(dom.statsBanner, '');
      renderStats();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill('Mất kết nối', 'err');
      if (!silent) showPageBanner(dom.statsBanner, 'Không thể kết nối tới máy chủ.');
    }
  }

  function renderStats() {
    dom.statsContent.replaceChildren();
    const stats = state.stats;

    if (!stats || typeof stats !== 'object') {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = state.statsLoadedOnce ? 'Chưa có dữ liệu thống kê.' : 'Đang tải dữ liệu thống kê…';
      dom.statsContent.appendChild(empty);
      return;
    }

    const entries = Object.entries(stats);
    if (entries.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'list-empty';
      empty.textContent = 'API thống kê chưa trả về trường dữ liệu nào.';
      dom.statsContent.appendChild(empty);
      return;
    }

    const scalarEntries = [];
    const complexEntries = [];
    let allNull = true;

    for (let i = 0; i < entries.length; i += 1) {
      const [key, val] = entries[i];
      if (val !== null && val !== undefined) allNull = false;
      if (isScalarValue(val)) scalarEntries.push([key, val]);
      else complexEntries.push([key, val]);
    }

    if (allNull) {
      const note = document.createElement('div');
      note.className = 'banner page-banner banner-info';
      const txt = document.createElement('span');
      txt.textContent = 'Chỉ mục Thống kê trên desktop đang được chuẩn bị hoặc chưa có dữ liệu.';
      note.appendChild(txt);
      dom.statsContent.appendChild(note);
    }

    if (scalarEntries.length > 0) {
      const kpiGrid = document.createElement('div');
      kpiGrid.className = 'kpi-grid';
      for (let i = 0; i < scalarEntries.length; i += 1) {
        const [key, val] = scalarEntries[i];
        const card = document.createElement('div');
        card.className = 'kpi-card';
        card.title = key;

        const lbl = document.createElement('div');
        lbl.className = 'kpi-label';
        lbl.textContent = statsFieldLabel(key);

        const valEl = document.createElement('div');
        valEl.className = 'kpi-value' + (typeof val === 'number' ? ' accent-cyan' : '');
        valEl.textContent = formatGenericScalar(val);

        const rawKey = document.createElement('div');
        rawKey.className = 'kpi-sub';
        rawKey.textContent = key;

        card.append(lbl, valEl, rawKey);
        kpiGrid.appendChild(card);
      }
      dom.statsContent.appendChild(kpiGrid);
    }

    for (let i = 0; i < complexEntries.length; i += 1) {
      const [key, val] = complexEntries[i];
      const section = document.createElement('section');
      section.className = 'stats-section-card';

      const head = document.createElement('div');
      head.className = 'stats-section-head';

      const title = document.createElement('h2');
      title.className = 'stats-section-title';
      title.textContent = statsFieldLabel(key);

      const meta = document.createElement('span');
      meta.className = 'stats-section-meta';
      meta.textContent = key;

      head.append(title, meta);
      section.appendChild(head);
      section.appendChild(renderGenericStatsValue(val, key, 0));
      dom.statsContent.appendChild(section);
    }
  }

  function renderGenericStatsValue(val, key, depth) {
    if (isScalarValue(val)) {
      const div = document.createElement('div');
      div.className = 'stats-kv-val';
      div.textContent = formatGenericScalar(val);
      return div;
    }

    if (depth >= 4) {
      const pre = document.createElement('pre');
      pre.className = 'stats-pre';
      pre.textContent = JSON.stringify(val, null, 2);
      return pre;
    }

    if (Array.isArray(val)) {
      if (val.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'quota-empty';
        empty.textContent = 'Không có dữ liệu.';
        return empty;
      }

      // Numeric array -> vertical bar chart
      if (val.every((item) => typeof item === 'number' && Number.isFinite(item))) {
        const max = Math.max(1, ...val);
        const total = val.reduce((acc, n) => acc + n, 0);

        const wrap = document.createElement('div');
        const totalEl = document.createElement('div');
        totalEl.className = 'quota-reset';
        totalEl.textContent = 'Tổng cộng: ' + formatNumber(total);
        wrap.appendChild(totalEl);

        const chart = document.createElement('div');
        chart.className = 'stats-bar-chart';
        for (let i = 0; i < val.length; i += 1) {
          const num = val[i];
          const col = document.createElement('div');
          col.className = 'stats-bar-col';

          const valEl = document.createElement('div');
          valEl.className = 'stats-bar-value';
          valEl.textContent = formatNumber(num);

          const track = document.createElement('div');
          track.className = 'stats-bar-track';

          const fill = document.createElement('div');
          fill.className = 'stats-bar-fill';
          const pct = Math.max(0, Math.min(100, (num / max) * 100));
          fill.style.height = (num > 0 ? Math.max(4, pct) : 0) + '%';
          track.appendChild(fill);

          const lbl = document.createElement('div');
          lbl.className = 'stats-bar-label';
          if (key === 'week' && val.length === 7) {
            lbl.textContent = i === 6 ? 'Hôm nay' : 'T-' + (6 - i);
          } else {
            lbl.textContent = '#' + (i + 1);
          }

          col.append(valEl, track, lbl);
          chart.appendChild(col);
        }
        wrap.appendChild(chart);
        return wrap;
      }

      // Array of objects -> table
      if (val.every((item) => isPlainObject(item))) {
        const colSet = [];
        for (let i = 0; i < val.length; i += 1) {
          const rowKeys = Object.keys(val[i]);
          for (let j = 0; j < rowKeys.length; j += 1) {
            if (!colSet.includes(rowKeys[j])) colSet.push(rowKeys[j]);
          }
        }
        const wrap = document.createElement('div');
        wrap.className = 'stats-table-wrap';
        const table = document.createElement('table');
        table.className = 'stats-table';

        const thead = document.createElement('thead');
        const headTr = document.createElement('tr');
        for (let j = 0; j < colSet.length; j += 1) {
          const th = document.createElement('th');
          th.textContent = statsFieldLabel(colSet[j]);
          th.title = colSet[j];
          headTr.appendChild(th);
        }
        thead.appendChild(headTr);
        table.appendChild(thead);

        const tbody = document.createElement('tbody');
        for (let i = 0; i < val.length; i += 1) {
          const tr = document.createElement('tr');
          for (let j = 0; j < colSet.length; j += 1) {
            const td = document.createElement('td');
            const cell = val[i][colSet[j]];
            td.textContent = isScalarValue(cell) ? formatGenericScalar(cell) : JSON.stringify(cell);
            tr.appendChild(td);
          }
          tbody.appendChild(tr);
        }
        table.appendChild(tbody);
        wrap.appendChild(table);
        return wrap;
      }

      // Array of mixed / string primitives
      const list = document.createElement('div');
      list.className = 'stats-pill-list';
      for (let i = 0; i < val.length; i += 1) {
        const pill = document.createElement('span');
        pill.className = 'badge';
        pill.textContent = isScalarValue(val[i]) ? formatGenericScalar(val[i]) : JSON.stringify(val[i]);
        list.appendChild(pill);
      }
      return list;
    }

    if (isPlainObject(val)) {
      const entries = Object.entries(val);
      if (entries.length === 0) {
        const empty = document.createElement('div');
        empty.className = 'quota-empty';
        empty.textContent = 'Không có dữ liệu.';
        return empty;
      }

      // Object of all numbers -> proportional horizontal bars
      if (entries.every(([, v]) => typeof v === 'number' && Number.isFinite(v))) {
        const max = Math.max(1, ...entries.map(([, v]) => v));
        const hbars = document.createElement('div');
        hbars.className = 'stats-hbars';
        for (let i = 0; i < entries.length; i += 1) {
          const [k, num] = entries[i];
          const row = document.createElement('div');
          row.className = 'stats-hbar-row';

          const head = document.createElement('div');
          head.className = 'stats-hbar-head';
          const lbl = document.createElement('span');
          lbl.className = 'quota-label';
          lbl.textContent = statsFieldLabel(k);
          const numEl = document.createElement('span');
          numEl.className = 'quota-pct';
          numEl.textContent = formatNumber(num);
          head.append(lbl, numEl);

          const track = document.createElement('div');
          track.className = 'quota-track';
          const fill = document.createElement('div');
          fill.className = 'quota-fill high';
          fill.style.width = Math.max(0, Math.min(100, (num / max) * 100)) + '%';
          track.appendChild(fill);

          row.append(head, track);
          hbars.appendChild(row);
        }
        return hbars;
      }

      // Mixed object -> key-value rows for scalars + nested blocks for complex values
      const wrap = document.createElement('div');
      wrap.className = 'stats-nested';
      const kvList = document.createElement('div');
      kvList.className = 'stats-kv-list';
      let hasKv = false;
      const nestedComplex = [];

      for (let i = 0; i < entries.length; i += 1) {
        const [k, v] = entries[i];
        if (isScalarValue(v)) {
          hasKv = true;
          const row = document.createElement('div');
          row.className = 'stats-kv-row';
          const kEl = document.createElement('span');
          kEl.className = 'stats-kv-key';
          kEl.textContent = statsFieldLabel(k);
          kEl.title = k;
          const vEl = document.createElement('span');
          vEl.className = 'stats-kv-val';
          vEl.textContent = formatGenericScalar(v);
          row.append(kEl, vEl);
          kvList.appendChild(row);
        } else {
          nestedComplex.push([k, v]);
        }
      }

      if (hasKv) wrap.appendChild(kvList);
      for (let i = 0; i < nestedComplex.length; i += 1) {
        const [k, v] = nestedComplex[i];
        const subHead = document.createElement('div');
        subHead.className = 'setting-label';
        subHead.textContent = statsFieldLabel(k);
        subHead.title = k;
        wrap.appendChild(subHead);
        wrap.appendChild(renderGenericStatsValue(v, k, depth + 1));
      }
      return wrap;
    }

    const pre = document.createElement('pre');
    pre.className = 'stats-pre';
    pre.textContent = JSON.stringify(val, null, 2);
    return pre;
  }

  /* -------------------- Settings Page (Only API-returned fields) -------------------- */

  const SETTINGS_SECTIONS = [
    {
      title: 'Giao diện & Chung',
      fields: [
        {
          key: 'language',
          type: 'select',
          label: 'Ngôn ngữ (desktop)',
          desc: 'Ngôn ngữ hiển thị của ứng dụng desktop',
          options: [
            { value: 'auto', label: 'Tự động (Windows)' },
            { value: 'en', label: 'English' },
            { value: 'vi', label: 'Tiếng Việt' },
          ],
        },
        {
          key: 'theme',
          type: 'select',
          label: 'Giao diện (desktop)',
          desc: 'Chế độ sáng/tối trên ứng dụng desktop',
          options: [
            { value: 'System', label: 'Theo hệ thống' },
            { value: 'Light', label: 'Sáng' },
            { value: 'Dark', label: 'Tối' },
          ],
        },
        {
          key: 'privacy',
          type: 'bool',
          label: 'Chế độ riêng tư',
          desc: 'Ẩn tên tài khoản và thông tin nhận diện',
        },
        {
          key: 'compact',
          type: 'bool',
          label: 'Giao diện thu gọn',
          desc: 'Giảm khoảng cách các phần tử trên desktop',
        },
      ],
    },
    {
      title: 'Kiểm tra quota & Cảnh báo',
      fields: [
        {
          key: 'auto_check_quota',
          type: 'bool',
          label: 'Tự động kiểm tra quota',
          desc: 'Chạy kiểm tra định kỳ ở chế độ nền',
        },
        {
          key: 'quota_interval_minutes',
          type: 'select-number',
          label: 'Chu kỳ kiểm tra quota',
          desc: 'Khoảng thời gian giữa các lần kiểm tra',
          options: [
            { value: 5, label: '5 phút' },
            { value: 15, label: '15 phút' },
            { value: 30, label: '30 phút' },
            { value: 60, label: '60 phút' },
          ],
        },
        {
          key: 'quota_check_scope',
          type: 'select',
          label: 'Phạm vi kiểm tra quota',
          desc: 'Áp dụng khi kiểm tra tự động hoặc kiểm tra tất cả',
          options: [
            { value: 'active_only', label: 'Chỉ tài khoản đang dùng' },
            { value: 'all_oauth', label: 'Tất cả tài khoản OAuth' },
          ],
        },
        {
          key: 'low_quota_alert_enabled',
          type: 'bool',
          label: 'Cảnh báo quota thấp',
          desc: 'Thông báo khi hạn mức xuống dưới ngưỡng',
        },
        {
          key: 'low_quota_threshold_percent',
          type: 'number',
          min: 1,
          max: 95,
          label: 'Ngưỡng cảnh báo quota thấp (%)',
          desc: 'Giá trị hợp lệ từ 1 đến 95',
        },
      ],
    },
    {
      title: 'Chuyển tài khoản',
      fields: [
        {
          key: 'switch_policy',
          type: 'select',
          label: 'Chính sách khi có tiến trình đang chạy',
          desc: 'Cách xử lý tiến trình CLI khi đổi tài khoản',
          options: [
            { value: 'ask', label: 'Hỏi trước khi chuyển' },
            { value: 'close', label: 'Đóng tiến trình đang chạy' },
            { value: 'now', label: 'Luôn chuyển ngay' },
          ],
        },
      ],
    },
    {
      title: 'Thông báo phiên',
      fields: [
        {
          key: 'session_notifications_enabled',
          type: 'bool',
          label: 'Bật thông báo phiên',
          desc: 'Thông báo trên desktop khi phiên thay đổi trạng thái',
        },
      ],
      nestedKey: 'session_alerts',
      nestedFields: [
        { key: 'background_only', type: 'bool', label: 'Chỉ báo khi chạy nền', desc: 'Không báo khi cửa sổ đang được mở' },
        { key: 'hide_titles', type: 'bool', label: 'Ẩn tiêu đề phiên', desc: 'Che tiêu đề hội thoại trong thông báo' },
        { key: 'completed', type: 'bool', label: 'Báo khi hoàn thành', desc: 'Thông báo khi phiên kết thúc' },
        { key: 'stalled', type: 'bool', label: 'Báo khi nghi treo', desc: 'Thông báo khi phiên không có hoạt động mới' },
        { key: 'errors', type: 'bool', label: 'Báo khi có lỗi', desc: 'Thông báo khi phiên ghi nhận lỗi' },
        { key: 'waiting', type: 'bool', label: 'Báo khi chờ phản hồi', desc: 'Thông báo khi cần cấp quyền hoặc nhập liệu' },
        { key: 'min_minutes', type: 'number', min: 0, max: 65535, label: 'Độ dài tối thiểu báo hoàn thành (phút)', desc: '0 = báo mọi phiên' },
        { key: 'quiet_start', type: 'number', min: 0, max: 23, label: 'Giờ yên lặng bắt đầu (0–23)', desc: 'Giờ địa phương' },
        { key: 'quiet_end', type: 'number', min: 0, max: 23, label: 'Giờ yên lặng kết thúc (0–23)', desc: 'Trùng giờ bắt đầu = tắt' },
      ],
    },
    {
      title: 'Điều khiển từ xa',
      nestedKey: 'remote',
      nestedFields: [
        {
          key: 'claude_permission_mode',
          type: 'select',
          label: 'Quyền Claude Code',
          desc: 'Chế độ permission mặc định khi chạy từ xa',
          options: [
            { value: 'default', label: 'Mặc định (default)' },
            { value: 'acceptEdits', label: 'Chấp nhận sửa tệp (acceptEdits)' },
            { value: 'plan', label: 'Lập kế hoạch (plan)' },
            { value: 'bypassPermissions', label: 'Bỏ qua quyền (bypassPermissions)' },
          ],
        },
        {
          key: 'codex_sandbox',
          type: 'select',
          label: 'Codex sandbox',
          desc: 'Mức giới hạn sandbox của Codex khi chạy từ xa',
          options: [
            { value: 'read-only', label: 'Chỉ đọc (read-only)' },
            { value: 'workspace-write', label: 'Ghi trong workspace (workspace-write)' },
            { value: 'danger-full-access', label: 'Toàn quyền (danger-full-access)' },
          ],
        },
        {
          key: 'agy_mode',
          type: 'select',
          label: 'Chế độ Antigravity',
          desc: 'Chế độ thực thi của Antigravity khi chạy từ xa',
          options: [
            { value: 'accept-edits', label: 'Chấp nhận sửa tệp (accept-edits)' },
            { value: 'auto', label: 'Tự động (auto)' },
            { value: 'plan', label: 'Lập kế hoạch (plan)' },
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
    if (state.authExpired) return;
    try {
      const res = await apiFetch('/api/settings');
      const data = await readJsonSafe(res);
      if (res.status === 503) {
        setStatusPill('Đang khởi động', 'err');
        if (!silent) {
          showPageBanner(dom.settingsBanner, 'Ứng dụng desktop đang khởi động hoặc chưa sẵn sàng dữ liệu (503).', 'warning');
        }
        return;
      }
      if (!res.ok || !isPlainObject(data)) {
        setStatusPill('Lỗi tải', 'err');
        if (!silent) {
          showPageBanner(dom.settingsBanner, (data && data.error) || ('Không tải được cài đặt (' + res.status + ').'));
        }
        return;
      }
      state.settings = deepClone(data);
      state.settingsDraft = deepClone(data);
      state.settingsDirty = false;
      setStatusPill('Trực tuyến', 'ok');
      if (!silent) showPageBanner(dom.settingsBanner, '');
      renderSettings();
    } catch (err) {
      if (err && err.status === 401) return;
      setStatusPill('Mất kết nối', 'err');
      if (!silent) showPageBanner(dom.settingsBanner, 'Không thể kết nối tới máy chủ.');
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
    dom.btnSettingsSave.textContent = state.settingsSaving ? 'Đang lưu…' : 'Lưu thay đổi';
    dom.btnSettingsSubmit.textContent = state.settingsSaving ? 'Đang lưu…' : 'Lưu thay đổi';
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
      empty.textContent = 'Đang tải cài đặt…';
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
        const card = document.createElement('section');
        card.className = 'settings-section';
        const h2 = document.createElement('h2');
        h2.className = 'settings-section-title';
        h2.textContent = sec.title;
        const list = document.createElement('div');
        list.className = 'settings-rows';
        for (let r = 0; r < rows.length; r += 1) list.appendChild(rows[r]);
        card.append(h2, list);
        frag.appendChild(card);
      }
    }

    // Any extra top-level key returned by API -> read-only
    const extraKeys = Object.keys(draft).filter((k) => !handledTop.has(k));
    if (extraKeys.length > 0) {
      const card = document.createElement('section');
      card.className = 'settings-section';
      const h2 = document.createElement('h2');
      h2.className = 'settings-section-title';
      h2.textContent = 'Trường khác từ API';
      const list = document.createElement('div');
      list.className = 'settings-rows';
      for (let i = 0; i < extraKeys.length; i += 1) {
        const k = extraKeys[i];
        list.appendChild(createSettingControlRow({ key: k, type: 'readonly', label: k }, draft, 'extra'));
      }
      card.append(h2, list);
      frag.appendChild(card);
    }

    dom.settingsSections.appendChild(frag);
    dom.settingsActions.hidden = false;
    syncSettingsActionButtons();
  }

  function validateSettingsPatch(patch) {
    if (hasOwn(patch, 'quota_interval_minutes') && ![5, 15, 30, 60].includes(patch.quota_interval_minutes)) {
      return 'Chu kỳ kiểm tra quota phải là 5, 15, 30 hoặc 60 phút.';
    }
    if (hasOwn(patch, 'low_quota_threshold_percent')) {
      const v = patch.low_quota_threshold_percent;
      if (!Number.isInteger(v) || v < 1 || v > 95) {
        return 'Ngưỡng cảnh báo quota thấp phải là số nguyên từ 1 đến 95.';
      }
    }
    if (isPlainObject(patch.session_alerts)) {
      const sa = patch.session_alerts;
      if (hasOwn(sa, 'min_minutes') && (!Number.isInteger(sa.min_minutes) || sa.min_minutes < 0 || sa.min_minutes > 65535)) {
        return 'Độ dài tối thiểu báo hoàn thành phải là số nguyên >= 0.';
      }
      for (const hk of ['quiet_start', 'quiet_end']) {
        if (hasOwn(sa, hk) && (!Number.isInteger(sa[hk]) || sa[hk] < 0 || sa[hk] > 23)) {
          return 'Giờ yên lặng phải là số nguyên từ 0 đến 23.';
        }
      }
    }
    return '';
  }

  async function saveSettings() {
    if (state.authExpired || state.settingsSaving || !state.settings || !state.settingsDraft) return;
    const patch = computeSettingsPatch(state.settings, state.settingsDraft);
    if (Object.keys(patch).length === 0) return;

    const validationErr = validateSettingsPatch(patch);
    if (validationErr) {
      showPageBanner(dom.settingsBanner, validationErr);
      return;
    }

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
        showPageBanner(dom.settingsBanner, 'Desktop không phản hồi kịp thời (503). Đang tải lại cài đặt hiện tại…', 'warning');
        state.settingsSaving = false;
        await fetchSettings(true);
        return;
      }

      if (!res.ok) {
        showPageBanner(dom.settingsBanner, (data && data.error) || ('Lưu cài đặt thất bại (' + res.status + ').'));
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
      showPageBanner(dom.settingsBanner, 'Đã lưu cài đặt.', 'success');
    } catch (err) {
      if (err && err.status === 401) return;
      showPageBanner(dom.settingsBanner, 'Không thể kết nối tới máy chủ để lưu cài đặt.');
    } finally {
      state.settingsSaving = false;
      syncSettingsActionButtons();
    }
  }

  /* -------------------- Polling, Pull-to-refresh, Navigation -------------------- */

  function switchPage(page, opts) {
    const target = VALID_PAGES.has(page) ? page : 'overview';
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
      }
    }

    if (target === 'overview') {
      fetchOverview(state.overviewLoadedOnce);
    } else if (target === 'accounts') {
      fetchProfiles(state.profilesLoadedOnce);
    } else if (target === 'sessions') {
      fetchSessions(state.sessionsLoadedOnce);
    } else if (target === 'stats') {
      fetchStats(state.statsLoadedOnce);
    } else if (target === 'settings') {
      if (!state.settingsDirty) {
        fetchSettings(Boolean(state.settings));
      }
    }
  }

  function refreshActivePage(silent) {
    if (state.authExpired) return;
    if (state.currentPage === 'overview') fetchOverview(silent);
    else if (state.currentPage === 'accounts') fetchProfiles(silent);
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
    const hash = window.location.hash || '';
    if (hash === '#new') {
      switchPage('sessions', { skipHash: true });
      openNewSessionModal();
      return;
    }
    if (hash.startsWith('#session/')) {
      const rest = hash.slice('#session/'.length);
      const slashIdx = rest.indexOf('/');
      if (slashIdx > 0) {
        const tool = normTool(decodeURIComponent(rest.slice(0, slashIdx)));
        const scopedId = decodeURIComponent(rest.slice(slashIdx + 1));
        if (tool && scopedId) {
          switchPage('sessions', { skipHash: true });
          openSession({ tool, scopedId });
          return;
        }
      }
    }
    const bare = hash.replace(/^#/, '');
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
    switchPage('overview', { skipHash: true });
  }

  function bindEvents() {
    // Primary navigation (bottom tabs / wide sidebar)
    document.querySelectorAll('[data-nav]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const target = btn.getAttribute('data-nav') || 'overview';
        if (target === 'sessions' && state.currentPage === 'sessions' && state.selectedKey) {
          closeSessionView();
          return;
        }
        switchPage(target);
      });
    });

    // Overview actions
    dom.btnOverviewCheckAll.addEventListener('click', () => triggerQuotaCheck({}, dom.overviewBanner));
    dom.btnOverviewRefresh.addEventListener('click', () => fetchOverview(false));

    // Accounts actions & filters
    dom.btnAccountsCheckAll.addEventListener('click', () => {
      const opts = state.accountFilter.provider ? { provider: state.accountFilter.provider } : {};
      triggerQuotaCheck(opts, dom.accountsBanner);
    });
    dom.btnAccountsRefresh.addEventListener('click', () => fetchProfiles(false));
    document.querySelectorAll('[data-account-provider]').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.accountFilter.provider = btn.getAttribute('data-account-provider') || '';
        document.querySelectorAll('[data-account-provider]').forEach((b) => {
          b.classList.toggle('active', b === btn);
        });
        renderAccounts();
      });
    });
    dom.accountSearch.addEventListener('input', () => {
      const val = dom.accountSearch.value;
      dom.btnClearAccountSearch.hidden = !val;
      state.accountFilter.q = val;
      renderAccounts();
    });
    dom.btnClearAccountSearch.addEventListener('click', () => {
      dom.accountSearch.value = '';
      dom.btnClearAccountSearch.hidden = true;
      state.accountFilter.q = '';
      renderAccounts();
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
    dom.btnSettingsRefresh.addEventListener('click', () => fetchSettings(false));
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

    // Filter chips (Sessions)
    document.querySelectorAll('[data-filter-tool]').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.filters.tool = btn.getAttribute('data-filter-tool') || '';
        document.querySelectorAll('[data-filter-tool]').forEach((b) => {
          b.classList.toggle('active', b === btn);
        });
        fetchSessions(false);
      });
    });

    document.querySelectorAll('[data-filter-status]').forEach((btn) => {
      btn.addEventListener('click', () => {
        state.filters.status = btn.getAttribute('data-filter-status') || '';
        document.querySelectorAll('[data-filter-status]').forEach((b) => {
          b.classList.toggle('active', b === btn);
        });
        fetchSessions(false);
      });
    });

    // Search (Sessions)
    dom.searchInput.addEventListener('input', () => {
      const val = dom.searchInput.value;
      dom.btnClearSearch.hidden = !val;
      state.filters.q = val;
      renderSessionList();
      clearTimeout(searchDebounceTimer);
      searchDebounceTimer = setTimeout(() => fetchSessions(true), 250);
    });

    dom.btnClearSearch.addEventListener('click', () => {
      dom.searchInput.value = '';
      dom.btnClearSearch.hidden = true;
      state.filters.q = '';
      fetchSessions(false);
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
    dom.promptInput.addEventListener('input', () => autoResizeTextarea(dom.promptInput));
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
      if (text.trim() === '/new') {
        const tool = state.selectedKey && state.selectedKey.tool;
        const option = dom.newToolGroup.querySelector('[data-tool="' + tool + '"]');
        if (option) option.click();
        if (state.selectedSession && state.selectedSession.project_dir) dom.newCwd.value = state.selectedSession.project_dir;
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

    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        if (!dom.modalConfirm.hidden) {
          closeSwitchConfirm(false);
        } else if (!dom.viewNew.hidden) {
          closeNewSessionModal();
        }
      }
    });

    window.addEventListener('hashchange', applyHashRoute);
  }

  function init() {
    bindEvents();
    fetchStatus();
    applyHashRoute();
    startRefreshLoop();
  }

  init();
})();
