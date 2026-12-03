// Live check of phone access setup with Tailscale (docs/remote-access.md, "Set up with
// Tailscale") on an isolated daemon (never :4499) with a FAKE Tailscale CLI: it never runs or
// changes the real Tailscale. Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-tailscale-setup-e2e.mjs
// It copies the binaries into %TEMP%/sambl-tailscale-e2e and starts its own daemon on
// SAMBL_E2E_PORT (default 4706) with SAMBL_TAILSCALE_CLI pointing at a fake (a .cmd running a
// node script that answers from a state file and logs every call). Checks:
//   - logged out: remote-tailscale lists "not-logged-in"; setup changes nothing; with no public
//     URL, pairing is refused and `sambl remote pair` prints the warning, not a link;
//   - ready, port 443 free: setup runs `serve --bg --https=443 http://<listen>`, sets the public
//     URL to https://<DNSName>, turns remote access on; pairing links use it;
//   - port 443 serves something else: setup leaves it alone (conflict, no serve call) until
//     `replace`, which turns it off first;
//   - a matching serve config is reused without a serve call;
//   - remote-check answers (not ok: the fake ts.net name does not resolve).
// Output: docs/verification/tailscale-setup/results.json.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn, spawnSync } from 'node:child_process';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/tailscale-setup');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4706);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const REMOTE_PORT = PORT + 1;
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-tailscale-e2e');
const BIN = path.join(SCRATCH, 'bin');
const STATE = path.join(SCRATCH, 'fake-state.json');
const CALLS = path.join(SCRATCH, 'fake-calls.log');
const NAME = 'desk.tail0000.ts.net';
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const stopDaemon = () => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`)) killTree(p.ProcessId); };
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
async function waitFor(label, fn, timeout = 20_000, every = 500) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try { last = await fn(); if (last) return last; } catch (error) { last = error; }
    await sleep(every);
  }
  throw new Error(`timed out waiting for ${label}${last instanceof Error ? `: ${last.message}` : ''}`);
}
async function call(params) {
  const res = await fetch(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  return res.json();
}
async function rpc(params) {
  const body = await call(params);
  if (body.error) throw new Error(JSON.stringify(body.error));
  return body.result;
}

const STATUS = {
  'logged-out': { BackendState: 'NeedsLogin', AuthURL: 'https://login.tailscale.com/a/fake', Self: { DNSName: '' }, CurrentTailnet: null, CertDomains: null },
  ready: { BackendState: 'Running', Self: { DNSName: `${NAME}.` }, CurrentTailnet: { MagicDNSSuffix: 'tail0000.ts.net', MagicDNSEnabled: true }, CertDomains: [NAME] },
};
/** Fake Tailscale state: `status` key and the serve config the fake reports. */
function fake(status, serve = {}) {
  writeFileSync(STATE, JSON.stringify({ status: STATUS[status], code: status === 'ready' ? 0 : 1, serve }));
  writeFileSync(CALLS, '');
}
const calls = () => readFileSync(CALLS, 'utf8').split('\n').filter(Boolean);
const proxyTo = (target) => ({ TCP: { 443: { HTTPS: true } }, Web: { [`${NAME}:443`]: { Handlers: { '/': { Proxy: target } } } } });

console.log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
mkdirSync(BIN, { recursive: true });
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
// The fake CLI: answers `status --json` and `serve status --json` from STATE, logs every call,
// and "applies" `serve --bg` / `serve --https=443 off` to STATE.
writeFileSync(path.join(BIN, 'fake-tailscale.mjs'), `
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs';
const args = process.argv.slice(2);
appendFileSync(${JSON.stringify(CALLS)}, args.join(' ') + '\\n');
const state = JSON.parse(readFileSync(${JSON.stringify(STATE)}, 'utf8'));
const save = () => writeFileSync(${JSON.stringify(STATE)}, JSON.stringify(state));
if (args[0] === 'status') { console.log(JSON.stringify(state.status)); process.exit(state.code); }
if (args[0] === 'serve' && args[1] === 'status') { console.log(JSON.stringify(state.serve)); process.exit(0); }
if (args[0] === 'serve' && args.includes('off')) { state.serve = {}; save(); process.exit(0); }
if (args[0] === 'serve' && args.includes('--bg')) {
  state.serve = { TCP: { 443: { HTTPS: true } }, Web: { ${JSON.stringify(`${NAME}:443`)}: { Handlers: { '/': { Proxy: args.at(-1) } } } } };
  save(); console.log('Available within your tailnet: https://${NAME}/'); process.exit(0);
}
console.error('fake tailscale: unexpected ' + args.join(' ')); process.exit(2);
`);
const FAKE = path.join(BIN, 'tailscale.cmd');
writeFileSync(FAKE, `@node "%~dp0fake-tailscale.mjs" %*\r\n`);
const env = { ...cleanEnv(), SAMBL_DATA_DIR: path.join(SCRATCH, 'data'), SAMBL_WORKTREE_ROOT: path.join(SCRATCH, 'wt'), SAMBL_TAILSCALE_CLI: FAKE };
const daemonLog = openSync(path.join(SCRATCH, 'daemon.log'), 'a');
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', SCRATCH, '--port', String(PORT)], { cwd: SCRATCH, env, detached: true, stdio: ['ignore', daemonLog, daemonLog], windowsHide: true }).unref();
await waitFor('daemon', async () => (await (await fetch(`${DAEMON}/snapshot`)).json()).cursor !== undefined, 30_000);
const LISTEN = `127.0.0.1:${REMOTE_PORT}`;
const TARGET = `http://${LISTEN}`;

