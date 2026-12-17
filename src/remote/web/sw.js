// Never cache authentication, prompts, reports, API calls or terminal streams.
self.addEventListener('fetch', event => {
  if (event.request.mode !== 'navigate' || event.request.method !== 'GET') return;
  event.respondWith(fetch(event.request).catch(() => new Response(
    '<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>AISwitching</title>' +
    '<style>body{font:16px system-ui;background:#0f1117;color:#eee;text-align:center;padding:20vh 1rem}a{color:#86d9fc}</style>' +
    '<h1>AISwitching</h1><p>Mất kết nối máy tính · Desktop offline</p><a href="/">Thử lại · Retry</a>',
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
