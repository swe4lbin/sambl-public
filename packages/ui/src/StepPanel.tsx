import { useMemo, useState, type ReactNode } from 'react';
import { usePool } from './store';
import { StepNeeds } from './NeedsDrawer';
import { ActionButton, KIND_LABEL, SetupRows, StepDetailModal, type StepEditFields } from './StepDetail';
import { useStepActions } from './step-actions';
import { SlowHint, useStageInflight } from './Busy';
import { LinkBase, Markdown, SPEC_MARKDOWN } from './markdown';
import { latestAttemptOf, nodeTone, stepCheckTicks, stepElapsed, type CheckTick } from './pipeline-graph';
import { checksOfRun } from './checks-model';
import { shortElapsed } from './sidebar-model';
import { stalledSince, stalledTitle } from './stall-model';
import { INTERRUPTED_LABEL, stageInterrupted } from './plan-status';
import { TestLevelChip, TestLevelEditor, usePlanLevels } from './TestLevelChip';
import { RunsOnChip } from './RunsOnChip';
import { useNow } from './use-now';
import type { Stage } from './pipeline-model';
import type { StageAttempt } from './wire/snapshot';
import { StatusMark, stepMarkKind, type MarkKind } from './StatusMark';
import { agentGlyph } from './NeedsDrawer';
import { agentCliLabel } from './runs-model';
import { parseTime } from './plan-status';
import { Icon } from './icons';

const TONE_WORD: Record<string, string> = {
  proposed: 'Needs approval', waiting: 'Starting worker', queued: 'Queued', running: 'Running', blocked: 'Blocked', done: 'Done', failed: 'Failed', skipped: 'Skipped',
};

/** A step's state as the graph shows it: tone, word and status mark. */
export function stepState(stage: Stage, latest: StageAttempt | undefined, attempts: readonly StageAttempt[]) {
  const interrupted = stage.accepted && stageInterrupted(stage, attempts);
  const tone = nodeTone(stage, latest);
  const word = interrupted ? INTERRUPTED_LABEL : TONE_WORD[tone] ?? tone;
  return { tone, word, mark: stepMarkKind(tone) };
}

/**
 * A step's facts as a row of chips: state with elapsed time, stalled, the
 * worker agent, its pane, the attempt, items, test level and the check
 * ticks (a button: `onOpenChecks`). The plan panel's Step tab and the step
 * view (StepView) show the same row; `attemptsTotal` makes the attempt
 * chip read "attempt n of N".
 */
