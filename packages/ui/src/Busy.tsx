import { usePool } from './store';
import { STAGE_ACTIONS, runKey, stageKey, type Inflight, type StageAction } from './inflight';

/** The small spinner of a control whose command is in flight (static under reduced motion). */
export function Spinner() {
  return <span className="busy-spin" aria-hidden="true" />;
}

/** A pending control's content: spinner and present-tense label. */
export function BusyLabel({ label }: { label: string }) {
  return <><Spinner /><span>{label}</span></>;
}

/** "Sambl is busy (starting a worker)…" once the command is slow. */
export function SlowHint({ entry, className = 'slow-hint' }: { entry: Inflight | undefined; className?: string }) {
  if (!entry?.slow) return null;
  return <span className={className} role="status">{entry.hint}</span>;
}

/** The entry in flight for a key, or undefined. */
export function useInflight(key: string | null | undefined): Inflight | undefined {
  return usePool((s) => (key ? s.inflight[key] : undefined));
}

/** The first command in flight for a step, if any. */
export function useStageInflight(stageId: string): Inflight | undefined {
  return usePool((s) => {
    for (const action of STAGE_ACTIONS) {
      const entry = s.inflight[stageKey(stageId, action)];
      if (entry) return entry;
    }
    return undefined;
  });
}

/**
 * A step command outside the step row (needs drawer, phone): its pending
 * label and slow hint, disabled while any command for the step is in
 * flight, and the step's refusal beside it.
 */
export function StageCommandButton({ stageId, action, label, className, disabled, title, onClick }: {
  stageId: string; action: StageAction; label: string; className: string; disabled?: boolean; title?: string; onClick: () => void;
}) {
  const entry = useInflight(stageKey(stageId, action));
  const busy = useStageInflight(stageId);
  const error = usePool((s) => s.stageStatusErrors[stageId]);
  return (
    <>
      <button type="button" className={className} disabled={disabled || !!busy} title={title} aria-busy={entry ? true : undefined} onClick={onClick}>
        {entry ? <BusyLabel label={entry.label} /> : label}
      </button>
      <SlowHint entry={entry} />
      {error && !entry && <span className="inline-error" role="alert" title={error}>Not applied: {error}</span>}
    </>
  );
}

/** A plan's pause or resume in flight: until the daemon answered and the snapshot shows it. */
export function usePauseInflight(runId: string): { busy: boolean; entry: Inflight | undefined } {
  const entry = useInflight(runKey(runId, 'pause'));
  const pending = usePool((s) => !!s.pausePending[runId]);
  return { busy: pending || !!entry, entry };
}
