(() => {
  'use strict';

  const $ = id => document.getElementById(id);
  const pref = (name, fallback) => {
    try { return localStorage.getItem('aisw-' + name) || fallback; } catch { return fallback; }
  };
  const lang = pref('language', 'en') === 'vi' ? 'vi' : 'en';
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
    document.querySelector('meta[name="theme-color"]')?.setAttribute('content', getComputedStyle(root).getPropertyValue('--canvas').trim());
  }
  theme(pref('theme', 'system'));
  light.addEventListener('change', () => theme(pref('theme', 'system')));

  const labels = window.webLabels?.[lang];
  for (const el of document.querySelectorAll('[data-label]')) {
    const text = labels[el.dataset.label];
    if (el.hasAttribute('aria-label')) el.setAttribute('aria-label', text);
    else el.textContent = text;
  }
  for (const button of document.querySelectorAll('[data-nav]')) {
    button.title = button.querySelector('.nav-label').textContent;
    button.setAttribute('aria-label', button.title);
  }
  // Number punctuation is fixed across languages; dates still use the selected locale.
  const formatNumber = new Intl.NumberFormat('en-US').format;
  const usd = new Intl.NumberFormat('en-US', {style:'currency', currency:'USD', maximumFractionDigits:4});
  const formatDecimal = (n, places) => places == null ? usd.format(n) :
    n.toLocaleString('en-US', {minimumFractionDigits:places, maximumFractionDigits:places});
  function compact(n) {
    if (n < 1000) return formatNumber(n);
    if (n < 999950) return formatDecimal(n / 1e3, 1) + 'K';
    if (n < 999995000) return formatDecimal(n / 1e6, 2) + 'M';
    return formatDecimal(n / 1e9, 2) + 'B';
  }
  window.RemoteUI = { t, labels, node, formatNumber, formatDecimal };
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
    navigator.serviceWorker.register('/sw.js?v=2').catch(() => {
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
  $('web-theme').value = pref('theme', 'system');
  $('web-theme').onchange = event => {
    theme(event.target.value);
    save('theme', event.target.value);
  };
  $('web-language').value = lang;

  const names = {codex:'Codex', claude:'Claude Code', agy:'Antigravity'};
  const states = {
    Approval: t('Chờ phê duyệt', 'Approval needed'), Input: t('Chờ phản hồi', 'Input needed'),
    Uncertain: t('Không rõ', 'Unclear'), Interrupted: t('Dừng giữa chừng', 'Stopped mid-turn'),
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
      if (item.status !== 'Finished' && (kind === 'Running' || ['Uncertain','Input','Approval','Error'].includes(kind))) {
        const link = node('a', 'quick-session ' + kind);
        link.href = hash;
        link.append(node('strong', '', title), node('span', '', item.title || item.id.slice(-8)));
        if (item.execution && kind === 'Running') link.append(node('span', '', item.execution));
        quick.append(link);
      }
      const before = previous?.get(hash);
      const justChanged = before ? before.kind !== kind || before.at !== item.at : previous !== null;
      if (!justChanged || alerts.value === 'off' || !states[kind] || ['Running','Uncertain','Interrupted'].includes(kind)) continue;
      if (before?.kind === kind && kind !== 'Completed') continue;
      if (!before && !['Input','Approval'].includes(kind) && (!item.at || Date.parse(updated_at) - Date.parse(item.at) > 30000)) continue;
      if (kind === 'Completed' && item.activity !== 'Completed' && before?.kind !== 'Running') continue;
      toast(title, hash);
      // Keep private chat titles out of the OS notification center.
      if (alerts.value === 'system' && !document.hasFocus() && supported && Notification.permission === 'granted') {
        navigator.serviceWorker.ready.then(reg => reg.showNotification('AI Center', {
          body: title, tag: hash, data: {hash}, icon: '/icon.svg',
        })).catch(() => { alerts.value = 'tab'; });
      }
    }
    previous = latest;
    $('live-sessions').hidden = !quick.childElementCount;
    $('quick-sessions').replaceChildren(quick);
  }

  function setup(apiFetch, state, refreshStats) {
    $('stats-content').addEventListener('click', event => {
      if (event.target.id === 'edit-budget') editBudget(apiFetch, state, refreshStats);
    });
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
        if (data.privacy) $('budget-dialog')?.close();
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

  function quotaHistory(block, bucket, threshold) {
    if (bucket.disabled || !Number.isFinite(bucket.remaining_percent)) return;
    const value = Math.round(bucket.remaining_percent);
    const points = (bucket.history || []).filter(p => Number.isFinite(p[1]));
    const history = node('div','quota-trend');
    if (!points.length) points.push([null, value]);
    for (const [stamp, n] of points) {
      const bar = node('span', bucket.counted === true && n < threshold ? 'alert-value' : '');
      bar.style.height = Math.max(2, Math.min(100, n)) + '%';
      bar.title = (stamp ? new Date(stamp * 1000).toLocaleString(lang) + ' · ' : '') + Math.round(n) + '%';
      history.append(bar);
    }
    history.setAttribute('role','img');
    history.setAttribute('aria-label', t('Quota còn lại: ', 'Quota remaining: ') + points.map(p => Math.round(p[1])+'%').join(', '));
    block.append(history);
    block.append(node('small', '', points.length > 1
      ? formatNumber(points.length) + t(' lần kiểm tra · từ ', ' checks · since ') + new Date(points[0][0] * 1000).toLocaleString(lang)
      : t('Lần kiểm tra gần nhất', 'Last check')));
  }

  function quotaSummary(providers, pools = {}, onSwitch, inventory) {
    const expanded = new Set(Array.from($('quota-charts').querySelectorAll('details[open]'), el => el.dataset.pool));
    const charts = document.createDocumentFragment();
    for (const [provider, profiles] of Object.entries(providers)) {
      const health = profiles.filter(p => p.health?.length);
      if (health.length) {
        const details = node('details', 'quota-chart');
        details.dataset.pool = 'health-' + provider;
        details.open = expanded.has(details.dataset.pool);
        details.append(node('summary', '', (names[provider] || provider) + t(' · Trạng thái kết nối', ' · Provider health')));
        for (const p of health) {
          details.append(node('strong', '', p.label));
          for (const line of p.health) details.append(node('div', '', line));
        }
        charts.append(details);
      }
      const pool = pools[provider];
      if (pool) {
        const block = node('details','quota-chart pool-preview');
        block.dataset.pool = provider;
        block.open = expanded.has(provider);
        block.append(node('summary', '', (names[provider] || provider) + ' · ' + t('Xem trước lựa chọn và lịch đặt lại', 'Preview selection and resets')));
        block.append(node('strong', '', t('Tổng quan OAuth · ', 'OAuth pool · ') + pool.summary));
        if (pool.resets.length) block.append(node('small', '', t('Đặt lại kế tiếp · ', 'Next reset · ') + pool.resets[0]));
        const target = profiles.find(p => p.id === pool.candidate);
        if (target && onSwitch) {
          const button = node('button','btn btn-xs', t('Đề xuất chuyển: ', 'Switch recommended: ') + target.label);
          button.type = 'button';
          button.dataset.operation = 'switch';
          button.onclick = () => onSwitch(provider, target);
          block.append(button);
        }
        for (const [title, lines] of [
          [pool.decision, pool.accounts],
          [t('Trung bình theo gói và hạn mức','Average by plan and window'), pool.averages],
          [t('Lịch đặt lại · giờ máy chủ','Upcoming resets · server time'), pool.resets],
          [t('Quyết định từ khi mở ứng dụng','Decisions since startup'), pool.history],
        ]) {
          if (!lines.length) continue;
          block.append(node('strong', '', title));
          for (const line of lines) block.append(node('div', '', line));
        }
        charts.append(block);
      }
    }
    if (inventory) {
      const details = node('details', 'quota-chart');
      details.dataset.pool = 'inventory';
      details.open = expanded.has('inventory');
      details.append(node('summary', '', 'MCP · Skills · Instructions'));
      details.append(node('div', '', 'MCP: ' + inventory.mcp + ' · Skills: ' + inventory.skills + ' · Instructions: ' + inventory.instructions));
      details.append(node('small', '', t('Trùng tên: ', 'Repeated names: ') + inventory.duplicates + t(' · Cần kiểm tra: ', ' · Check: ') + inventory.errors));
      charts.append(details);
    }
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

  const periods = {day:t('Ngày','Day'), week:t('Tuần','Week'), month:t('Tháng','Month'), subscription:t('Phí tháng','Monthly fee')};

  async function editBudget(apiFetch, state, refreshStats) {
    if (state.statusInfo?.role !== 'full') return;
    const url = '/api/stats/budget';
    const error = () => toast(t('Không lưu được ngân sách. Hãy tải lại.', 'Budget unavailable. Please refresh.'));
    try {
      const response = await apiFetch(url);
      if (!response.ok) return error();
      const {scopes, rules, revision} = await response.json();
      if (state.statusInfo?.role !== 'full' || !state.stats?.report || state.stats.report.privacy || $('budget-dialog')) return;
      const dialog = node('dialog','budget-dialog');
      dialog.id = 'budget-dialog';
      dialog.onclose = () => dialog.remove();
      const form = node('form','report-filters');
      const field = (title, control) => {
        const label = node('label','',title);
        label.append(control);
        form.append(label);
        return control;
      };
      const scope = field(t('Phạm vi','Scope'), node('select'));
      scopes.forEach(({name}, i) => scope.add(new Option(name,i)));
      const period = field(t('Kỳ','Period'), node('select'));
      for (const [key, name] of Object.entries(periods)) period.add(new Option(name,key));
      period.value = 'month';
      const amount = field('USD', node('input'));
      Object.assign(amount,{type:'number', min:'0.01', max:'1000000000', step:'0.01', required:true});
      const warn = field(t('Ngưỡng bổ sung (%)','Extra alert (%)'), node('input'));
      Object.assign(warn,{type:'number', min:'1', max:'100', required:true});
      const notify = field(t('Thông báo desktop','Desktop alerts'), node('input'));
      notify.type = 'checkbox';
      const save = node('button','btn btn-primary',t('Lưu','Save'));
      const remove = node('button','btn btn-ghost',t('Xóa','Delete'));
      const close = node('button','btn btn-ghost',t('Hủy','Cancel'));
      close.type = 'button';
      close.onclick = () => dialog.close();
      form.append(save, remove, close);
      scope.onchange = period.onchange = () => {
        const account = scopes[scope.value].account;
        period.options[3].disabled = !account;
        if (!account && period.value === 'subscription') period.value = 'month';
        const rule = rules.find(r => r.scope === +scope.value && r.period === period.value);
        amount.value = rule?.amount ?? 100;
        notify.checked = rule?.notify ?? true;
        warn.value = rule?.warn ?? 80;
        warn.disabled = period.value === 'subscription';
        remove.disabled = !rule;
      };
      scope.onchange();
      form.onsubmit = async event => {
        event.preventDefault();
        const deleting = event.submitter === remove;
        if (deleting && !confirm(t('Xóa ngân sách này?', 'Delete this budget?'))) return;
        remove.disabled = save.disabled = true;
        const body = {revision, scope:+scope.value, period:period.value, amount:+amount.value, warn:+warn.value, notify:notify.checked, remove:deleting};
        try {
          const saved = await apiFetch(url, {method:'PUT',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
          if (!saved.ok) error();
        } catch { error(); }
        dialog.close();
        refreshStats(false);
      };
      const title = node('h2','stats-section-title',t('Ngân sách','Budgets'));
      dialog.setAttribute('aria-label', title.textContent);
      dialog.append(title, node('small','', t('Quy đổi API · Cảnh báo ở 50%, ngưỡng chọn, 100% hoặc chi phí tăng bất thường.',
        'API equivalents · alerts at 50%, your threshold, 100% or a usage spike.')), form);
      document.body.append(dialog);
      dialog.showModal();
    } catch { error(); }
  }

  function usageInsights(report, out, section, fmt) {
    const {total, budgets, cache_difference} = report;
    const {input = 0, read = 0, write = 0} = total.metrics;
    const usd = value => fmt('usd', value);
    if (total.sessions) {
      const parts = [t('Mỗi phiên','Per session') + ': ' + fmt('tokens', Math.round(total.tokens / total.sessions)) + ' tokens'];
      if (total.usd != null) parts.push(usd(total.usd / total.sessions));
      if (input + read + write) {
        parts.push('Cache hit: ' + (100 * read / (input + read + write)).toFixed(1) + '%');
        parts.push(t('Đọc / ghi cache: ', 'Cache read / write: ') + fmt('tokens', read) + ' / ' + fmt('tokens', write));
      }
      if (cache_difference != null) parts.push(t('Tiết kiệm ròng: ', 'Net cache savings: ') + usd(cache_difference));
      out.append(node('small', '', parts.join(' · ')));
    }
    if (report.privacy || !budgets) return;
    const edit = node('button','btn btn-ghost btn-sm',t('Quản lý ngân sách','Manage budgets'));
    edit.dataset.operation = 'edit';
    edit.id = 'edit-budget';
    out.append(edit);
    if (!budgets.length) return;
    const card = section(t('Ngân sách', 'Budgets'), out);
    card.append(node('small', '', t('Kỳ hiện tại · độc lập với bộ lọc','Current periods · independent of filters')));
    for (const item of budgets) {
      const fee = item.period === 'subscription';
      const labels = [periods[item.period], item.start, usd(item.known) + ' / ' + usd(item.amount)];
      if (fee && !item.incomplete) labels.push(formatDecimal(item.known / item.amount, 2) + '×');
      if (item.projected != null) labels.push(t('Dự báo: ', 'Projected: ') + usd(item.projected));
      if (item.incomplete) labels.push(t('Chỉ phần có giá','Priced subtotal only'));
      if (item.level) labels.push('≥ ' + item.level + '%');
      if (item.spike) labels.push(t('Chi phí tăng bất thường', 'Usage spike'));
      card.append(node('strong','stats-hbar-head',item.name), node('span',item.spike || item.level ? 'alert-value' : '',labels.join(' · ')));
    }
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
      ? formatDecimal(num) : formatNumber(num);
    const total = report.total;
    const section = (title, parent) => {
      const card = node('details','stats-section-card');
      card.open = true;
      card.append(node('summary','stats-section-title',title));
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
    usageInsights(report, out, section, fmt);
    out.append(node('small','',report.range.start + ' → ' + report.range.end + ' · ' +
      t('Theo giờ máy tính. Giá API ước tính, không phải hóa đơn.', 'Desktop time. Estimated API cost, not a bill.')));
    if (total.usd == null && total.tokens > 0) {
      out.append(node('small','alert-value', t('Thiếu giá, số token có giá: ', 'Incomplete pricing. Priced tokens: ') + fmt('tokens',total.priced_tokens) + ' / ' + fmt('tokens',total.tokens)));
    }
    if (report.privacy) out.append(node('small','',t('Chế độ riêng tư ẩn tài khoản, dự án và mô hình.', 'Private mode hides accounts, projects and models.')));
    if (report.skipped_files) out.append(node('small','alert-value', t('Tệp bỏ qua: ', 'Files skipped: ') + formatNumber(report.skipped_files)));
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
      const value = n == null ? '—' : key === 'usd' ? fmt(key,n) : compact(n);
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
        row.title = t('Lọc: ','Filter: ') + summary(item);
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
  Object.assign(window.RemoteUI, {setup, toast, quotaSummary, quotaHistory, query, renderReport});
})();
