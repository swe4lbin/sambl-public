/**
 * The phone's Plans tab (v6, docs/mockups/v6): the plan list, then one
 * plan's screen. Near-monochrome rows on hairlines with the shared status
 * marks; amber only for needs-you marks and counts, muted red for failed.
 */
import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { usePool } from './store';
import { PLAN_STATUS_LABEL, countsAsNeed, stagesForRun, type NeedItem } from './plan-status';
import { LOOSE_SESSIONS, NowMark, sessionsByWorkspace, useSessionFacts, usePlanNow, useTreeModel, workspaceRows, type PlanFacts, type SessionFacts, type TableRow } from './OverviewTree';
import { needHeadline } from './overview-tree';
import { shortAge, type NowCell } from './overview-table';
import { openSessions, type SessionSummary } from './sessions-model';
import type { RunSummary } from './runs-model';
import { ContactHint, PinMark } from './PlanContact';
import { PlanCount, PlanGlyph, PlanSegments, sessionMeta } from './Sidebar';
import { SessionMark, StatusMark, MARK_LABEL } from './StatusMark';
import { LandButton, useLandPreview } from './LandControl';
import { PauseError } from './PauseControl';
import { BusyLabel, SlowHint, Spinner, StageCommandButton, useInflight, usePauseInflight, useStageInflight } from './Busy';
import { runKey, stageKey } from './inflight';
import { Icon } from './icons';
import { useNow } from './use-now';
import { stepMark, stepTime } from './phone-model';
import { BackButton, PHONE_NAV, TabIcon, openAgent, openChat, openNeeds, usePhone } from './phone-nav';
import type { Stage } from './pipeline-model';

/* ------------------------------------------------------------------ */
/* The list                                                            */
/* ------------------------------------------------------------------ */

/**
 * Every workspace's plans and sessions as the Overview orders them, one
 * 56 px row each: status mark, title (one line) with its tinted needs-you
 * count and a pin when kept, the Overview's Now line with the user's last
 * contact after it, done/total and the last activity.
 * Finished and archived plans fold behind one quiet line per workspace.
 */
export function PhonePlanList() {
  const model = useTreeModel();
  const allSessions = usePool((s) => s.sessions);
  const sessions = useMemo(() => openSessions(allSessions), [allSessions]);
  const sessionFacts = useSessionFacts(sessions);
  const now = useNow(15_000);
  const [unfolded, setUnfolded] = useState<Record<string, boolean>>({});
  const keys = useMemo(() => new Set(model.workspaces.map((workspace) => workspace.key)), [model.workspaces]);
  const grouped = useMemo(() => sessionsByWorkspace(sessions, keys), [sessions, keys]);
  const workspaces = grouped.loose.length ? [...model.workspaces, LOOSE_SESSIONS] : model.workspaces;
  return (
    <section className="ph-screen ph-board ph-plans" aria-label="Plans">
      {!workspaces.length && <p className="ph-empty">No plans yet. Start one from Sambl on the computer.</p>}
      {workspaces.map((workspace) => {
        const rows = workspaceRows(workspace, workspace.key ? grouped.byKey.get(workspace.key) ?? [] : grouped.loose);
        const active = rows.filter((row) => !row.folded);
        const folded = rows.filter((row) => row.folded);
        const open = !!unfolded[workspace.key];
        const foldText = [workspace.done.length ? `${workspace.done.length} done` : '', workspace.archived.length ? `${workspace.archived.length} archived` : ''].filter(Boolean).join(' · ');
        const row = (item: TableRow) => (item.kind === 'plan'
          ? <PlanListRow key={item.id} run={item.run!} facts={model.facts.get(item.id)} nested={item.nested} now={now} />
          : <SessionListRow key={item.id} session={item.session!} facts={sessionFacts.get(item.id)} now={now} />);
        return (
          <section key={workspace.key || 'loose'} className="ph-ws" aria-label={workspace.label} data-ws={workspace.key}>
            <h2 className="ph-ws-h"><span className="t">{workspace.label}</span><span className="num">{active.length}</span></h2>
            {!rows.length && <p className="ph-ws-empty">No plans.</p>}
            <ul className="ph-rows">{active.map(row)}</ul>
            {folded.length > 0 && (
              <button type="button" className="ph-fold" aria-expanded={open} onClick={() => setUnfolded((current) => ({ ...current, [workspace.key]: !open }))}>
                <span className={'ws-caret' + (open ? ' open' : '')} aria-hidden="true">›</span>{foldText}
              </button>
            )}
            {open && <ul className="ph-rows ph-rows-folded">{folded.map(row)}</ul>}
          </section>
        );
      })}
    </section>
  );
}

