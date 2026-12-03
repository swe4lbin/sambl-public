import { useMemo } from 'react';
import { usePool } from './store';
import { checksOfRun } from './checks-model';
import { landPhase } from './overview-tree';
import { planStatus } from './plan-status';
import { compactDuration, doneSummary, graphColumns, stepCheckTicks, stepTimes, tileMark, type DoneSummary } from './pipeline-graph';
import { useNow } from './use-now';
import { StatusMark } from './StatusMark';

const VERIFY_WORD: Record<NonNullable<DoneSummary['verify']>, string> = {
  passed: 'Verify plan passed',
  failed: 'Verify plan failed',
  running: 'Verify plan running',
  skipped: 'Verify plan skipped',
};

/** The parts of the overview line, in order; each is real snapshot data or left out. */
export function summaryParts(summary: DoneSummary, land: 'none' | 'ready' | 'landed'): { key: string; text: string; tone?: 'bad' | 'dim' }[] {
  const parts: { key: string; text: string; tone?: 'bad' | 'dim' }[] = [
    { key: 'steps', text: `${summary.done}/${summary.total} steps${summary.skipped ? ` · ${summary.skipped} skipped` : ''}` },
  ];
  if (summary.wallMs !== null) parts.push({ key: 'wall', text: compactDuration(summary.wallMs) });
  if (summary.attempts) parts.push({ key: 'attempts', text: `${summary.attempts} worker attempt${summary.attempts === 1 ? '' : 's'}` });
  if (summary.checksPassed || summary.checksFailed) {
    parts.push({ key: 'checks', text: `checks ${summary.checksPassed} passed` });
    if (summary.checksFailed) parts.push({ key: 'checks-failed', text: `${summary.checksFailed} failed`, tone: 'bad' });
  }
  if (summary.verify) parts.push({ key: 'verify', text: VERIFY_WORD[summary.verify], tone: summary.verify === 'failed' ? 'bad' : undefined });
  parts.push({ key: 'land', text: land === 'landed' ? 'Landed' : land === 'ready' ? 'Not landed' : 'Nothing to land', tone: land === 'landed' ? undefined : 'dim' });
  return parts;
}

function Mark({ mark }: { mark: 'done' | 'skipped' | 'fail' }) {
  return mark === 'fail' ? <StatusMark kind="failed" label="Checks failed" /> : <StatusMark kind={mark} />;
}

/**
 * A done plan's graph area: one summary line (steps, wall time from the first
 * start to the last finish, worker attempts, checks, Verify plan, landed) and
 * a dense map with a small tile per step (parallel groups stacked) that wraps
 * to the panel's width. Tiles carry `data-step`/`data-pane` for the terminal
 * peek and select their step on click. "Full graph" brings the normal graph
 * back (PlanGraphArea remembers the choice per plan).
 */
export function PlanDoneOverview({ selectedId, paneOf, onSelect, onFullGraph }: {
  selectedId: string | null;
  paneOf: Readonly<Record<string, string>>;
  onSelect: (stageId: string) => void;
  onFullGraph: () => void;
}) {
  const stages = usePool((s) => s.stages);
  const runId = usePool((s) => s.runId);
  const attempts = usePool((s) => s.attempts);
  const checks = usePool((s) => s.checks);
  const branches = usePool((s) => s.runs.find((run) => run.id === s.runId)?.branches);
  const now = useNow(60_000);
  const columns = useMemo(() => graphColumns(stages), [stages]);
  const runChecks = useMemo(() => checksOfRun(checks ?? [], runId), [checks, runId]);
  const summary = useMemo(() => doneSummary(stages, attempts, runChecks, runId, now), [stages, attempts, runChecks, runId, now]);
  const land = landPhase(planStatus(stages), branches);
  const parts = summaryParts(summary, land);
  let index = 0;
  return (
    <div className="gdone" data-land={land}>
      <div className="gdone-head">
        <svg className="done-mark" viewBox="0 0 12 12" aria-hidden="true"><path d="m2.5 6.3 2.4 2.4L9.7 3.8" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" /></svg>
        <p className="gdone-sum" aria-label={`Plan done: ${parts.map((part) => part.text).join(', ')}`}>
          {parts.map((part) => <span key={part.key} data-part={part.key} className={part.tone}>{part.text}</span>)}
        </p>
        <button type="button" className="btn sm ghost gdone-full" aria-pressed={false} title="Show every step as a node again (remembered for this plan)" onClick={onFullGraph}>Full graph</button>
      </div>
      <div className="gdone-map" role="list" aria-label="Steps">
        {columns.map((column, at) => (
          <span key={column.group ? `g:${column.group}:${at}` : column.stages[0].id} className={'gdone-col' + (column.stages.length > 1 ? ' group' : '')} data-group={column.stages.length > 1 ? column.group ?? undefined : undefined} role="presentation">
            {column.stages.map((stage) => {
              index += 1;
              const mark = tileMark(stage, stepCheckTicks(runChecks, runId, stage.id));
              const times = stepTimes(attempts, runId, stage.id, now);
              const pane = paneOf[stage.id];
              const label = [`Step ${index}: ${stage.title}`, mark === 'fail' ? 'latest check failed' : mark === 'skipped' ? 'Skipped' : 'Done', times.ms !== null ? compactDuration(times.ms) : '', times.attempts ? `${times.attempts} attempt${times.attempts === 1 ? '' : 's'}` : ''].filter(Boolean).join(' · ');
              return (
                <button
                  key={stage.id}
                  type="button"
                  role="listitem"
                  className={'gtile ' + mark + (selectedId === stage.id ? ' sel' : '')}
                  data-stage={stage.id}
                  data-step={stage.id}
                  data-peek=""
                  data-run={runId ?? undefined}
                  data-pane={pane ?? undefined}
                  data-mark={mark}
                  aria-current={selectedId === stage.id ? 'true' : undefined}
                  aria-label={label}
                  title={label}
                  onClick={() => onSelect(stage.id)}
                >
                  <span className="n num">{index}</span>
                  <Mark mark={mark} />
                </button>
              );
            })}
          </span>
        ))}
      </div>
    </div>
  );
}
