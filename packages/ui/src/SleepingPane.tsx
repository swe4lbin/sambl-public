import { usePool } from './store';
import { parseTime, relativeTime } from './home-model';
import { Icon } from './icons';
import { shortAgo, sleepCardText } from './terminals-model';
import type { PaneSleep, SleepReason } from './wire/snapshot';

/** Why a pane went to sleep, as the end of "Went to sleep … because …". */
export const SLEEP_REASON: Record<SleepReason, string> = {
  archived: 'its plan was archived',
  idle: 'it was idle',
  restart: 'the daemon restarted',
  requested: 'Sleep was requested',
  exited: 'its agent exited',
};

/**
 * A sleeping pane (v4, docs/mockups/v4/03-terminals.html): its agent's
 * process is stopped, its conversation kept. The saved last screen shows
 * dimmed; a card over it says since when it sleeps and that it wakes on a
 * message, with Wake (W), which resumes the same conversation in the same
 * pane. A pane with no conversation to resume says it wakes into a fresh
 * conversation instead of starting a blank one silently: a Claude pane that
 * never got a prompt reads "never prompted".
 */
export function SleepingPane({ paneId, title, sleep, orchestrator = false }: { paneId: string; title: string; sleep: PaneSleep; orchestrator?: boolean }) {
  const conn = usePool((s) => s.conn);
  const pending = usePool((s) => s.panePending[paneId]);
  const error = usePool((s) => s.paneSleepErrors[paneId]);
  const at = parseTime(sleep.at);
  const canAct = (conn === 'live' || conn === 'demo') && !pending;
  const fresh = orchestrator ? 'Start new orchestrator' : 'Start new conversation';
  const wake = (startFresh: boolean) => usePool.getState().wakePane(paneId, startFresh);
  const card = sleepCardText(sleep, at !== undefined ? shortAgo(relativeTime(at, Date.now())) : null);
  return (
    <div className="pane-sleeping" data-pane={paneId} data-fresh={card.fresh || undefined} role="group" aria-label={`${title}, sleeping`}>
      <div className="pane-sleeping-head">
        <span className="sleep-badge"><span className="sdot sleep" aria-hidden="true" />Sleeping</span>
        <span className="pane-sleeping-why">
          Went to sleep {at !== undefined
            ? <time dateTime={new Date(at).toISOString()} title={new Date(at).toLocaleString()}>{relativeTime(at, Date.now())}</time>
            : null} because {SLEEP_REASON[sleep.reason] ?? sleep.reason}
        </span>
        {sleep.cannot_resume && <b className="sleep-cannot">Cannot resume</b>}
      </div>
      {sleep.cannot_resume && (
        <p className="pane-sleeping-note">{sleep.cannot_resume}. {fresh} starts a new conversation in this pane; messages waiting for it follow.</p>
      )}
      {error && <p className="pane-sleeping-error" role="alert">{error}</p>}
      <pre className="pane-sleeping-screen" aria-label={`${title} last screen`}>{sleep.screen || 'No screen was saved before it went to sleep.'}</pre>
      <div className="sleep-ov">
        <div className="sleep-card" title={sleep.cannot_resume
          ? `${sleep.cannot_resume}. Waking it starts a fresh conversation.`
          : `Went to sleep ${at !== undefined ? relativeTime(at, Date.now()) : ''} because ${SLEEP_REASON[sleep.reason] ?? sleep.reason}. Wakes on a message; conversation kept.`}>
          <Icon name="moon" />
          <span className="sleep-card-text">{card.text}</span>
          {sleep.cannot_resume ? (
            <button type="button" className="btn xs" disabled={!canAct} onClick={() => wake(true)}>{pending === 'wake' ? 'Starting…' : fresh}</button>
          ) : (
            <button type="button" className="btn xs pane-wake" disabled={!canAct} title="Resume this conversation in this pane (W)" onClick={() => wake(false)}>
              {pending === 'wake' ? 'Waking…' : <>Wake <kbd className="kbd">W</kbd></>}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

/** Sleep: stop a live agent pane's process and keep its conversation. */
export function SleepButton({ paneId, title, className = 'btn sm' }: { paneId: string; title: string; className?: string }) {
  const conn = usePool((s) => s.conn);
  const pending = usePool((s) => s.panePending[paneId]);
  const error = usePool((s) => s.paneSleepErrors[paneId]);
  return (
    <button
      type="button"
      className={className + ' pane-sleep'}
      aria-label={`Sleep ${title}`}
      title={error ? `Not put to sleep: ${error}` : 'Sleep: stop its process to free memory; Wake resumes the same conversation'}
      disabled={(conn !== 'live' && conn !== 'demo') || !!pending}
      onClick={(event) => { event.stopPropagation(); usePool.getState().sleepPane(paneId); }}
    >{pending === 'sleep' ? 'Sleeping…' : 'Sleep'}</button>
  );
}