function PlanListRow({ run, facts, nested, now }: { run: RunSummary; facts?: PlanFacts; nested: boolean; now: number }) {
  if (!facts) return null;
  return <PlanListRowBody run={run} facts={facts} nested={nested} now={now} />;
}

function PlanListRowBody({ run, facts, nested, now }: { run: RunSummary; facts: PlanFacts; nested: boolean; now: number }) {
  const { cell } = usePlanNow(run.id, facts, now);
  const { summary } = facts;
  return (
    <li>
      <button type="button" className={'ph-prow' + (nested ? ' sub' : '')} data-plan={run.id} data-status={summary.status} data-unread={facts.unread || undefined}
        onClick={() => PHONE_NAV.plan(run.id)}>
        <PlanGlyph run={run} status={summary.status} waitTitle={facts.waitTitle} k={`plan:${run.id}`} progress={summary.total ? summary.done / summary.total : 0} />
        <span className="ph-prow-main">
          <span className="ph-prow-top">
            <span className="t">{run.title}</span>
            {run.kept && <PinMark />}
            {facts.needs > 0 && <span className="badge need" aria-label={`${facts.needs} need you`}>{facts.needs}</span>}
          </span>
          <span className="ph-prow-sub">
            <span className={'ph-prow-now ' + cell.kind}>{nowText(cell)}</span>
            <ContactHint run={run} now={now} />
          </span>
        </span>
        <span className="ph-prow-side">
          {summary.total > 0 ? <PlanCount done={summary.done} total={summary.total} /> : <span className="plan-count prog-n">–</span>}
          {facts.lastAt !== undefined && <time className="num">{shortAge(facts.lastAt, now)}</time>}
        </span>
      </button>
    </li>
  );
}

function SessionListRow({ session, facts, now }: { session: SessionSummary; facts?: SessionFacts; now: number }) {
  const state = facts?.state ?? 'idle';
  const questions = facts?.questions ?? 0;
  return (
    <li>
      <button type="button" className="ph-prow" data-session={session.id} data-state={state} onClick={() => PHONE_NAV.session(session.id)}>
        <SessionMark state={state} />
        <span className="ph-prow-main">
          <span className="ph-prow-top">
            <span className="t">{session.title}</span>
            {questions > 0 && <span className="badge need" aria-label={`${questions} need you`}>{questions}</span>}
          </span>
          <span className="ph-prow-now">{sessionMeta(session, null) || 'Session'}</span>
        </span>
        <span className="ph-prow-side">
          <span className="ph-prow-kind">session</span>
          {facts?.outputAt !== undefined && <time className="num">{shortAge(facts.outputAt, now)}</time>}
        </span>
      </button>
    </li>
  );
}

/** The Now line: "2 Implement retry · 17m", or why nothing runs. */
function nowText(cell: NowCell): string {
  const head = cell.n !== undefined ? `${cell.n} ${cell.label}` : cell.label;
  return [head, cell.meta, cell.others ? `+${cell.others} running` : ''].filter(Boolean).join(' · ');
}

/* ------------------------------------------------------------------ */
/* One plan                                                            */
/* ------------------------------------------------------------------ */

/**
 * One plan: a quiet header (back, title, status mark with progress; Chat,
 * Pause/Resume and Land once it is ready), what needs the user as tappable
 * rows, the steps that run or wait now with what their agents do (the
 * Overview's Now), then every step with its mark, kind and time; proposed
 * steps are accepted, edited or rejected here.
 */
