// Only public theme tokens are kept for the disconnected page.
const cacheName = 'ai-center-theme-v3';
self.addEventListener('install', event => {
  event.waitUntil(caches.open(cacheName).then(cache => cache.add('/tokens.css')).catch(() => {}));
});
self.addEventListener('activate', event => {
  event.waitUntil(caches.keys().then(keys => Promise.all(keys
    .filter(key => key.startsWith('ai-center-theme-') && key !== cacheName)
    .map(key => caches.delete(key)))));
});

// Never cache authentication, prompts, reports, API calls or terminal streams.
self.addEventListener('fetch', event => {
  if (event.request.method === 'GET' && event.request.url === self.location.origin + '/tokens.css') {
    event.respondWith(fetch(event.request).catch(() => caches.match('/tokens.css', {cacheName})));
    return;
  }
  if (event.request.mode !== 'navigate' || event.request.method !== 'GET') return;
  event.respondWith(fetch(event.request).catch(() => new Response(
    '<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>AI Center</title>' +
    '<link rel="stylesheet" href="/tokens.css"><style>body{font:var(--section) var(--font-sans);background:var(--canvas);color:var(--text);text-align:center;padding:20vh var(--lg)}a{color:var(--active-dot);display:inline-block;min-height:var(--target)}</style>' +
    '<h1>AI Center</h1><p>Mất kết nối máy tính · Desktop offline</p><a href="/">Thử lại · Retry</a>',
    { status: 503, headers: { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' } }
  )));
});

self.addEventListener('notificationclick', event => {
  event.notification.close();
  const hash = event.notification.data?.hash;
  const target = new URL(typeof hash === 'string' && hash.startsWith('#session/') ? '/' + hash : '/#sessions', self.location.origin);
  event.waitUntil((async () => {
    const tabs = await self.clients.matchAll({type:'window', includeUncontrolled:true});
    const app = tabs.find(tab => new URL(tab.url).pathname === '/');
    if (!app) return self.clients.openWindow(target.href);
    app.postMessage({ type: 'open-session', hash: target.hash });
    return app.focus();
  })());
});
