import { useState } from 'react';
import { usePool } from './store';
import { KINDS, KIND_LABEL } from './StepDetail';
import { RunsOnPicker, useCloudWorkersOn } from './CloudWorkers';
import type { RunsOn } from './wire/snapshot';

/** The `dataTransfer` type of a step kind dragged to a position (the graph, the step list). */
export const STAGE_KIND_DRAG = 'text/stage-kind';

/**
 * The form for a new step: title, kind, optional parallel group and spec.
 * Submitting adds it at the end of the plan (store `stageAdd`) and keeps the
 * form open for the next one; a kind can also be dragged onto a position in
 * the graph (or the step list) to insert a step there. Esc or Cancel closes.
 */
export function StepComposer({ id, onClose, onKindDrag, hint }: {
  id?: string;
  onClose: () => void;
  /** A kind is being dragged (true) or was dropped or let go (false). */
  onKindDrag?: (dragging: boolean) => void;
  /** Where a dragged kind can go, under the form. */
  hint: string;
}) {
  const stageAdd = usePool((s) => s.stageAdd);
  const [title, setTitle] = useState('');
  const [kind, setKind] = useState('custom');
  const [spec, setSpec] = useState('');
  const [parallelGroup, setParallelGroup] = useState('');
  const [runsOn, setRunsOn] = useState<RunsOn>('local');
  // The choice is offered only where cloud workers are on; else every step runs here.
  const cloudOn = useCloudWorkersOn(usePool((s) => s.runId));
  return (
    <form
      id={id}
      className="pform"
      aria-label="New step"
      onKeyDown={(e) => { if (e.key === 'Escape') { e.stopPropagation(); onClose(); } }}
      onSubmit={(e) => {
        e.preventDefault();
        if (!title.trim()) return;
        const args = [kind, title.trim(), spec.trim(), parallelGroup.trim() || undefined] as const;
        // Local is sent too: a workspace may run new steps in the cloud by default.
        if (cloudOn) stageAdd(...args, runsOn);
        else stageAdd(...args);
        setTitle('');
        setSpec('');
        setParallelGroup('');
      }}
    >
      <input autoFocus value={title} onChange={(e) => setTitle(e.target.value)} placeholder="What should happen? e.g. Add sign-in button to login page" aria-label="Step title" />
      <div className="pkinds" role="radiogroup" aria-label="Step kind">
        {KINDS.map((k) => (
          <button
            key={k}
            type="button"
            role="radio"
            aria-checked={kind === k}
            className={'pkind' + (kind === k ? ' on' : '')}
            draggable
            onDragStart={(e) => { e.dataTransfer.effectAllowed = 'copy'; e.dataTransfer.setData(STAGE_KIND_DRAG, k); onKindDrag?.(true); }}
            onDragEnd={() => onKindDrag?.(false)}
            onClick={() => setKind(k)}
          >
            {KIND_LABEL[k] ?? k}
          </button>
        ))}
      </div>
      <input value={parallelGroup} onChange={(e) => setParallelGroup(e.target.value)} placeholder="Optional parallel group (same name runs together; max 4)" aria-label="Parallel group" />
      {cloudOn && <span className="pform-runs-on">Runs on <RunsOnPicker value={runsOn} onChange={setRunsOn} /></span>}
      <textarea value={spec} onChange={(e) => setSpec(e.target.value)} placeholder="Optional spec: what done means, acceptance criteria, links…" aria-label="Step specification" rows={2} />
      <div className="pform-actions">
        <span className="sm">{hint}</span>
        <div className="grow" />
        <button type="button" className="btn sm ghost" onClick={onClose}>Cancel</button>
        <button className="btn sm" type="submit" disabled={!title.trim()}>Add step</button>
      </div>
    </form>
  );
}