export function PhonePlan({ runId }: { runId: string }) {
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === runId));
  const model = useTreeModel();
  const facts = model.facts.get(runId);
  const selected = usePool((s) => s.runId === runId);
  // Step edits and removals act on the selected plan.
  useEffect(() => { if (!selected) usePool.getState().selectRun(runId, 'orch'); }, [runId, selected]);
  if (!run || !facts) return null;
  return <PhonePlanBody run={run} facts={facts} />;
}

function PhonePlanBody({ run, facts }: { run: RunSummary; facts: PlanFacts }) {
  const runId = run.id;
  const stages = usePool((s) => stagesForRun(s, runId));
  const attempts = usePool((s) => s.attempts);
  const paneMeta = usePool((s) => s.paneMeta);
  const agentPanes = usePool((s) => s.agents);
  const conn = usePool((s) => s.conn);
  const preview = useLandPreview(runId)?.preview;
  const now = useNow(15_000);
  const { current } = usePlanNow(runId, facts, now);
  const { busy: pausing } = usePauseInflight(runId);
  const acceptAll = useInflight(runKey(runId, 'accept-all'));
  const canAct = conn === 'live' || conn === 'demo';
  const { summary } = facts;
  const proposed = stages.filter((stage) => !stage.accepted);
  const needs = facts.items.filter(countsAsNeed);
  const needStages = new Set(needs.flatMap((item) => (item.stageId ? [item.stageId] : [])));
  const hasAgent = (paneId: string | null) => !!paneId && agentPanes.some((agent) => agent.pane_id === paneId);
  const togglePause = () => {
    const state = usePool.getState();
    if (run.paused) state.resumePlan(runId, { source: 'plan' });
    else state.pausePlan(runId, { source: 'plan' });
  };
  const progress = `${PLAN_STATUS_LABEL[summary.status]}${run.paused && summary.status !== 'paused' ? ' · paused' : ''}`;
  return (
    <section className="ph-screen ph-plan" aria-labelledby="ph-plan-title" data-plan={runId} data-status={summary.status}>
      <header className="ph-subhead ph-plan-head">
        <BackButton label="All plans" onClick={() => usePhone.setState({ planId: null })} />
        <div className="ph-subtitle">
          <h1 id="ph-plan-title">{run.title}</h1>
          <span className={'ph-status ' + summary.status}>
            <PlanGlyph run={run} status={summary.status} waitTitle={facts.waitTitle} k={`plan:${runId}`} progress={summary.total ? summary.done / summary.total : 0} />
            <span className="ph-status-t">{progress}</span>
            {summary.total > 0 && <span className="num">{summary.done}/{summary.total}</span>}
          </span>
        </div>
        <div className="ph-plan-acts">
          <button type="button" className="ib ph-chat-action" data-chat={runId} aria-label={`Chat with the orchestrator of ${run.title}`} title="Chat" onClick={() => openChat(runId)}>
            <TabIcon tab="chat" />
          </button>
          {summary.status !== 'done' && (
            <button type="button" className={'ib ph-pause' + (run.paused ? ' on' : '')} aria-label={run.paused ? `Resume ${run.title}` : `Pause ${run.title}`}
              title={run.paused ? 'Resume: steps start again' : 'Pause: running steps finish, nothing new starts'}
              disabled={!canAct || pausing} aria-busy={pausing || undefined} onClick={togglePause}>
              {pausing ? <Spinner /> : <Icon name={run.paused ? 'resume' : 'pause'} />}
            </button>
          )}
          {facts.land === 'ready' && <LandButton runId={runId} title={run.title} preview={preview} />}
        </div>
      </header>
      {summary.total > 0 && (
        <div className="ph-plan-bar" title={`${summary.done} of ${summary.total} steps done`}>
          <PlanSegments done={summary.done} total={summary.total} running={summary.running} failed={stages.filter((stage) => stage.accepted && stage.status === 'failed').length} />
        </div>
      )}
      <PauseError runId={runId} source="plan" className="pause-error ph-pause-error" />

      {needs.length > 0 && (
        <section className="ph-block ph-plan-needs" aria-label="Needs you">
          <h2 className="ph-sec">Needs you <span className="num">{needs.length}</span></h2>
          <ul className="ph-rows">
            {needs.map((item) => <NeedRow key={item.key} item={item} runId={runId} now={now} />)}
          </ul>
        </section>
      )}

      <section className="ph-block ph-now" aria-label="Now">
        <h2 className="ph-sec">Now</h2>
        <ul className="ph-rows">
          {current.map((cell, index) => {
            const doing = (cell.paneId && paneMeta[cell.paneId]?.activityTitle) || (cell.kind === 'quiet' || !cell.stepId ? facts.said : undefined);
            const tappable = hasAgent(cell.paneId);
            const body = (
              <>
                <NowMark cell={cell} />
                <span className="ph-now-main">
                  <span className="ph-now-t">{cell.n !== undefined && <span className="n num">{cell.n}</span>}{cell.label}</span>
                  {doing && <span className="ph-now-doing">{doing}</span>}
                </span>
                {cell.meta && <span className="ph-now-meta num">{cell.meta}</span>}
              </>
            );
            return (
              <li key={cell.stepId ?? `quiet-${index}`}>
                {tappable
                  ? <button type="button" className="ph-now-row" data-step={cell.stepId} data-pane={cell.paneId ?? undefined} data-kind={cell.kind}
                      title="Open its terminal" onClick={() => openAgent(cell.paneId!)}>{body}</button>
                  : <div className="ph-now-row" data-step={cell.stepId} data-kind={cell.kind}>{body}</div>}
              </li>
            );
          })}
        </ul>
      </section>

      {(proposed.length > 1 || acceptAll) && (
        <button type="button" className="btn p ph-accept-all" disabled={!canAct || !!acceptAll} aria-busy={acceptAll ? true : undefined}
          onClick={() => void usePool.getState().stageAcceptAll(proposed.map((stage) => stage.id), runId)}>
          {acceptAll ? <BusyLabel label={acceptAll.label} /> : `Accept all ${proposed.length} proposed steps`}
        </button>
      )}
      <SlowHint entry={acceptAll} />
      <section className="ph-block" aria-label="Steps">
        <h2 className="ph-sec">Steps</h2>
        <ol className="ph-stages" aria-label={`Steps of ${run.title}`}>
          {stages.map((stage, index) => (
            <PhoneStage key={stage.id} n={index + 1} runId={runId} stage={stage} canAct={canAct} needs={needStages.has(stage.id)} time={stepTime(attempts, stage.id, now)} />
          ))}
          {!stages.length && <li className="ph-empty">No steps yet. The orchestrator proposes them.</li>}
        </ol>
      </section>
    </section>
  );
}

