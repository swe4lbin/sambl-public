// Auth for scripts that drive an isolated `sambld serve-http` (docs/daemon-ops.md, "Security model"):
// every route but GET /health wants the per-install token from <SAMBL_DATA_DIR>/daemon-token, and only
// listed browser origins pass (give the daemon SAMBL_ALLOWED_ORIGINS=<the origin the script serves the UI from>).
// The token is read on each call: the file appears once the daemon has started.
import { readFileSync } from 'node:fs';
import { createServer } from 'node:net';
import path from 'node:path';

/** The daemon's API token from its data dir. */
export const daemonToken = (dataDir) => readFileSync(path.join(dataDir, 'daemon-token'), 'utf8').trim();

/** `headers` plus `Authorization: Bearer <token>`. */
export const authHeaders = (dataDir, headers = {}) => ({ ...headers, authorization: `Bearer ${daemonToken(dataDir)}` });

/** A fetch that sends the daemon's token. */
export const authFetch = (dataDir) => (url, init = {}) => fetch(url, { ...init, headers: authHeaders(dataDir, init.headers) });

/** `token=<token>` for UI page URLs (`?daemon=...&${uiQuery(DATA)}`). */
export const uiQuery = (dataDir) => `token=${encodeURIComponent(daemonToken(dataDir))}`;

/** A free 127.0.0.1 port, so the UI server's origin is known before the daemon starts. */
export const freePort = () => new Promise((resolve, reject) => {
  const probe = createServer();
  probe.once('error', reject);
  probe.listen(0, '127.0.0.1', () => {
    const { port } = probe.address();
    probe.close(() => resolve(port));
  });
});
