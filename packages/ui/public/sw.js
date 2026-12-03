// Sambl's service worker: the app shell only. API responses (snapshot,
// stream, commands, pairing) are never cached: they always go to the daemon,
// so a phone offline sees the shell and its "offline" state, never stale data.
const SHELL = 'sambl-shell-v2';
// This phone's "has the Sambl app" choice (src/app-links.ts), kept across worker restarts.
const PREFS = 'sambl-prefs';
const APP_LINKS = '/__sambl/app-links';
const SHELL_FILES = ['/', '/manifest.webmanifest', '/icons/icon-192.png', '/icons/icon-512.png', '/icons/maskable-512.png', '/icons/apple-touch-icon.png'];
const API = /^\/(snapshot|stream|cmd|pair|shutdown|remote)(\/|$)/;
const SHELL_ASSET = /(?:src|href)="(\/assets\/[^"]+)"/g;

/**
 * The shell files, and the build's entry script and styles that index.html
 * names: the first visit loads them before this worker controls the page,
 * so without this the cached shell could not start offline.
 */
async function cacheShell() {
  const cache = await caches.open(SHELL);
  await cache.addAll(SHELL_FILES);
  const page = await cache.match('/');
  const html = page ? await page.text() : '';
  const assets = [...new Set([...html.matchAll(SHELL_ASSET)].map((match) => match[1]))];
  await cache.addAll(assets);
}

