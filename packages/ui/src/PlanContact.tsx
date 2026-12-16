import { usePool } from './store';
import { Spinner } from './Busy';
import { contactHint } from './contact-model';
import type { RunSummary } from './runs-model';

/** A pushpin, 24-unit box. */
const PIN_PATH = 'M9.5 4.5h5l-.8 5.5 2.8 3H7.5l2.8-3-.8-5.5ZM12 13v6.5';

export const KEPT_TITLE = 'Kept: archive suggestions and automatic cleanup skip this plan';

/** The small pin mark on a kept plan's row. */
export function PinMark() {
  return (
    <span className="pin-mark" role="img" aria-label="Kept" title={KEPT_TITLE}>
      <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d={PIN_PATH} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
    </span>
  );
}

/** The plan's last user contact as a small muted hint ("talked 3d ago"); the kind is in its tooltip. */
export function ContactHint({ run, now }: { run: RunSummary; now: number }) {
  const hint = contactHint(run.lastUserContact, run.contactRecorded, now);
  return <span className="contact-hint" data-contact={hint.state} title={hint.title}>{hint.text}</span>;
}

/** A plan row's tooltip: its title, then its last user contact. */
export function planRowTitle(run: RunSummary, now: number): string {
  const hint = contactHint(run.lastUserContact, run.contactRecorded, now);
  return `${run.title}${run.kept ? ' · kept' : ''}\n${hint.text}. ${hint.title}`;
}

/** The plan menu's Keep / Stop keeping toggle (`run-set-kept`). */
export function KeepToggle({ run, className }: { run: RunSummary; className: string }) {
  const conn = usePool((s) => s.conn);
  const pending = usePool((s) => !!s.keepPending[run.id]);
  const canAct = conn === 'live' || conn === 'demo';
  const verb = run.kept ? 'Stop keeping' : 'Keep';
  return (
    <button type="button" className={className + ' plan-keep' + (run.kept ? ' on' : '')}
      aria-label={`${verb} plan ${run.title}`} aria-pressed={!!run.kept}
      title={canAct ? (run.kept ? 'Stop keeping: archive suggestions may list it again' : 'Keep: archive suggestions and automatic cleanup skip this plan') : 'Connect to the daemon to keep plans'}
      aria-busy={pending || undefined} disabled={!canAct || pending}
      onClick={() => { void usePool.getState().setPlanKept(run.id, !run.kept); }}>
      {pending ? <Spinner /> : <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d={PIN_PATH} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>}
    </button>
  );
}

/** A refused keep pin change, under the plan's row. */
export function KeepError({ runId, className }: { runId: string; className: string }) {
  const error = usePool((s) => s.keepError?.runId === runId ? s.keepError.message : null);
  return error ? <p className={className} role="alert">{error}</p> : null;
}
