import { useMemo } from 'react';
import { usePool } from './store';
import { BriefCard, DoneMark, UrgencyMark } from './BriefCard';
import { briefCreatedAt, briefHistory, briefRevision, historyLine, isOpenForUser, URGENCY_RANK, type Brief } from './briefs-model';
import { shortElapsed } from './sidebar-model';
import { useNow } from './use-now';
import { useBriefSheet } from './brief-sheet-context';

/** The briefs of a plan and its subplans. */
export function planBriefsOf(briefs: readonly Brief[], runs: readonly { id: string; parent?: string | null }[], runId: string): Brief[] {
  const plan = new Set([runId, ...runs.filter((run) => run.parent === runId).map((run) => run.id)]);
  return briefs.filter((brief) => !!brief.run_id && plan.has(brief.run_id));
}

/** Open briefs for the user first (most urgent, then oldest first), then the answered and dismissed ones. */
export function splitPlanBriefs(briefs: readonly Brief[], now: number): { open: Brief[]; history: Brief[] } {
  const open = briefs.filter(isOpenForUser).sort((a, b) => URGENCY_RANK[a.urgency] - URGENCY_RANK[b.urgency] || (briefCreatedAt(a) ?? now) - (briefCreatedAt(b) ?? now));
  return { open, history: briefHistory(briefs, 40) };
}

/**
 * The Briefs tab of the plan panel: every open brief of the plan as a compact
 * card, answerable here, then its brief history. The step's own briefs show
 * in the Step tab too; a brief answered in either place leaves both. Open
 * (or Enter on a focused card) reads one in the Plan view's wide sheet;
 * Open in inbox shows the needs drawer filtered to this plan.
 */
export function PlanBriefs({ runId }: { runId: string }) {
  const briefs = usePool((s) => s.briefs);
  const runs = usePool((s) => s.runs);
  const stages = usePool((s) => s.stages);
  const now = useNow(30_000);
  const sheet = useBriefSheet();
  const { open, history } = useMemo(() => splitPlanBriefs(planBriefsOf(briefs, runs, runId), now), [briefs, runs, runId, now]);
  const stepOf = (brief: Brief) => { const at = stages.findIndex((stage) => stage.id === brief.stage_id); return at < 0 ? null : `${at + 1}`; };
  return (
    <section className="plan-briefs" aria-label="Briefs of this plan">
      <div className="sec-head plan-briefs-head">
        <span>Briefs of this plan</span>
        <span className="n num" title={`${open.length} open · ${history.length} answered`}>{open.length} open</span>
        <span className="grow" />
        <button type="button" className="btn ghost xs plan-briefs-inbox" title="The needs-you inbox, showing this plan only" onClick={() => usePool.getState().openNeedsFor(runId)}>Open in inbox</button>
      </div>
      {!open.length && <p className="plan-briefs-empty">Nothing waits for you in this plan.</p>}
      <div className="plan-briefs-open">
        {open.map((brief) => (
          <div key={`${brief.id}\n${briefRevision(brief)}`} className="plan-brief" data-brief={brief.id} data-step={brief.stage_id ?? undefined}>
            <BriefCard brief={brief} headingLevel={4} variant="compact" onOpen={sheet ? () => sheet.open(brief.id) : undefined} />
          </div>
        ))}
      </div>
      {history.length > 0 && (
        <>
          <div className="sec-head"><span>Answered</span></div>
          <ul className="plan-brief-history" aria-label="Answered briefs">
            {history.map((brief) => {
              const step = stepOf(brief);
              const at = briefCreatedAt(brief);
              return (
                <li key={brief.id} className="lrow sm" data-brief={brief.id} data-status={brief.status} title={historyLine(brief)}>
                  {brief.status === 'answered' ? <DoneMark /> : <UrgencyMark urgency={brief.urgency} />}
                  {step && <span className="plan-brief-step">{step}</span>}
                  <span className="t">{brief.title}</span>
                  <span className="plan-brief-outcome">{historyLine(brief)}</span>
                  {at !== undefined && <span className="meta">{shortElapsed(now - at)}</span>}
                </li>
              );
            })}
          </ul>
        </>
      )}
    </section>
  );
}
