// node tests/remote_run.playwright.js login
module.exports = async (browser, assets, scenes) => {
  const context = await browser.newContext({
    viewport: {width: 375, height: 740}, serviceWorkers: 'block',
  });
  const tab = await context.newPage();
  tab.setDefaultTimeout(4000);
  const origin = 'http://127.0.0.1:49112';
  const posts = [], errors = [];
  let template;
  tab.on('pageerror', e => errors.push(e.message));
  await tab.route('**/*', route => {
    const req = route.request();
    const url = new URL(req.url());
    if (url.origin !== origin) return route.abort();
    if (url.pathname === '/login') {
      const post = req.method() === 'POST';
      if (post) posts.push({body: req.postData(), query: url.search});
      const body = template.replaceAll('{{action}}', '/login' + url.search)
        .replace('{{visibility}}', post ? '' : 'hidden')
        .replace('{{pairing}}', String(post && req.postData().startsWith('pair=')));
      return route.fulfill({contentType:'text/html; charset=utf-8', body});
    }
    if (url.pathname === '/template') return route.fulfill({path:'src/remote/web/login.html', contentType:'text/plain; charset=utf-8'});
    if (!/^\/[a-z.]+\.(js|css|webmanifest|svg)$/.test(url.pathname)) return route.abort();
    return route.fulfill({path: 'src/remote/web' + url.pathname});
  });
  await assets(tab, origin);
  try {
    template = await (await tab.goto(origin + '/template')).text();
    await tab.goto(origin + '/login');
    if (await tab.innerText('h1') !== 'Remote access') throw Error('Expected English by default');
    await scenes(tab, 'login');
    await tab.click('[aria-controls="token"]');
    if (await tab.getAttribute('#token', 'type') !== 'text') throw Error('Show token');
    await tab.click('[aria-controls="pair-form"]');
    await scenes(tab, 'pair');
    await tab.fill('#pair', '0123 4567');
    await tab.click('#pair-form button');
    await tab.waitForSelector('#login-error');
    if (!await tab.isVisible('#pair') || await tab.evaluate(() => document.body.scrollWidth > innerWidth)) throw Error('Pair retry');
    await Promise.all([tab.waitForRequest(req => req.postData() === 'pair=76543210'), tab.goto(origin + '/login#pair=76543210')]);
    await tab.waitForSelector('#login-error');
    if (tab.url() !== origin + '/login') throw Error('Pair URL not cleaned');
    const ticket = '00000000-0000-4000-8000-000000000001';
    await tab.goto(origin + '/login?terminal#ticket=' + ticket);
    await tab.waitForSelector('#login-error');
    if (posts.length !== 3 || posts[0].body !== 'pair=01234567' || posts[1].body !== 'pair=76543210'
        || posts[2].body !== 'ticket=' + ticket || posts[2].query !== '?terminal' || errors.length) {
      throw Error('Unexpected login POSTs or script errors: ' + errors.join(', '));
    }
    return 'PASS: token toggle, PIN and retry, QR fragment, terminal ticket';
  } finally {
    await context.close();
  }
};
