// From repo root: node tests/remote_run.playwright.js [login|dashboard|chat]
const { chromium } = require('playwright');
const path = require('node:path');
const assert = require('node:assert/strict');

const labels = {};
for (const lang of ['en','vi']) {
  const catalog = require('../assets/i18n/' + lang + '.json');
  labels[lang] = Object.fromEntries(Object.entries(catalog)
    .filter(([key]) => /^(remote\.web|terminal)\./.test(key))
    .map(([key,value]) => [key.replace(/^(remote\.web|terminal)\./,''),value]));
}

async function assets(tab, origin) {
  await tab.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== origin) return route.abort();
    const file = url.pathname;
    if (file === '/labels.js') return route.fulfill({contentType:'text/javascript',body:'window.webLabels = ' + JSON.stringify(labels)});
    if (/^\/v1-IBMPlex(Sans|Mono)-(Regular|Medium|SemiBold)\.ttf$/.test(file))
      return route.fulfill({contentType:'font/ttf',path:'assets/fonts/' + file.slice(4)});
    return route.fallback();
  });
}

async function scenes(tab, page) {
  const old = tab.viewportSize();
  const original = await tab.evaluate(() => localStorage.getItem('aisw-theme'));
  const mode = await tab.evaluate(() => matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
  for (const [width,height] of [[360,800],[820,1180],[1440,900]]) {
    await tab.setViewportSize({width,height});
    for (const colorScheme of ['light','dark']) {
      await tab.emulateMedia({colorScheme});
      await tab.waitForSelector('html[data-theme=' + colorScheme + ']');
      await tab.evaluate(() => document.fonts.ready);
      assert(await tab.evaluate(() => [...document.fonts].some(face => face.status === 'loaded')), 'Local fonts');
      assert(await tab.locator('summary').evaluateAll(nodes => nodes.every(el =>
        getComputedStyle(el).listStyleType === 'none' && getComputedStyle(el,'::before').maskImage !== 'none')), 'Custom disclosure icons');
      if (page === 'quota') {
        assert.equal(await tab.locator('.reset-axis').count(),1);
        if (width >= 760) assert(await tab.evaluate(() => {
          const header = document.querySelector('.reset-axis').getBoundingClientRect();
          return getComputedStyle(document.querySelector('.axis-header')).position === 'sticky' &&
            [...document.querySelectorAll('.reset-grid')].every(el => {
              const rect = el.getBoundingClientRect();
              return rect.left === header.left && rect.width === header.width;
            });
        }), 'Weekday alignment');
        assert.equal(await tab.locator('.reset-axis').first().isVisible(),width >= 760);
        assert.equal(await tab.locator('.reset-axis').first().locator('span').count(),7);
        assert.equal(await tab.locator('.nav-label').first().isVisible(),width < 760);
      }
      const name = page + '-' + width + 'x' + height + '-' + colorScheme;
      if (process.env.REMOTE_SHOTS) await tab.screenshot({path:path.join(process.env.REMOTE_SHOTS,name + '.png'),animations:'disabled'});
      const overflow = await tab.evaluate(() => Array.from(document.querySelectorAll(
        'body,.page-body,.pane-list,.pane-session,.composer-form,.chat-controls,.session-header,dialog[open],.modal-body,.provider-group,.app-nav'))
        .filter(el => el.clientWidth && el.scrollWidth > el.clientWidth + 1).map(el => el.id || el.className));
      assert.deepEqual(overflow,[],name + ' overflow: ' + overflow);
    }
  }
  await tab.setViewportSize(old);
  await tab.emulateMedia({colorScheme:mode});
  assert.equal(await tab.evaluate(() => localStorage.getItem('aisw-theme')),original);
}

async function runFixtures(browser, filter) {
  for (const name of ['login','dashboard','chat']) {
    if (filter && filter !== name) continue;
    const run = require('./remote_' + name + '.playwright.js');
    await run(browser, assets, scenes);
    console.log(name + ': passed');
  }
}

(async () => {
  if (process.argv[2] && !['chat','dashboard','login'].includes(process.argv[2])) throw Error('Unknown fixture');
  const browser = await chromium.launch({executablePath:process.env.REMOTE_CHROMIUM,timeout:15000});
  try {
    await runFixtures(browser, process.argv[2]);
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error.message.split('Call log:')[0]); process.exitCode = 1; });
