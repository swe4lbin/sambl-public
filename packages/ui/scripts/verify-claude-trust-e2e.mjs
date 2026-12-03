// Live check that the daemon answers Claude Code's folder trust prompt (docs/c4.md, "Claude Code
// folder trust") against the real Claude Code on an isolated daemon (never :4499). Run after
// `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-claude-trust-e2e.mjs
// It copies the binaries into %TEMP%/sambl-claude-trust-e2e and starts its own daemon on
// SAMBL_E2E_PORT (default 4703) with the user's own Claude login. Each run uses new folders, so
// Claude has never seen them and asks. Checks:
//   - accept: a Claude pane in a fresh plan workspace shows the prompt; the daemon picks "Yes, I
//     trust this folder" and Enter, journals ClaudeTrustAccepted (Pane.trust_accepted), logs it,
//     and Claude reaches its input prompt with no attention item;
//   - off: with the workspace's auto-accept off, a pane in another fresh workspace keeps the
//     prompt, gets the "Claude Code is asking to trust <folder>" item and no accept; the item
//     clears when the pane's agent is killed.
// Output: docs/verification/claude-trust/results.json and *-screen.txt.
// Claude keeps trust entries for the scratch paths in ~/.claude.json (see sessions N4); the script
// deletes its scratch folder and its transcript folders in ~/.claude/projects.
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { copyFileSync, existsSync, mkdirSync, openSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/claude-trust');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4703);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-claude-trust-e2e');
const BIN = path.join(SCRATCH, 'bin');
const DATA = path.join(SCRATCH, 'data');
const STAMP = Date.now().toString(36);
const ACCEPT_ROOT = path.join(SCRATCH, `accept-${STAMP}`);
const OFF_ROOT = path.join(SCRATCH, `off-${STAMP}`);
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
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  if (body.error) throw new Error(JSON.stringify(body.error));
  return body.result;
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
const tailOf = async (agentId) => String((await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: 32_768 })).tail ?? '');
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');
const screenOf = async (agentId) => clean(await tailOf(agentId)).replace(/[^\S\n]+\n/g, '\n');
const PROMPT = /trust this folder/i;
const READY = /for shortcuts|shift\+tab/i;
const paneOf = async (paneId) => (await snap()).panes.find((pane) => pane.id === paneId);
const trustItems = async () => (await snap()).attention.filter((item) => item.kind === 'claude-trust');

/** A plan whose root is a new folder, and a real Claude pane in it. */
async function claudePane(folder, paneId) {
  mkdirSync(folder, { recursive: true });
  writeFileSync(path.join(folder, 'README.md'), 'claude trust e2e\n');
  await rpc({ kind: 'run-create', name: path.basename(folder), root: folder, base_branches: [] });
  const key = (p) => p.replace(/\\/g, '/').replace(/\/$/, '').toLowerCase();
  const run = (await snap()).runs.find((candidate) => key(candidate.root) === key(folder));
  return { run, spawn: () => rpc({ kind: 'agent-spawn', run_id: run.id, pane_id: paneId, profile: { name: 'claude', binary: 'claude', args: [], profile: '', native_session: null } }) };
}

console.log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
mkdirSync(BIN, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: path.join(SCRATCH, 'wt') };
const logFile = path.join(SCRATCH, 'daemon.log');
const daemonLog = openSync(logFile, 'a');
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', SCRATCH, '--port', String(PORT)], { cwd: SCRATCH, env, detached: true, stdio: ['ignore', daemonLog, daemonLog], windowsHide: true }).unref();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

