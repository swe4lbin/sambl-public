// Live check of the pane memory cap (docs/daemon-ops.md, "Pane memory limit") on an isolated `sambld`
// process (never :4499), in serving mode. Run after `cargo build -p sambl-daemon -p sambl-cli` and
// `cargo test -p sambl-test-fakes --no-run` (for the allocating fake):
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-memory-cap-e2e.mjs
// It copies the binaries into %TEMP%/sambl-memory-cap-e2e, starts a daemon on SAMBL_E2E_PORT
// (default 4741), sets the pane cap to 256 MiB and opens a terminal pane (cmd /k) in which the
// test-fakes agent commits 512 MiB (`--alloc-mb 512`), then 64 MiB. Checks:
//   - the start log names the machine's memory and the pane cap ("sambld: memory ...");
//   - the 512 MiB allocation is refused (the fake prints REFUSED), the 64 MiB one fits;
//   - a memory-limit attention item names the process and its peak; the daemon keeps serving;
//   - the pane stays live; attention-dismiss clears the item;
//   - with the cap at 0 (no limit), the same 512 MiB allocation fits.
// About 30 s. Output: docs/verification/memory-cap/results.json (VERIFY_OUT=<dir> writes elsewhere).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '../../..');
const outDir = path.resolve(here, process.env.VERIFY_OUT ?? '../../../docs/verification/memory-cap');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4741);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.join(repoRoot, 'target', 'debug'));
const SCRATCH = path.join(process.env.TEMP ?? process.env.TMP, 'sambl-memory-cap-e2e');
const BIN = path.join(SCRATCH, 'bin');
const DATA = path.join(SCRATCH, 'data');
const WORK = path.join(SCRATCH, 'work');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const results = [];
const record = (id, pass, detail) => {
  results.push({ id, pass: !!pass, detail });
  console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`);
};

// The newest test-fakes build's agent: it supports --alloc-mb.
const fakesRoot = path.join(BIN_SRC, 'build');
const allocator = readdirSync(fakesRoot)
  .filter((dir) => dir.startsWith('sambl-test-fakes-'))
  .map((dir) => path.join(fakesRoot, dir, 'out', 'fakebin', 'omp.exe'))
  .filter((file) => existsSync(file))
  .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs)[0];
if (!allocator) throw new Error(`no test-fakes agent under ${fakesRoot}: run cargo test -p sambl-test-fakes --no-run`);

const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_')));
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const stopDaemon = () => {
  const pids = psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`);
  for (const { ProcessId } of pids) { try { execFileSync('taskkill', ['/PID', String(ProcessId), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } }
};
const rpc = async (params) => {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  return res.json();
};
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
async function waitFor(label, fn, timeout = 20_000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { const value = await fn(); if (value) return value; } catch { /* not yet */ }
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${label}`);
}
const tail = async (agent) => {
  const res = await rpc({ kind: 'session-tail', agent_id: agent, max_bytes: 65536 });
  return (res.result?.tail ?? '').replace(/\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07/g, '');
};
const setCap = async (mb) => {
  const settings = (await snap()).settings ?? {};
  const res = await rpc({ kind: 'settings-set', settings: { ...settings, memory_limit_mb: mb } });
  if (res.error) throw new Error(`settings-set: ${res.error.message}`);
};

stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true, maxRetries: 5 });
for (const dir of [BIN, DATA, WORK]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
copyFileSync(allocator, path.join(BIN, 'alloc.exe'));
const daemonLog = path.join(SCRATCH, 'daemon.log');
{
  const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: path.join(SCRATCH, 'worktrees') };
  const out = openSync(daemonLog, 'a');
  spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', WORK, '--port', String(PORT)], { cwd: WORK, env, detached: true, stdio: ['ignore', out, out], windowsHide: true }).unref();
}
try {
  await waitFor('daemon', async () => (await snap()).cursor !== undefined);
  const start = readFileSync(daemonLog, 'utf8').split('\n').find((line) => line.includes('sambld: memory')) ?? '';
  record('start-log', /ram=.*commit_limit=.*commit_free=.*pane_limit=/.test(start), start.trim());

  await setCap(256);
  const created = await rpc({ kind: 'run-create', name: 'Memory cap', root: WORK });
  if (created.error) throw new Error(`run-create: ${created.error.message}`);
  const run = (await snap()).runs.find((r) => r.title === 'Memory cap');
  const alloc = path.join(BIN, 'alloc.exe');
  const spawned = await rpc({ kind: 'agent-spawn', run_id: run.id, pane_id: 'pane-mem', profile: { name: 'terminal', binary: 'cmd.exe', args: ['/k'], profile: '' } });
  if (spawned.error) throw new Error(`agent-spawn: ${spawned.error.message}`);
  const agent = await waitFor('pane agent', async () => (await snap()).agents.find((a) => a.pane_id === 'pane-mem')?.id);
  const type = (text) => rpc({ kind: 'session-send', agent_id: agent, text, trace_id: 'memory-cap-e2e', raw: false });
  // cmd expands %errorlevel% when it reads a line, so the exit code is echoed by a line of its own.
  const allocate = async (mb, tag) => {
    await type(`"${alloc}" --alloc-mb ${mb}`);
    await sleep(1500);
    await type(`echo ${tag}=%errorlevel%`);
    return waitFor(`${tag} result`, async () => { const t = await tail(agent); return new RegExp(`${tag}=\\d+`).test(t) && t; }, 30_000).catch(() => '');
  };
  await sleep(500);
  const refused = await allocate(512, 'exit');
  record('over-cap-refused', /exit=3/.test(refused), `512 MiB under a 256 MiB cap: ${(refused.match(/exit=\d+/) ?? ['no result'])[0]} (3 = the fake saw the allocation refused)`);

  const item = await waitFor('memory-limit item', async () => (await snap()).attention.find((a) => a.kind === 'memory-limit'), 15_000).catch(() => null);
  const t0 = Date.now();
  const served = await snap();
  record('attention-item', item && /alloc\.exe/i.test(item.label ?? ''), `item ${item?.id}: "${item?.label}"`);
  record('daemon-serves', served.cursor !== undefined && Date.now() - t0 < 5_000, `GET /snapshot answered in ${Date.now() - t0} ms after the hit`);
  const message = served.messages.find((m) => m.message_type === 'memory_limit');
  record('agent-told', !!message && message.to === agent, `message ${message?.id} to ${message?.to}: ${message?.subject}`);
  record('pane-still-live', served.agents.some((a) => a.id === agent), `agent ${agent} still live`);

  const small = await allocate(64, 'small');
  record('under-cap-fits', /small=0/.test(small), `64 MiB under the same cap: ${(small.match(/small=\d+/) ?? ['no result'])[0]}`);

  if (item) {
    const dismissed = await rpc({ kind: 'attention-dismiss', id: item.id });
    const gone = await waitFor('item dismissed', async () => !(await snap()).attention.some((a) => a.id === item.id), 10_000).then(() => true, () => false);
    record('dismiss', !dismissed.error && gone, `attention-dismiss ${item.id}: ${dismissed.error?.message ?? 'ok'}; gone ${gone}`);
  }

  await setCap(0);
  await sleep(500);
  const uncapped = await allocate(512, 'uncapped');
  record('zero-means-no-cap', /uncapped=0/.test(uncapped), `512 MiB with memory_limit_mb 0: ${(uncapped.match(/uncapped=\d+/) ?? ['no result'])[0]}`);
} catch (error) {
  record('script', false, `threw: ${error.stack ?? error}`);
} finally {
  stopDaemon();
  mkdirSync(outDir, { recursive: true });
  writeFileSync(path.join(outDir, 'results.json'), `${JSON.stringify({ at: new Date().toISOString(), results }, null, 2)}\n`);
  const passed = results.filter((r) => r.pass).length;
  console.log(`\n${passed}/${results.length} passed`);
  process.exitCode = passed === results.length ? 0 : 1;
}
