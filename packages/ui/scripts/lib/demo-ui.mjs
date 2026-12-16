// Demo-mode UI for the phone shot scripts, which import /src/store.ts from the page and so need the
// Vite dev server (kn-81727), not dist/. With UI_URL set they use that server; without it they start
// their own on a free port, so `node scripts/<name>.mjs` runs as one command (a test command).
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { freePort } from './daemon-auth.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

/** The demo URL and a close() for the dev server this started (a no-op for UI_URL). */
export async function startDemoUi() {
  if (process.env.UI_URL) return { url: process.env.UI_URL, close: async () => {} };
  const { createServer } = await import('vite');
  const port = await freePort();
  const server = await createServer({ root, logLevel: 'warn', server: { host: '127.0.0.1', port, strictPort: true } });
  await server.listen();
  return { url: `http://127.0.0.1:${port}/?demo=1`, close: () => server.close() };
}

/** Where the screenshots go: SHOTS, else VERIFY_OUT, else <SAMBL_SCRATCH_DIR or %TEMP%>\sambl-<name>. Never docs/. */
export const shotsDir = (name) =>
  process.env.SHOTS ?? process.env.VERIFY_OUT ?? path.join(process.env.SAMBL_SCRATCH_DIR ?? os.tmpdir(), `sambl-${name}`);

/** A cold dev server pre-bundles the dependencies on the first page load: allow it more than 30 s. */
export const FIRST_LOAD_TIMEOUT = 120_000;
