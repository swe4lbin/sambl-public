// Does an idle real Claude Code pane print new words? Stalled-worker detection counts new words of
// output as progress (docs/daemon-ops.md, "Stalled workers"), so a Claude that keeps drawing new
// tips or spinner words while it waits would never be flagged. Real Claude Code on an isolated
// daemon (never :4499), with the user's own login. Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-claude-idle-words.mjs
// It opens a Claude session in a new scratch repo (port SAMBL_E2E_PORT, default 4731), asks it to
// answer with one word, then reads the pane every 15 s for IDLE_SECONDS (default 180) and counts the
// words it has not shown before, the way the daemon does (letters only, 3+ chars, fragments of known
// words are not new). Output: docs/verification/stall/claude-idle-words.json.
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { copyFileSync, mkdirSync, openSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const outDir = path.resolve(here, process.env.VERIFY_OUT ?? '../../../docs/verification/stall');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4731);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const IDLE_SECONDS = Number(process.env.IDLE_SECONDS ?? 180);
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(here, '../../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-claude-idle-e2e');
const DATA = path.join(SCRATCH, 'data');
const BIN = path.join(SCRATCH, 'bin');
const REPO = path.join(SCRATCH, `repo-${Date.now().toString(36)}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${line}`);
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
const stopDaemon = () => { for (const p of psJson(`Get-CimInstance Win32_Process -Filter "Name='sambld.exe'" | Where-Object { $_.CommandLine -like '*--port ${PORT}*' } | Select-Object ProcessId`)) killTree(p.ProcessId); };
const cleanEnv = () => Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('SAMBL_') && !key.startsWith('CLAUDE_CODE') && key !== 'CLAUDECODE'));
async function rpc(params) {
  const res = await authFetch(DATA)(`${DAEMON}/cmd`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'cmd', params }) });
  const body = await res.json();
  if (body.error) throw new Error(JSON.stringify(body.error));
  return body.result;
}
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot`)).json();
async function waitFor(label, fn, timeout = 60_000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { const value = await fn(); if (value) return value; } catch { /* not yet */ }
    await sleep(500);
  }
  throw new Error(`timed out waiting for ${label}`);
}
const clean = (text) => text.replace(/\x1b\[(\d*)C/g, (_, n) => ' '.repeat(Number(n || 1))).replace(/\x1b\[[0-9;?]*[ -\/]*[@-~]/g, '').replace(/\x1b\][^\x07]*\x07/g, '');

// The daemon's word rules (packages/daemon/src/stall.rs, output_words / Words::learn).
const words = (text) => (clean(text).match(/\p{L}+/gu) ?? []).filter((w) => [...w].length >= 3);
const known = new Set();
const learn = (list) => {
  const fresh = [];
  for (const word of new Set(list)) {
    if (known.has(word)) continue;
    if (![...known].some((k) => k.includes(word))) fresh.push(word);
    known.add(word);
  }
  return fresh;
};

stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, REPO]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'claude idle words\n');
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=idle-e2e', '-c', 'user.email=idle-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });
const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: path.join(SCRATCH, 'wt') };
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', openSync(path.join(SCRATCH, 'daemon.log'), 'a'), 'ignore'], windowsHide: true }).unref();
const samples = [];
let result = {};
try {
  await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);
  await rpc({ kind: 'session-create', root: REPO, title: 'idle words', agent_cli: 'claude', mode: 'main' });
  const agent = await waitFor('claude agent', async () => (await snap()).agents.find((a) => a.profile.includes('claude'))?.id);
  const tail = async (after) => rpc({ kind: 'session-tail', agent_id: agent, max_bytes: 262_144, after });
  // Ready once its input box is drawn (the daemon answers the trust prompt itself).
  await waitFor('claude ready', async () => /\? for shortcuts|bypass permissions|Try "/i.test(clean((await tail()).tail)), 90_000);
  log('claude ready; asking for one word');
  await rpc({ kind: 'session-send', agent_id: agent, text: 'Reply with only the word ACKNOWLEDGED. Do not run any tool.', trace_id: 'idle-e2e', raw: false });
  await waitFor('answer', async () => /ACKNOWLEDGED/.test(clean((await tail()).tail).split('Reply with only')[1] ?? ''), 120_000);
  await sleep(10_000);
  let { cursor, tail: all } = await tail();
  learn(words(all));
  log(`answered; watching ${IDLE_SECONDS} s of idle output`);
  for (let t = 15; t <= IDLE_SECONDS; t += 15) {
    await sleep(15_000);
    const next = await tail(cursor);
    cursor = next.cursor;
    const fresh = learn(words(next.tail));
    samples.push({ at_s: t, bytes: next.tail.length, new_words: fresh });
    log(`+${t}s: ${next.tail.length} bytes, new words ${JSON.stringify(fresh)}`);
  }
  const newWords = samples.flatMap((s) => s.new_words);
  result = {
    idle_seconds: IDLE_SECONDS,
    bytes_while_idle: samples.reduce((n, s) => n + s.bytes, 0),
    new_words_while_idle: newWords,
    counts_as_progress: newWords.length > 0,
    samples,
  };
  console.log(`${newWords.length ? 'FAIL' : 'PASS'} idle-claude-brings-no-new-words: ${newWords.length} new words in ${IDLE_SECONDS} s idle (${result.bytes_while_idle} bytes of output)`);
} catch (error) {
  result.error = String(error.stack ?? error);
  console.log(`FAIL script: ${error.message}`);
} finally {
  stopDaemon();
  await sleep(1500);
  const left = psJson(`Get-CimInstance Win32_Process -Filter "Name='claude.exe'" | Where-Object { $_.CommandLine -like '*sambl-claude-idle-e2e*' -or $_.ExecutablePath -like '*sambl-claude-idle-e2e*' } | Select-Object ProcessId`);
  for (const p of left) killTree(p.ProcessId);
  mkdirSync(outDir, { recursive: true });
  writeFileSync(path.join(outDir, 'claude-idle-words.json'), `${JSON.stringify({ at: new Date().toISOString(), ...result }, null, 2)}\n`);
}
