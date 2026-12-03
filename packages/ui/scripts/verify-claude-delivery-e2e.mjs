// Live check of how the daemon types into a real Claude Code pane (docs/c4.md, "Typing into agent
// panes"): nothing typed while Claude Code ends its turn, messages delivered only once their submit
// shows, never typed twice. Runs the real Claude Code on an isolated daemon (never :4499) and costs
// a few Claude turns. Run after `cargo build -p sambl-daemon -p sambl-cli`:
//   SAMBL_E2E_BIN=<dir with sambl.exe and sambld.exe> node scripts/verify-claude-delivery-e2e.mjs
// It copies the binaries into %TEMP%/sambl-claude-delivery-e2e, starts its own daemon on
// SAMBL_E2E_PORT (default 4698) with the user's own Claude login and claude_skip_permissions on
// (Claude runs `sambl brief ask` and `sleep` without a prompt), and opens a Claude session in a
// scratch repo.
//   - notice: Claude raises a brief (`sambl brief ask`), the user writes something that does not
//     answer it, and the turn ends. The "Did the user's message answer your open briefs?" notice
//     must be its own prompt in Claude's transcript, typed after the turn really ended. The brief is
//     answered within about 1 s of that turn end: the answer must arrive too, after the notice, and
//     each exactly once. Timings: Stop hook (the notice's created_at), when the daemon typed it
//     (daemon.log "queued message typed"), when Claude took it and when its turn_duration entry was
//     written (transcript): typed within the 2 s settle plus one 500 ms pump means the settle
//     decided, later means the "esc to interrupt" footer held it. Idle and busy come from the
//     transcript too (a prompt without a later turn_duration entry is a running turn): the tail is
//     the raw ConPTY stream, and a screen rendered from it keeps stale footer rows.
//   - no-duplicates: 3 messages while Claude runs `ping -n 41` (Claude Code blocks a standalone
//     `sleep 40`) (queued: queue-operation enqueue) and 2
//     while it is idle; each is taken exactly once and gets delivered_at.
//   - no-fragments: the 3 mid-turn messages are multi-line and about 500 characters, like the
//     booking reports whose reply hint reached a busy Claude Code alone ("y '...'" submitted as a
//     prompt of its own, again on every retype, 2026-10-29). Each take holds the whole text (its
//     first and last body lines and the reply hint), and no prompt in the transcript is only the
//     end of one.
//   - dialog: a message sent while the /model picker is open (kn-74534: "/model", then a lone CR;
//     closed with Esc only, never Enter or "s") is not typed meanwhile; after Esc it is delivered
//     and taken once, or ends as the input-held item. Never delivered_at without the transcript.
//   - no-typed-hold: no input-held item "its input box holds text that was not sent" while nobody
//     typed. Claude Code 2.1.283 shows a prompt suggestion (dim text, e.g. "❯ run it in the
//     background instead") in the empty box after some turns, which the daemon read as typed text
//     and held every message for (minutes in run 5) until it learnt to tell dim placeholder text
//     apart. The script turns suggestions off (CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION=false) unless
//     SAMBL_E2E_SUGGESTIONS=1; the raw tail of any such hold is saved (typed-hold-*.txt).
//   - suggestion-not-held (SAMBL_E2E_SUGGESTIONS=1 only): after a turn that ends with an offer,
//     Claude shows a suggestion in its box; a message sent then is delivered within 10 s and taken
//     once (suggestion-screen.txt: the screen, raw tail and timings).
// "Taken" counts the transcript's prompts with the message's marker: user lines with the text, a
// queued_command attachment (absorbed mid-turn), and queue-operation enqueues (a queued prompt that
// is later dequeued shows as an enqueue plus a user line: one take). Output:
// docs/verification/claude-delivery/ (results.json, transcript excerpts, screens).
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import os from 'node:os';
import { copyFileSync, existsSync, mkdirSync, openSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { execFileSync, spawn } from 'node:child_process';
import { authFetch } from './lib/daemon-auth.mjs';
import { assertIsolatedDaemonEnv, markE2eScratch } from './lib/e2e-isolation.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const outDir = path.resolve(root, process.env.VERIFY_OUT ?? '../../docs/verification/claude-delivery');
const PORT = Number(process.env.SAMBL_E2E_PORT ?? 4698);
if (PORT === 4499) throw new Error('refusing to use the :4499 daemon port');
const DAEMON = `http://127.0.0.1:${PORT}`;
const BIN_SRC = path.resolve(process.env.SAMBL_E2E_BIN ?? path.resolve(root, '../../target/debug'));
const SCRATCH = path.join(process.env.TEMP ?? os.tmpdir(), 'sambl-claude-delivery-e2e');
const BIN = path.join(SCRATCH, 'bin');
const REPO = path.join(SCRATCH, `repo-${Date.now().toString(36)}`);
const WT_ROOT = path.join(SCRATCH, 'wt');
const DATA = path.join(SCRATCH, 'data');
const DAEMON_LOG = path.join(SCRATCH, 'daemon.log');
const CLAUDE_DIR = process.env.CLAUDE_CONFIG_DIR || path.join(os.homedir(), '.claude');
const NONCE = Date.now().toString(36);
mkdirSync(outDir, { recursive: true });

const results = [];
const record = (id, pass, detail) => { results.push({ id, pass: !!pass, detail }); console.log(`${pass ? 'PASS' : 'FAIL'} ${id}: ${detail}`); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (line) => console.log(`[${new Date().toISOString().slice(11, 23)}] ${line}`);
const iso = (ms) => (Number.isFinite(ms) ? new Date(ms).toISOString().slice(11, 23) : String(ms));
const psJson = (script) => {
  const out = execFileSync('powershell', ['-NoProfile', '-Command', `${script} | ConvertTo-Json -Compress`], { encoding: 'utf8' }).trim();
  if (!out) return [];
  const value = JSON.parse(out);
  return Array.isArray(value) ? value : [value];
};
const killTree = (pid) => { try { execFileSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* gone */ } };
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
const snap = async () => (await authFetch(DATA)(`${DAEMON}/snapshot?full=1`)).json();
const rawSend = (agentId, text) => rpc({ kind: 'session-send', agent_id: agentId, text, raw: true, trace_id: 'e2e' });
const tailOf = async (agentId, bytes = 32_768) => String((await rpc({ kind: 'session-tail', agent_id: agentId, max_bytes: bytes })).tail ?? '');
// The screen the tail draws. The tail is the raw ConPTY stream, and Claude Code ends a turn by
// overwriting only part of its footer ("\x1b[23;51H← for agents\x1b[K" over "· esc to interrupt"),
// so text is matched on a screen rendered from it: cursor moves, erases and scrolling, no colors.
function render(raw) {
  let rows = 24;
  for (const m of raw.matchAll(/\x1b\[(\d+);\d+[Hf]/g)) rows = Math.max(rows, Number(m[1]));
  const grid = Array.from({ length: rows }, () => []);
  let r = 0;
  let c = 0;
  let saved = [0, 0];
  const cut = (row, at) => { grid[row].length = Math.min(grid[row].length, at); };
  const lf = () => { if (r === rows - 1) { grid.shift(); grid.push([]); } else r += 1; };
  const chars = Array.from(raw);
  for (let i = 0; i < chars.length;) {
    const ch = chars[i];
    if (ch === '\x1b') {
      const next = chars[i + 1];
      if (next === '[') {
        const m = /^\x1b\[([?>=]?)([0-9;]*)([ -/]*)([@-~])/.exec(chars.slice(i, i + 40).join(''));
        if (!m) { i += 2; continue; }
        i += Array.from(m[0]).length;
        if (m[1]) continue;
        const args = m[2].split(';').map((v) => Number(v || 0));
        const n = args[0] || 1;
        switch (m[4]) {
          case 'H': case 'f': r = Math.min(rows - 1, (args[0] || 1) - 1); c = (args[1] || 1) - 1; break;
          case 'A': r = Math.max(0, r - n); break;
          case 'B': r = Math.min(rows - 1, r + n); break;
          case 'C': c += n; break;
          case 'D': c = Math.max(0, c - n); break;
          case 'E': r = Math.min(rows - 1, r + n); c = 0; break;
          case 'F': r = Math.max(0, r - n); c = 0; break;
          case 'G': c = n - 1; break;
          case 'd': r = Math.min(rows - 1, n - 1); break;
          case 'X': for (let k = 0; k < n; k += 1) grid[r][c + k] = ' '; break;
          case 'K':
            if (!args[0]) cut(r, c);
            else if (args[0] === 1) for (let k = 0; k <= c; k += 1) grid[r][k] = ' ';
            else grid[r] = [];
            break;
          case 'J':
            if (!args[0]) { cut(r, c); for (let k = r + 1; k < rows; k += 1) grid[k] = []; }
            else if (args[0] === 1) for (let k = 0; k < r; k += 1) grid[k] = [];
            else for (let k = 0; k < rows; k += 1) grid[k] = [];
            break;
          default: break;
        }
        continue;
      }
      if (next === ']') {
        let j = i + 2;
        while (j < chars.length && chars[j] !== '\x07' && !(chars[j] === '\x1b' && chars[j + 1] === '\\')) j += 1;
        i = j + (chars[j] === '\x07' ? 1 : 2);
        continue;
      }
      if (next === '7') saved = [r, c];
      if (next === '8') [r, c] = saved;
      i += 2;
      continue;
    }
    i += 1;
    if (ch === '\r') c = 0;
    else if (ch === '\n') lf();
    else if (ch === '\b') c = Math.max(0, c - 1);
    else if (ch >= ' ') { grid[r][c] = ch; c += 1; }
  }
  return grid.map((row) => Array.from(row, (cell) => cell ?? ' ').join('').trimEnd()).join('\n');
}
const screenOf = async (agentId) => render(await tailOf(agentId, 65_536));
function sb(args) {
  try {
    return { ok: true, out: execFileSync(path.join(BIN, 'sambl.exe'), args, { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA }, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim() };
  } catch (error) {
    return { ok: false, out: `${error.stdout ?? ''}${error.stderr ?? ''}`.trim() };
  }
}
const jsonOf = (out) => JSON.parse(out.slice(out.indexOf('{')));
const agentOf = async (runId) => (await snap()).agents.find((agent) => agent.run_id === runId);
const messageById = async (id) => (await snap()).messages.find((message) => message.id === id);

// The transcript's prompts holding `marker`: user lines (text, not tool results), queued_command
// attachments and queue-operation enqueues, each with its timestamp.
function transcriptFile(cwd, sessionId) {
  return path.join(CLAUDE_DIR, 'projects', cwd.replace(/[^A-Za-z0-9]/g, '-'), `${sessionId}.jsonl`);
}
function entries(file) {
  if (!existsSync(file)) return [];
  const out = [];
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    if (!line.trim()) continue;
    try { out.push(JSON.parse(line)); } catch { /* a line still being written */ }
  }
  return out;
}
function promptTexts(entry) {
  if (entry.type === 'queue-operation' && entry.operation === 'enqueue' && typeof entry.content === 'string') return [['enqueue', entry.content]];
  if (entry.type === 'attachment' && entry.attachment?.type === 'queued_command' && typeof entry.attachment.prompt === 'string') return [['absorbed', entry.attachment.prompt]];
  if (entry.type === 'user') {
    const content = entry.message?.content;
    if (typeof content === 'string') return [['prompt', content]];
    if (Array.isArray(content)) return content.filter((block) => block.type === 'text' && typeof block.text === 'string').map((block) => ['prompt', block.text]);
  }
  return [];
}
// Whether a turn runs: the transcript's last prompt (a user line with text) has no turn_duration
// entry (written after the Stop hook) after it. The screen is no reliable sign: the tail is the raw
// ConPTY stream, and stale footer rows survive its scrolls.
function turnBusy(file) {
  let busy = false;
  for (const entry of entries(file)) {
    if (entry.type === 'system' && entry.subtype === 'turn_duration') busy = false;
    else if (entry.type === 'user' && !entry.isMeta && promptTexts(entry).length) busy = true;
  }
  return busy;
}
// When the turn that was running at `after` ended (its turn_duration entry), or null.
function turnEndAfter(file, after) {
  const end = entries(file).find((entry) => entry.type === 'system' && entry.subtype === 'turn_duration' && Date.parse(entry.timestamp) >= after);
  return end ? Date.parse(end.timestamp) : null;
}
function takes(file, marker) {
  const found = [];
  for (const entry of entries(file)) {
    for (const [how, text] of promptTexts(entry)) {
      if (text.includes(marker)) found.push({ how, at: Date.parse(entry.timestamp ?? entry.attachment?.timestamp ?? ''), text });
    }
  }
  const enqueued = found.filter((item) => item.how === 'enqueue').length;
  const taken = found.length - enqueued;
  return { count: Math.max(enqueued, taken), enqueued, taken, first: found[0]?.at ?? null, found };
}
// Claude Code 2.1.283 records a bracketed paste (how the daemon types into Claude panes) inside
// <pasted_content id="…"> tags, even a short multi-line one: the prompt's own text is inside them.
const unwrapPaste = (text) => text.replace(/<\/?pasted_content id="[^"]*">/g, '').trim();
const excerpt = (taken) => taken.found.map((item) => `${item.how}@${iso(item.at)}: ${item.text.replace(/\s+/g, ' ').slice(0, 140)}`).join(' | ');
// Daemon log lines (tracing, UTC) for message `id`: [{ at, line }].
function daemonLines(pattern) {
  if (!existsSync(DAEMON_LOG)) return [];
  return readFileSync(DAEMON_LOG, 'utf8').split('\n').map((line) => line.replace(/\x1b\[[0-9;]*m/g, ''))
    .filter((line) => pattern.test(line)).map((line) => ({ at: Date.parse(line.slice(0, 30).trim().split(/\s/)[0]), line: line.trim() }));
}

log(`scratch ${SCRATCH}, daemon ${DAEMON}, binaries from ${BIN_SRC}`);
stopDaemon();
rmSync(SCRATCH, { recursive: true, force: true });
for (const dir of [BIN, REPO, WT_ROOT]) mkdirSync(dir, { recursive: true });
markE2eScratch(SCRATCH);
for (const exe of ['sambl.exe', 'sambld.exe']) copyFileSync(path.join(BIN_SRC, exe), path.join(BIN, exe));
execFileSync('git', ['init', '-q', '-b', 'main'], { cwd: REPO });
writeFileSync(path.join(REPO, 'README.md'), 'claude delivery e2e\n');
execFileSync('git', ['add', '-A'], { cwd: REPO });
execFileSync('git', ['-c', 'user.name=delivery-e2e', '-c', 'user.email=delivery-e2e@example.invalid', 'commit', '-qm', 'init'], { cwd: REPO });
const env = { ...cleanEnv(), SAMBL_DATA_DIR: DATA, SAMBL_WORKTREE_ROOT: WT_ROOT };
if (process.env.SAMBL_E2E_SUGGESTIONS !== '1') env.CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION = 'false';
assertIsolatedDaemonEnv(env);
const daemonLog = openSync(DAEMON_LOG, 'a');
spawn(path.join(BIN, 'sambld.exe'), ['serve-http', '--project', REPO, '--port', String(PORT)], { cwd: REPO, env, detached: true, stdio: ['ignore', daemonLog, daemonLog], windowsHide: true }).unref();
await waitFor('daemon', async () => (await snap()).cursor !== undefined, 30_000);

let rid = null;
try {
  await rpc({ kind: 'settings-set', settings: { ...(await snap()).settings, claude_skip_permissions: true } });
  const created = sb(['session', 'new', '--root', REPO, '--agent', 'claude', '--title', 'Claude delivery check', '--json']);
  if (!created.ok) throw new Error(`session new: ${created.out}`);
  rid = jsonOf(created.out).id;
  const agent = await waitFor('claude agent', () => agentOf(rid), 30_000);
  const cwd = (await snap()).runs.find((run) => run.id === rid).session.cwd;
  log(`session ${rid} agent ${agent.id} in ${cwd}`);
  await waitFor('claude prompt', async () => /for shortcuts|shift\+tab|bypass permissions/i.test(await screenOf(agent.id)), 120_000, 1000);
  await sleep(2000);
  const sessionId = (await snap()).panes.find((pane) => pane.id === agent.pane_id)?.restart?.profile?.native_session?.value;
  if (!sessionId) throw new Error('the pane has no native Claude session id');
  const transcript = transcriptFile(cwd, sessionId);
  log(`transcript ${transcript}`);
  const send = (text) => {
    const sent = sb(['session', 'send', '--agent', agent.id, '--text', text]);
    if (!sent.ok) throw new Error(`session send: ${sent.out}`);
  };
  const message = async (body) => (await rpc({ kind: 'message-send', run_id: rid, from: 'e2e-user', to: agent.id, message_type: 'message', subject: '', body, stage_id: null, attempt_id: null }));
  const newMessages = async (known, filter) => (await snap()).messages.filter((m) => m.to === agent.id && !known.has(m.id) && filter(m));
  // Input-held items for text in the box nobody typed, with the raw tail when first seen.
  const typedHolds = [];
  async function noteTypedHold(state) {
    const item = state.attention.find((a) => a.kind === 'input-held' && a.agent_id === agent.id && /holds text that was not sent/.test(a.label));
    if (!item || typedHolds.some((hold) => hold.until == null)) {
      if (!item) for (const hold of typedHolds) hold.until ??= Date.now();
      return;
    }
    const n = typedHolds.length + 1;
    const raw = JSON.stringify(await tailOf(agent.id, 8192));
    writeFileSync(path.join(outDir, `typed-hold-${n}.txt`), [...(item.screen_lines ?? []), '', '--- raw tail ---', raw, ''].join('\n'));
    typedHolds.push({ n, at: Date.now(), until: null, label: item.label, box: (item.screen_lines ?? []).filter((line) => line.startsWith('❯')).join(' | ') });
    log(`input-held item for text nobody typed (typed-hold-${n}.txt): ${typedHolds.at(-1).box}`);
  }
  // Idle: no turn has run for 4 s in a row, and nothing is queued.
  async function waitIdle(label, timeout = 240_000) {
    let since = null;
    await waitFor(`${label}: Claude idle`, async () => {
      const busy = turnBusy(transcript);
      const state = await snap();
      await noteTypedHold(state);
      const queued = state.messages.some((m) => m.to === agent.id && !m.delivered_at);
      if (busy || queued) { since = null; return false; }
      since ??= Date.now();
      return Date.now() - since >= 4000;
    }, timeout, 500).catch(async (error) => {
      writeFileSync(path.join(outDir, `not-idle-${label.replace(/\W+/g, '-')}.txt`), await screenOf(agent.id));
      throw error;
    });
  }

  // --- a. answered-in-chat notice, then a brief answer right after the turn end ---
  const known = new Set((await snap()).messages.map((m) => m.id));
  const title = `E2E ${NONCE}: which banner color should the check use?`;
  send(`Run exactly this shell command with the Bash tool, then reply ASKED and stop: sambl brief ask --title '${title}' --choice red --choice blue`);
  let brief = await waitFor('Claude raised the brief', async () => (await snap()).briefs.find((b) => b.from === agent.id && b.status === 'open' && b.title.includes(NONCE)), 180_000, 1000).catch(() => null);
  let briefNote = 'raised by Claude with sambl brief ask';
  if (!brief) {
    // Fall back to the agent's own CLI identity, so the rest still runs.
    const asked = execFileSync(path.join(BIN, 'sambl.exe'), ['brief', 'ask', '--title', title, '--choice', 'red', '--choice', 'blue'],
      { env: { ...cleanEnv(), SAMBL_DAEMON_URL: DAEMON, SAMBL_DATA_DIR: DATA, SAMBL_RUN_ID: rid, SAMBL_AGENT_ID: agent.id }, encoding: 'utf8' });
    brief = await waitFor('fallback brief', async () => (await snap()).briefs.find((b) => b.from === agent.id && b.status === 'open'), 10_000);
    briefNote = `Claude did not raise it in 180 s; asked with the agent's identity from the CLI (${asked.trim()})`;
  }
  log(`brief ${brief.id} (${briefNote})`);
  await waitIdle('after the brief');
  for (const m of (await snap()).messages) known.add(m.id);

  const replySent = Date.now();
  send(`Unrelated question, not about any brief: what is 2+2? Reply with just the number. [${NONCE}-reply]`);
  // Poll fast: the notice is created at the Stop hook; answer the brief right then.
  let notice = null;
  let answeredAt = null;
  const end = Date.now() + 180_000;
  while (Date.now() < end) {
    if (!notice) {
      notice = (await newMessages(known, (m) => m.message_type === 'open-briefs'))[0] ?? null;
      if (notice) {
        const answered = sb(['brief', 'answer', brief.id, '--choice', 'blue']);
        answeredAt = Date.now();
        log(`notice ${notice.id} created ${iso(Number(notice.created_at))}; brief answered at ${iso(answeredAt)} (${answered.ok ? 'ok' : answered.out})`);
      }
    } else if (Date.now() - answeredAt > 20_000) break;
    await sleep(100);
  }
  if (!notice) throw new Error('no open-briefs notice within 180 s of the reply');
  const turnEnd = Number(notice.created_at);
  const answerMsg = await waitFor('brief-answer message', async () => (await newMessages(known, (m) => m.message_type === 'brief-answer'))[0], 20_000);
  await waitFor('notice and answer delivered', async () => (await messageById(notice.id))?.delivered_at && (await messageById(answerMsg.id))?.delivered_at, 120_000, 1000).catch(() => null);
  await waitIdle('after the notice', 240_000).catch(() => null);
  const noticeNow = await messageById(notice.id);
  const answerNow = await messageById(answerMsg.id);
  const noticeTakes = takes(transcript, `[Sambl message ${notice.id}]`);
  const answerTakes = takes(transcript, `[${brief.id}]`);
  const typedLines = daemonLines(new RegExp(`queued message typed ${notice.id}\\b`));
  const retyped = daemonLines(/typing it again|never showed as sent|submit key sent again/);
  const typedAt = typedLines[0]?.at ?? null;
  // The 2 s settle runs from the Stop hook; the pump looks every 500 ms. Typed later than that,
  // the "esc to interrupt" footer held it.
  const turnDone = turnEndAfter(transcript, turnEnd - 2000);
  const decidedBy = typedAt == null ? 'unknown (no "queued message typed" line)'
    : typedAt - turnEnd <= 2000 + 700 ? 'the 2 s settle'
      : 'the "esc to interrupt" footer (typed later than the settle and the next pump)';
  const noticePrompt = noticeTakes.found.find((item) => item.how !== 'enqueue');
  const own = noticePrompt ? unwrapPaste(noticePrompt.text).startsWith(`[Sambl message ${notice.id}]`) && !noticePrompt.text.includes(`[${brief.id}]`) : false;
  writeFileSync(path.join(outDir, 'notice-timeline.json'), JSON.stringify({ replySent, turnEnd, turnDone, answeredAt, typedAt, typedLines, retyped, notice: noticeNow, answer: answerNow, noticeTakes, answerTakes }, null, 2));
  record('notice-own-prompt', noticeTakes.count === 1 && own && noticeTakes.first > turnEnd && !!noticeNow?.delivered_at,
    `notice ${notice.id} (Stop hook ${iso(turnEnd)}): taken ${noticeTakes.count}x, own prompt ${own}, transcript ${iso(noticeTakes.first)} (+${noticeTakes.first - turnEnd} ms), delivered_at ${noticeNow?.delivered_at ?? 'none'}; ${excerpt(noticeTakes)}`);
  record('notice-timing', typedAt != null && typedAt >= turnEnd + 1900,
    `typed ${typedAt == null ? 'never logged' : `${typedAt - turnEnd} ms`} after the Stop hook, decided by ${decidedBy}; transcript turn_duration ${turnDone == null ? 'none' : `${turnDone - turnEnd} ms`} after the Stop hook`);
  record('answer-after-notice', answerTakes.count === 1 && noticeTakes.count === 1 && answerTakes.first > noticeTakes.first && !!answerNow?.delivered_at,
    `brief answered ${answeredAt - turnEnd} ms after the Stop hook; answer ${answerMsg.id} taken ${answerTakes.count}x at ${iso(answerTakes.first)} (notice at ${iso(noticeTakes.first)}), delivered_at ${answerNow?.delivered_at ?? 'none'}; ${excerpt(answerTakes)}; retype/resubmit log lines: ${retyped.length}`);

  // --- a2. a prompt suggestion in the empty box holds nothing (suggestions on only) ---
  if (env.CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION !== 'false') {
    await waitIdle('before the offer turn');
    send(`Reply with exactly this and nothing else: "Done. Should I run the tests next?" [${NONCE}-offer]`);
    await waitFor('the offer turn', () => takes(transcript, `[${NONCE}-offer]`).count > 0, 60_000, 300);
    await waitIdle('after the offer turn');
    // Nobody types here: text in the box of an idle Claude is its suggestion. Read from the raw
    // tail (this script's screen model is rough): what follows the last prompt marker up to the
    // box's lower rule, and whether it is drawn dim (SGR 2).
    const shown = await waitFor('a prompt suggestion in the box', async () => {
      const raw = await tailOf(agent.id, 8192);
      const after = raw.slice(raw.lastIndexOf('❯') + 1).split('──')[0];
      const line = after.replace(/\x1b\[[0-9;:?]*[ -/]*[@-~]/g, '').replace(/\s+/g, ' ').trim();
      const dim = /\x1b\[(?:[0-9;]*;)?2(?:;[0-9;]*)?m/.test(after);
      return line ? { at: Date.now(), screen: await screenOf(agent.id), line: `❯ ${line}${dim ? ' (dim)' : ' (not dim)'}`, raw } : null;
    }, 30_000, 500).catch(() => null);
    if (!shown) {
      writeFileSync(path.join(outDir, 'suggestion-screen.txt'), await screenOf(agent.id));
      record('suggestion-not-held', false, 'Claude showed no prompt suggestion within 30 s of the offer turn (suggestion-screen.txt)');
    } else {
      const sentAt = Date.now();
      await message(`E2E-SUGGEST (prompt suggestion in the box) ${NONCE}`);
      const sent = await waitFor('suggestion message', async () => (await snap()).messages.find((m) => m.to === agent.id && m.body.includes('E2E-SUGGEST') && m.body.includes(NONCE)), 10_000);
      const delivered = await waitFor('suggestion message delivered', async () => (await messageById(sent.id))?.delivered_at, 60_000, 200).catch(() => null);
      await waitIdle('after the suggestion message', 180_000).catch(() => null);
      const taken = takes(transcript, `[Sambl message ${sent.id}]`);
      const typed = daemonLines(new RegExp(`queued message typed ${sent.id}\\b|typed ${sent.id}\\b`))[0]?.at ?? null;
      const ms = delivered ? Number(delivered) - sentAt : null;
      writeFileSync(path.join(outDir, 'suggestion-screen.txt'), [`suggestion seen ${iso(shown.at)}: ${shown.line}`, `message ${sent.id} sent ${iso(sentAt)}, typed ${iso(typed)}, delivered ${iso(Number(delivered))}, taken ${iso(taken.first)}`, '', shown.screen, '', '--- raw tail ---', JSON.stringify(shown.raw), ''].join('\n'));
      record('suggestion-not-held', ms != null && ms < 10_000 && taken.count === 1 && typedHolds.length === 0,
        `box showed "${shown.line}"; message ${sent.id} ${typed == null ? 'typed (no log line)' : `typed ${typed - sentAt} ms`}, delivered ${ms == null ? 'never' : `${ms} ms`} after sending, taken ${taken.count}x at ${iso(taken.first)}`);
    }
  }

  // --- b. no duplicate typing: 3 messages mid-turn, 2 while idle ---
  // Multi-line and about 500 characters, like the reports whose end alone reached a busy Claude.
  const midTurnBody = (n) => `E2E-NOOP ${n} (mid-turn) ${NONCE}\n${'Report line for the fragment check; no action needed. '.repeat(7).trim()}\nLast line of report ${n} ${NONCE}.`;
  await waitIdle('before the sleep turn');
  send(`Run the Bash command "ping -n 41 127.0.0.1" in the foreground (not in the background) and wait for it to finish (about 40 s), then reply SLEPT. Messages tagged E2E-NOOP may arrive meanwhile: they need no action, just list their numbers in your final reply. [${NONCE}-sleep]`);
  await waitFor('Claude busy with the sleep', () => turnBusy(transcript) && takes(transcript, `[${NONCE}-sleep]`).count > 0, 60_000, 300);
  await sleep(6000);
  const ids = [];
  for (let n = 1; n <= 3; n += 1) {
    const sent = await message(midTurnBody(n));
    ids.push({ id: sent?.message_id ?? sent?.id ?? null, n, when: 'mid-turn', sentAt: Date.now(), busy: turnBusy(transcript) });
    await sleep(500);
  }
  await waitIdle('after the sleep turn', 300_000);
  for (let n = 4; n <= 5; n += 1) {
    const before = turnBusy(transcript);
    await message(`E2E-NOOP ${n} (idle) ${NONCE}`);
    ids.push({ id: null, n, when: before ? 'idle (screen busy)' : 'idle', sentAt: Date.now(), busy: before });
    if (n === 4) await sleep(200);
  }
  await waitFor('all five delivered', async () => {
    const all = (await snap()).messages.filter((m) => m.to === agent.id && m.body.includes('E2E-NOOP') && m.body.includes(NONCE));
    return all.length === 5 && all.every((m) => m.delivered_at);
  }, 180_000, 1000).catch(() => null);
  await waitIdle('after the idle messages', 240_000).catch(() => null);
  const five = (await snap()).messages.filter((m) => m.to === agent.id && m.body.includes('E2E-NOOP') && m.body.includes(NONCE));
  const rows = five.map((m) => {
    const n = Number(/E2E-NOOP (\d)/.exec(m.body)[1]);
    const taken = takes(transcript, `[Sambl message ${m.id}]`);
    return { n, id: m.id, when: ids.find((item) => item.n === n)?.when, delivered_at: m.delivered_at, ...taken, found: undefined, how: taken.found.map((item) => item.how).join('+') };
  }).sort((a, b) => a.n - b.n);
  writeFileSync(path.join(outDir, 'no-duplicates.json'), JSON.stringify(rows, null, 2));
  if (rows.some((row) => row.count !== 1)) {
    writeFileSync(path.join(outDir, 'no-duplicates-raw-tail.txt'), `${await screenOf(agent.id)}\n\n--- raw tail ---\n${JSON.stringify(await tailOf(agent.id, 16_384))}\n`);
  }
  record('no-duplicates', rows.length === 5 && rows.every((row) => row.count === 1 && row.delivered_at),
    rows.map((row) => `#${row.n} ${row.id} ${row.when}: ${row.count}x (${row.how || 'none'}), delivered_at ${row.delivered_at ?? 'none'}`).join('; '));
  // Whole takes of the mid-turn messages, and no prompt that is only the end of a typed message.
  // Pastes reach the transcript inside <pasted_content id="…"> tags (unwrapPaste).
  const squash = (text) => unwrapPaste(text).replace(/\s+/g, '');
  const hint = squash(`Reply: sambl message send --to "e2e-user" --body '...'`);
  const midTurn = five.filter((m) => m.body.includes('(mid-turn)'));
  const partial = midTurn.flatMap((m) => {
    const n = Number(/E2E-NOOP (\d)/.exec(m.body)[1]);
    return takes(transcript, `[Sambl message ${m.id}]`).found
      .filter((item) => !(unwrapPaste(item.text).startsWith(`[Sambl message ${m.id}]`) && item.text.includes(`E2E-NOOP ${n} (mid-turn)`) && item.text.includes(`Last line of report ${n} ${NONCE}.`) && squash(item.text).endsWith(hint)))
      .map((item) => `#${n} ${item.how}: ${item.text.replace(/\s+/g, ' ').slice(0, 120)}`);
  });
  const fragments = entries(transcript)
    .flatMap((entry) => promptTexts(entry).map(([how, text]) => ({ how, text, at: entry.timestamp ?? entry.attachment?.timestamp ?? '' })))
    .filter(({ text }) => !text.includes('[Sambl') && (squash(text).endsWith(hint) || /Report line for the fragment check|Last line of report/.test(text)))
    .map(({ how, text, at }) => `${at} ${how}: ${text.replace(/\s+/g, ' ').slice(0, 120)}`);
  record('no-fragments', midTurn.length === 3 && partial.length === 0 && fragments.length === 0,
    `${midTurn.length} multi-line mid-turn messages; partial takes: ${partial.join(' | ') || 'none'}; fragment prompts: ${fragments.join(' | ') || 'none'}`);

  // --- c. a message sent while a dialog is open ---
  await waitIdle('before the dialog');
  await rawSend(agent.id, '/model');
  await sleep(1500);
  await rawSend(agent.id, '\r');
  const dialog = await waitFor('model picker', async () => {
    const screen = await screenOf(agent.id);
    return /Esc to cancel/i.test(screen) ? screen : null;
  }, 20_000, 500).catch(() => null);
  writeFileSync(path.join(outDir, 'dialog-screen.txt'), dialog ?? await screenOf(agent.id));
  if (!dialog) {
    record('dialog', false, 'the /model picker did not open (dialog-screen.txt); nothing sent');
  } else {
    await message(`E2E-NOOP 6 (dialog) ${NONCE}`);
    const dialogMsg = await waitFor('dialog message', async () => (await snap()).messages.find((m) => m.to === agent.id && m.body.includes('E2E-NOOP 6') && m.body.includes(NONCE)), 10_000);
    await sleep(8000);
    const during = await messageById(dialogMsg.id);
    const duringTakes = takes(transcript, `[Sambl message ${dialogMsg.id}]`);
    const item = (await snap()).attention.find((a) => a.kind === 'claude-dialog' && a.agent_id === agent.id);
    log(`dialog open: delivered_at ${during?.delivered_at ?? 'none'}, taken ${duringTakes.count}x, claude-dialog item ${item ? 'yes' : 'no'}; closing with Esc`);
    await rawSend(agent.id, '\x1b');
    const closedAt = Date.now();
    const settled = await waitFor('delivered or held', async () => {
      const m = await messageById(dialogMsg.id);
      const held = (await snap()).attention.find((a) => a.kind === 'input-held' && a.agent_id === agent.id);
      return m?.delivered_at ? { delivered: m } : held && /never saw the agent take it/.test(held.label) ? { held } : null;
    }, 90_000, 500).catch(() => null);
    await waitIdle('after the dialog', 180_000).catch(() => null);
    const after = await messageById(dialogMsg.id);
    const afterTakes = takes(transcript, `[Sambl message ${dialogMsg.id}]`);
    writeFileSync(path.join(outDir, 'dialog-after-screen.txt'), await screenOf(agent.id));
    const deliveredAt = Number(after?.delivered_at ?? NaN);
    const pass = !during?.delivered_at && duringTakes.count === 0
      && (after?.delivered_at ? afterTakes.count === 1 : !!settled?.held && afterTakes.count === 0);
    record('dialog', pass,
      `while open (8 s): delivered_at ${during?.delivered_at ?? 'none'}, taken ${duringTakes.count}x, claude-dialog item ${item ? 'raised' : 'none'}; after Esc: ${settled?.delivered ? `delivered ${deliveredAt - closedAt} ms after Esc` : settled?.held ? `input-held: ${settled.held.label}` : 'neither within 90 s'}, taken ${afterTakes.count}x; ${excerpt(afterTakes)}`);
  }
  record('no-typed-hold', typedHolds.length === 0, typedHolds.length
    ? typedHolds.map((hold) => `#${hold.n} for ${hold.until ? hold.until - hold.at : 'still open'} ms, box "${hold.box}"`).join('; ')
    : `none (prompt suggestions ${env.CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION === 'false' ? 'off' : 'on'})`);
  writeFileSync(path.join(outDir, 'transcript-prompts.txt'), entries(transcript).flatMap((entry) => promptTexts(entry).map(([how, text]) => `${entry.timestamp ?? entry.attachment?.timestamp ?? ''} ${how}: ${text.replace(/\s+/g, ' ').slice(0, 300)}`)).join('\n'));
} catch (error) {
  record('run', false, error.stack ?? String(error));
} finally {
  if (rid) sb(['session', 'discard', '--session', rid]);
  stopDaemon();
  try { copyFileSync(DAEMON_LOG, path.join(outDir, 'daemon.log')); } catch { /* none */ }
  writeFileSync(path.join(outDir, 'results.json'), JSON.stringify(results, null, 2));
}
const failed = results.filter((result) => !result.pass);
console.log(`${results.length - failed.length}/${results.length} passed`);
process.exit(failed.length ? 1 : 0);
