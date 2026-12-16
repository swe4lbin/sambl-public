import { useEffect, useMemo, useState, type KeyboardEvent, type MouseEvent, type ReactNode } from 'react';
import { usePool } from './store';
import type { AttentionItem } from './attention-model';
import { workspaceKey } from './runs-model';
import {
  CHECK_STATE_LABEL, appendLog, canRerun, cancelCheck, checkElapsed, checkKind, checkLanes, checkLevel, checkTitle, checksOfRun,
  detailsTrimmed, fetchCheck, fetchCheckLog, formatDuration, isQueued, keptPasses, laneOrder, proposeCheckFix, queueWait, rerunCheck, testCommands,
  type Check, type CheckLane, type FixTarget,
} from './checks-model';
import { StatusMark, wordLabel, type MarkKind } from './StatusMark';
import './checks.css';

/** How often a running check's log is read again. */
export const CHECK_LOG_POLL_MS = 1500;

const errorText = (error: unknown) => error instanceof Error ? error.message : String(error);

/** A running check's log, read from its end and then followed while it runs. */
function useLiveLog(checkId: string): { text: string; error: string | null } {
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    let after: number | undefined;
    let kept = '';
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      try {
        const chunk = await fetchCheckLog(checkId, after, after == null ? 32 * 1024 : undefined);
        if (!alive) return;
        kept = appendLog(kept, chunk.text);
        after = chunk.end;
        setText(kept);
        setError(null);
        if (!chunk.running) return;
      } catch (failure) {
        if (!alive) return;
        setError(errorText(failure));
      }
      timer = setTimeout(() => void tick(), CHECK_LOG_POLL_MS);
    };
    void tick();
    return () => { alive = false; if (timer) clearTimeout(timer); };
  }, [checkId]);
  return { text, error };
}

/** `check` with its step results and log tail, read whole when the snapshot left them out. */
function useWholeCheck(check: Check): Check {
  const [whole, setWhole] = useState<Check | null>(null);
  const trimmed = detailsTrimmed(check);
  useEffect(() => {
    setWhole(null);
    if (!trimmed) return;
    let alive = true;
    fetchCheck(check.id).then((read) => { if (alive && read) setWhole(read); }).catch(() => {});
    return () => { alive = false; };
  }, [check.id, trimmed]);
  return trimmed && whole?.id === check.id ? whole : check;
}

/** A clock that ticks every second while mounted (elapsed times of running checks). */
function useNow(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);
  return now;
}

/**
 * Where a check of a workspace with a check host ran: "on <host>", or why
 * its remote steps ran on this PC (docs/adr/007-remote-check-host.md, 6).
 */
export function checkPlacement(check: Check): { text: string; fallback: boolean } | null {
  const remote = check.remote;
  if (!remote) return null;
  const fallback = remote.fallback?.trim();
  if (!fallback) return { text: `on ${remote.host}`, fallback: false };
  // The daemon's reason already ends with ": ran here" (or "not run here").
  return { text: /\b(ran|run) here\b/.test(fallback) ? fallback : `ran here: ${fallback}`, fallback: true };
}

function CheckPlace({ check }: { check: Check }) {
  const place = checkPlacement(check);
  if (!place) return null;
  return <small className="check-remote" data-fallback={place.fallback || undefined} title={place.text}>{place.text}</small>;
}

/** "13:05" of an epoch-ms text. */
const clockTime = (ms: string) => new Date(Number(ms)).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

/**
 * Why a running check does not run yet: it waits for its check host (the
 * host's fallback is wait), for memory on this PC, or for a slot.
 */
export function queuedText(check: Check): string | null {
  const wait = check.host_wait;
  if (wait) {
    return `Waiting for the check host ${wait.host}: ${wait.reason}. Down since ${clockTime(wait.down_since)}, probing it every ${formatDuration(wait.probe_every_secs * 1000)}. It runs there once the host answers, never on this PC; its time limit runs only while it runs.`;
  }
  // "waiting: memory, 3.0 GiB free, ...; it starts by itself once that is free";
  // a light check's "(1.5 GiB commit floor + 1.0 GiB for a light check)".
  if (check.waiting_for?.startsWith('waiting: memory, ')) {
    return `Queued: waiting for memory, ${check.waiting_for.slice('waiting: memory, '.length)}.`;
  }
  if (check.waiting_for) return `Queued: ${check.waiting_for}. It starts by itself when a slot is free.`;
  return null;
}

