import { daemonBase, isDemo, postCmd } from './daemon';
import type { Check, CheckState } from './wire/snapshot';

export type { Check, CheckState };

/**
 * checks-model: the checks the daemon runs itself (`sambl check run`, the
 * Verify plan stage, after landing), as the plan's Checks view shows them,
 * and the commands that read and steer them.
 */

export const CHECK_STATE_LABEL: Record<CheckState, string> = {
  running: 'Running',
  pass: 'Pass',
  fail: 'Fail',
  timeout: 'Timed out',
  cancelled: 'Cancelled',
  interrupted: 'Interrupted',
};

/** Log text the view keeps of a running check. */
export const LOG_KEEP_CHARS = 64 * 1024;

/** The checks of a plan, newest first. */
export function checksOfRun(checks: readonly Check[], runId: string | null): Check[] {
  return checks.filter((check) => check.run_id === runId).reverse();
}

/** `4 s`, `2 min 5 s`, `1 h 3 min`. */
export function formatDuration(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000));
  if (secs < 60) return `${secs} s`;
  const min = Math.floor(secs / 60);
  if (min < 60) return secs % 60 ? `${min} min ${secs % 60} s` : `${min} min`;
  return min % 60 ? `${Math.floor(min / 60)} h ${min % 60} min` : `${Math.floor(min / 60)} h`;
}

/** What the check is for: "Verify plan", "After landing", "Worker check · change-only". */
export function checkTitle(check: Check, stageTitle?: string): string {
  if (check.purpose === 'final-verification') return 'Verify plan';
  if (check.purpose === 'after-landing') return 'After landing';
  const what = check.mode ? 'final checks' : check.level ?? 'commands';
  return `Worker check · ${what}${stageTitle ? ` · ${stageTitle}` : ''}`;
}

/** How long it ran, or has been running at `now`. */
export function checkElapsed(check: Check, now: number): number {
  if (check.duration_ms != null) return check.duration_ms;
  return Math.max(0, now - Number(check.started_at || 0));
}

/** The test commands (not setup, not the merge). */
export function testCommands(check: Check): string[] {
  return check.commands.filter((step) => !step.kind || step.kind === 'test').map((step) => step.command);
}

/** Whether the user may start it again from the view. */
export function canRerun(check: Check): boolean {
  return check.status !== 'running' && check.purpose !== 'attempt';
}

/** Append a log chunk, keeping the last `keep` characters from a line start. */
export function appendLog(previous: string, chunk: string, keep = LOG_KEEP_CHARS): string {
  const text = previous + chunk;
  if (text.length <= keep) return text;
  const cut = text.slice(text.length - keep);
  const line = cut.indexOf('\n');
  return line >= 0 && line < cut.length - 1 ? cut.slice(line + 1) : cut;
}

export interface CheckLogChunk {
  text: string;
  start: number;
  end: number;
  size: number;
  running: boolean;
}

/** The log from byte `after`, else its last `maxBytes` (`check-log`). */
export async function fetchCheckLog(checkId: string, after?: number, maxBytes?: number): Promise<CheckLogChunk> {
  if (isDemo()) return demoCheckLog(checkId, after);
  const result = await postCmd(daemonBase(), {
    kind: 'check-log',
    check_id: checkId,
    ...(after != null ? { after } : {}),
    ...(maxBytes != null ? { max_bytes: maxBytes } : {}),
  }) as Partial<CheckLogChunk> | undefined;
  return {
    text: result?.text ?? '',
    start: result?.start ?? 0,
    end: result?.end ?? after ?? 0,
    size: result?.size ?? 0,
    running: result?.running ?? false,
  };
}

/**
 * Whether a finished check came without its step results and log tail: the
 * recent snapshot keeps them only for the newest few per plan
 * (`Snapshot::slim_recent`); `check-status` reads the whole check.
 */
export function detailsTrimmed(check: Check): boolean {
  return check.status !== 'running' && !check.last_lines && !(check.results?.length) && check.commands.length > 0;
}

/** One whole check (`check-status`), or null when the daemon has none. */
export async function fetchCheck(checkId: string): Promise<Check | null> {
  if (isDemo()) return null;
  const result = await postCmd(daemonBase(), { kind: 'check-status', check_id: checkId }) as { check?: Check } | undefined;
  return result?.check ?? null;
}

/** Demo mode (`?demo=1`): a running check's log without a daemon. */
function demoCheckLog(checkId: string, after?: number): CheckLogChunk {
  const text = checkId === 'check-demo-4' ? '# waiting for the heavy-job slot held by check-demo-5; starts once it is free\n' : [
    '$ npm ci --prefer-offline',
    'added 912 packages in 29s',
    '$ npm test',
    '> repo-a@1.4.0 test',
    '> vitest run',
    ' RUN  v4.1.11 /srv/sambl/repo-a',
    ' ✓ src/cart/totals.test.ts (14 tests) 212ms',
    ' ✓ src/cart/discounts.test.ts (9 tests) 88ms',
    ' ❯ src/cart/checkout.test.ts 0/21',
    '',
  ].join('\n');
  const size = text.length;
  return after != null ? { text: '', start: after, end: size, size, running: true } : { text, start: 0, end: size, size, running: true };
}

