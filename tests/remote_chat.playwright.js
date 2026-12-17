// Run from repo root with Playwright MCP browser_run_code_unsafe, filename: tests/remote_chat.playwright.js.
async page => {
  const context = await page.context().browser().newContext({
    viewport: {width: 390, height: 840}, serviceWorkers: 'block',
  });
  const tab = await context.newPage();
  tab.setDefaultTimeout(5000);
  const check = (condition, message) => { if (!condition) throw new Error(message); };
  const errors = [], posts = [];
  tab.on('pageerror', e => errors.push(e.message));
  const id = '00000000-0000-4000-8000-000000000001';
  const capabilities = {model:true, effort:['low','high'], permissions:['read-only','workspace-write'],
    plan:true, attachments:true, commands:['status','compact']};
  const run = {run_id:id, tool:'codex', state:'running', output:'Live text', can_steer:true,
    approval:{request_id:'req', title:'Run command', detail:'cargo test', allow_session:true}};
  const rows = [{tool:'codex', id:'fixture', title:'Review changes', project_dir:'D:\\Project', status:'Running', owned_run:run}];
  const transcript = {etag:'a', blocks:[
    {type:'assistant', text:"\x60\x60\x60js\nconst x = '<b>';\n\x60\x60\x60"},
    {type:'tools',items:[{name:'Edit',input:'*** Update File: example.js\n-a\n+b',result:'done'}]},
  ]};
  const origin = 'http://127.0.0.1:49099';
  await tab.route('**/*', async route => {
    const request = route.request();
    const {pathname:path, origin:host} = new URL(request.url());
    if (host !== origin) return route.abort();
    if (request.method() === 'POST') {
      posts.push({path, body:request.postDataJSON()});
      if (path.endsWith('/approve')) run.approval = null;
      return route.fulfill({json:{run_id:id,accepted:true}});
    }
    if (path.endsWith('/stream')) return route.fulfill({contentType:'text/event-stream', body:'retry: 30000\n\n'});
    if (path.startsWith('/api/')) {
      const fixtures = {
        '/api/status':{capabilities:{codex:capabilities, claude:capabilities}},
        '/api/sessions':rows, '/api/sessions/codex/fixture/transcript':transcript,
        '/api/pty':[{pty_id:id,session:{tool:'codex',resume_id:'fixture'}}], '/api/folders':{folders:[],recent:[]},
        '/api/runs':{saved:true,runs:run.session_id ? [] : [run]}, ['/api/runs/'+id]:run,
      };
      return route.fulfill({json:fixtures[path] || {}});
    }
    if (path !== '/' && !/^\/[a-z0-9.-]+\.(js|html|css|webmanifest|svg)$/.test(path)) return route.abort();
    return route.fulfill({path:'src/remote/web' + (path === '/' ? '/index.html' : path)});
  });
  try {
    await tab.goto(origin + '/#sessions');
    await tab.click('.chat-row .chat-pin');
    await tab.selectOption('#session-order','grouped');
    await tab.click('.project-heading .chat-pin');
    await tab.waitForSelector('.chat-pin[aria-pressed=true]');
    await tab.click('.session-card');
    await tab.waitForSelector('#run-approval');
    await tab.click('.tools-summary-btn');
    await tab.click('.tool-item-btn');
    check(await tab.locator('.code-remove').count() === 1 && await tab.locator('.chat-copy').count() === 4, 'diff and copy');
    check(!await tab.locator('.md-pre b').count(), 'unsafe code HTML');
    check(await tab.innerText('#stream-response') === 'Live text', 'stream output');
    await tab.click('#run-approval .btn-primary');
    await tab.fill('#prompt-input','draft');
    await tab.reload();
    await tab.waitForSelector('#btn-steer');
    check(await tab.inputValue('#prompt-input') === 'draft', 'restore session draft');
    await tab.click('#btn-steer');
    await tab.waitForFunction(() => !document.querySelector('#prompt-input').value);
    check(posts.some(x => x.path.endsWith('/approve') && x.body.decision === 'allow' && x.body.request_id === 'req'), 'approval');
    check(posts.some(x => x.path.endsWith('/steer') && x.body.text === 'draft'), 'steering');
    await tab.fill('#prompt-input','/mo');
    await tab.click('.chat-commands button');
    await tab.fill('.chat-model','test-model');
    await tab.selectOption('.chat-effort','high');
    await tab.selectOption('.chat-permission','read-only');
    await tab.setInputFiles('#chat-options input[type=file]',{name:'test.md',mimeType:'text/markdown',buffer:Buffer.from('hello')});
    await tab.fill('#prompt-input','follow up');
    await tab.click('#btn-send');
    await tab.waitForFunction(() => !document.querySelector('#prompt-input').value);
    const sent = posts.find(x => x.path.endsWith('/prompt')).body;
    check(sent.model === 'test-model' && sent.effort === 'high' && sent.permission === 'read-only' &&
      sent.attachments[0].data === 'aGVsbG8=', 'provider controls');
    for (const width of [320,390,768,920,1366]) {
      await tab.setViewportSize({width,height:840});
      check(await tab.evaluate(() => ['.composer-form','.chat-controls','.session-header','body'].every(selector => {
        const el = document.querySelector(selector);
        return el.scrollWidth <= el.clientWidth + 1;
      })), 'layout overflow at ' + width);
    }

    await tab.click('#btn-new-session');
    await tab.click('[data-tool=codex]');
    await tab.fill('#new-cwd','D:\\Project');
    await tab.fill('#new-prompt','new task');
    await tab.click('#new-options .chat-plan');
    await tab.click('#btn-new-start');
    await tab.waitForURL('**/#run/'+id);
    await tab.waitForSelector('#new-steer');
    run.approval = {request_id:'question', title:'Choose', questions:[{id:'target',question:'Which?',options:['One','Two']}]};
    await tab.reload();
    await tab.selectOption('#new-approval select','Two');
    await tab.click('#new-approval .btn-primary');
    await tab.waitForSelector('#new-steer');
    check(posts.some(x => x.body.request_id === 'question' && x.body.answers.target === 'Two'), 'interactive question');
    run.state = 'done';
    run.output = 'Recovered result';
    await tab.waitForSelector('#new-error');
    check(await tab.innerText('#new-run-output') === run.output, 'unlinked result stays visible');
    await tab.reload();
    await tab.waitForSelector('#new-error');
    check(await tab.innerText('#new-run-output') === run.output, 'unlinked result survives reload');
    run.session_id = 'fixture';
    await tab.reload();
    await tab.waitForURL('**/#session/codex/fixture');
    const starts = posts.filter(x => x.path === '/api/sessions/new');
    check(starts.length === 1 && starts[0].body.plan === true, 'recovery must not replay the prompt');

    // Supply the PTY stream locally. No real terminal or child process is started.
    await tab.addInitScript(() => {
      window.EventSource = class extends EventTarget {
        constructor() {
          super();
          setTimeout(() => {
            this.onopen();
            this.onmessage({data:btoa('Ready for input')});
          }, 0);
        }
        close() {}
      };
    });
    await tab.setViewportSize({width:390,height:805});
    await tab.goto(origin + '/terminal.html#id=' + id);
    await tab.waitForFunction(() => document.querySelector('.xterm-rows')?.innerText.includes('Ready for input'));
    check((await tab.getAttribute('.terminal-toolbar a','href')).endsWith('#session/codex/fixture'), 'return to chat');
    await tab.click('[data-key=Ctrl]');
    await tab.keyboard.press('c');
    await tab.click('[data-key=Alt]');
    await tab.keyboard.press('x');
    const flushed = tab.waitForResponse(res => res.url().endsWith('/input') && res.request().postDataJSON().data.endsWith('[D'));
    await tab.click('[data-key=ArrowLeft]');
    await flushed;
    const input = posts.filter(x => x.path.endsWith('/input')).map(x => x.body.data).join('');
    check(input === '\x03\x1bx\x1b[D', 'terminal keyboard controls');
    check(!errors.length, errors.join('\n'));
    return 'Passed: chat, provider controls, 5 widths, active and unlinked run recovery, native session handoff, PTY UI';
  } finally {
    await context.close();
  }
}