/** The row's state word: running, queued, waiting for the check host, or how it ended. */
export function checkStateWord(check: Check): string {
  if (check.host_wait) return 'waiting for the check host';
  if (check.waiting_for) return 'queued';
  return CHECK_STATE_LABEL[check.status].toLowerCase();
}

/** The status mark: the turning arc while it runs, red only for a failure, grey for queued, waiting and done. */
function StateMark({ check }: { check: Check }) {
  const state = check.status;
  const queued = isQueued(check);
  const kind: MarkKind = state === 'running' ? (queued ? (check.host_wait ? 'waiting' : 'queued') : 'running')
    : state === 'fail' || state === 'timeout' ? 'failed'
    : state === 'pass' ? 'done'
    : 'skipped';
  return <StatusMark kind={kind} className="check-mark" label={wordLabel(checkStateWord(check))} data-state={queued ? 'queued' : state} />;
}

/** The lane's head: the place, its slots, and how many checks run and wait there. */
function LaneHead({ lane }: { lane: CheckLane }) {
  const facts: string[] = [];
  if (lane.slots != null) facts.push(lane.host ? `${lane.slots} ${lane.slots === 1 ? 'slot' : 'slots'}` : `${lane.slots} heavy ${lane.slots === 1 ? 'slot' : 'slots'}`);
  if (lane.running.length) facts.push(`${lane.running.length} running`);
  if (lane.queued.length) facts.push(`${lane.queued.length} queued`);
  return <div className="check-lane-head sec-head">
    <span className="check-lane-name">{lane.host ? <span className="mono">{lane.host}</span> : 'This PC'}</span>
    {facts.length > 0 && <span className="n check-lane-facts">{facts.join(' · ')}</span>}
  </div>;
}

/** A mono link to a plan or a step; it does not select the row it sits in. */
function StepLink({ title, onOpen, what = 'step' }: { title: string; onOpen?: () => void; what?: 'step' | 'plan' }) {
  const open = (event: MouseEvent) => { event.stopPropagation(); onOpen?.(); };
  return <button type="button" className="mono check-link" data-what={what} disabled={!onOpen} onClick={open} title={`Open ${what} ${title}`}>{title}</button>;
}

/** The detail head's "plan › step" links. */
function WhereLinks({ planTitle, stageTitle, onOpenPlan, onOpenStage }: { planTitle: string; stageTitle?: string; onOpenPlan: () => void; onOpenStage?: () => void }) {
  return <span className="check-where">
    <StepLink title={planTitle} onOpen={onOpenPlan} what="plan" />
    {stageTitle && <><span className="faint" aria-hidden="true">›</span><StepLink title={stageTitle} onOpen={onOpenStage} /></>}
  </span>;
}

/** One check as a 28 px row: mark, kind, step link, level, commands, duration or queue wait. */
function CheckRow({ check, stageTitle, selected, now, onSelect, onOpenStage }: {
  check: Check; stageTitle?: string; selected: boolean; now: number; onSelect: () => void; onOpenStage?: () => void;
}) {
  const tests = testCommands(check);
  const wait = queueWait(check, now);
  const failed = check.status === 'fail' || check.status === 'timeout';
  // The failing command is named when it is not the only one anyway.
  const failing = failed && check.failing_command && !(tests.length === 1 && tests[0] === check.failing_command) ? check.failing_command : null;
  return <li className="check-row" data-state={check.status} data-queued={isQueued(check) || undefined} data-selected={selected || undefined}>
    <div className="lrow check-row-head" role="option" aria-selected={selected} data-check={check.id} onClick={onSelect} title={`${checkTitle(check, stageTitle)} · ${check.id} · ${checkStateWord(check)}`}>
      <StateMark check={check} />
      <span className="check-row-kind">{checkKind(check)}</span>
      {stageTitle && <StepLink title={stageTitle} onOpen={onOpenStage} />}
      {checkLevel(check) && <span className="chip check-level">{checkLevel(check)}</span>}
      <span className="t check-row-commands" title={tests.join('\n')}>{tests.join(' · ')}</span>
      {failing && <span className="check-failing mono" title={failing}>{failing}</span>}
      <span className="meta check-duration" title={isQueued(check) ? 'Waited for its turn' : check.status === 'running' ? 'Running for' : 'Took'}>
        {wait != null ? `waited ${formatDuration(wait)}` : formatDuration(checkElapsed(check, now))}
      </span>
    </div>
  </li>;
}

