(() => {
  'use strict';

  const $ = id => document.getElementById(id);
  const pref = (name, fallback) => {
    try { return localStorage.getItem('aisw-' + name) || fallback; } catch { return fallback; }
  };
  const lang = pref('language', 'vi') === 'en' ? 'en' : 'vi';
  const t = (vi, en) => lang === 'en' ? en : vi;
  const root = document.documentElement;
  root.lang = lang;
  if (lang === 'en') {
    for (const item of document.querySelectorAll('[data-en]')) {
      if (!item.childElementCount) item.textContent = item.dataset.en;
    }
    for (const attr of ['title', 'placeholder', 'aria-label']) {
      for (const item of document.querySelectorAll('[data-en-' + attr + ']')) {
        item.setAttribute(attr, item.getAttribute('data-en-' + attr));
      }
    }
  }
  const light = matchMedia('(prefers-color-scheme: light)');
  function theme(value) {
    root.dataset.theme = value === 'light' || (value === 'system' && light.matches) ? 'light' : 'dark';
    document.querySelector('meta[name="theme-color"]')?.setAttribute('content', getComputedStyle(root).getPropertyValue('--bg').trim());
  }
  theme(pref('theme', 'dark'));
  light.addEventListener('change', () => theme(pref('theme', 'dark')));

  window.RemoteUI = { t };
  if (!$('app')) return;

  function node(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text != null) el.textContent = text;
    return el;
  }

  let toastTimer;
  function toast(message, hash) {
    const el = $('remote-toast');
    clearTimeout(toastTimer);
    const content = node(hash ? 'a' : 'span', '', message);
    if (hash) content.href = hash;
    el.replaceChildren(content);
    el.hidden = false;
    toastTimer = setTimeout(() => { el.hidden = true; }, hash ? 8000 : 3600);
  }

  function save(name, value) {
    try {
      localStorage.setItem('aisw-' + name, value);
      return true;
    } catch {
      toast(t('Trình duyệt chặn lưu tùy chọn.', 'Browser storage is disabled.'));
      return false;
    }
  }

  const install = $('install-web');
  const alerts = $('web-notifications');
  const secure = window.isSecureContext && 'serviceWorker' in navigator;
  const supported = secure && 'Notification' in window;
  alerts.value = pref('notifications', 'tab');
  const systemOption = alerts.querySelector('[value=system]');
  systemOption.disabled = !supported;
  if (alerts.value === 'system' && (!supported || Notification.permission !== 'granted')) alerts.value = 'tab';

  function installHelp(message) {
    $('install-note').textContent = message;
  }
  if (!secure) {
    installHelp(t('Dùng HTTPS hoặc localhost để cài ứng dụng và bật thông báo hệ thống. HTTP vẫn hỗ trợ thông báo trong trang.',
      'Install and system alerts require HTTPS or localhost. In-app alerts work over HTTP.'));
  } else {
    installHelp(matchMedia('(display-mode: standalone)').matches
      ? t('Đã cài ứng dụng.', 'App installed.')
      : t('Trong trình duyệt hỗ trợ, chọn Cài ứng dụng hoặc Thêm vào màn hình chính.', 'Use Install app or Add to Home Screen in a supported browser.'));
    navigator.serviceWorker.register('/sw.js').catch(() => {
      installHelp(t('Không thể đăng ký dịch vụ web. Dùng thông báo trong trang.', 'Cannot start web service. Use in-app alerts.'));
      systemOption.disabled = true;
      if (alerts.value === 'system') alerts.value = 'tab';
    });
    navigator.serviceWorker.addEventListener('message', ({data}) => {
      if (data?.type === 'open-session' && data.hash?.startsWith('#session/')) location.hash = data.hash;
    });
    window.addEventListener('beforeinstallprompt', event => {
      event.preventDefault();
      install.hidden = false;
      install.onclick = () => { event.prompt(); install.hidden = true; };
    });
    window.addEventListener('appinstalled', () => {
      install.hidden = true;
      installHelp(t('Đã cài ứng dụng.', 'App installed.'));
    });
  }
  alerts.onchange = async () => {
    if (alerts.value === 'system') {
      try {
        if (!supported || await Notification.requestPermission() !== 'granted') throw Error();
      } catch {
        alerts.value = 'tab';
        toast(t('Không có quyền, chỉ báo trong ứng dụng.', 'Permission unavailable. Using in-app alerts.'));
      }
    }
    save('notifications', alerts.value);
  };
  $('web-theme').value = pref('theme', 'dark');
  $('web-theme').onchange = event => {
    theme(event.target.value);
    save('theme', event.target.value);
  };
  $('web-language').value = lang;

  const names = {codex:'Codex', claude:'Claude Code', agy:'Antigravity'};
  const states = {
    Approval: t('Chờ phê duyệt', 'Approval needed'), Input: t('Chờ phản hồi', 'Input needed'),
    Error: t('Lỗi', 'Error'), Completed: t('Đã hoàn tất', 'Completed'), Running: t('Đang chạy', 'Running'),
  };
  const sessionHash = item => '#session/' + encodeURIComponent(item.tool) + '/' + encodeURIComponent(item.id);
  let previous = null;
  function activity({sessions = [], updated_at}, elapsed) {
    const time = new Date(updated_at).toLocaleTimeString(lang);
    for (const item of document.querySelectorAll('[data-sync]')) {
      item.textContent = t('Đồng bộ lúc ', 'Synced at ') + time + ' · ' + elapsed + ' ms';
      item.classList.remove('offline');
    }
    const latest = new Map();
    const quick = document.createDocumentFragment();
    for (const item of sessions) {
      const hash = sessionHash(item);
      const kind = states[item.activity] ? item.activity : item.status === 'Finished' ? 'Completed' : item.status;
      const title = (names[item.tool] || item.tool) + ' · ' + (states[kind] || kind);
      latest.set(hash, {kind, at:item.at});
      if (item.status !== 'Finished' && (kind === 'Running' || ['Input','Approval','Error'].includes(kind))) {
        const link = node('a', 'quick-session ' + kind);
        link.href = hash;
        link.append(node('strong', '', title), node('span', '', item.title || item.id.slice(-8)));
        quick.append(link);
      }
      const before = previous?.get(hash);
      const justChanged = before ? before.kind !== kind || before.at !== item.at : previous !== null;
      if (!justChanged || alerts.value === 'off' || !states[kind] || kind === 'Running') continue;
      if (before?.kind === kind && kind !== 'Completed') continue;
      if (!before && (!item.at || Date.parse(updated_at) - Date.parse(item.at) > 30000)) continue;
      if (kind === 'Completed' && item.activity !== 'Completed' && before?.kind !== 'Running') continue;
      toast(title, hash);
      // Keep private chat titles out of the OS notification center.
      if (alerts.value === 'system' && !document.hasFocus() && supported && Notification.permission === 'granted') {
        navigator.serviceWorker.ready.then(reg => reg.showNotification('AISwitching', {
          body: title, tag: hash, data: {hash}, icon: '/icon.svg',
        })).catch(() => { alerts.value = 'tab'; });
      }
    }
    previous = latest;
    $('live-sessions').hidden = !quick.childElementCount;
    $('quick-sessions').replaceChildren(quick);
  }

  function setup(apiFetch, state, refreshStats) {
    $('web-language').onchange = event => {
      const pending = state.settingsDirty || state.settingsSaving || state.newRun || $('prompt-input')?.value || $('new-prompt')?.value;
      if (pending && !confirm(t('Đổi ngôn ngữ sẽ tải lại trang. Tiếp tục?', 'Changing language reloads the page. Continue?'))) {
        event.target.value = lang;
      } else if (save('language', event.target.value)) location.reload();
    };
    let pending = false;
    async function sync() {
      if (pending || state.authExpired || (document.hidden && alerts.value !== 'system')) return;
      const start = performance.now();
      pending = true;
      try {
        const res = await apiFetch('/api/activity');
        if (!res.ok) throw Error();
        const data = await res.json();
        if (data.privacy && state.stats?.report && !state.stats.report.privacy) {
          state.stats = null;
          $('stats-content').replaceChildren();
          for (const select of dimensionFilters.slice(1)) {
            select.length = 1;
            select.parentElement.hidden = true;
          }
          if (state.currentPage === 'stats') refreshStats(false);
        }
        activity(data, Math.round(performance.now() - start));
      } catch {
        for (const item of document.querySelectorAll('[data-sync]')) {
          item.textContent = t('Không đồng bộ được với desktop', 'Desktop sync unavailable');
          item.classList.add('offline');
        }
      } finally { pending = false; }
    }
    sync();
    setInterval(sync, 5000);
    document.addEventListener('visibilitychange', sync);
    window.addEventListener('online', sync);

    for (const area of document.querySelectorAll('.page-body')) {
      let start;
      const indicator = $('remote-pull');
      area.addEventListener('touchstart', e => {
        start = e.touches.length === 1 && area.scrollTop <= 0 ? e.touches[0].clientY : null;
      }, {passive:true});
      area.addEventListener('touchmove', e => {
        indicator.hidden = start == null || area.scrollTop > 0 || e.touches.length !== 1 || e.touches[0].clientY - start < 72;
      }, {passive:true});
      function end(event) {
        if (!indicator.hidden && event.type === 'touchend') {
          $('btn-' + state.currentPage + '-refresh')?.click();
          sync();
        }
        indicator.hidden = true;
        start = null;
      }
      area.addEventListener('touchend', end);
      area.addEventListener('touchcancel', end);
    }
    $('report-filters').onchange = event => {
      if (event.target.id === 'report-metric') renderReport(state.stats?.report);
      else refreshStats(false);
    };
  }

  function quotaSummary(providers, threshold = 20) {
    const charts = document.createDocumentFragment();
    for (const [provider, profiles] of Object.entries(providers)) {
      const active = profiles.find(p => p.active);
      if (!active) continue;
      const block = node('div','quota-chart');
      block.append(node('strong', '', (names[provider] || provider) + ' · ' + active.label));
      let hasQuota = false;
      for (const bucket of active.quota_buckets || []) {
        if (bucket.disabled || !Number.isFinite(bucket.remaining_percent)) continue;
        hasQuota = true;
        const value = Math.round(bucket.remaining_percent);
        const line = node('div','quota-head');
        const pct = node('strong', value < threshold ? 'alert-value' : '', value + '%');
        line.append(node('span', '', bucket.label), pct);
        block.append(line);
        const points = (bucket.history || []).filter(p => Number.isFinite(p[1]));
        const history = node('div','quota-trend');
        if (!points.length) points.push([null, value]);
        for (const [stamp, n] of points) {
          const bar = node('span', n < threshold ? 'alert-value' : '');
          bar.style.height = Math.max(2, Math.min(100, n)) + '%';
          bar.title = (stamp ? new Date(stamp * 1000).toLocaleString(lang) + ' · ' : '') + Math.round(n) + '%';
          history.append(bar);
        }
        history.setAttribute('role','img');
        history.setAttribute('aria-label', t('Quota còn lại: ', 'Quota remaining: ') + points.map(p => Math.round(p[1])+'%').join(', '));
        block.append(history);
        block.append(node('small', '', points.length > 1
          ? points.length + t(' lần kiểm tra · từ ', ' checks · since ') + new Date(points[0][0] * 1000).toLocaleString(lang)
          : t('Lần kiểm tra gần nhất', 'Last check')));
      }
      if (!hasQuota) block.append(node('small', '', t('Chưa có dữ liệu quota.', 'No quota data.')));
      charts.append(block);
    }
    $('quota-summary').hidden = !charts.childElementCount;
    $('quota-charts').replaceChildren(charts);
  }

  const dimensions = [t('Công cụ','Tool'), t('Tài khoản','Account'), t('Mô hình','Model'), t('Dự án','Project')];
  const dimensionFilters = dimensions.map(title => {
    const label = node('label');
    const select = node('select');
    select.append(new Option(t('Tất cả', 'All'), ''));
    label.append(node('span', '', title), select);
    label.hidden = true;
    $('report-filters').append(label);
    return select;
  });

  function query() {
    return {span: $('report-span').value, group: $('report-group').value,
      filters: dimensionFilters.map(select => select.value)};
  }

  function renderReport(report) {
    const out = $('stats-content');
    out.replaceChildren();
    if (!report) {
      out.append(node('div', 'list-empty', t('Desktop đang lập chỉ mục thống kê…', 'Indexing usage on desktop…')));
      return;
    }
    dimensionFilters.forEach((select, i) => {
      const choices = report.choices[i];
      select.parentElement.hidden = !choices.length;
      const selected = select.value;
      select.length = 1;
      for (const value of choices) select.append(new Option(value, value));
      select.value = choices.includes(selected) ? selected : '';
    });

    const fmt = (key, num) => num == null ? '—' : key === 'usd'
      ? num.toLocaleString(lang, {style:'currency', currency:'USD', maximumFractionDigits:4})
      : num.toLocaleString(lang);
    const total = report.total;
    const section = (title, parent) => {
      const card = node('section','stats-section-card');
      card.append(node('h2','stats-section-title',title));
      parent.append(card);
      return card;
    };
    const kpis = node('div','kpi-grid');
    for (const [key, label] of [['tokens','Token'],['usd',t('Chi phí ước tính','Est. cost')],['sessions',t('Số phiên','Sessions')],['turns',t('Lượt','Turns')]]) {
      const entry = node('div','kpi-card');
      const value = key === 'turns' ? total.metrics.turns : total[key];
      const prev = key === 'turns' ? report.previous.metrics.turns : report.previous[key];
      entry.append(node('span','kpi-label',label),node('strong','kpi-value',fmt(key,value)),
        node('span','kpi-sub',t('Kỳ trước: ','Previous: ') + fmt(key,prev)));
      kpis.append(entry);
    }
    out.append(kpis);
    out.append(node('small','',report.range.start + ' → ' + report.range.end + ' · ' +
      t('Theo giờ máy tính. Giá API ước tính, không phải hóa đơn.', 'Desktop time. Estimated API cost, not a bill.')));
    if (total.usd == null && total.tokens > 0) {
      out.append(node('small','alert-value', t('Thiếu giá, số token có giá: ', 'Incomplete pricing. Priced tokens: ') + fmt('tokens',total.priced_tokens) + ' / ' + fmt('tokens',total.tokens)));
    }
    if (report.privacy) out.append(node('small','',t('Chế độ riêng tư ẩn tài khoản, dự án và mô hình.', 'Private mode hides accounts, projects and models.')));
    if (report.skipped_files) out.append(node('small','alert-value', t('Tệp bỏ qua: ', 'Files skipped: ') + report.skipped_files));
    if (!report.series.length) {
      out.append(node('div','list-empty',t('Không có dữ liệu phù hợp.', 'No matching usage.')));
      return;
    }

    const key = $('report-metric').value;
    const metric = $('report-metric').selectedOptions[0].text;
    const max = rows => rows.reduce((m, r) => Math.max(m, r.summary[key] || 0), 0) || 1;
    const summary = row => row.name + ' · ' + fmt(key, row.summary[key]);
    const line = section(metric + ' · ' + $('report-group').selectedOptions[0].text, out);
    const chart = node('div','stats-bar-chart');
    const scale = max(report.series);
    const caption = node('strong','stats-section-meta',summary(report.series.at(-1)));
    for (const row of report.series) {
      const col = node('button','stats-bar-col');
      col.type = 'button';
      col.title = summary(row);
      col.setAttribute('aria-label',col.title);
      col.onfocus = col.onmouseenter = col.onclick = () => { caption.textContent = col.title; };
      const track = node('span','stats-bar-track');
      const n = row.summary[key];
      if (n != null && n > 0) {
        const fill = node('span','stats-bar-fill');
        fill.style.height = (100*n/scale) + '%';
        track.append(fill);
      }
      const value = n == null ? '—' : key === 'usd' ? fmt(key,n) : n.toLocaleString(lang, {notation:'compact', maximumFractionDigits:1});
      col.append(node('span','stats-bar-value',value),track,node('span','stats-bar-label',row.name.slice(row.name.length > 7 ? 5 : 0)));
      chart.append(col);
    }
    line.append(caption,chart);
    chart.scrollLeft = chart.scrollWidth;
    const details = node('div','report-groups');
    report.details.forEach((rows, i) => {
      if (!rows?.length) return;
      const card = section(dimensions[i], details);
      const limit = max(rows);
      const bars = node('div','stats-hbars');
      for (const item of [...rows].sort((a,b) => (b.summary[key] ?? -1) - (a.summary[key] ?? -1))) {
        const row = node('button','stats-hbar-row');
        row.type = 'button';
        const head = node('span','stats-hbar-head');
        head.append(node('span','',item.name),node('strong','',fmt(key,item.summary[key])));
        const track = node('span','quota-track');
        const fill = node('span','quota-fill high');
        fill.style.width = 100 * (item.summary[key] || 0) / limit + '%';
        track.append(fill);
        row.append(head,track);
        row.title = t('Lọc: ','Filter: ') + item.name;
        row.onclick = () => {
          const select = dimensionFilters[i];
          select.value = select.value === item.name ? '' : item.name;
          select.dispatchEvent(new Event('change', {bubbles:true}));
          $('report-filters').parentElement.scrollTop = 0;
        };
        bars.append(row);
      }
      card.append(bars);
    });
    out.append(details);
  }
  Object.assign(window.RemoteUI, {setup, toast, quotaSummary, query, renderReport});
})();