export async function cancelCheck(checkId: string): Promise<void> {
  await postCmd(daemonBase(), { kind: 'check-cancel', check_id: checkId });
}

/** Run a check again; `full`: a Verify plan check keeps no earlier pass for an unchanged repo. */
export async function rerunCheck(checkId: string, full = false): Promise<void> {
  await postCmd(daemonBase(), full ? { kind: 'check-rerun', check_id: checkId, full: true } : { kind: 'check-rerun', check_id: checkId });
}

/** Test commands a Verify plan check did not run: their repos were unchanged since an earlier pass. */
export function keptPasses(check: Check): number {
  return check.commands.filter((step) => (!step.kind || step.kind === 'test') && step.unchanged_since).length;
}

export type FixTarget = 'this-plan' | 'new-plan';

/** The user's answer to a failed check after landing: where the fix stage goes. */
export async function proposeCheckFix(checkId: string, target: FixTarget): Promise<void> {
  await postCmd(daemonBase(), { kind: 'check-propose-fix', check_id: checkId, target });
}

/* ---------- Lanes: where a check runs (ChecksView, v4) ---------- */

/** A check's place: this PC, or the check host (`CheckHost::destination`) it runs or waits on. */
export function checkPlace(check: Check): string | null {
  if (check.host_wait) return check.host_wait.host;
  if (check.remote && !check.remote.fallback?.trim()) return check.remote.host;
  return null;
}

/** A `Running` check that waits for a heavy-job slot or for its check host: its commands do not run yet. */
export function isQueued(check: Check): boolean {
  return check.status === 'running' && !!(check.waiting_for || check.host_wait);
}

export interface CheckLane {
  /** `null` = this PC. */
  host: string | null;
  /** Checks at once there: this PC's `max_heavy_jobs`, the host's `slots`; `null` = no limit or unknown. */
  slots: number | null;
  /** Their commands run now. */
  running: Check[];
  /** Waiting for a slot or for the host. */
  queued: Check[];
  /** Ended, newest first (as given). */
  finished: Check[];
}

export interface LaneHost {
  destination: string;
  slots: number | null;
}

/**
 * The checks of a plan grouped by where they run: this PC first, then the
 * configured check host (even with no check on it yet), then any other host
 * a check ran on. Every value shown comes from the checks and the settings;
 * nothing is estimated.
 */
export function checkLanes(checks: readonly Check[], options: { heavySlots?: number | null; host?: LaneHost | null } = {}): CheckLane[] {
  const heavy = options.heavySlots && options.heavySlots > 0 ? options.heavySlots : null;
  const lanes: CheckLane[] = [{ host: null, slots: heavy, running: [], queued: [], finished: [] }];
  const laneOf = (host: string | null): CheckLane => {
    let lane = lanes.find((candidate) => candidate.host === host);
    if (!lane) {
      lane = { host, slots: options.host?.destination === host ? options.host.slots : null, running: [], queued: [], finished: [] };
      lanes.push(lane);
    }
    return lane;
  };
  if (options.host) laneOf(options.host.destination);
  for (const check of checks) {
    const lane = laneOf(checkPlace(check));
    if (check.status !== 'running') lane.finished.push(check);
    else if (isQueued(check)) lane.queued.push(check);
    else lane.running.push(check);
  }
  return lanes;
}

/** The lanes' checks in reading order: per lane running, queued, finished. */
export function laneOrder(lanes: readonly CheckLane[]): Check[] {
  return lanes.flatMap((lane) => [...lane.running, ...lane.queued, ...lane.finished]);
}

/** How long a queued check has waited at `now` (it started waiting when it started). */
export function queueWait(check: Check, now: number): number | null {
  if (!isQueued(check)) return null;
  return Math.max(0, now - Number(check.started_at || 0));
}

/** The check's kind, short: "Verify plan", "After landing", "Worker check". */
export function checkKind(check: Check): string {
  if (check.purpose === 'final-verification') return 'Verify plan';
  if (check.purpose === 'after-landing') return 'After landing';
  return 'Worker check';
}

/** The row's level text: the testing level, or the final verification mode. */
export function checkLevel(check: Check): string | null {
  if (check.mode) return check.mode === 'full-suites-e2e' ? 'full suites + e2e' : check.mode === 'full-suites' ? 'full suites' : null;
  return check.level ?? null;
}
