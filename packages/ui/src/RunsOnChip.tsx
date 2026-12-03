import type { Stage } from './pipeline-model';

/** Start of the waiting reason of a held cloud step (the daemon's `cloud::CLOUD_WAIT`). */
export const CLOUD_WAIT = 'Waiting for cloud';

/** Hover text of a step's local/cloud chip (docs/adr/009-cloud-workers.md). */
export function runsOnTitle(stage: Pick<Stage, 'runsOn'>): string {
  return stage.runsOn === 'cloud'
    ? 'Runs as a Claude Code cloud session. It starts once cloud workers are on for the workspace and pushes are approved; while it waits, Run locally runs it here instead.'
    : 'Runs in a terminal on this PC.';
}

/**
 * Where a step's worker runs, read-only: "Cloud" or "Local". Shown only for
 * a step that chose one (`runs_on`); a step without one runs here, as every
 * step did before cloud workers. `cloudOnly` leaves out "Local" (the graph).
 */
export function RunsOnChip({ stage, cloudOnly = false }: { stage: Pick<Stage, 'runsOn'>; cloudOnly?: boolean }) {
  const runsOn = stage.runsOn;
  if (!runsOn || (cloudOnly && runsOn !== 'cloud')) return null;
  return (
    <span className={'plevel prun' + (runsOn === 'cloud' ? ' own' : '')} data-runs-on={runsOn} title={runsOnTitle(stage)}>
      <span className="sr-only">Runs on: </span>{runsOn === 'cloud' ? 'Cloud' : 'Local'}
    </span>
  );
}
