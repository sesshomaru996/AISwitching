// node tests/remote_run.playwright.js dashboard
module.exports = async (browser, assets, scenes) => {
  // Route every request locally. Never sign into a desktop or invoke provider CLIs.
  const context = await browser.newContext({serviceWorkers:'block'});
  const tab = await context.newPage();
  tab.setDefaultTimeout(4000);
  const assert = require('node:assert/strict');
  const errors = [];
  const requests = [];
  let savedBudget, role = 'full';
  const checks = [], switches = [];
  tab.on('pageerror', e => errors.push(e.message));
  tab.on('console', msg => { if (msg.type() === 'error') errors.push(msg.text()); });
  const now = new Date().toISOString();
  const summary = (n, usd) => ({
    sessions: n, tokens: n * 1000, priced_tokens: usd == null ? 0 : n * 1000, usd,
    metrics: {turns:n, tools:0, input:n*800, output:n*200, read:0, write:0, reason:0, seconds:n*4},
  });
  const limit = (kind,remaining_percent,group,counted = true) => ({
    kind,label:kind,group,counted,remaining_percent,disabled:false,
    reset_at:new Date(Date.now() + (kind === 'Weekly' ? 360000000 : 9000000)).toISOString()
  });
  const providers = {codex:[{id:'demo', label:'Workspace', active:true, plan:'Pro',health:['HTTP 401'],
    eligible:true, checking:false, checked_at:now, quota_buckets:[{...limit('FiveHour',42),
      history:[[1700000000,61],[1700000060,42]], disabled:false},
      limit('Weekly',15)]},
    {id:'other',label:'Engineering',plan:'Team',threshold:30,quota_buckets:[limit('Weekly',78),limit('FiveHour',30)]}],
    claude:[{id:'work',label:'Studio',plan:'Pro',quota_buckets:[limit('FiveHour',92),limit('Weekly',54)]}],
    agy:[{id:'ag',label:'Research',threshold:25,quota_buckets:[limit('FiveHour',24,'Gemini'),limit('Weekly',60,'Gemini'),
      limit('FiveHour',0,'Other <b>literal</b>',false), limit('Weekly',4,'Other',false)]}]};
  const session = {tool:'codex', id:'fixture', title:'Check appearance', status:'Running',
    activity:'Tool', execution:'Live · cargo test', at:now, project_dir:'D:/projects', can_send:true};
  const cap = {model:true, effort:['low','medium','high','xhigh'],
    permissions:['read-only','workspace-write','danger-full-access'], steer:true,
    plan:true, attachments:true, commands:['compact','status']};
  let devices = [{id:'device-id',name:'Mobile',role:'viewer',last_seen:1700000000}];
  const route = async r => {
    const path = new URL(r.request().url()).pathname;
    if (/^\/(tokens|app|chat|dashboard|markdown-it|markdown-it-footnote)\.(css|js)$/.test(path) || ['/', '/icon.svg', '/manifest.webmanifest'].includes(path)) {
      return r.fulfill({path:'src/remote/web' + (path === '/' ? '/index.html' : path)});
    }
    if (path.endsWith('/stream')) return r.fulfill({status:204});
    if (path.endsWith('/transcript')) return r.fulfill({json:{blocks:[]}});
    if (path === '/api/quota/check') {
      checks.push(r.request().postDataJSON());
      return r.fulfill({status:202,json:{accepted:1}});
    }
    if (path.endsWith('/switch')) {
      switches.push(path);
      return r.fulfill({json:{switched:true}});
    }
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
      Object.assign(total.metrics, {input:1148959, output:219901, read:56721668});
      total.tokens = 58090528;
      const report = {
        range:{start:'2026-12-10',end:'2026-12-16'}, today_tokens:2000,
        previous:summary(1, 0.1), total, choices, privacy:false, skipped_files:0,
        budgets:[{name:'Test scope',period:'month',start:'2026-12-01',amount:1234.56,known:1000,level:80,projected:18,spike:true}],
        details:choices.map(([name]) => [{name,summary:total}]),
        series:[{name:'2026-12-10',summary:{...summary(1,0.025), tokens:999999}}, {name:'2026-12-16',summary:{...summary(2,null), tokens:1234560000}}],
      };
      return r.fulfill({json:{report}});
    }
    return r.fulfill({json:({
      '/api/overview':{providers, running:1, attention:0, low_quota_threshold:20,
        inventory:{mcp:1,skills:2,instructions:3,duplicates:0,errors:0},
        pools:{codex:{summary:'1 ready',decision:'Balanced',accounts:['Workspace <b>literal</b>'],
          history:['No switch needed'],averages:[],resets:['14:00 · Workspace · 5h']}}},
      '/api/profiles':providers, '/api/settings':{privacy:false,compact:false,quota_check_scope:'active_only',weekly_reminder:true,weekly_remaining_percent:40,weekly_hours:24},
      '/api/activity':{updated_at:now, sessions:[session], privacy:false},
      '/api/status':{role,providers:{codex:true}, capabilities:{codex:cap}},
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
    await assets(tab, 'http://dashboard-test.invalid');
    await tab.setViewportSize({width:320,height:690});
    await tab.goto('http://dashboard-test.invalid/');
    assert(await tab.inputValue('#web-language') === 'en', 'Expected English by default');
    await tab.waitForSelector('body[data-access=full] .profile-label');
    assert.deepEqual(await tab.locator('.provider-count').allTextContents(), ['2 accounts','1 account','1 account']);
    await scenes(tab,'quota');
    await tab.goto('http://dashboard-test.invalid/#overview');
    await fit('#page-quota .page-body');
    assert(await tab.locator('.profile-row .quota-fill.low').count() === 2,'Only counted limits strictly below threshold warn');
    assert(await tab.locator('.reset-axis').first().isHidden(), 'No axis on phone');
    await tab.getByText('Research',{exact:true}).click();
    await tab.waitForSelector('#quota-details[open]');
    assert(await tab.locator('#detail-limits .quota-row').count() === 4 && !await tab.locator('#detail-limits b').count(),'Both groups, literal labels');
    assert(await tab.locator('#detail-limits .display-only').count() === 2 && await tab.locator('#detail-limits .low').count() === 1,'Display-only group');
    assert.deepEqual(await tab.locator('#detail-limits .quota-label').evaluateAll(nodes => nodes.map(n => n.textContent.split(' · ').at(-1))), ['5h','Weekly','5h','Weekly']);
    await scenes(tab,'quota-details');
    await tab.keyboard.press('Escape');
    await tab.waitForFunction(() => document.activeElement.textContent === 'Research');
    await tab.locator('.profile-actions [data-quota-focus^="switch:"]').first().click();
    await tab.waitForSelector('#modal-confirm[open]');
    await tab.focus('#btn-confirm-ok');
    await tab.keyboard.press('Tab');
    assert(await tab.evaluate(() => document.activeElement.id === 'btn-confirm-close'), 'Confirmation traps focus');
    await tab.click('#btn-confirm-cancel');
    assert(!switches.length, 'No switch on cancel');
    await tab.locator('.profile-actions [data-quota-focus^="switch:"]').first().click();
    await tab.click('#btn-confirm-ok');
    await tab.waitForSelector('#modal-confirm', {state:'hidden'});
    assert(switches.length === 1 && switches[0] === '/api/profiles/other/switch','Confirmed switch');
    await tab.locator('[data-quota-focus="profile:demo"]').click();
    await tab.waitForSelector('#overview-banner.banner-info');
    assert(checks[0].profile_id === 'demo' && checks[0].provider === 'codex','Profile check');
    await tab.fill('#account-search','Engineering');
    assert(await tab.locator('.profile-row').count() === 1,'Filtered rows');
    await tab.click('#btn-clear-account-search');
    await nav('stats');
    await tab.waitForSelector('.stats-hbar-row');
    async function checkNumbers() {
      await tab.waitForSelector('.stats-hbar-row');
      const text = await tab.innerText('#stats-content');
      for (const value of ['56,721,668','58,090,528','$1,234.56']) assert(text.includes(value), value);
      assert.deepEqual(await tab.locator('.stats-bar-value').allTextContents(), ['1.00M','1.23B']);
      const bar = tab.locator('.stats-bar-col').last();
      assert((await bar.getAttribute('title')).includes('1,234,560,000'));
      assert.equal(await bar.getAttribute('aria-label'), await bar.getAttribute('title'));
    }
    await checkNumbers();
    await scenes(tab,'statistics');
    await nav('settings');
    await fit('#device-admin');
    assert((await tab.innerText('#settings-sections')).includes('unused weekly quota') && await tab.locator('#settings-sections input[type=number]').evaluateAll(all => ['40','24'].every(v => all.some(i => i.value === v))), 'weekly reminder settings');
    await scenes(tab,'settings');
    await tab.selectOption('#web-language','vi');
    await tab.waitForSelector('html[lang=vi]');
    await nav('stats');
    await checkNumbers();
    await nav('quota');
    await fit('#page-quota .page-body');
    await tab.click('[data-quota-focus="details:demo"]');
    await tab.waitForSelector('.quota-trend span');
    assert.deepEqual(await tab.locator('#detail-limits .quota-label').allTextContents(), ['5 giờ','Tuần']);
    assert(await tab.locator('.quota-trend').first().locator('span').count() === 2 && await tab.locator('.quota-trend').count() === 2, 'Missing real quota history');
    await tab.keyboard.press('Escape');
    await tab.waitForSelector('#quick-sessions a');
    assert((await tab.innerText('#quick-sessions')).includes('cargo test'), 'live activity summary');
    await tab.click('.pool-preview summary');
    await tab.click('[data-pool=health-codex] summary');
    assert((await tab.innerText('[data-pool=health-codex]')).includes('HTTP 401'), 'Missing provider health details');
    await tab.click('[data-pool=inventory] summary');
    assert((await tab.innerText('[data-pool=inventory]')).includes('MCP: 1 · Skills: 2 · Instructions: 3'), 'Missing inventory');
    assert((await tab.innerText('.pool-preview')).includes('Workspace <b>literal</b>'), 'Missing or unsafe pool preview');
    await fit('#page-quota .page-body');
    session.activity = 'Approval';
    await tab.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await tab.waitForSelector('#remote-toast a');
    assert((await tab.innerText('#remote-toast')).includes('phê duyệt'), 'Missing approval toast');
    await tab.goto('http://dashboard-test.invalid/#accounts');
    await fit('#page-quota .page-body');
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
    await nav('quota');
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
    for (role of ['viewer','chat','operator']) {
      await tab.goto('http://dashboard-test.invalid/?role=' + role + '#quota');
      await tab.waitForSelector('body[data-access=' + role + '] .profile-label');
      const permitted = role === 'operator';
      assert(await tab.isVisible('#btn-overview-check-all') === permitted, role + ' bulk action');
      assert(await tab.locator('.profile-actions').first().isVisible() === permitted, role + ' account actions');
      await nav('settings');
      assert(!await tab.isVisible('#device-admin') && !await tab.isVisible('#btn-settings-save'), role + ' cannot administer');
    }
    assert(errors.length === 0, errors.join('; '));
    return {mobile:320,desktop:1280,report:requests.at(-1),errors};
  } finally {
    await context.close();
  }
};