/** One need of the plan: its mark, kind, text and age. A brief opens on the Briefs tab; a proposed step scrolls to its row here. */
function NeedRow({ item, runId, now }: { item: NeedItem; runId: string; now: number }) {
  const brief = usePool((s) => (item.briefId ? s.briefs.find((candidate) => candidate.id === item.briefId) : undefined));
  const { label, text } = needHeadline(item, brief);
  const kind = item.kind === 'failed' ? 'failed' : item.kind === 'blocked' ? 'blocked' : 'need';
  const open = () => {
    const row = item.kind === 'approval' && item.stageId ? document.querySelector<HTMLElement>(`.ph-plan [data-stage="${CSS.escape(item.stageId)}"]`) : null;
    if (row) row.scrollIntoView?.({ block: 'center', behavior: 'smooth' });
    else openNeeds(runId, item.briefId);
  };
  return (
    <li>
      <button type="button" className="ph-need-row" data-need={item.key} data-brief={item.briefId} data-kind={item.kind} onClick={open}>
        <StatusMark kind={kind} label={label} />
        <span className="ph-need-main">
          <span className="ph-need-kind">{label}</span>
          <span className="ph-need-t">{text}</span>
        </span>
        {item.at !== undefined && <time className="num">{shortAge(item.at, now)}</time>}
        <svg className="icon ph-chev" viewBox="0 0 24 24" aria-hidden="true"><path d="m10 6 6 6-6 6" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
      </button>
    </li>
  );
}