/** The selected check: commands with how each ended, where it ran, its log tail and its actions. */
interface DetailProps { check: Check; title: string; live: boolean; now: number; where: ReactNode }

function CheckDetail(props: DetailProps) {
  return props.check.status === 'running' ? <RunningDetail {...props} /> : <FinishedDetail {...props} />;
}

function CheckSteps({ check }: { check: Check }) {
  return <ol className="check-steps">{check.commands.map((step, index) => {
    const result = check.results?.find((candidate) => candidate.index === index);
    const command = `${step.kind === 'setup' ? 'setup: ' : step.kind === 'merge' ? 'merge: ' : ''}${step.command}`;
    const outcome = result ? `${CHECK_STATE_LABEL[result.status]} · ${formatDuration(result.duration_ms)}${result.detail ? ` · ${result.detail}` : ''}` : 'not run';
    return <li key={index} data-state={result?.status ?? 'not-run'}>
      <code title={command}>{command}</code>
      <small className="mono" title={outcome}>{outcome}</small>
      {result?.host && <span className="check-step-host" title={`Ran on ${result.host}`}>on {result.host}</span>}
    </li>;
  })}</ol>;
}

function DetailNotes({ check }: { check: Check }) {
  return <>
    {check.memory_limit_hit && <small className="check-memory">{check.memory_limit_hit}</small>}
    {check.checkout_changes && <small className="check-checkout">{check.checkout_changes}</small>}
    {check.no_slot && <small className="check-no-slot">Light: {check.no_slot}</small>}
    {(check.skipped ?? []).map((note) => <small key={note} className="check-skipped">Not run: {note}</small>)}
    {(check.trees ?? []).map((tree) => <small key={tree.repo ?? ''} className="check-tree" data-kept={tree.unchanged_since ? 'true' : undefined}>
      {tree.repo || 'Plan'}: {tree.reason}
    </small>)}
    <CheckPlace check={check} />
  </>;
}

function RunningDetail({ check, title, live, now, where }: DetailProps) {
  const { text, error } = useLiveLog(check.id);
  const [cancelling, setCancelling] = useState(false);
  const [cancelError, setCancelError] = useState<string | null>(null);
  useEffect(() => { setCancelling(false); setCancelError(null); }, [check.id]);
  const cancel = () => {
    setCancelling(true);
    setCancelError(null);
    cancelCheck(check.id).catch((failure) => { setCancelError(errorText(failure)); setCancelling(false); });
  };
  const queued = queuedText(check);
  return <article className="check-detail check-running" aria-label={`${title}: ${checkStateWord(check)}`}>
    <header className="check-head">
      <StateMark check={check} />
      <b>{checkKind(check)}</b>
      <small className="mono">{check.id} · {formatDuration(checkElapsed(check, now))} of {formatDuration(check.timeout_secs * 1000)}</small>
      <button type="button" className="btn sm" disabled={!live || cancelling} title="Stop it: its commands' process trees are killed" onClick={cancel}>
        {cancelling ? 'Cancelling…' : 'Cancel'}
      </button>
    </header>
    {where}
    {queued && <p className="check-queued" data-host-wait={check.host_wait ? 'true' : undefined} role="status">{queued}</p>}
    <CheckSteps check={check} />
    <DetailNotes check={check} />
    <pre className="check-log" aria-label={`Log of ${check.id}`} aria-live="off">{text || 'Waiting for output'}</pre>
    {error && <small className="check-error" role="alert">Log not read: {error}</small>}
    {cancelError && <small className="check-error" role="alert">Not cancelled: {cancelError}</small>}
    <small className="check-path mono">{check.log_path}</small>
  </article>;
}

