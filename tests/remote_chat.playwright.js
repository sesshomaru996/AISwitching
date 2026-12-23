// node tests/remote_run.playwright.js chat
module.exports = async (browser, assets, scenes) => {
  const context = await browser.newContext({
    viewport: {width: 390, height: 840}, serviceWorkers: 'block',
  });
  const tab = await context.newPage();
  tab.setDefaultTimeout(5000);
  const check = (condition, message) => { if (!condition) throw new Error(message); };
  const errors = [], posts = [];
  let role = 'full';
  tab.on('pageerror', e => errors.push(e.message));
  const id = '00000000-0000-4000-8000-000000000001';
  const capabilities = {model:true, effort:['low','high'], permissions:['read-only','workspace-write'],
    plan:true, attachments:true, commands:['status','compact']};
  const run = {run_id:id, tool:'codex', state:'running', output:'**Live text**', can_steer:true,
    approval:{request_id:'req', title:'Run command', detail:'cargo test', allow_session:true}};
  const rows = [{tool:'codex', id:'fixture', title:'Review changes', project_dir:'D:\\Project', status:'Running', filter_status:'working', tab:'working', execution:'Live · cargo test', owned_run:run}];
  rows[0].agents = [{scoped_id:'worker', label:'Ada · Live · cargo test'}];
  const transcript = {etag:'a', blocks:[
    {type:'assistant', text:[
      "**Commit \x60abc123\x60 đã hoàn tất.**",
      "| Phương thức | Trạng thái |\n| --- | --- |\n| QR | Hoạt động |",
      "3. Mục ngoài\n   - Mục lồng\n   - [x] Hoàn tất",
      "> Một trích dẫn có ~~gạch ngang~~.",
      "Tham khảo [tài liệu][docs], [tệp cục bộ](D:/work/README.md) và chú thích[^note].\n\n[docs]: https://example.invalid/docs\n[^note]: Nội dung chú thích",
      "[Unsafe](javascript:alert%281%29) <img src=x onerror=alert(1)>\n\n![Preview](https://example.invalid/image.png)",
      "\x60\x60\x60js\nconst x = '<b>';\n\x60\x60\x60",
    ].join('\n\n')},
    {type:'system', text:'The following tools are no longer available.'},
    {type:'system', text:'<model_instructions>Fixture metadata</model_instructions>'},
    {type:'user', text:'# AGENTS.md instructions', presentation:{kind:'context'}},
    {type:'user', text:'# Files mentioned by the user: files', presentation:{kind:'prompt',message:'**Question**\n\n|a|b|\n|---|---|\n|1|2|'}},
    {type:'user', text:'<wake/>', presentation:{kind:'wake',message:'Please review'}},
    {type:'user', text:'<task-notification/>', presentation:{kind:'task',status:'completed',summary:'Tests passed'}},
    {type:'assistant', text:'Reply <oai-mem-citation>raw</oai-mem-citation>',
      citations:{body:'Reply', entries:[{source:'notes.md:1',note:'context'}], rollout_ids:['id']}},
    {type:'tools',items:[
      {name:'Edit',category:'edit',label:'example.js',input:'*** Update File: example.js\n-a\n+b',result:'done',
        time:'2026-12-01T12:00:00Z',duration_ms:400,status:'completed',call_id:'a'},
      {name:'Edit',category:'edit',label:'second.js',input:'write',result:'Permission denied',is_error:true,
        time:'2026-12-01T12:00:03Z',duration_ms:200,status:'failed',call_id:'b',parent_id:'a'},
    ]},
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
        '/api/status':{role, capabilities:{codex:capabilities, claude:capabilities}},
        '/api/sessions':request.url().includes('worker') ? [{tool:'codex', id:'worker', title:'Ada'}] : rows,
        '/api/sessions/codex/worker/transcript':{etag:'worker',blocks:[{type:'assistant',text:'Child session'}]},
        '/api/sessions/codex/fixture/transcript':transcript,
        '/api/pty':[{pty_id:id,session:{tool:'codex',resume_id:'fixture'}}], '/api/folders':{folders:[],recent:[]},
        '/api/runs':{saved:true,runs:run.session_id ? [] : [run]}, ['/api/runs/'+id]:run,
      };
      return route.fulfill({json:fixtures[path] || {}});
    }
    if (path !== '/' && !/^\/[a-z0-9.-]+\.(js|html|css|webmanifest|svg)$/.test(path)) return route.abort();
    return route.fulfill({path:'src/remote/web' + (path === '/' ? '/index.html' : path)});
  });
  await assets(tab, origin);
  try {
    await tab.goto(origin + '/#sessions');
    const statusBox = key => tab.locator('#session-status input[value="' + key + '"]');
    check(await statusBox('working').isChecked(), 'working is default');
    check((await tab.innerText('.execution-preview')).includes('cargo test'), 'live tool on session card');
    await scenes(tab,'sessions');
    for (const filter_status of ['waiting', 'completed', 'idle', 'error']) {
      rows.push({tool:'codex', id:filter_status, title:filter_status, status:'Idle', filter_status});
    }
    await tab.click('#session-status summary');
    for (const filter of ['waiting', 'completed', 'idle', 'error']) {
      await statusBox(filter).check();
      await tab.waitForFunction(key => document.querySelectorAll('.session-card').length === 1 &&
        document.querySelector('.session-card .status-dot.' + key), filter);
      check((await tab.locator('.session-card-title').allTextContents()).join() === filter, filter + ' excludes other activities');
      await statusBox(filter).uncheck();
    }
    await statusBox('waiting').check();
    const request = tab.waitForRequest(req => new URL(req.url()).searchParams.get('status') === 'waiting,error');
    await statusBox('error').check();
    await request;
    await tab.waitForFunction(() => document.querySelectorAll('.session-card').length === 2);
    check((await tab.locator('.session-card-title').allTextContents()).sort().join() === 'error,waiting', 'combined status filter');
    await statusBox('').check();
    await tab.waitForFunction(() => document.querySelectorAll('.session-card').length === 5);
    rows.length = 1;
    await statusBox('working').check();
    await tab.keyboard.press('Escape');
    await tab.waitForSelector('.execution-preview');
    await tab.click('.chat-row .chat-pin');
    await tab.selectOption('#session-order','grouped');
    await tab.click('.project-heading .chat-pin');
    await tab.waitForSelector('.chat-pin[aria-pressed=true]');
    await tab.click('.session-card');
    await tab.waitForSelector('#run-approval');
    check(await tab.locator('.tools-error-tag').count() === 1 && !await tab.locator('.tool-item-btn').count(), 'lazy group with error');
    await scenes(tab,'chat');
    await tab.click('.tools-summary-btn');
    await tab.locator('.tool-item-btn').first().click();
    check(await tab.locator('.code-remove').count() === 1 && await tab.locator('.chat-copy').count() === 8, 'diff and copy');
    check(await tab.locator('#activity-body').innerText().then(text => text.includes('400 ms')), 'inspector duration');
    await tab.click('#activity-body summary');
    await tab.locator('#activity-body details pre').filter({hasText:'call_id'}).waitFor();
    await tab.click('#activity-inspector form button');
    await tab.setViewportSize({width:360,height:800});
    await tab.focus('#session-more');
    await tab.keyboard.press('Enter');
    await tab.waitForSelector('#session-extra select:focus');
    check(await tab.isVisible('#btn-session-terminal'), 'terminal in actions');
    check(await tab.evaluate(() => ['.session-header','#session-title','#session-meta','#session-actions'].every(selector => {
      const el = document.querySelector(selector);
      const rect = el.getBoundingClientRect();
      return rect.left >= 0 && rect.right <= innerWidth && el.scrollWidth <= el.clientWidth;
    })), 'phone header and menu fit');
    await tab.keyboard.press('Escape');
    await tab.waitForSelector('#session-more:focus');
    await tab.keyboard.press('Space');
    await tab.waitForSelector('#session-extra select:focus');
    await tab.keyboard.press('Tab');
    check(await tab.isVisible('#btn-timeline:focus'), 'keyboard timeline');
    await tab.keyboard.press('ArrowDown');
    check(await tab.isVisible('#btn-session-terminal:focus'), 'keyboard terminal');
    await tab.keyboard.press('ArrowUp');
    await tab.keyboard.press('Enter');
    await tab.selectOption('#activity-mode','actual');
    check(await tab.locator('.activity-bar').count() === 2, 'untimed events remain in list only');
    await scenes(tab,'timeline');
    const firstWidth = await tab.locator('.activity-bar').first().evaluate(el => el.getBoundingClientRect().width);
    await tab.selectOption('#activity-mode','duration');
    check(await tab.locator('.activity-bar').first().evaluate(el => el.getBoundingClientRect().width) > firstWidth, 'compress idle time');
    await tab.locator('.activity-bar').first().click();
    check(!await tab.isChecked('#follow-activity') && await tab.locator('#activity-list [aria-current]').innerText().then(t => t.includes('example.js')), 'chart navigation pauses follow');
    await tab.click('#next-error');
    check(await tab.locator('#activity-list [aria-current].failed').count() === 1, 'error navigation');
    await tab.selectOption('#activity-type','failed');
    await tab.fill('#activity-search','denied');
    check(await tab.locator('#activity-list button').count() === 1, 'search folded output');
    await tab.click('#activity-list button');
    check(await tab.locator('#activity-body').innerText().then(t => t.includes('Permission denied')), 'timeline inspector');
    await tab.keyboard.press('Escape');
    await tab.fill('#activity-search','');
    await tab.selectOption('#activity-type','');
    await tab.check('#follow-activity');
    const pending = {name:'Bash',label:'cargo test',category:'verify',status:'running',call_id:'c',time:'2026-12-01T12:00:04Z'};
    transcript.blocks.push({type:'tools',items:[pending]});
    transcript.etag = 'b';
    await tab.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await tab.click('#activity-list [aria-current].running');
    Object.assign(pending,{status:'completed',duration_ms:99,result:'Test passed'});
    transcript.etag = 'c';
    await tab.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await tab.locator('#activity-body').getByText('Test passed').waitFor();
    await tab.keyboard.press('Escape');
    await tab.click('#timeline form button');
    const citation = tab.locator('.block-assistant details.prompt-details');
    check(!await citation.locator('div').isVisible(), 'collapsed memory references');
    await citation.locator('summary').click();
    check(await citation.locator('div').innerText() === 'notes.md:1 — context', 'structured memory references');
    check(await tab.locator('.prompt-body strong').innerText() === 'Question', 'prompt without agent envelope');
    check(await tab.locator('.prompt-body td').last().innerText() === '2', 'user markdown table');
    await tab.click('.task-event > summary');
    check(await tab.locator('.task-event').innerText().then(v => v.includes('Tests passed')), 'task summary');
    check(await tab.locator('.prompt-body').nth(1).innerText() === 'Please review', 'wake message');
    check(!await tab.locator('.md-pre b').count(), 'unsafe code HTML');
    check(await tab.locator('#stream-response strong').innerText() === 'Live text', 'Markdown in stream output');
    const markdown = tab.locator('#transcript-blocks .block-assistant .md-body');
    check(await markdown.locator('strong code').innerText() === 'abc123', 'code inside emphasis');
    check(await markdown.locator('tbody td').first().innerText() === 'QR', 'Markdown table');
    check(await markdown.locator('ol[start="3"] ul input:checked:disabled').count() === 1, 'nested task list');
    check(await markdown.locator('blockquote s').count() === 1, 'quoted strikethrough');
    check(await markdown.locator('a[href="https://example.invalid/docs"]').count() === 1, 'reference link');
    check(await markdown.locator('a:not([href])[title="D:/work/README.md"]').count() === 1, 'local file shown without remote navigation');
    check(!await markdown.locator('[onerror], [href^="javascript:"], img[src]').count(), 'no HTML or automatic image requests');
    const chatUrl = tab.url();
    await markdown.locator('.footnote-ref a').click();
    check(tab.url() === chatUrl && await markdown.locator('.footnote-item').getAttribute('tabindex') === '-1', 'footnote navigation');
    const system = tab.locator('.system-events');
    check(await system.count() === 1 && !await system.locator('.block-system').first().isVisible(), 'system messages grouped and collapsed');
    await system.locator('summary').click();
    check(await system.locator('.block-system').nth(1).isVisible(), 'expand system details');
    check(await tab.locator('[data-filter-tool=agy]').innerText() === 'Antigravity', 'Antigravity filter label');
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
    check(await tab.locator('[data-tool=agy]').innerText() === 'Antigravity', 'Antigravity picker label');
    await scenes(tab,'new-session');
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
    run.output = '**Recovered result**';
    await tab.waitForSelector('#new-error');
    check(await tab.locator('#new-run-output strong').innerText() === 'Recovered result', 'unlinked result stays visible as Markdown');
    await tab.reload();
    await tab.waitForSelector('#new-error');
    check(await tab.locator('#new-run-output strong').innerText() === 'Recovered result', 'unlinked result survives reload');
    run.session_id = 'fixture';
    await tab.reload();
    await tab.waitForURL('**/#session/codex/fixture');
    const starts = posts.filter(x => x.path === '/api/sessions/new');
    check(starts.length === 1 && starts[0].body.plan === true, 'recovery must not replay the prompt');

    await tab.selectOption('#session-meta select', 'worker');
    await tab.waitForURL('**/#session/codex/worker');
    await tab.getByText('Child session', {exact:true}).waitFor();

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
    check(await tab.locator('.terminal-toolbar a').evaluate(el => getComputedStyle(el).textDecorationLine) === 'none', 'terminal back button is not underlined');
    await scenes(tab,'terminal');
    await tab.click('[data-key=Ctrl]');
    await tab.keyboard.press('c');
    await tab.click('[data-key=Alt]');
    await tab.keyboard.press('x');
    const flushed = tab.waitForResponse(res => res.url().endsWith('/input') && res.request().postDataJSON().data.endsWith('[D'));
    await tab.click('[data-key=ArrowLeft]');
    await flushed;
    const input = posts.filter(x => x.path.endsWith('/input')).map(x => x.body.data).join('');
    check(input === '\x03\x1bx\x1b[D', 'terminal keyboard controls');
    role = 'viewer';
    await tab.goto(origin + '/#session/codex/fixture');
    await tab.waitForSelector('body[data-access=viewer] .block-assistant');
    await tab.click('#session-more');
    check(!await tab.isVisible('#composer-form') && !await tab.isVisible('#btn-session-terminal'), 'read-only role');
    role = 'chat';
    await tab.reload();
    await tab.waitForSelector('body[data-access=chat] #composer-form');
    await tab.click('#session-more');
    check(!await tab.isVisible('#btn-session-terminal') && await tab.isDisabled('#chat-options .chat-plan'), 'plan-only chat role');
    check(!errors.length, errors.join('\n'));
    return 'Passed: chat, provider controls, 5 widths, active and unlinked run recovery, native session handoff, PTY UI';
  } finally {
    await context.close();
  }
};