self.addEventListener('install', (event) => {
  event.waitUntil(cacheShell().then(() => self.skipWaiting()));
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((key) => key !== SHELL && key !== PREFS).map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

// The page's build assets it loaded before this worker controlled it (src/pwa.ts).
self.addEventListener('message', (event) => {
  const data = event.data;
  if (data && data.type === 'sambl-app-links') {
    event.waitUntil(saveAppLinks(data));
    return;
  }
  if (!data || data.type !== 'cache-assets' || !Array.isArray(data.urls)) return;
  const urls = data.urls.filter((url) => typeof url === 'string' && /^\/assets\/[\w.-]+$/.test(url));
  event.waitUntil(cacheMissing(urls));
});

async function cacheMissing(urls) {
  const cache = await caches.open(SHELL);
  for (const url of urls) {
    if (await cache.match(url)) continue;
    try {
      const response = await fetch(url);
      if (response.ok) await cache.put(url, response);
    } catch {
      // Offline or gone (a newer build): the next load through this worker caches it.
    }
  }
}

// A link that hangs instead of failing (the computer asleep behind Tailscale,
// a captive Wi-Fi) must not leave the launch blank until the browser gives up.
const NAVIGATE_TIMEOUT_MS = 2000;

/** The network's page if it answers in time, else the cached shell; the network anyway when none is cached. */
async function navigate(network) {
  let timer;
  const late = new Promise((resolve) => { timer = setTimeout(() => resolve('late'), NAVIGATE_TIMEOUT_MS); });
  const first = await Promise.race([network.catch(() => 'failed'), late]);
  clearTimeout(timer);
  if (first !== 'late' && first !== 'failed') return first;
  const cached = await caches.match('/');
  if (cached) return cached;
  return first === 'failed' ? Response.error() : network.catch(() => Response.error());
}

self.addEventListener('fetch', (event) => {
  const request = event.request;
  const url = new URL(request.url);
  if (request.method !== 'GET' || url.origin !== self.location.origin || API.test(url.pathname)) return;
  // Pages: the network first (a pairing link, a new build), the cached shell
  // offline or when the network has not answered in NAVIGATE_TIMEOUT_MS.
  if (request.mode === 'navigate') {
    let saved = Promise.resolve();
    const network = fetch(request).then((response) => {
      if (response.ok) {
        const copy = response.clone();
        saved = caches.open(SHELL).then((cache) => cache.put('/', copy));
      }
      return response;
    });
    event.respondWith(navigate(network));
    // A late answer still refreshes the cached shell for the next launch.
    event.waitUntil(network.then(() => saved, () => undefined).catch(() => undefined));
    return;
  }
  // Hashed build assets never change: the cache first, filled as they load.
  if (url.pathname.startsWith('/assets/') || SHELL_FILES.includes(url.pathname)) {
    event.respondWith(
      caches.match(request).then((cached) => cached || fetch(request).then((response) => {
        if (response.ok) {
          const copy = response.clone();
          caches.open(SHELL).then((cache) => cache.put(request, copy));
        }
        return response;
      })),
    );
  }
});

// Phone push (docs/remote-access.md): the daemon sends a title, who asks,
// brief ids and the deep link /brief/<id>, never a brief's body. `close`
// drops a plan's notification once none of its briefs is open.
self.addEventListener('push', (event) => {
  let data = null;
  try {
    data = event.data ? event.data.json() : null;
  } catch {
    data = null;
  }
  if (!data || typeof data.tag !== 'string') return;
  event.waitUntil(handlePush(data));
});

async function handlePush(data) {
  if (data.kind === 'close') {
    const shown = await self.registration.getNotifications({ tag: data.tag });
    shown.forEach((notification) => notification.close());
    return;
  }
  // The app in front already shows it (the daemon holds pushes back then too).
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  if (!data.silent && windows.some((client) => client.visibilityState === 'visible')) return;
  await self.registration.showNotification(data.title || 'Sambl', {
    tag: data.tag,
    body: data.body || '',
    renotify: !!data.renotify,
    silent: !!data.silent,
    icon: '/icons/icon-192.png',
    badge: '/icons/icon-192.png',
    data: { url: data.url || '/', briefIds: Array.isArray(data.brief_ids) ? data.brief_ids : [] },
    actions: Array.isArray(data.actions) ? data.actions.map((a) => ({ action: a.action, title: a.title })) : [],
  });
}

// A tap opens the brief; an answer button (Android) answers it over the
// device's own authenticated API, else opens the brief too.
self.addEventListener('notificationclick', (event) => {
  const notification = event.notification;
  const data = notification.data || {};
  notification.close();
  event.waitUntil(handleClick(event.action, data));
});

async function handleClick(action, data) {
  const url = typeof data.url === 'string' && data.url.startsWith('/') ? data.url : '/';
  const briefIds = Array.isArray(data.briefIds) ? data.briefIds : [];
  if (action && briefIds.length === 1 && await answerFromNotification(briefIds[0], action)) return;
  if (await openInIosApp(url)) return;
  await openApp(url);
}

/** Only this origin and a daemon-made device id go into the app link. */
async function saveAppLinks(data) {
  const prefs = {
    on: data.on === true,
    webDevice: typeof data.webDevice === 'string' && /^[\w.-]{1,80}$/.test(data.webDevice) ? data.webDevice : null,
  };
  const cache = await caches.open(PREFS);
  await cache.put(APP_LINKS, new Response(JSON.stringify(prefs), { headers: { 'Content-Type': 'application/json' } }));
}

async function appLinks() {
  try {
    const cache = await caches.open(PREFS);
    const saved = await cache.match(APP_LINKS);
    return saved ? await saved.json() : null;
  } catch {
    return null;
  }
}

/**
 * With "This phone has the Sambl app" on, a brief's tap also tries the iOS app
 * (docs/mobile/notifications.md). The brief goes to any open web app window
 * first, without the tap (iOS opens the Home Screen web app itself on a Web
 * Push tap), so a refused or ignored app link still leaves it on screen. False
 * when the link was not tried or was refused: the caller opens the web app.
 */
async function openInIosApp(url) {
  const prefs = await appLinks();
  const match = /^\/brief\/([^/?#]+)$/.exec(url);
  if (!prefs || !prefs.on || !match) return false;
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  windows.filter((client) => new URL(client.url).origin === self.location.origin)
    .forEach((client) => client.postMessage({ type: 'sambl-open', url }));
  const query = new URLSearchParams({ origin: self.location.origin });
  if (prefs.webDevice) query.set('web_device', prefs.webDevice);
  try {
    await self.clients.openWindow(`sambl://brief/${match[1]}?${query.toString()}`);
    return true;
  } catch {
    return false;
  }
}

/** `choice:<option id>` or `action:<action id>` as a brief answer. */
function answerOf(action) {
  if (action.startsWith('choice:')) return { choice: action.slice('choice:'.length) };
  if (action.startsWith('action:')) return { action: action.slice('action:'.length) };
  return null;
}

async function answerFromNotification(briefId, action) {
  const answer = answerOf(action);
  if (!answer) return false;
  try {
    const response = await fetch('/cmd', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: Date.now(), method: 'cmd', params: { kind: 'brief-answer', brief_id: briefId, answer } }),
    });
    if (!response.ok) return false;
    const body = await response.json().catch(() => null);
    return !!body && !body.error;
  } catch {
    return false;
  }
}

/** Focus an open app and hand it the link (no reload), else open one on it. */
async function openApp(url) {
  const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
  const client = windows.find((candidate) => new URL(candidate.url).origin === self.location.origin);
  if (client) {
    client.postMessage({ type: 'sambl-open', url });
    await client.focus();
    return;
  }
  await self.clients.openWindow(url);
}