export function StepChips({ stage, paneId, attemptsTotal, pendingWord, onOpenChecks, onEditLevel }: {
  stage: Stage;
  paneId: string | null;
  attemptsTotal?: number;
  /** An approve in flight or queued (`useStepActions`): the state chip reads it until the snapshot settles. */
  pendingWord?: string;
  onOpenChecks: () => void;
  /** The test level chip edits it (until the step runs). */
  onEditLevel?: () => void;
}) {
  const runId = usePool((s) => s.runId);
  const attempts = usePool((s) => s.attempts);
  const checks = usePool((s) => s.checks);
  const panes = usePool((s) => s.core);
  const planLevels = usePlanLevels(runId);
  const now = useNow(10_000);
  const runAttempts = useMemo(() => attempts.filter((attempt) => attempt.run_id === runId), [attempts, runId]);
  const ticks = useMemo(() => stepCheckTicks(checksOfRun(checks ?? [], runId), runId, stage.id), [checks, runId, stage.id]);
  const latest = latestAttemptOf(runAttempts, runId, stage.id);
  const state = stepState(stage, latest, runAttempts);
  const { tone, mark } = pendingWord ? { tone: 'waiting', mark: 'waiting' as const } : state;
  const word = pendingWord ?? state.word;
  const elapsed = stepElapsed(latest, now);
  const stalled = latest && (latest.status === 'running' || latest.status === 'created') ? stalledSince(latest) : undefined;
  const who = latest?.agent_id || stage.owner;
  const pane = paneId ? panes.ordered().find((candidate) => candidate.id === paneId) : undefined;
  const passed = ticks.filter((tick) => tick.tick === 'pass').length;
  const failed = ticks.filter((tick) => tick.tick === 'fail').length;
  const running = ticks.filter((tick) => tick.tick === 'run').length;
  return (
    <div className="sp-chips">
      <span className={'chip sp-state ' + tone} data-tone={tone}><StatusMark kind={mark} label={word} />{word}{elapsed && <span className="num">{shortElapsed(elapsed.ms)}</span>}</span>
      {stalled !== undefined && <span className="chip need stalled-badge" title={stalledTitle(stalled, now)}>Stalled</span>}
      {who && <span className="chip mono" title={latest?.agent_id ? 'Worker agent' : 'Assigned'}>{who}</span>}
      {pane && <span className="chip num" title={`Terminal pane ${pane.id}`}>{pane.title}</span>}
      {latest && (attemptsTotal
        ? <span className="chip sp-attempt" title={`Attempt ${latest.number} · ${latest.status}`}>attempt <span className="mono">{latest.number}</span> of <span className="mono">{Math.max(attemptsTotal, latest.number)}</span></span>
        : <span className="chip mono" title={`Attempt ${latest.number} · ${latest.status}`}>↻ {latest.number}</span>)}
      {stage.total > 0 && <span className="chip num" title="Items done">{stage.done}<i>/</i>{stage.total}</span>}
      <TestLevelChip stage={stage} plan={planLevels} editable={!!onEditLevel} onEdit={onEditLevel ?? (() => undefined)} />
      <RunsOnChip stage={stage} />
      {ticks.length > 0 && (
        <button type="button" className={'chip sp-checks' + (failed ? ' failed' : '')} onClick={onOpenChecks} title="Show the checks of this step">
          {ticks.map((tick) => <i key={tick.id} className={'tk ' + tick.tick} aria-hidden="true" />)}
          <span>{[passed ? `${passed} passed` : '', failed ? `${failed} failed` : '', running ? `${running} running` : ''].filter(Boolean).join(' · ')}</span>
        </button>
      )}
    </div>
  );
}

const ATTEMPT_MARK: Record<StageAttempt['status'], MarkKind> = { created: 'waiting', running: 'running', succeeded: 'done', failed: 'failed', cancelled: 'skipped' };
const ATTEMPT_WORD: Record<StageAttempt['status'], string> = { created: 'Starting', running: 'Running', succeeded: 'Succeeded', failed: 'Failed', cancelled: 'Cancelled' };
const TICK_MARK: Record<CheckTick, MarkKind> = { pass: 'done', fail: 'failed', run: 'running' };
const TICK_WORD: Record<CheckTick, string> = { pass: 'passed', fail: 'failed', run: 'running' };
const clock = (at: string | null | undefined) => {
  const ms = parseTime(at);
  return ms === undefined ? '' : new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
};

/**
 * A step's facts in the Step tab (v6): a quiet label/value grid (status with
 * its mark and elapsed time, worker, terminal, attempt, items, testing level,
 * branch), then one check line with the latest check's mark and the counts
 * (a button: `onOpenChecks`, the Checks tab). The step view keeps the chips
 * of StepChips.
 */
