// The whole-app walk-through e2e: the three web-build e2e scripts in a row (each against its own
// isolated test daemon, never :4499), then a check that every screen of the app was shot in this run.
//
//   cargo build -p sambl-daemon -j 2
//   pnpm --dir apps/mobile web:export
//   node apps/mobile/scripts/verify-mobile-walkthrough.mjs
//
// Together they pair two homes, chat with a fake agent, answer every brief kind, open and create
// plans, type into a terminal and go offline and back (each script's header lists its scenarios).
// Shots go where each script puts them: MOBILE_SHOTS_OUT, else VERIFY_OUT, else docs/mobile/shots.
// Through a sambl check (cmd.exe), keep the shots with
//   set MOBILE_SHOTS_OUT=<abs path>\docs\mobile\shots&& node apps/mobile/scripts/verify-mobile-walkthrough.mjs
import { spawnSync } from 'node:child_process';
import { existsSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '../../..');
const outDir = path.resolve(process.env.MOBILE_SHOTS_OUT ?? process.env.VERIFY_OUT ?? path.join(repoRoot, 'docs/mobile/shots'));

const SCRIPTS = ['verify-mobile-web-e2e.mjs', 'verify-mobile-inbox-e2e.mjs', 'verify-mobile-terminal-e2e.mjs'];

// Every route under apps/mobile/app (and the states a user meets), with the shots that show it.
const SCREENS = {
  'pair (first launch, link pasted)': ['01-pair-empty', '02-pair-filled'],
  'Inbox tab (empty, live, briefs, two homes, Undo, Later)': ['03-inbox-empty', '12-inbox-live', '20-inbox-briefs', '40-inbox-two-homes', '41-inbox-undo-toast', '42-inbox-later'],
  'Chat tab': ['04-chat-empty', '16-chat-list'],
  'Plans tab': ['05-plans-empty', '32-plans-list'],
  'Agents tab (agents, checks, search, asleep)': ['06-agents-empty', '37-agents', '38-checks', '60-agents-search', '61-agent-asleep'],
  'homes sheet (two homes, rename)': ['07-homes-two', '08-home-rename'],
  'Pair again (device revoked)': ['09-pair-again'],
  'design system': ['10-design-system', '11-design-sheet'],
  'offline and reconnecting': ['13-offline', '14-reconnecting'],
  'chat/[run] (a conversation, line menu)': ['17-chat-thread', '19-chat-line-menu', '63-new-plan-chat'],
  'brief/[id] (each kind, land, release)': ['21-brief-choice', '23-approval-confirm', '24-permission', '27-credentials-desk', '29-land-preview', '30-release-preview'],
  'plan/[run]': ['18-chat-plan', '33-plan', '34-plan-accepted', '64-new-plan-screen', '65-plan-start'],
  'plan/[run]/step/[stage]': ['35-step'],
  'check/[id]': ['36-check-failed'],
  'new-plan': ['62-new-plan'],
  'pane/[id] (terminal: read only, typed, keys, burst, scrolled, zoomed)': ['50-terminal-readonly', '51-terminal-typed', '52-terminal-interrupt-confirm', '53-terminal-keys', '54-terminal-burst', '55-terminal-scrolled', '56-terminal-zoomed'],
};

const started = Date.now() - 1000;
const failed = [];
for (const script of SCRIPTS) {
  console.log(`\n==== ${script}`);
  const run = spawnSync(process.execPath, [path.join(here, script)], { cwd: repoRoot, stdio: 'inherit', env: { ...process.env, MOBILE_SHOTS_OUT: outDir } });
  if (run.status !== 0) failed.push(`${script} exited ${run.status ?? run.signal}`);
}

console.log(`\n==== screens (shots in ${outDir})`);
for (const [screen, shots] of Object.entries(SCREENS)) {
  const stale = shots.filter((name) => {
    const file = path.join(outDir, `${name}.png`);
    return !existsSync(file) || statSync(file).mtimeMs < started;
  });
  console.log(`${stale.length ? 'FAIL' : 'PASS'} ${screen}: ${shots.length - stale.length}/${shots.length} shots${stale.length ? ` (not taken: ${stale.join(', ')})` : ''}`);
  if (stale.length) failed.push(`${screen}: ${stale.join(', ')}`);
}

if (failed.length) {
  console.log(`\nwalk-through FAILED:\n  ${failed.join('\n  ')}`);
  process.exit(1);
}
console.log(`\nwalk-through passed: ${SCRIPTS.length} scripts, ${Object.keys(SCREENS).length} screens`);
