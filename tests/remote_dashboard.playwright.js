async page => {
  // Playwright MCP browser_run_code_unsafe filename: tests/remote_dashboard.playwright.js
  // Route every request locally. Never sign into a desktop or invoke provider CLIs.
  const context = await page.context().browser().newContext();
  const tab = await context.newPage();
  tab.setDefaultTimeout(4000);
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const errors = [];
  const requests = [];
  let savedBudget;
  tab.on('pageerror', e => errors.push(e.message));
  tab.on('console', msg => { if (msg.type() === 'error') errors.push(msg.text()); });
  const now = new Date().toISOString();
  const summary = (n, usd) => ({
    sessions: n, tokens: n * 1000, priced_tokens: usd == null ? 0 : n * 1000, usd,
    metrics: {turns:n, tools:0, input:n*800, output:n*200, read:0, write:0, reason:0, seconds:n*4},
  });
  const providers = {codex:[{id:'demo', label:'Workspace', active:true, plan:'Pro',health:['HTTP 401'],
    eligible:true, checking:false, checked_at:now, quota_buckets:[{label:'5h', remaining_percent:42,
      history:[[1700000000,61],[1700000060,42]], disabled:false},
      {label:'Weekly', group:'Display only', counted:false, remaining_percent:0, disabled:false}]}], claude:[], agy:[]};
  const session = {tool:'codex', id:'fixture', title:'Check appearance', status:'Running',
    activity:'Tool', execution:'Live · cargo test', at:now, project_dir:'D:/projects', can_send:true};
  const cap = {model:true, effort:['low','medium','high','xhigh'],
    permissions:['read-only','workspace-write','danger-full-access'], steer:true,
    plan:true, attachments:true, commands:['compact','status']};
  let devices = [{id:'device-id',name:'Mobile',role:'viewer',last_seen:1700000000}];
  const route = async r => {
    const path = new URL(r.request().url()).pathname;
    if (/^\/(app|chat|dashboard|markdown-it|markdown-it-footnote)\.(css|js)$/.test(path) || ['/', '/icon.svg', '/manifest.webmanifest'].includes(path)) {
      return r.fulfill({path:'src/remote/web' + (path === '/' ? '/index.html' : path)});
    }
    if (path.endsWith('/stream')) return r.fulfill({status:204});
    if (path.endsWith('/transcript')) return r.fulfill({json:{blocks:[]}});
    if (path === '/api/devices') {
      if (r.request().method() === 'PUT') devices[0].role = r.request().postDataJSON().role;
      if (r.request().method() === 'DELETE') devices = [];
      return r.fulfill({json:devices});
    }
    if (path === '/api/stats/budget') {
      if (r.request().method() === 'PUT') savedBudget = r.request().postDataJSON();
      return r.fulfill({json:{revision:'demo',scopes:[{name:'Test scope',account:true}],rules:[]}});
    }
    if (path === '/api/stats/report') {
      if (r.request().method() !== 'POST') return r.fulfill({status:405});
      const q = r.request().postDataJSON();
      requests.push(q);
      const choices = [['Codex'], ['Workspace'], ['gpt'], ['Project']];
      const total = summary(3, null);
      const report = {
        range:{start:'2026-12-10',end:'2026-12-16'}, today_tokens:2000,
        previous:summary(1, 0.1), total, choices, privacy:false, skipped_files:0,
        budgets:[{name:'Test scope',period:'month',start:'2026-12-01',amount:10,known:9,level:80,projected:18,spike:true}],
        details:choices.map(([name]) => [{name,summary:total}]),
        series:[{name:'2026-12-10',summary:summary(1,0.025)}, {name:'2026-12-16',summary:summary(2,null)}],
      };
      return r.fulfill({json:{report}});
    }
    return r.fulfill({json:({
      '/api/overview':{providers, running:1, attention:0, low_quota_threshold:20,
        inventory:{mcp:1,skills:2,instructions:3,duplicates:0,errors:0},
        pools:{codex:{summary:'1 ready',decision:'Balanced',accounts:['Workspace <b>literal</b>'],
          history:['No switch needed'],averages:[],resets:['14:00 · Workspace · 5h']}}},
      '/api/profiles':providers, '/api/settings':{privacy:false,compact:false,quota_check_scope:'active_only'},
      '/api/activity':{updated_at:now, sessions:[session], privacy:false},
      '/api/status':{role:'full',providers:{codex:true}, capabilities:{codex:cap}},
      '/api/sessions':[session], '/api/pty':[], '/api/runs':[],
    })[path] || {}});
  };
  const fit = async selector => {
    const item = tab.locator(selector);
    await item.waitFor({state:'visible'});
    assert(await item.evaluate(e => e.scrollWidth <= e.clientWidth + 1), 'Horizontal overflow: ' + selector);
  };
  const nav = name => tab.click('[data-nav='+name+']');
  try {
    await tab.route('**/*', route);
    await tab.setViewportSize({width:320,height:690});
    await tab.goto('http://dashboard-test.invalid/');
    assert(await tab.inputValue('#web-language') === 'en', 'Expected English by default');
    await nav('settings');
    await tab.selectOption('#web-language','vi');
    await tab.waitForSelector('html[lang=vi]');
    await nav('overview');
    await fit('#page-overview .page-body');
    await tab.waitForSelector('.quota-trend span');
    await tab.waitForSelector('#quick-sessions a');
    assert((await tab.innerText('#quick-sessions')).includes('cargo test'), 'live activity summary');
    assert(await tab.locator('.quota-trend span').count() === 2, 'Missing real quota history');
    await tab.click('.pool-preview summary');
    await tab.click('[data-pool=health-codex] summary');
    assert((await tab.innerText('[data-pool=health-codex]')).includes('HTTP 401'), 'Missing provider health details');
    await tab.click('[data-pool=inventory] summary');
    assert((await tab.innerText('[data-pool=inventory]')).includes('MCP: 1 · Skills: 2 · Instructions: 3'), 'Missing inventory');
    assert((await tab.innerText('.pool-preview')).includes('Workspace <b>literal</b>'), 'Missing or unsafe pool preview');
    await fit('#page-overview .page-body');
    session.activity = 'Approval';
    await tab.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await tab.waitForSelector('#remote-toast a');
    assert((await tab.innerText('#remote-toast')).includes('phê duyệt'), 'Missing approval toast');
    await nav('accounts');
    await fit('#page-accounts .page-body');
    await nav('settings');
    await fit('#device-admin');
    tab.once('dialog', d => d.accept());
    await tab.selectOption('#paired-devices select', 'chat');
    await tab.waitForFunction(() => document.querySelector('#paired-devices select')?.value === 'chat');
    tab.once('dialog', d => d.accept());
    await tab.click('#paired-devices button');
    await tab.waitForSelector('#device-admin', {state:'hidden'});
    assert(!devices.length, 'Device not revoked');
    await fit('#page-settings .page-body');
    assert(await tab.locator('#web-notifications [value=system]').evaluate(e => e.disabled), 'HTTP should not offer system notifications');
    await tab.selectOption('#web-theme','light');
    await tab.selectOption('#web-language','en');
    await tab.waitForSelector('html[lang=en][data-theme=light]');
    await nav('overview');
    await tab.click('#quick-sessions a');
    await fit('#chat-options .chat-controls');
    await fit('#composer-form');
    const visible = await tab.locator('.chat-controls input.chat-model, .chat-controls select').evaluateAll(items =>
      items.filter(i => i.offsetWidth).map(i => [getComputedStyle(i).color,getComputedStyle(i).backgroundColor]));
    assert(visible.length >= 3 && visible.every(([fg,bg]) => fg !== bg), 'Light theme controls lack contrast');
    await nav('stats');
    await tab.waitForSelector('.stats-hbar-row');
    assert((await tab.innerText('#stats-content')).includes('Usage spike'), 'Budget warning missing');
    await fit('#page-stats .page-body');
    assert(JSON.stringify(requests[0]) === JSON.stringify({span:'30d',group:'day',filters:['','','','']}), 'Invalid initial report query');
    await tab.click('#edit-budget');
    await fit('#budget-dialog');
    await tab.locator('#budget-dialog input').first().fill('19.99');
    await tab.click('#budget-dialog .btn-primary');
    await tab.waitForSelector('#budget-dialog', {state:'detached'});
    assert(savedBudget?.amount === 19.99 && savedBudget.period === 'month', 'Mobile budget edit failed');
    await tab.selectOption('#report-span','7d');
    await tab.selectOption('#report-group','week');
    await tab.selectOption('#report-metric','usd');
    await Promise.all([
      tab.waitForResponse(response => response.url().endsWith('/api/stats/report') &&
        response.request().postDataJSON().filters[3] === 'Project'),
      tab.locator('.stats-hbar-row').last().click(),
    ]);
    await tab.waitForFunction(() => document.querySelector('#report-filters label:last-child select').value === 'Project');
    assert(requests.at(-1).span === '7d' && requests.at(-1).group === 'week' && requests.at(-1).filters[3] === 'Project', 'Report filters failed');
    assert((await tab.innerText('#stats-content')).includes('Incomplete pricing'), 'Unknown cost was not flagged');
    await tab.setViewportSize({width:1280,height:900});
    await fit('#page-stats .page-body');
    assert(errors.length === 0, errors.join('; '));
    return {mobile:320,desktop:1280,report:requests.at(-1),errors};
  } finally {
    await context.close();
  }
}