try {
  await rpc({ kind: 'remote-set-settings', settings: { enabled: true, listen: LISTEN, public_url: '' } });

  // ------------------------------------------------------------------ logged out, no public URL
  fake('logged-out');
  const out = await rpc({ kind: 'remote-tailscale' });
  record('logged-out-detected', out.tailscale.issues.map((i) => i.code).join() === 'not-logged-in' && !out.reachable, `issues ${JSON.stringify(out.tailscale.issues.map((i) => i.code))}; ${out.summary}`);
  const notReady = await rpc({ kind: 'remote-setup-tailscale', replace: false });
  const unchanged = await rpc({ kind: 'remote-status' });
  record('logged-out-setup-changes-nothing', !notReady.set_up && unchanged.settings.public_url === '' && !calls().some((c) => c.includes('--bg')), `error ${notReady.error}; calls ${calls().join(' | ')}`);
  const refused = await call({ kind: 'remote-pair-start' });
  record('pair-refused-without-public-url', !!refused.error && /can't reach/.test(refused.error.message) && !!unchanged.pair_problem, refused.error?.message ?? 'pairing was allowed');
  const cli = spawnSync(path.join(BIN, 'sambl.exe'), ['remote', 'pair'], { env: { ...env, SAMBL_DAEMON_URL: DAEMON }, encoding: 'utf8' });
  record('cli-pair-warns', cli.status !== 0 && /can't reach/.test(cli.stderr) && !/pair=/.test(cli.stdout + cli.stderr), `exit ${cli.status}: ${cli.stderr.trim()}`);
  await rpc({ kind: 'remote-set-settings', settings: { enabled: true, listen: LISTEN, public_url: 'http://localhost:4500' } });
  record('pair-refused-on-localhost', !!(await call({ kind: 'remote-pair-start' })).error, 'public URL http://localhost:4500');

  // ------------------------------------------------------------------ ready, 443 free
  fake('ready');
  const done = await rpc({ kind: 'remote-setup-tailscale', replace: false });
  const after = await rpc({ kind: 'remote-status' });
  record('setup-serves', done.set_up && calls().includes(`serve --bg --https=443 ${TARGET}`), `calls ${calls().join(' | ')}`);
  record('setup-sets-public-url', after.settings.enabled && after.settings.public_url === `https://${NAME}` && !after.pair_problem, JSON.stringify(after.settings));
  record('setup-summary', /^Reachable from your phone on any network via https:\/\//.test(done.summary), done.summary);
  const pairing = await rpc({ kind: 'remote-pair-start' });
  record('pairing-link-uses-public-url', pairing.url.startsWith(`https://${NAME}/?pair=`), pairing.url);

  // ------------------------------------------------------------------ 443 taken by something else
  fake('ready', proxyTo('http://127.0.0.1:3000'));
  const conflict = await rpc({ kind: 'remote-setup-tailscale', replace: false });
  record('conflict-left-alone', !conflict.set_up && /127\.0\.0\.1:3000/.test(conflict.conflict ?? '') && !calls().some((c) => c.includes('--bg') || c.includes('off')), `conflict ${conflict.conflict}; calls ${calls().join(' | ')}`);
  const replaced = await rpc({ kind: 'remote-setup-tailscale', replace: true });
  const order = calls();
  record('replace-turns-off-then-serves', replaced.set_up && order.indexOf('serve --https=443 off') >= 0 && order.indexOf('serve --https=443 off') < order.indexOf(`serve --bg --https=443 ${TARGET}`), order.join(' | '));

  // ------------------------------------------------------------------ matching config reused
  fake('ready', proxyTo(TARGET));
  const reused = await rpc({ kind: 'remote-setup-tailscale', replace: false });
  record('matching-serve-reused', reused.set_up && !calls().some((c) => c.includes('--bg')), calls().join(' | '));
  const cliStatus = spawnSync(path.join(BIN, 'sambl.exe'), ['remote', 'tailscale'], { env: { ...env, SAMBL_DAEMON_URL: DAEMON }, encoding: 'utf8' });
  record('cli-tailscale-view', cliStatus.status === 0 && cliStatus.stdout.includes(`name: ${NAME}`) && /Reachable from your phone/.test(cliStatus.stdout), cliStatus.stdout.trim().split('\n').join(' / '));

  // ------------------------------------------------------------------ check
  const checked = await rpc({ kind: 'remote-check' });
  record('check-answers', typeof checked.message === 'string' && checked.url === `https://${NAME}/remote/whoami`, `${checked.ok} ${checked.message}`);
  const whoami = await fetch(`http://${LISTEN}/remote/whoami`);
  record('listener-wants-a-token', whoami.status === 401, `GET ${LISTEN}/remote/whoami without a token: ${whoami.status}`);
} catch (error) {
  record('run', false, error instanceof Error ? error.message : String(error));
} finally {
  writeFileSync(path.join(outDir, 'results.json'), `${JSON.stringify({ at: new Date().toISOString(), port: PORT, results }, null, 2)}\n`);
  stopDaemon();
  await sleep(1000);
  if (existsSync(SCRATCH)) rmSync(SCRATCH, { recursive: true, force: true });
}
const failed = results.filter((result) => !result.pass);
console.log(`${results.length - failed.length}/${results.length} checks pass`);
process.exit(failed.length ? 1 : 0);
