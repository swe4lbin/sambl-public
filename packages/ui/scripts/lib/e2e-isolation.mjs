// Isolation guards for e2e scripts that start their own sambld (docs/daemon-ops.md, "Scratch").
// A test daemon must never put checkouts, plan worktrees or scratch folders into the live daemon's
// worktree root, nor share its data folder: `assertIsolatedDaemonEnv` refuses to go on otherwise.
// `markE2eScratch` writes the scratch marker, so the user's daemon removes an e2e scratch folder
// under %TEMP% once the script's process is gone and a day passed.
import path from 'node:path';
import { mkdirSync, writeFileSync } from 'node:fs';

/** The live daemon's default worktree root (`SAMBL_WORKTREE_ROOT` aside). */
export function liveWorktreeRoot() {
  return process.env.LOCALAPPDATA ? path.join(process.env.LOCALAPPDATA, 'Sambl', 'worktrees') : null;
}

/** The live daemon's data folder. */
export function liveDataDir() {
  return process.env.APPDATA ? path.join(process.env.APPDATA, 'sambl') : null;
}

const norm = (p) => path.resolve(p).replaceAll('/', '\\').replace(/\\+$/, '').toLowerCase();
/** Whether `inner` is `outer` or inside it. */
export const within = (inner, outer) => norm(inner) === norm(outer) || norm(inner).startsWith(`${norm(outer)}\\`);

/**
 * Throw unless `env` (a daemon's environment) names a worktree root and a data folder of the test's
 * own: absolute, and neither the live ones nor inside or around them. Also gives the daemon a fixed
 * free-memory reading (SAMBL_TEST_FREE_MEMORY_MB) unless `env` has one.
 */
export function assertIsolatedDaemonEnv(env) {
  const root = env.SAMBL_WORKTREE_ROOT?.trim();
  const data = env.SAMBL_DATA_DIR?.trim();
  if (!root || !path.isAbsolute(root)) {
    throw new Error('refusing to start a test daemon without its own SAMBL_WORKTREE_ROOT: its checkouts would land in the live worktree root');
  }
  if (!data || !path.isAbsolute(data)) {
    throw new Error('refusing to start a test daemon without its own SAMBL_DATA_DIR');
  }
  for (const [name, value, live] of [['SAMBL_WORKTREE_ROOT', root, liveWorktreeRoot()], ['SAMBL_DATA_DIR', data, liveDataDir()]]) {
    if (live && (within(value, live) || within(live, value))) {
      throw new Error(`refusing to start a test daemon with ${name}=${value}: that is the live daemon's ${live}`);
    }
  }
  // Fake agents use next to no memory: the machine's own free memory must not hold their dispatch
  // (memory-aware dispatch, docs/daemon-ops.md). A script that tests that wait sets its own value.
  env.SAMBL_TEST_FREE_MEMORY_MB ??= '262144';
  return env;
}

/** Create `dir` and mark it as e2e scratch owned by this process. */
export function markE2eScratch(dir) {
  mkdirSync(dir, { recursive: true });
  writeFileSync(
    path.join(dir, '.sambl-scratch'),
    `sambl-scratch 1\nowner=${path.basename(dir)}\nkind=e2e\ncreated=${Date.now()}\npid=${process.pid}\n`,
  );
  return dir;
}
