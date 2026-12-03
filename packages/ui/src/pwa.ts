/**
 * The installable app (public/manifest.webmanifest, public/sw.js): a built
 * bundle in a browser registers the service worker, which caches the app
 * shell only. The desktop shell (Tauri) and the dev server never do.
 */
export function registerServiceWorker(): void {
  if (!import.meta.env.PROD || typeof navigator === 'undefined' || !('serviceWorker' in navigator)) return;
  if ((globalThis as { isTauri?: boolean }).isTauri || !window.isSecureContext) return;
  window.addEventListener('load', () => {
    navigator.serviceWorker.register('/sw.js', { scope: '/' }).catch(() => {
      // Without it the app still works online; it just cannot install or open offline.
    });
    // What this page loaded before the worker controlled it (lazy chunks such as mermaid) never
    // passed through its cache: hand the worker the list so the shell opens offline in full.
    navigator.serviceWorker.ready.then((registration) => {
      registration.active?.postMessage({ type: 'cache-assets', urls: loadedAssets() });
    }).catch(() => {});
  }, { once: true });
}

/** The build assets (/assets/...) this page has loaded so far, as same-origin paths. */
export function loadedAssets(): string[] {
  if (typeof performance === 'undefined' || typeof performance.getEntriesByType !== 'function') return [];
  const paths = performance.getEntriesByType('resource').map((entry) => new URL(entry.name, location.href))
    .filter((url) => url.origin === location.origin && url.pathname.startsWith('/assets/'))
    .map((url) => url.pathname);
  return [...new Set(paths)];
}
