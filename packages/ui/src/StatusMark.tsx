/**
 * StatusMark: the one status mark of the app (v6, docs/mockups/v6). A 10 px
 * thin-stroked ring that says what something is doing; plans, steps, checks,
 * terminals, sessions and needs-you rows all draw it, so a state looks the
 * same everywhere. Grey for everything that goes on by itself (queued,
 * waiting, running, done, paused, asleep); amber only for needs you and
 * blocked, muted red only for failed. Every mark carries its status in words
 * (`role="img"`, `aria-label`, a tooltip).
 */
import type { PlanStatus } from './plan-status';
import type { AgentRowState } from './sidebar-model';
import type { NodeTone } from './pipeline-graph';
import type { PeekState } from './peek-model';

export type MarkKind = 'queued' | 'waiting' | 'running' | 'done' | 'skipped' | 'paused' | 'asleep' | 'need' | 'blocked' | 'failed';

export const MARK_LABEL: Record<MarkKind, string> = {
  queued: 'Queued',
  waiting: 'Waiting',
  running: 'Running',
  done: 'Done',
  skipped: 'Skipped',
  paused: 'Paused',
  asleep: 'Asleep',
  need: 'Needs you',
  blocked: 'Blocked',
  failed: 'Failed',
};

const R = 4.5;
const CIRCUMFERENCE = 2 * Math.PI * R;

/**
 * A status mark. `label` names the status in words (default: the kind's
 * word). A running mark with `progress` (0..1) draws a still arc of that
 * share; without it the arc turns (a spinner).
 */
export function StatusMark({ kind, label = MARK_LABEL[kind], title = label, progress, size, className, ...rest }: {
  kind: MarkKind;
  label?: string;
  /** The tooltip, when it says more than the label. */
  title?: string;
  progress?: number;
  size?: number;
  className?: string;
  [data: `data-${string}`]: string | undefined;
}) {
  const share = progress === undefined ? null : Math.max(0.08, Math.min(1, progress));
  // The words sit on a wrapping span (role img, its tooltip), so they never join the text of the row around it.
  return (
    <span
      className={'smark ' + kind + (kind === 'running' && share === null ? ' spin' : '') + (className ? ' ' + className : '')}
      data-mark={kind}
      role="img"
      aria-label={label}
      title={title}
      style={size ? { width: size, height: size } : undefined}
      {...rest}
    >
      <svg viewBox="0 0 12 12" aria-hidden="true">
        <circle className="ring" cx="6" cy="6" r={R} />
        {kind === 'running' && (
          <circle className="arc" cx="6" cy="6" r={R} strokeDasharray={`${(share ?? 0.3) * CIRCUMFERENCE} ${CIRCUMFERENCE}`} transform="rotate(-90 6 6)" />
        )}
        {kind === 'done' && <path d="m3.9 6.1 1.5 1.5 2.8-3" />}
        {kind === 'skipped' && <path d="M4 8 8 4" />}
        {kind === 'paused' && <path d="M5 4.3v3.4M7 4.3v3.4" />}
        {kind === 'need' && <circle className="dotc" cx="6" cy="6" r="1.5" />}
        {kind === 'blocked' && <path d="M4.2 6h3.6" />}
        {kind === 'failed' && <path d="m4.6 4.6 2.8 2.8m0-2.8L4.6 7.4" />}
      </svg>
    </span>
  );
}

/** A plan's mark: paused and waiting win over the quiet states, never over what needs the user. */
export function planMarkKind(status: PlanStatus): MarkKind {
  switch (status) {
    case 'running': return 'running';
    case 'needs-approval': return 'need';
    case 'blocked': return 'blocked';
    case 'failed': return 'failed';
    case 'paused': return 'paused';
    case 'waiting': return 'waiting';
    case 'done': return 'done';
    case 'ready': return 'queued';
  }
}

export type SessionMarkState = 'live' | 'sleeping' | 'idle' | 'starting';

const SESSION_MARK: Record<SessionMarkState, { kind: MarkKind; label: string }> = {
  live: { kind: 'running', label: 'Live' },
  starting: { kind: 'running', label: 'Starting' },
  sleeping: { kind: 'asleep', label: 'Sleeping: Wake resumes its conversation' },
  idle: { kind: 'queued', label: 'Idle' },
};

/** A session's mark: the turning arc while live or starting, faint while asleep, a quiet ring while idle. */
export function SessionMark({ state, k }: { state: SessionMarkState; k?: string }) {
  const { kind, label } = SESSION_MARK[state];
  return <StatusMark kind={kind} className="session-mark" label={label} data-state={state} data-m={k && `${k}|dot`} />;
}

/** An agent's mark (sidebar agent rows, terminal tabs): the turning arc while it works or starts, amber while stalled. */
export const AGENT_MARK: Record<AgentRowState, MarkKind> = {
  running: 'running',
  starting: 'running',
  idle: 'queued',
  asleep: 'asleep',
  stalled: 'need',
  stopped: 'skipped',
};

/** A step's mark from its graph tone: proposed steps need the user's approval. */
export function stepMarkKind(tone: NodeTone): MarkKind {
  return tone === 'proposed' ? 'need' : tone;
}

/** A terminal peek's mark (the peek and the step view's terminal): amber when it waits on you or stalls, red when its step failed. */
export const PEEK_MARK: Record<PeekState, MarkKind> = {
  running: 'running',
  needs: 'need',
  stalled: 'need',
  done: 'done',
  failed: 'failed',
  queued: 'queued',
  blocked: 'blocked',
  asleep: 'asleep',
  stopped: 'skipped',
  idle: 'queued',
};

/** A lower-case status word ("waits on you") as a mark's label ("Waits on you"). */
export function wordLabel(word: string): string {
  return word.charAt(0).toUpperCase() + word.slice(1);
}