try {
  // ---------------------------------------------------------------- accept in a workspace folder
  const accept = await claudePane(ACCEPT_ROOT, 'pane-trust-accept');
  await accept.spawn();
  const agent = await waitFor('claude agent', async () => (await snap()).agents.find((a) => a.pane_id === 'pane-trust-accept'), 30_000);
  const first = await waitFor('claude started', async () => { const t = await screenOf(agent.id); return PROMPT.test(t) || READY.test(t) ? t : false; }, 90_000, 1000);
  writeFileSync(path.join(outDir, 'accept-first-screen.txt'), first);
  record('prompt-shown', PROMPT.test(first), PROMPT.test(first) ? 'Claude asked to trust the new workspace folder' : 'no prompt: Claude already trusted this path (use a new scratch path)');
  const accepted = await waitFor('trust accepted', async () => (await paneOf('pane-trust-accept'))?.trust_accepted, 60_000).catch(() => null);
  record('accepted-journaled', !!accepted, `Pane.trust_accepted = ${JSON.stringify(accepted)}`);
  const ready = await waitFor('claude ready', async () => { const t = (await screenOf(agent.id)).split(PROMPT).pop(); return READY.test(t) ? t : false; }, 60_000, 1000).catch(() => null);
  const after = await screenOf(agent.id);
  writeFileSync(path.join(outDir, 'accept-after-screen.txt'), after);
  record('claude-ready', !!ready, 'Claude showed its input prompt after the prompt was answered');
  record('folder-in-scope', !!accepted && path.resolve(accepted.folder).toLowerCase().startsWith(ACCEPT_ROOT.toLowerCase()), `accepted folder ${accepted?.folder}`);
  record('no-attention', (await trustItems()).length === 0, 'no claude-trust attention item');
  const logged = existsSync(logFile) && /accepted Claude Code's folder trust prompt/.test(readFileSync(logFile, 'utf8'));
  record('logged', logged, 'daemon log has "accepted Claude Code\'s folder trust prompt"');

  // ---------------------------------------------------------------- auto-accept off for a workspace
  const off = await claudePane(OFF_ROOT, 'pane-trust-off');
  const workspaceId = `root:${OFF_ROOT.replace(/\\/g, '/').replace(/\/$/, '').toLowerCase()}`;
  await rpc({ kind: 'workspace-set-claude-trust', workspace_id: workspaceId, auto_accept: false });
  await off.spawn();
  const offAgent = await waitFor('claude agent (off)', async () => (await snap()).agents.find((a) => a.pane_id === 'pane-trust-off'), 30_000);
  const item = await waitFor('attention item', async () => (await trustItems()).find((i) => i.id === 'claude-trust-pane-trust-off'), 90_000).catch(() => null);
  record('off-attention', !!item && /^Claude Code is asking to trust /.test(item.label), `attention item: ${JSON.stringify(item?.label)}`);
  await sleep(10_000);
  const offScreen = await screenOf(offAgent.id);
  writeFileSync(path.join(outDir, 'off-screen.txt'), offScreen);
  record('off-no-keys', PROMPT.test(offScreen.split('Accessing workspace').pop() ?? '') && !(await paneOf('pane-trust-off'))?.trust_accepted, 'the prompt is still up 10 s later and nothing was accepted');
  await rpc({ kind: 'agent-kill', agent_id: offAgent.id });
  const cleared = await waitFor('item cleared', async () => !(await trustItems()).some((i) => i.id === 'claude-trust-pane-trust-off'), 15_000).catch(() => false);
  record('off-attention-clears', cleared, 'the item cleared when the pane\'s agent ended');
} catch (error) {
  record('run', false, error instanceof Error ? error.message : String(error));
} finally {
  writeFileSync(path.join(outDir, 'results.json'), `${JSON.stringify({ at: new Date().toISOString(), port: PORT, results }, null, 2)}\n`);
  for (const agent of (await snap().catch(() => ({ agents: [] }))).agents) await rpc({ kind: 'agent-kill', agent_id: agent.id }).catch(() => {});
  stopDaemon();
  await sleep(1000);
  rmSync(SCRATCH, { recursive: true, force: true });
  const projects = path.join(os.homedir(), '.claude', 'projects');
  if (existsSync(projects)) {
    for (const name of readdirSync(projects)) if (name.includes('sambl-claude-trust-e2e')) rmSync(path.join(projects, name), { recursive: true, force: true });
  }
}
const failed = results.filter((result) => !result.pass);
console.log(`${results.length - failed.length}/${results.length} checks pass`);
process.exit(failed.length ? 1 : 0);
