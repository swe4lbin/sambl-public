import { useEffect, useId, useRef, useState, type FormEvent, type MouseEvent } from 'react';
import { createPortal } from 'react-dom';
import { usePool } from './store';
import { useDialogFocus } from './use-dialog-focus';
import { stagesForRun } from './plan-status';
import { canFork, forkSource, forkTitle, type RunSummary } from './runs-model';
import { Icon } from './icons';
import './plan-sliders.css';

/**
 * Fork plan: a copy of the plan as a new paused plan (`run-fork`), its plan
 * branch started at the source's current plan branch tip. The title starts as
 * "<source> (fork)"; Copy unfinished steps (on by default) also copies the
 * steps that are not done, queued again, else only the done ones. On success
 * the fork opens. Archived plans cannot be forked, so the dialog shows nothing.
 */
export function ForkPlanDialog({ run, onClose }: { run: RunSummary; onClose: () => void }) {
  const runs = usePool((s) => s.runs);
  const live = usePool((s) => s.conn === 'live');
  const demo = usePool((s) => s.conn === 'demo');
  const stages = usePool((s) => stagesForRun(s, run.id));
  const [name, setName] = useState(() => forkTitle(run));
  const [unfinished, setUnfinished] = useState(true);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const uid = useId();
  const titleId = `${uid}-title`;
  const nameRef = useRef<HTMLInputElement>(null);
  const dialogRef = useDialogFocus<HTMLFormElement>(true, onClose);
  // After the dialog focuses its first control (the close button): the name, selected.
  useEffect(() => { queueMicrotask(() => { nameRef.current?.focus(); nameRef.current?.select(); }); }, []);

  if (!canFork(run, runs)) return null;
  const done = stages.filter((stage) => stage.status === 'done').length;
  const open = stages.filter((stage) => stage.status !== 'done' && stage.status !== 'skipped').length;
  const title = name.trim();
  const canSubmit = (live || demo) && !!title && !pending;

  const submit = async (event?: FormEvent) => {
    event?.preventDefault();
    if (!canSubmit) return;
    setPending(true);
    setError(null);
    const refused = await usePool.getState().forkPlan(run.id, title, unfinished);
    if (refused) {
      setPending(false);
      setError(refused);
      return;
    }
    onClose();
  };

  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };

  return createPortal(
    <div className="launch-layer pd-layer" onMouseDown={dismissBackdrop}>
      <form ref={dialogRef} className="launch-dialog pd-dialog fork-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} onSubmit={(event) => void submit(event)}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">Fork plan</span>
            <h2 id={titleId}>From {run.title}</h2>
          </div>
          <button className="ib" type="button" aria-label="Close" title="Close (Esc)" onClick={onClose}>×</button>
        </div>
        <div className="pd-body">
          <label className="pd-field">
            <span className="pd-field-label">Plan name</span>
            <input ref={nameRef} className="ps-input ps-title-input" value={name} autoComplete="off" disabled={pending}
              onChange={(event) => setName(event.target.value)} />
          </label>
          <label className="fork-check">
            <input type="checkbox" checked={unfinished} disabled={pending} onChange={(event) => setUnfinished(event.target.checked)} />
            <span>
              <b>Copy unfinished steps</b>
              <small>{unfinished
                ? `${done} done ${done === 1 ? 'step stays' : 'steps stay'} done; ${open} unfinished ${open === 1 ? 'step starts' : 'steps start'} again from queued.`
                : `Only the ${done} done ${done === 1 ? 'step' : 'steps'}; the fork's orchestrator plans the rest.`}</small>
            </span>
          </label>
          <p className="fork-note">
            The fork starts <b>paused</b>, from the current plan branch of {run.title}, with its settings, notes and waits.
            Results of workers still running are not included.
          </p>
          {error && <p className="pd-error" role="alert">{error}</p>}
          {!live && !demo && <p className="pd-error" role="status">Connect to the daemon to fork plans.</p>}
        </div>
        <div className="launch-actions pd-actions">
          <button className="btn" type="button" onClick={onClose}>Cancel</button>
          <button className="btn p" type="submit" disabled={!canSubmit} aria-busy={pending || undefined}
            title={!live && !demo ? 'Connect to the daemon to fork plans' : title ? undefined : 'Name the fork first'}>{pending ? 'Forking…' : 'Fork plan'}</button>
        </div>
      </form>
    </div>,
    document.body,
  );
}

/**
 * The Fork plan action (an icon button) for the sidebar row and the plan
 * header. Nothing for archived plans; disabled while the daemon is away.
 */
export function ForkPlanButton({ run, className }: { run: RunSummary; className: string }) {
  const runs = usePool((s) => s.runs);
  const canAct = usePool((s) => s.conn === 'live' || s.conn === 'demo');
  if (!canFork(run, runs)) return null;
  return (
    <button type="button" className={className} aria-label={`Fork plan ${run.title}`} aria-haspopup="dialog"
      title={canAct ? 'Fork plan: a paused copy from the current plan branch' : 'Connect to the daemon to fork plans'} disabled={!canAct}
      onClick={() => usePool.getState().setForkForm(run.id)}><Icon name="fork" /></button>
  );
}

/** The Fork plan dialog for the plan the store names (`forkFormFor`), from the sidebar, plan header or palette. */
export function ForkPlanHost() {
  const runId = usePool((s) => s.forkFormFor);
  const run = usePool((s) => (runId ? s.runs.find((candidate) => candidate.id === runId) : undefined));
  if (!run) return null;
  return <ForkPlanDialog key={run.id} run={run} onClose={() => usePool.getState().setForkForm(null)} />;
}

/**
 * "forked from <source>": a fork's lineage, linking to the source plan. An
 * archived (or no longer listed) source also shows its run ID. `variant`
 * picks the plan header chip or the sidebar's hint under the plan row.
 */
export function ForkedFrom({ run, variant = 'chip' }: { run: RunSummary; variant?: 'chip' | 'note' }) {
  const runs = usePool((s) => s.runs);
  const source = forkSource(run, runs);
  if (!source) return null;
  const at = Number(run.forkedFrom?.at);
  const when = Number.isFinite(at) && at > 0 ? ` on ${new Date(at).toLocaleString()}` : '';
  const detail = `Forked from ${source.title} (${source.id})${when}${source.archived ? '; the source plan is archived' : ''}`;
  const label = <>
    {source.title}
    {source.archived && <span className="fork-id">{source.id}</span>}
  </>;
  return (
    <span className={variant === 'chip' ? 'fork-chip' : 'plan-note plan-fork-note'} data-fork-source={source.id} data-archived={source.archived || undefined} title={detail}>
      {variant === 'chip' && <Icon name="fork" />}
      <span className="fork-lbl">forked from</span>
      {source.open
        ? <button type="button" className="fork-link" aria-label={`Open ${source.title}, the plan this one was forked from`}
          onClick={() => usePool.getState().selectRun(source.id, 'orch')}>{label}</button>
        : <span className="fork-src">{label}</span>}
    </span>
  );
}
