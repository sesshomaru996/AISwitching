'use strict';

(async function () {
  const status = document.querySelector('#terminal-status');
  const close = document.querySelector('#terminal-close');
  const view = document.querySelector('#terminal-view');
  const keyboard = document.querySelector('#terminal-keys');
  const back = document.querySelector('.terminal-toolbar a');
  let vi = false;
  try { vi = localStorage.getItem('aisw-language') === 'vi'; } catch {}
  document.documentElement.lang = vi ? 'vi' : 'en';
  function returnToChat(session) {
    const target = session?.resume_id;
    if (target) {
      const scopedId = session.instance ? '@' + session.instance + ':' + target : target;
      back.href = '/#session/' + encodeURIComponent(session.tool) + '/' + encodeURIComponent(scopedId);
    }
    back.textContent = target ? 'Chat' : (vi ? 'Phiên' : 'Sessions');
    back.setAttribute('aria-label', back.textContent);
  }
  returnToChat();
  if (window.visualViewport) {
    const fitViewport = () => document.body.style.setProperty('--terminal-height', window.visualViewport.height + 'px');
    window.visualViewport.addEventListener('resize', fitViewport);
    fitViewport();
  }
  const page = new URLSearchParams(location.hash.slice(1));
  const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
  const labels = window.RemoteUI.labels;
  let id = page.get('id');
  let draft = '';
  let ended = false;
  let connected = false;
  let input = '';
  let timer = 0;
  let sending = false;
  const label = (key, fallback) => labels[key] || fallback;

  async function api(path, method = 'GET', body) {
    const res = await fetch(path, {
      method,
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (res.status === 401) {
      location.replace('/login?terminal' + location.hash);
      throw new Error('Login required');
    }
    const data = await res.json();
    if (!res.ok) throw Object.assign(new Error(data.error || res.statusText), { status: res.status });
    return data;
  }

  try {
    await api('/api/status');
    view.setAttribute('aria-label', labels.title);
    status.textContent = label('connecting', 'Connecting…');
    document.title = label('title', 'Live terminal');
    close.textContent = label('close', 'End terminal');
    if (typeof Terminal !== 'function' || !document.querySelector('#xterm-css').sheet) {
      throw new Error(vi ? 'Không thể tải xterm.js.' : 'Could not load xterm.js.');
    }
    if (uuid.test(page.get('ticket') || '')) {
      const started = await api('/api/pty', 'POST', { ticket: page.get('ticket') });
      id = started.pty_id;
      draft = started.draft || '';
      history.replaceState(null, '', '/terminal#id=' + id);
    }
    if (!uuid.test(id || '')) throw new Error(label('missing', 'Terminal not found or expired.'));
    api('/api/pty').then(list => returnToChat(list.find(item => item.pty_id === id)?.session)).catch(() => {});
    const draftKey = 'terminal-draft:' + id;
    try {
      draft ||= sessionStorage.getItem(draftKey) || '';
      sessionStorage.removeItem(draftKey);
    } catch {}

    const base = '/api/pty/' + id;
    const css = getComputedStyle(document.documentElement);
    const fontFamily = css.getPropertyValue('--font-mono').trim();
    const fontSize = parseFloat(css.getPropertyValue('--body'));
    await document.fonts.load(fontSize + 'px ' + fontFamily).catch(() => {});
    const palette = () => ({ background: css.getPropertyValue('--canvas').trim(), foreground: css.getPropertyValue('--text').trim() });
    const term = new Terminal({
      cols: 120, rows: 32, cursorBlink: !matchMedia("(prefers-reduced-motion: reduce)").matches, fontFamily, fontSize,
      theme: palette(),
    });
    matchMedia('(prefers-color-scheme: light)').addEventListener('change', () => { term.options.theme = palette(); });
    term.open(view);
    close.disabled = false;

    function queue(data) {
      if (ended || !connected) return;
      input += data;
      if (!timer && !sending) timer = setTimeout(flush, 30);
    }

    async function flush() {
      timer = 0;
      if (ended || !input) return;
      // Bound UTF-8 payloads and avoid slicing a surrogate pair between requests.
      let size = Math.min(input.length, 16000);
      if (size < input.length && /[\uD800-\uDBFF]/.test(input[size - 1])) size--;
      const data = input.slice(0, size);
      input = input.slice(size);
      sending = true;
      let delay = 30;
      try {
        await api(base + '/input', 'POST', { data });
      } catch (error) {
        if (error.status === 429) {
          input = data + input;
          delay = 120;
        } else {
          status.textContent = error.message;
        }
      } finally {
        sending = false;
        if (input && !ended) timer = setTimeout(flush, delay);
      }
    }

    const ctrl = keyboard.querySelector('[data-key=Ctrl]');
    const alt = keyboard.querySelector('[data-key=Alt]');
    function sendKey(data) {
      if (ctrl.ariaPressed === 'true' && /^[A-Za-z@[\]\\^_]$/.test(data)) {
        data = String.fromCharCode(data.toUpperCase().charCodeAt(0) & 31);
      }
      if (alt.ariaPressed === 'true') data = '\x1b' + data;
      ctrl.ariaPressed = alt.ariaPressed = 'false';
      queue(data);
    }
    term.onData(sendKey);
    const keys = { Escape: '\x1b', Tab: '\t', Interrupt: '\x03', Enter: '\r' };
    const arrows = { ArrowLeft: 'D', ArrowUp: 'A', ArrowDown: 'B', ArrowRight: 'C' };
    keyboard.addEventListener('pointerdown', (event) => {
      if (term.element.contains(document.activeElement)) event.preventDefault();
    });
    keyboard.addEventListener('click', (event) => {
      const button = event.target.closest('button');
      const key = button?.dataset.key;
      if (!key) return;
      if (button === ctrl || button === alt) {
        button.ariaPressed = button.ariaPressed === 'true' ? 'false' : 'true';
        term.focus();
        return;
      }
      const arrow = arrows[key];
      sendKey(arrow ? '\x1b' + (term.modes.applicationCursorKeys ? 'O' : '[') + arrow : keys[key] || key);
    });

    // Match xterm's monospace cell measurements without another CDN dependency.
    const measure = document.createElement('span');
    measure.className = 'terminal-measure';
    measure.style.fontFamily = fontFamily;
    measure.style.fontSize = fontSize + 'px';
    measure.textContent = 'W'.repeat(100);
    view.append(measure);
    const viewport = term.element.querySelector('.xterm-viewport');
    let resizing = false;
    let lastSize = '';
    async function resize() {
      if (resizing || !connected || ended) return;
      const cell = measure.getBoundingClientRect();
      const cols = Math.max(2, Math.min(1000, Math.floor(viewport.clientWidth / (cell.width / 100))));
      const rows = Math.max(2, Math.min(1000, Math.floor(view.clientHeight / Math.ceil(cell.height))));
      const size = cols + 'x' + rows;
      if (size === lastSize) return;
      resizing = true;
      try {
        await api(base + '/resize', 'POST', { cols, rows });
        lastSize = size;
        term.resize(cols, rows);
      } catch (error) {
        status.textContent = error.message;
        return;
      } finally {
        resizing = false;
      }
      resize();
    }
    const observer = new ResizeObserver(resize);
    observer.observe(view);

    const stream = new EventSource(base + '/stream');
    function finish(message) {
      ended = true;
      input = '';
      clearTimeout(timer);
      stream.close();
      observer.disconnect();
      close.disabled = true;
      keyboard.querySelectorAll('button').forEach(button => { button.disabled = true; });
      status.textContent = message;
    }

    stream.onopen = () => {
      connected = true;
      status.textContent = '';
      lastSize = '';
      resize();
    };
    stream.onmessage = (event) => {
      const bytes = Uint8Array.from(atob(event.data), character => character.charCodeAt(0));
      term.write(bytes);
      if (draft) {
        // Prefill only; control characters (including Enter) must never execute the draft.
        const text = draft.replace(/[\x00-\x1f\x7f-\x9f]/g, ' ');
        draft = '';
        setTimeout(() => queue(text), 350);
      }
    };
    stream.addEventListener('end', () => finish(label('ended', 'Terminal ended.')));
    stream.onerror = () => {
      connected = false;
      status.textContent = label('disconnected', 'Disconnected. Reconnecting…');
      if (stream.readyState === EventSource.CLOSED && !ended) {
        finish(label('missing', 'Terminal not found or expired.'));
      }
    };
    close.addEventListener('click', async () => {
      if (!window.confirm(vi ? 'Dừng tiến trình terminal? Để giữ phiên đang chạy, hãy dùng nút quay lại.' :
        'End this terminal process? Use the back link instead to keep it running.')) return;
      close.disabled = true;
      try {
        await api(base, 'DELETE');
        finish(label('ended', 'Terminal ended.'));
      } catch (error) {
        status.textContent = error.message;
        if (!ended) close.disabled = false;
      }
    });
    if (matchMedia('(pointer: fine)').matches) term.focus();
  } catch (error) {
    status.textContent = error.message;
  }
})();