function FinishedDetail({ check: shown, title, live, where }: DetailProps) {
  const check = useWholeCheck(shown);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState(false);
  useEffect(() => { setError(null); setPending(false); }, [check.id]);
  const rerun = (full = false) => {
    setPending(true);
    setError(null);
    rerunCheck(check.id, full).catch((failure) => setError(errorText(failure))).finally(() => setPending(false));
  };
  const kept = keptPasses(check);
  return <article className="check-detail" aria-label={`${title}: ${checkStateWord(check)}`} data-state={check.status}>
    <header className="check-head">
      <StateMark check={check} />
      <b>{checkKind(check)}</b>
      <small className="mono">{check.id} · {CHECK_STATE_LABEL[check.status]} · {formatDuration(checkElapsed(check, Date.now()))}</small>
      {canRerun(check) && <button type="button" className="btn sm" disabled={!live || pending} onClick={() => rerun()}>Run again</button>}
      {canRerun(check) && kept > 0 && <button type="button" className="btn sm" disabled={!live || pending}
        title={`${kept} command${kept === 1 ? ' was' : 's were'} not run: their repos were unchanged since an earlier pass. Run every command.`}
        onClick={() => rerun(true)}>Run in full</button>}
    </header>
    {where}
    <CheckSteps check={check} />
    <DetailNotes check={check} />
    {check.last_lines && <pre className="check-log" aria-label={`Last lines of ${check.id}`}>{check.last_lines}</pre>}
    <small className="check-path mono">{check.log_path}</small>
    {error && <small className="check-error" role="alert">Not started: {error}</small>}
  </article>;
}

/**
 * A plan's Checks view: the checks the daemon runs itself for it, in a lane
 * per place they run (this PC's heavy-job slots, the check host), running
 * first, then queued, then the history; the selected one shows its
 * commands and log. J/K move the selection.
 */
export function PlanChecks({ runId }: { runId: string }) {
  const all = usePool((s) => s.checks);
  const stages = usePool((s) => s.stages);
  const conn = usePool((s) => s.conn);
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === runId));
  const host = usePool((s) => s.globalSettings.check_host);
  const heavySlots = usePool((s) => s.globalSettings.max_heavy_jobs);
  const workspaceHost = usePool((s) => s.workspaceCheckHosts[workspaceKey(run?.root, runId)]);
  const openStage = usePool((s) => s.openStage);
  const selectRun = usePool((s) => s.selectRun);
  const checks = useMemo(() => checksOfRun(all ?? [], runId), [all, runId]);
  const hostOn = !!host && host.enabled !== false && workspaceHost?.enabled !== false;
  const lanes = useMemo(() => checkLanes(checks, {
    heavySlots,
    host: hostOn ? { destination: host.destination, slots: host.slots ?? 1 } : null,
  }), [checks, heavySlots, hostOn, host]);
  const order = useMemo(() => laneOrder(lanes), [lanes]);
  const [open, setOpen] = useState(true);
  const [chosen, setChosen] = useState<string | null>(null);
  const now = useNow();
  if (!checks.length) return null;
  const live = conn === 'live';
  const titleOf = (check: Check) => checkTitle(check, stages.find((stage) => stage.id === check.stage_id)?.title);
  const running = checks.filter((check) => check.status === 'running');
  const history = checks.filter((check) => check.status !== 'running');
  const failed = history.length && history[0].status !== 'pass';
  // The chosen check, else the first one whose commands run, else the first queued, else the newest.
  const selected = order.find((check) => check.id === chosen) ?? running.find((check) => !isQueued(check)) ?? running[0] ?? order[0];
  const stageOf = (check: Check) => stages.find((candidate) => candidate.id === check.stage_id);
  const onKey = (event: KeyboardEvent<HTMLDivElement>) => {
    const target = event.target as HTMLElement;
    if (target.closest('input, textarea, [contenteditable="true"]')) return;
    const key = event.key;
    const step = key === 'j' || key === 'ArrowDown' ? 1 : key === 'k' || key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const index = order.findIndex((check) => check.id === selected?.id);
    const next = order[Math.max(0, Math.min(order.length - 1, index + step))];
    if (next) setChosen(next.id);
  };
  const planTitle = run?.title ?? runId;
  return <section className="checks" aria-label="Checks">
    <button type="button" className="attempt-head" aria-expanded={open} onClick={() => setOpen((value) => !value)}>
      <span className={'attempt-caret' + (open ? ' on' : '')} aria-hidden="true">›</span>
      <span>Checks</span>
      <span className="attempt-count">{checks.length}</span>
      {running.length > 0 && <span className="attempt-live">{running.length} running</span>}
      {!running.length && failed ? <span className="checks-last-failed">last {CHECK_STATE_LABEL[history[0].status].toLowerCase()}</span> : null}
      <span className="attempt-hint">Test runs Sambl does itself</span>
    </button>
    {open && <div className="checks-body" tabIndex={0} onKeyDown={onKey} aria-label="Checks by place" aria-keyshortcuts="j k">
      <div className="check-lanes">
        {lanes.map((lane) => <div key={lane.host ?? 'local'} className="check-lane" data-place={lane.host ? 'host' : 'local'} data-host={lane.host ?? undefined}>
          <LaneHead lane={lane} />
          {(lane.running.length + lane.queued.length + lane.finished.length) > 0
            ? <ol className="check-rows" role="listbox" aria-label={lane.host ? `Checks on ${lane.host}` : 'Checks on this PC'}>
              {[...lane.running, ...lane.queued, ...lane.finished].map((check) => {
                const stage = stageOf(check);
                return <CheckRow key={check.id} check={check} stageTitle={stage?.title} selected={selected?.id === check.id} now={now}
                  onSelect={() => setChosen(check.id)} onOpenStage={stage ? () => openStage(runId, stage.id) : undefined} />;
              })}
            </ol>
            : <p className="check-lane-empty faint">No check here yet</p>}
        </div>)}
      </div>
      {selected && <CheckDetail key={selected.id} check={selected} title={titleOf(selected)} live={live} now={now}
        where={<WhereLinks planTitle={planTitle} stageTitle={stageOf(selected)?.title} onOpenPlan={() => selectRun(runId, 'orch')}
          onOpenStage={stageOf(selected) ? () => openStage(runId, stageOf(selected)!.id) : undefined} />} />}
      <p className="check-keys faint"><kbd className="kbd">J</kbd><kbd className="kbd">K</kbd> move</p>
    </div>}
  </section>;
}