const STAGE_STATUS: Record<string, string> = { queued: 'Queued', running: 'Running', blocked: 'Blocked', done: 'Done', failed: 'Failed', skipped: 'Skipped' };

function PhoneStage({ n, runId, stage, canAct, needs, time }: { n: number; runId: string; stage: Stage; canAct: boolean; needs: boolean; time: string }) {
  const [editing, setEditing] = useState(false);
  const [confirmReject, setConfirmReject] = useState(false);
  const [title, setTitle] = useState(stage.title);
  const [spec, setSpec] = useState(stage.spec);
  const accepting = useInflight(stageKey(stage.id, 'accept'));
  const busy = !!useStageInflight(stage.id);
  const proposed = !stage.accepted;
  // Accepting: shown as accepted at once; the snapshot settles it, a refusal reverts it.
  const status = proposed ? (accepting ? 'running' : 'proposed') : stage.status;
  const mark = accepting ? 'running' : stepMark(stage, needs);
  const word = proposed ? (accepting ? 'Approved, starting…' : 'Proposed') : needs && stage.status !== 'failed' && stage.status !== 'blocked' ? MARK_LABEL.need : STAGE_STATUS[stage.status] ?? stage.status;
  const saving = useInflight(stageKey(stage.id, 'edit'));
  const save = (event: FormEvent) => {
    event.preventDefault();
    if (!title.trim() || saving) return;
    void usePool.getState().stageEdit(stage.id, { kind: stage.kind, title, spec, parallelGroup: stage.parallelGroup ?? undefined })
      .then((refusal) => { if (!refusal) setEditing(false); });
  };
  return (
    <li className="ph-stage" data-stage={stage.id} data-status={status} data-mark={mark} aria-busy={busy || undefined}>
      {editing ? (
        <form className="ph-stage-edit" onSubmit={save}>
          <input aria-label="Step title" value={title} onChange={(event) => setTitle(event.target.value)} />
          <textarea aria-label="Step spec" rows={5} value={spec} onChange={(event) => setSpec(event.target.value)} />
          <div className="ph-row">
            <button type="submit" className="btn p sm" disabled={!title.trim() || !!saving} aria-busy={saving ? true : undefined}>{saving ? <BusyLabel label={saving.label} /> : 'Save'}</button>
            <button type="button" className="btn ghost sm" onClick={() => { setEditing(false); setTitle(stage.title); setSpec(stage.spec); }}>Cancel</button>
          </div>
        </form>
      ) : (
        <details>
          <summary>
            <StatusMark kind={mark} label={word} className="ph-stage-mark" progress={mark === 'running' && stage.total ? stage.done / stage.total : undefined} />
            <span className="ph-stage-main">
              <span className="ph-stage-t"><span className="n num">{n}</span>{stage.title}</span>
              <span className="ph-stage-sub">{[stage.kind, time].filter(Boolean).join(' · ')}</span>
            </span>
            <span className="ph-stage-s">{word}{stage.total > 0 && <span className="num">{stage.done}/{stage.total}</span>}</span>
          </summary>
          {stage.spec ? <p className="ph-stage-spec">{stage.spec}</p> : <p className="ph-stage-spec dim">No spec.</p>}
        </details>
      )}
      {proposed && !editing && (
        <div className="ph-row ph-stage-actions">
          <StageCommandButton stageId={stage.id} action="accept" label="Accept" className="btn p sm" disabled={!canAct} onClick={() => void usePool.getState().stageAccept(stage.id, runId)} />
          <button type="button" className="btn sm" disabled={!canAct || busy} onClick={() => setEditing(true)}>Edit</button>
          {confirmReject
            ? <StageCommandButton stageId={stage.id} action="remove" label="Confirm reject" className="btn sm bad" disabled={!canAct} onClick={() => void usePool.getState().stageRemove(stage.id)} />
            : <button type="button" className="btn ghost sm" disabled={!canAct || busy} onClick={() => setConfirmReject(true)}>Reject</button>}
        </div>
      )}
    </li>
  );
}
