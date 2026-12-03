import { useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { usePool, type PauseSource } from './store';
import { Icon } from './icons';
import { pausedNotice, stoppableWorkers } from './plan-status';
import { BusyLabel, SlowHint, usePauseInflight } from './Busy';

const workers = (n: number) => `${n} running worker${n === 1 ? '' : 's'}`;

/** A failed pause/resume from one control, shown beside it. */
export function PauseError({ runId, source, className = 'pause-error' }: { runId: string; source: PauseSource | PauseSource[]; className?: string }) {
  const error = usePool((s) => s.pauseErrors[runId]);
  const sources = Array.isArray(source) ? source : [source];
  if (!error || !sources.includes(error.source)) return null;
  return (
    <p className={className} role="alert">
      <span>{error.paused ? 'Could not pause' : 'Could not resume'}: {error.message}</span>
      <button type="button" className="pause-error-dismiss" aria-label="Dismiss" title="Dismiss" onClick={(event) => { event.stopPropagation(); usePool.getState().clearPauseError(runId); }}>
        <Icon name="close" />
      </button>
    </p>
  );
}

/**
 * Plan header control: a quiet Pause button that reads Resume while the plan
 * is paused, and a small dropdown with "Pause now (stop running workers)",
 * which asks first and says how many workers will stop. While paused with
 * workers still running, the dropdown offers to stop them.
 */
export function PauseControl({ runId, title }: { runId: string; title: string }) {
  const paused = usePool((s) => !!s.runs.find((run) => run.id === runId)?.paused);
  const { busy: pending, entry } = usePauseInflight(runId);
  const running = usePool((s) => stoppableWorkers(s.attempts, runId));
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  const [menuOpen, setMenuOpen] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const offline = canAct ? undefined : 'Connect to the daemon first';
  const hasMenu = !paused || running > 0;
  const stopLabel = paused ? 'Stop running workers' : 'Pause now (stop running workers)';

  useEffect(() => {
    if (menuOpen) menuRef.current?.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus();
  }, [menuOpen]);
  useEffect(() => {
    if (confirming) cancelRef.current?.focus();
  }, [confirming]);
  // A plan switch or a pause from elsewhere closes the menu and the question.
  useEffect(() => { setMenuOpen(false); setConfirming(false); }, [runId, paused]);

  const toggle = () => {
    const state = usePool.getState();
    if (paused) state.resumePlan(runId, { source: 'plan' });
    else state.pausePlan(runId, { source: 'plan' });
  };
  const close = (refocus: boolean) => {
    setMenuOpen(false);
    setConfirming(false);
    if (refocus) triggerRef.current?.focus();
  };
  const confirmStop = () => {
    usePool.getState().pausePlan(runId, { stopWorkers: true, source: 'plan' });
    close(true);
  };
  const onTriggerKey = (event: ReactKeyboardEvent) => {
    if (event.key === 'ArrowDown') { event.preventDefault(); setMenuOpen(true); }
  };
  const onMenuKey = (event: ReactKeyboardEvent) => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); close(true); }
    else if (event.key === 'Tab') setMenuOpen(false);
  };
  const onConfirmKey = (event: ReactKeyboardEvent) => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); close(true); }
  };

  return (
    <span
      className={'pause-control' + (paused ? ' paused' : '')}
      onBlur={(event) => { if (!confirming && !event.currentTarget.contains(event.relatedTarget as Node | null)) setMenuOpen(false); }}
    >
      <span className="pause-split">
        <button
          type="button"
          className="pause-btn"
          aria-label={paused ? `Resume ${title}` : `Pause ${title}`}
          title={offline ?? (paused ? 'Resume: steps start again' : 'Pause: running steps finish, nothing new starts')}
          disabled={!canAct || pending}
          aria-busy={pending || undefined}
          onClick={toggle}
        >
          {entry ? <BusyLabel label={entry.label} /> : <><Icon name={paused ? 'resume' : 'pause'} /><span>{paused ? 'Resume' : 'Pause'}</span></>}
        </button>
        {hasMenu && (
          <button
            ref={triggerRef}
            type="button"
            className="pause-more"
            aria-label="More pause options"
            title="More pause options"
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            disabled={!canAct || pending}
            onClick={() => (menuOpen ? close(false) : setMenuOpen(true))}
            onKeyDown={onTriggerKey}
          ><Icon name="caret" /></button>
        )}
      </span>
      <SlowHint entry={entry} />
      {menuOpen && !confirming && (
        <div ref={menuRef} className="pause-menu" role="menu" aria-label="Pause options" onKeyDown={onMenuKey}>
          <button type="button" role="menuitem" onClick={() => setConfirming(true)}>{stopLabel}</button>
        </div>
      )}
      {confirming && (
        <div className="pause-confirm" role="alertdialog" aria-modal="false" aria-labelledby={`pause-confirm-${runId}`} onKeyDown={onConfirmKey}>
          <p id={`pause-confirm-${runId}`}>
            {running > 0
              ? <><b>Stop {workers(running)}?</b> {running === 1 ? 'Its step goes back to the queue and its work is kept' : 'Their steps go back to the queue and their work is kept'} for when you resume.</>
              : <><b>No workers are running.</b> The plan pauses; nothing new starts.</>}
          </p>
          <div className="pause-confirm-actions">
            <button ref={cancelRef} type="button" className="btn sm ghost" onClick={() => close(true)}>Cancel</button>
            <button type="button" className="btn sm danger-btn" onClick={confirmStop}>{running > 0 ? `Stop ${workers(running)}` : 'Pause now'}</button>
          </div>
        </div>
      )}
    </span>
  );
}

/**
 * The paused plan's calm notice at the top of the plan panel. Text only:
 * Resume lives in the header control, so the panel offers it once.
 */
export function PausedNotice({ runId }: { runId: string }) {
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === runId));
  const attempts = usePool((s) => s.attempts);
  if (!run?.paused) return null;
  return (
    <div className="plan-paused-notice" role="status">
      <Icon name="pause" />
      <span className="plan-paused-text">{pausedNotice(run, attempts, runId)}</span>
    </div>
  );
}