export function StepFacts({ stage, paneId, pendingWord, onOpenChecks, onEditLevel }: {
  stage: Stage;
  paneId: string | null;
  /** An approve in flight or queued (`useStepActions`): the status reads it until the snapshot settles. */
  pendingWord?: string;
  onOpenChecks: () => void;
  /** The testing level edits it (until the step runs). */
  onEditLevel?: () => void;
}) {
  const runId = usePool((s) => s.runId);
  const attempts = usePool((s) => s.attempts);
  const checks = usePool((s) => s.checks);
  const panes = usePool((s) => s.core);
  const agents = usePool((s) => s.agents);
  const cli = usePool((s) => (paneId ? s.paneMeta[paneId]?.agentCli : undefined));
  const planLevels = usePlanLevels(runId);
  const now = useNow(10_000);
  const runAttempts = useMemo(() => attempts.filter((attempt) => attempt.run_id === runId), [attempts, runId]);
  const ticks = useMemo(() => stepCheckTicks(checksOfRun(checks ?? [], runId), runId, stage.id), [checks, runId, stage.id]);
  const latest = latestAttemptOf(runAttempts, runId, stage.id);
  const tries = runAttempts.filter((attempt) => attempt.stage_id === stage.id).length;
  const state = stepState(stage, latest, runAttempts);
  const { tone, mark } = pendingWord ? { tone: 'waiting', mark: 'waiting' as const } : state;
  const word = pendingWord ?? state.word;
  const elapsed = stepElapsed(latest, now);
  const stalled = latest && (latest.status === 'running' || latest.status === 'created') ? stalledSince(latest) : undefined;
  const who = latest?.agent_id || stage.owner;
  const profile = latest?.agent_id ? agents.find((agent) => agent.id === latest.agent_id)?.profile ?? '' : '';
  const pane = paneId ? panes.ordered().find((candidate) => candidate.id === paneId) : undefined;
  const branch = latest?.worktree?.branch;
  const passed = ticks.filter((tick) => tick.tick === 'pass').length;
  const failed = ticks.filter((tick) => tick.tick === 'fail').length;
  const running = ticks.filter((tick) => tick.tick === 'run').length;
  const last = ticks[ticks.length - 1];
  const counts: { key: string; node: ReactNode }[] = [
    ...(passed ? [{ key: 'pass', node: `${passed} passed` }] : []),
    ...(failed ? [{ key: 'fail', node: <><b className="n-bad">{failed}</b> failed</> }] : []),
    ...(running ? [{ key: 'run', node: `${running} running` }] : []),
  ];
  return (
    <>
      <dl className="sp-facts">
        <dt>Status</dt>
        <dd>
          <span className={'sp-state ' + tone} data-tone={tone}><StatusMark kind={mark} label={word} /><span>{word}{elapsed && <span className="sp-elapsed"> · {shortElapsed(elapsed.ms)}</span>}</span></span>
          {stalled !== undefined && <span className="stalled-badge" title={stalledTitle(stalled, now)}>Stalled</span>}
        </dd>
        {who && <>
          <dt>{latest?.agent_id ? 'Worker' : 'Assigned'}</dt>
          <dd title={latest?.agent_id ? 'Worker agent' : 'Assigned'}>
            {latest?.agent_id && <span className="ag" aria-hidden="true">{agentGlyph(cli, profile.split('·').pop() ?? profile)}</span>}
            <span className="sp-ellipsis">{who}{cli && <span className="sp-cli"> · {agentCliLabel(cli)}</span>}</span>
          </dd>
        </>}
        {pane && <><dt>Terminal</dt><dd title={`Terminal pane ${pane.id}`}><span className="sp-ellipsis">{pane.title}</span></dd></>}
        {latest && <><dt>Attempt</dt><dd className="sp-attempt" title={`Attempt ${latest.number} · ${latest.status}`}>{latest.number} of {Math.max(tries, latest.number)}</dd></>}
        {stage.total > 0 && <><dt>Items</dt><dd title="Items done">{stage.done} of {stage.total}</dd></>}
        <dt>Testing</dt>
        <dd><TestLevelChip stage={stage} plan={planLevels} editable={!!onEditLevel} onEdit={onEditLevel ?? (() => undefined)} /></dd>
        {stage.runsOn && <><dt>Runs on</dt><dd><RunsOnChip stage={stage} /></dd></>}
        {stage.localReason && <><dt>Local because</dt><dd className="sp-local-reason">{stage.localReason}</dd></>}
        {branch && <><dt>Branch</dt><dd className="sp-branch" title={branch}><span className="sp-ellipsis">{branch}</span></dd></>}
      </dl>
      {last && (
        <button type="button" className={'sp-checks' + (failed ? ' failed' : '')} onClick={onOpenChecks} title="Show the checks of this step">
          <StatusMark kind={TICK_MARK[last.tick]} label={`Latest check ${TICK_WORD[last.tick]}`} />
          <span className="sp-check-t"><span className="sp-check-id">{last.id}</span>{counts.map((part, index) => <span key={part.key}>{index ? ', ' : ' · '}{part.node}</span>)}</span>
          <span className="grow" />
          <span className="sp-check-log">Log<Icon name="chevron" /></span>
        </button>
      )}
    </>
  );
}

