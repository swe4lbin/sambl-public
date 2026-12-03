import { parseTime } from './plan-status';
import type { AttemptSetup } from './wire/snapshot';

/**
 * setup-model: worktree setup commands. A workspace configures a command
 * per repo (`setup_commands`, e.g. `npm ci --prefer-offline`) that the
 * daemon runs in every new worker checkout before the worker starts; each
 * attempt records how it went (`setup`). A failure or timeout fails the
 * attempt instead of starting its worker.
 */

/** Default timeout of a setup command, as the daemon applies it. */
export const DEFAULT_SETUP_TIMEOUT_SECS = 900;

/** "42 s", "3 min 5 s", "15 min". */
export function durationLabel(ms: number): string {
  const secs = Math.max(0, Math.floor(ms / 1000));
  const min = Math.floor(secs / 60);
  const rest = secs % 60;
  if (!min) return `${rest} s`;
  return rest ? `${min} min ${rest} s` : `${min} min`;
}

/** "Running for 1 min 20 s", "Done in 42 s", "Failed after 3 s: exited with code 1", "Skipped: already installed". */
export function setupStatusLabel(setup: AttemptSetup, now: number): string {
  const started = parseTime(setup.started_at);
  switch (setup.status) {
    case 'running':
      return started === undefined ? 'Running' : `Running for ${durationLabel(now - started)}`;
    case 'done':
      return setup.duration_ms == null ? 'Done' : `Done in ${durationLabel(setup.duration_ms)}`;
    case 'failed': {
      const after = setup.duration_ms == null ? 'Failed' : `Failed after ${durationLabel(setup.duration_ms)}`;
      return setup.error ? `${after}: ${setup.error}` : after;
    }
    case 'skipped':
      return 'Skipped: already installed in this checkout, lockfiles unchanged';
  }
}

/** The repo a setup ran for, for labels: its path, or "" in a single-repo workspace. */
export function setupRepoLabel(setup: { repo: string }): string {
  return setup.repo ? ` · ${setup.repo}` : '';
}

/** Minutes typed in Settings as seconds; empty = the default (null). Invalid input is undefined. */
export function timeoutSecsFromMinutes(text: string): number | null | undefined {
  const trimmed = text.trim();
  if (!trimmed) return null;
  const minutes = Number(trimmed);
  if (!Number.isFinite(minutes) || minutes <= 0) return undefined;
  return Math.max(1, Math.round(minutes * 60));
}

/** Seconds as the minutes shown in Settings; the default shows empty. */
export function timeoutMinutesText(secs: number | null | undefined): string {
  if (secs == null) return '';
  const minutes = secs / 60;
  return Number.isInteger(minutes) ? String(minutes) : minutes.toFixed(1);
}