/**
 * One step's checks (the step view): the same rows as the plan's Checks
 * view, newest first with the running ones on top, and the selected one's
 * commands, log and actions under them. J/K move the selection.
 */
export function StepChecks({ runId, stageId }: { runId: string; stageId: string }) {
  const all = usePool((s) => s.checks);
  const conn = usePool((s) => s.conn);
  const stageTitle = usePool((s) => s.stages.find((stage) => stage.id === stageId)?.title);
  const checks = useMemo(() => {
    const own = checksOfRun(all ?? [], runId).filter((check) => check.stage_id === stageId);
    return [...own.filter((check) => check.status === 'running'), ...own.filter((check) => check.status !== 'running')];
  }, [all, runId, stageId]);
  const [chosen, setChosen] = useState<string | null>(null);
  const now = useNow();
  if (!checks.length) return null;
  const selected = checks.find((check) => check.id === chosen) ?? checks.find((check) => check.status === 'running' && !isQueued(check)) ?? checks[0];
  const onKey = (event: KeyboardEvent<HTMLDivElement>) => {
    const key = event.key;
    const step = key === 'j' || key === 'ArrowDown' ? 1 : key === 'k' || key === 'ArrowUp' ? -1 : 0;
    if (!step || (event.target as HTMLElement).closest('input, textarea, [contenteditable="true"]')) return;
    event.preventDefault();
    event.stopPropagation();
    const index = checks.findIndex((check) => check.id === selected.id);
    const next = checks[Math.max(0, Math.min(checks.length - 1, index + step))];
    if (next) setChosen(next.id);
  };
  return <div className="checks-body step-checks" tabIndex={0} onKeyDown={onKey} aria-label="Checks of this step" aria-keyshortcuts="j k">
    <ol className="check-rows" role="listbox" aria-label="Checks of this step">
      {checks.map((check) => <CheckRow key={check.id} check={check} selected={selected.id === check.id} now={now} onSelect={() => setChosen(check.id)} />)}
    </ol>
    <CheckDetail key={selected.id} check={selected} title={checkTitle(selected, stageTitle)} live={conn === 'live'} now={now} where={null} />
  </div>;
}

/** The after-landing item's answer: where the proposed fix stage goes. */
export function AfterLandingActions({ item, live }: { item: AttentionItem; live: boolean }) {
  const [pending, setPending] = useState<FixTarget | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!item.checkId) return null;
  const propose = (target: FixTarget) => {
    setPending(target);
    setError(null);
    proposeCheckFix(item.checkId!, target).catch((failure) => setError(errorText(failure))).finally(() => setPending(null));
  };
  return <>
    <button type="button" className="btn sm" disabled={!live || !!pending} title="Propose the fix stage in this plan; land it again once the fix is done. Nothing was reverted." onClick={() => propose('this-plan')}>
      Fix in this plan
    </button>
    <button type="button" className="btn sm" disabled={!live || !!pending} title="Propose the fix stage in a new plan of this workspace" onClick={() => propose('new-plan')}>
      Fix in a new plan
    </button>
    {error && <small className="attn-error" role="alert">Not proposed: {error}</small>}
  </>;
}