/** The step's attempts, newest first: mark, id, when it started (or how it ended). */
function StepAttempts({ stageId }: { stageId: string }) {
  const runId = usePool((s) => s.runId);
  const attempts = usePool((s) => s.attempts);
  const mine = useMemo(() => attempts.filter((attempt) => attempt.run_id === runId && attempt.stage_id === stageId).reverse(), [attempts, runId, stageId]);
  if (!mine.length) return null;
  return (
    <section className="sp-attempts" aria-label="Attempts">
      <h4 className="sp-h">Attempts</h4>
      <ul>
        {mine.map((attempt) => {
          const started = clock(attempt.started_at);
          const finished = clock(attempt.finished_at);
          const word = ATTEMPT_WORD[attempt.status];
          const active = attempt.status === 'running' || attempt.status === 'created';
          return (
            <li key={attempt.id} data-attempt={attempt.id} data-status={attempt.status}>
              <StatusMark kind={ATTEMPT_MARK[attempt.status]} label={word} />
              <span className="sp-att-id">{attempt.id}</span>
              <span className="grow" />
              <span className="sp-att-when">{active || !finished ? (started ? `started ${started}` : word.toLowerCase()) : `${word.toLowerCase()} ${finished}`}</span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/**
 * The Step tab of the plan panel (v6): the selected step's kind and title,
 * its facts as a quiet label/value grid with the check line (StepFacts), one
 * row of plain buttons (Terminal opens the worker's terminal tab, Open step
 * shows it big in the step view; approve, start, retry, mark done, edit,
 * remove, move earlier or later, which dragging its graph node and Alt+H/L
 * do too), its open briefs answerable in place (StepNeeds), setup rows,
 * failure, spec and its attempts.
 */
export function StepPanel({ stageId, paneId, onOpenStep, onOpenTerminal, onOpenChecks }: {
  stageId: string | null;
  paneId: string | null;
  onOpenStep: () => void;
  onOpenTerminal: () => void;
  onOpenChecks: () => void;
}) {
  const stages = usePool((s) => s.stages);
  const index = stages.findIndex((stage) => stage.id === stageId);
  const stage = index >= 0 ? stages[index] : undefined;
  if (!stage) {
    return <div className="step-panel step-panel-empty"><b>No step selected</b><p>Click a step in the graph, or move with H and L.</p></div>;
  }
  return <StepPanelBody key={stage.id} stage={stage} index={index} paneId={paneId} onOpenStep={onOpenStep} onOpenTerminal={onOpenTerminal} onOpenChecks={onOpenChecks} />;
}

/**
 * Why a created attempt has no worker yet. The heading names the real wait;
 * only a checkout held by a worker has an agent to open (its id, in
 * parentheses, ends the reason or its first sentence).
 */
function StepWait({ reason }: { reason: string }) {
  const agents = usePool((s) => s.agents);
  const checkoutWait = reason.startsWith('Waiting for checkout held by ');
  const heading = checkoutWait ? 'Waiting for checkout' : reason.startsWith('Waiting for memory') ? 'Waiting for memory' : 'Waiting';
  const blockingId = checkoutWait ? reason.match(/\(([^()]*)\)(?:$|\. )/)?.[1] : undefined;
  const blocking = blockingId ? agents.find((agent) => agent.id === blockingId) : undefined;
  const openBlocking = () => {
    if (!blocking) return;
    const pane = usePool.getState().core.ordered().find((item) => item.id === blocking.pane_id && item.runId === blocking.run_id);
    if (!pane) return;
    usePool.getState().setView('work');
    usePool.getState().focusPane(pane.id);
  };
  return (
    <div className="p-error" role="status">
      <b>{heading}</b>
      <p>{reason}</p>
      {blocking && <button className="btn sm" type="button" onClick={openBlocking}>Open blocking agent</button>}
    </div>
  );
}

function StepPanelBody({ stage, index, paneId, onOpenStep, onOpenTerminal, onOpenChecks }: {
  stage: Stage;
  index: number;
  paneId: string | null;
  onOpenStep: () => void;
  onOpenTerminal: () => void;
  onOpenChecks: () => void;
}) {
  const runId = usePool((s) => s.runId);
  const root = usePool((s) => s.runs.find((run) => run.id === s.runId)?.root || undefined);
  const attempts = usePool((s) => s.attempts);
  const stageEdit = usePool((s) => s.stageEdit);
  const commandError = usePool((s) => s.stageStatusErrors[stage.id]);
  const inflight = useStageInflight(stage.id);
  const planLevels = usePlanLevels(runId);
  const [editing, setEditing] = useState(false);
  const [levelEditing, setLevelEditing] = useState(false);
  const step = useStepActions(stage.id, { onEdit: () => setEditing(true), onRemove: () => setEditing(false) });
  const latest = latestAttemptOf(attempts, runId, stage.id);
  const setups = latest?.setup ?? [];
  const failure = stage.status === 'failed' && latest?.status === 'failed' ? latest.exit_reason : undefined;
  // The level is fixed when an attempt starts: editable until the step runs.
  const canEditLevel = !!step?.canEdit && stage.status !== 'skipped';
  const saveEdit = (fields: StepEditFields) => stageEdit(stage.id, fields).then((refusal) => {
    if (!refusal) setEditing(false);
    return refusal;
  });
  return (
    <LinkBase value={root}>
      <div className="step-panel" data-step={stage.id} data-pane={paneId ?? undefined} aria-busy={inflight ? true : undefined}>
        <p className="sp-kicker">
          <span>{index + 1}</span>
          <span className="sp-kind">{KIND_LABEL[stage.kind] ?? stage.kind}</span>
          {stage.parallelGroup && <span title="Parallel group">∥ {stage.parallelGroup}</span>}
          {stage.accepted && stage.autoAccepted && <span className="badge pauto" title="Accepted automatically when proposed: auto-accept stages is on for this plan">Auto-accepted</span>}
          {stage.autoAdded && <span className="badge pauto" title="Added by Sambl: it runs the final checks itself and starts an agent only if they fail. Remove it to skip the final verification of this plan.">Auto-added</span>}
          <span className="grow" />
          <span className="sp-keys" aria-hidden="true" title="H and L move between steps"><span className="kbd">H</span><span className="kbd">L</span></span>
        </p>
        <h3 className="sp-title">{stage.title}</h3>
        <StepFacts stage={stage} paneId={paneId} pendingWord={step?.pendingWord} onOpenChecks={onOpenChecks} onEditLevel={canEditLevel ? () => setLevelEditing((open) => !open) : undefined} />
        {levelEditing && canEditLevel && <TestLevelEditor stage={stage} plan={planLevels} onClose={() => setLevelEditing(false)} />}
        <div className="sp-act-row">
          <div className="sp-actions">
            {paneId && <button type="button" className="btn sm" onClick={onOpenTerminal}><Icon name="terminal" />Terminal</button>}
            <button type="button" className="btn sm sp-open" onClick={onOpenStep} title="Details beside its terminal, at full height">Open step</button>
          </div>
          {step && (step.actions.length > 0 || step.moves.length > 0) && (
            <div className="sp-step-actions" role="group" aria-label={`Step ${index + 1} actions`}>
              {step.actions.map((action) => <ActionButton key={action.label} action={action} className={'btn sm' + (action.danger ? ' ghost danger' : '')} />)}
              {step.moves.map((action) => <ActionButton key={action.label} action={action} className="btn sm ghost sp-move" />)}
              <SlowHint entry={inflight} />
            </div>
          )}
        </div>
        {commandError && <p className="p-command-error" role="alert" title={commandError}>{commandError}</p>}
        <StepNeeds runId={runId} stageId={stage.id} variant="compact" />
        {latest?.status === 'created' && latest.exit_reason && <StepWait reason={latest.exit_reason} />}
        {failure && <div className="p-error" role="status"><b>Worker attempt failed</b><p>{failure}</p></div>}
        <SetupRows setups={setups} />
        <section className="sp-spec" aria-label="Specification">
          <h4 className="sp-h">Spec</h4>
          {stage.spec ? <div className="sp-spec-text"><Markdown text={stage.spec} options={SPEC_MARKDOWN} /></div> : <p className="pnote">No specification provided.</p>}
        </section>
        <StepAttempts stageId={stage.id} />
        {editing && step && (
          <StepDetailModal
            stage={stage}
            index={index}
            tone={step.tone}
            statusWord={step.word}
            assigned={step.who}
            setups={setups}
            actions={step.actions}
            agent={null}
            onOpenAgent={() => undefined}
            editing
            onCancelEdit={() => setEditing(false)}
            onSave={saveEdit}
            onClose={() => setEditing(false)}
          />
        )}
      </div>
    </LinkBase>
  );
}
