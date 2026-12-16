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
    statusInfo: null,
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
  let transcriptReqSeq = 0;
  let searchDebounceTimer = null;
  let pullStartY = null;
  let pullTriggered = false;

  const $ = (id) => document.getElementById(id);

  const dom = {
    app: $('app'),
    statusPill: $('status-pill'),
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
    closeSessionStream();
    closeRunStream();
    closeNewRunWatchers();
    setStatusPill('Cần đăng nhập', 'err');

    dom.listBanner.hidden = false;
    dom.listBanner.replaceChildren();
    const msg = document.createElement('span');
    msg.textContent = 'Phiên đăng nhập hết hạn hoặc thiếu token.';
    const link = document.createElement('a');
    link.href = '/login';
    link.textContent = 'Đăng nhập';
    dom.listBanner.append(msg, link);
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
    dom.statusPill.textContent = text;
    dom.statusPill.className = 'status-pill' + (kind ? ' ' + kind : '');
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

  function closeSessionView() {
    state.selectedKey = null;
    state.selectedSession = null;
    closeSessionStream();
    closeRunStream();
    dom.app.classList.remove('mode-session');
    dom.sessionActive.hidden = true;
    dom.sessionEmpty.hidden = false;
    if (window.location.hash.startsWith('#session/')) {
      window.location.hash = '';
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

  function renderConflictBanner() {
    if (!state.pendingConflict) {
      dom.conflictBanner.hidden = true;
      return;
    }
    dom.conflictBanner.hidden = false;
    dom.conflictReason.textContent = state.pendingConflict.reason || 'Phiên đang chạy ở terminal khác.';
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
        state.pendingConflict = { text, reason };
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
        : '';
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

  /* -------------------- Polling, Pull-to-refresh, Navigation -------------------- */

  function startRefreshLoop() {
    stopRefreshLoop();
    refreshTimer = setInterval(() => {
      if (document.visibilityState === 'visible' && !state.authExpired) {
        fetchSessions(true);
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
          openSession({ tool, scopedId });
          return;
        }
      }
    }
    if (state.selectedKey) {
      closeSessionView();
    }
  }

  function bindEvents() {
    // Filter chips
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

    // Search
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
        openNewSessionModal();
        return;
      }
      if (text.trimStart().startsWith('/') && state.selectedKey && state.selectedKey.tool !== 'claude') {
        dom.runBanner.hidden = false;
        dom.runBannerText.textContent = 'Lệnh này cần terminal; tính năng terminal sẽ được bổ sung sau.';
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
        fetchSessions(true);
        if (state.selectedKey) fetchTranscript(false);
      }
    });

    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && !dom.viewNew.hidden) {
        closeNewSessionModal();
      }
    });

    window.addEventListener('hashchange', applyHashRoute);
  }

  function init() {
    bindEvents();
    fetchStatus();
    fetchSessions(false).then(() => {
      applyHashRoute();
    });
    startRefreshLoop();
  }

  init();
})();
