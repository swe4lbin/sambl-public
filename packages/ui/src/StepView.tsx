import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent } from 'react';
import { RoutedNote } from './RolesGroup';
import { WideSheet } from './WideSheet';
import { usePool } from './store';
import { StepNeeds } from './NeedsDrawer';
import { ActionButton, KIND_LABEL, SetupRows, StepDetailModal, type StepEditFields } from './StepDetail';
import { StepChips } from './StepPanel';
import { CLOUD_WAIT } from './RunsOnChip';
import { CloudAttemptCard } from './CloudWorkers';
import { StepChecks } from './ChecksView';
import { LinkBase, Markdown, SPEC_MARKDOWN } from './markdown';
import { useStepActions, STATUS_LABEL } from './step-actions';
import { stalledTitle } from './stall-model';
import { compactDuration } from './pipeline-graph';
import { parseTime } from './plan-status';
import { PEEK_WORD, peekModel } from './peek-model';
import { PEEK_MARK, StatusMark, wordLabel, type MarkKind } from './StatusMark';
import { demoScreen } from './demo-screens';
import { SleepingPane } from './SleepingPane';
import { LazyPaneView } from './terminals-lazy';
import { ErrorBoundary } from './ErrorBoundary';
import { formatDeepLink } from './deep-links';
import { useNow } from './use-now';
import {
  SPLIT_DEFAULT, STEP_VIEW_NARROW_PX, clampSplit, narrowTab, stepHistory, toggleLayout,
  type AttemptEntry, type StepLayout,
} from './step-view-model';
import type { OrchestrationMessage, StageAttempt } from './wire/snapshot';
import type { Stage } from './pipeline-model';
import './step-view.css';

/*
 * The step view (v4): one step big, in a WideSheet over the Plan view's lower
 * area (terminals and plan panel), full height. The step's details at a
 * reading width on the left (facts, actions, briefs as full cards, failure
 * or stall, spec, checks, attempts with each worker's report and messages,
 * setup), its worker's terminal on the right (live, or the saved last screen
 * when it sleeps or ended, as the peek shows it), with a draggable split and
 * buttons that give one side the whole width. In a narrow sheet the two are
 * tabs. H and L (or ‹ ›) go to the previous and next step, Esc or Back
 * closes it and focus goes back to the step.
 */

export const STEP_SPLIT_KEY = 'sambl:step-view:split';
export const STEP_LAYOUT_KEY = 'sambl:step-view:layout';

function readStored(key: string): string | null {
  try { return typeof window === 'undefined' ? null : window.localStorage.getItem(key); } catch { return null; }
}
function writeStored(key: string, value: string) {
  try { window.localStorage.setItem(key, value); } catch { /* private mode: this session only */ }
}

const isTyping = (target: EventTarget | null) => target instanceof HTMLElement && (target.isContentEditable || /^(TEXTAREA|INPUT|SELECT)$/.test(target.tagName));
/** Where H and L belong to something else: the terminal, menus, an open brief card's fields. */
const KEYS_OUT = '.sv-term-body, .xterm, [role="menu"], .pd-pop';

function useStepLayout() {
  const [split, setSplitState] = useState(() => {
    const stored = Number(readStored(STEP_SPLIT_KEY));
    return stored ? clampSplit(stored) : SPLIT_DEFAULT;
  });
  const [layout, setLayoutState] = useState<StepLayout>(() => {
    const stored = readStored(STEP_LAYOUT_KEY);
    return stored === 'details' || stored === 'terminal' ? stored : 'split';
  });
  const setSplit = useCallback((next: number, persist = true) => {
    const clamped = clampSplit(next);
    setSplitState(clamped);
    if (persist) writeStored(STEP_SPLIT_KEY, String(clamped));
  }, []);
  const setLayout = useCallback((next: StepLayout) => {
    setLayoutState(next);
    writeStored(STEP_LAYOUT_KEY, next);
  }, []);
  return { split, setSplit, layout, setLayout };
}

/** The sheet is too narrow for a split: details and terminal become tabs. */
function useNarrowSheet(body: React.RefObject<HTMLDivElement | null>): boolean {
  const [narrow, setNarrow] = useState(false);
  useLayoutEffect(() => {
    const node = body.current;
    if (!node) return;
    const measure = () => { if (node.clientWidth > 0) setNarrow(node.clientWidth < STEP_VIEW_NARROW_PX); };
    measure();
    if (typeof ResizeObserver !== 'function') return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [body]);
  return narrow;
}

export function StepView({ runId, stageId, paneId, onMove, onClose, style }: {
  runId: string;
  stageId: string;
  /** The step worker's pane, as the graph knows it. */
  paneId: string | null;
  /** Prev/Next (H/L): show another step. */
  onMove: (stageId: string) => void;
  onClose: () => void;
  /** The step's row in the Steps list (drag to move it there). */
  style?: CSSProperties;
}) {
  const stages = usePool((s) => s.stages);
  const root = usePool((s) => s.runs.find((run) => run.id === runId)?.root || undefined);
  const index = stages.findIndex((stage) => stage.id === stageId);
  const stage = index >= 0 ? stages[index] : undefined;
  const body = useRef<HTMLDivElement>(null);
  const details = useRef<HTMLDivElement>(null);
  const narrow = useNarrowSheet(body);
  const { split, setSplit, layout, setLayout } = useStepLayout();
  const [dragging, setDragging] = useState(false);
  const [copied, setCopied] = useState('');

  // Each step starts at its top, with focus on the sheet so its keys work (unless focus is inside already).
  useLayoutEffect(() => {
    if (details.current) details.current.scrollTop = 0;
    setCopied('');
    const sheet = body.current?.closest<HTMLElement>('.wide-sheet');
    const active = document.activeElement;
    if (sheet && !(active instanceof HTMLElement && sheet.contains(active))) sheet.focus({ preventScroll: true });
  }, [stageId]);

  // An answered brief's card leaves with the focus in it (removing an element fires no focusout): the sheet takes the focus back, so its keys keep working.
  useEffect(() => {
    const sheet = body.current?.closest<HTMLElement>('.wide-sheet');
    if (!sheet || typeof MutationObserver !== 'function') return;
    let had = sheet.contains(document.activeElement);
    const onFocus = () => { had = sheet.contains(document.activeElement); };
    const observer = new MutationObserver(() => {
      const active = document.activeElement;
      if (had && (!active || active === document.body)) sheet.focus({ preventScroll: true });
    });
    observer.observe(sheet, { childList: true, subtree: true });
    sheet.addEventListener('focusin', onFocus);
    sheet.addEventListener('focusout', onFocus);
    return () => { observer.disconnect(); sheet.removeEventListener('focusin', onFocus); sheet.removeEventListener('focusout', onFocus); };
  }, []);

  const move = (delta: 1 | -1) => {
    const next = stages[index + delta];
    if (next) onMove(next.id);
  };
  const onKeyDown = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || isTyping(event.target)) return;
    const target = event.target as HTMLElement;
    if (target.closest(KEYS_OUT)) return;
    if (event.key === 'h' || event.key === 'l') {
      event.preventDefault();
      move(event.key === 'l' ? 1 : -1);
    }
  };

  // Drag the divider: the details' share of the body's width. Persist once, on release.
  const onSplitStart = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    const box = body.current?.getBoundingClientRect();
    if (!box || box.width <= 0) return;
    let latest = split;
    setDragging(true);
    const drag = (ev: PointerEvent | MouseEvent) => {
      latest = clampSplit((ev.clientX - box.left) / box.width);
      setSplit(latest, false);
    };
    const up = () => {
      window.removeEventListener('pointermove', drag);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', up);
      setDragging(false);
      setSplit(latest);
    };
    window.addEventListener('pointermove', drag);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', up);
  };
  const onSplitKey = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const next = event.key === 'ArrowLeft' ? split - 0.04
      : event.key === 'ArrowRight' ? split + 0.04
      : event.key === 'Home' ? 0
      : event.key === 'End' ? 1
      : null;
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    setSplit(next);
  };

  const copyLink = () => {
    const link = formatDeepLink({ runId, view: 'orch', paneId: null, stepId: stageId });
    const clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard;
    if (!clipboard?.writeText) { setCopied('Copy failed'); return; }
    clipboard.writeText(link).then(() => setCopied('Link copied'), () => setCopied('Copy failed'));
  };

  // A narrow sheet shows one side as a tab; a wide one the split, or one side alone.
  const tab = narrowTab(layout);
  const showDetails = narrow ? tab === 'details' : layout !== 'terminal';
  const showTerminal = narrow ? tab === 'terminal' : layout !== 'details';
  const mode = narrow ? 'tabs' : layout;
  const label = stage ? `Step ${index + 1}: ${stage.title}` : 'Step';
  return (
    <WideSheet className={'step-view' + (dragging ? ' sv-dragging' : '')} label={label} style={style} onClose={onClose} onKeyDown={onKeyDown}
      bodyRef={body} bodyClassName="sv-body" data-step={stageId} data-pane={paneId ?? undefined} data-layout={mode}
      head={<>
        <button type="button" className="btn xs ghost sv-back" title="Back to the plan (Esc)" onClick={onClose}>‹ Back</button>
        <span className="ws-title">Step</span>
        <span className="pbs-pos num" aria-live="polite">{index >= 0 ? `${index + 1} of ${stages.length}` : 'gone'}</span>
        <span className="grow" />
        {copied && <span className="sv-copied" role="status">{copied}</span>}
        <span className="ws-keys" aria-hidden="true"><span className="kbd">H</span><span className="kbd">L</span> step · <span className="kbd">Esc</span> back</span>
        {!narrow && (
          <span className="sv-layout" role="group" aria-label="Layout">
            <button type="button" className="btn xs ghost" aria-pressed={layout === 'details'} title={layout === 'details' ? 'Back to details beside the terminal' : 'Details over the whole width'} onClick={() => setLayout(toggleLayout(layout, 'details'))}>Details</button>
            <button type="button" className="btn xs ghost" aria-pressed={layout === 'terminal'} title={layout === 'terminal' ? 'Back to details beside the terminal' : 'Terminal over the whole width'} onClick={() => setLayout(toggleLayout(layout, 'terminal'))}>Terminal</button>
          </span>
        )}
        <button type="button" className="ib sm sv-link" aria-label="Copy link to this step" title="Copy a sambl:// link to this step" onClick={copyLink}>
          <svg className="icon" viewBox="0 0 16 16" aria-hidden="true"><path d="M6.5 9.5 9.5 6.5M7 4.5l1-1a2.5 2.5 0 0 1 3.5 3.5l-1 1M9 11.5l-1 1A2.5 2.5 0 0 1 4.5 9l1-1" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" /></svg>
        </button>
        <button type="button" className="ib sm pbs-nav sv-prev" aria-label="Previous step" title="Previous step (H)" disabled={index <= 0} onClick={() => move(-1)}>‹</button>
        <button type="button" className="ib sm pbs-nav sv-next" aria-label="Next step" title="Next step (L)" disabled={index < 0 || index >= stages.length - 1} onClick={() => move(1)}>›</button>
      </>}>
      {narrow && (
        <div className="sv-tabs" role="tablist" aria-label="Step view">
          <button type="button" role="tab" id="sv-tab-details" aria-selected={tab === 'details'} className={tab === 'details' ? 'on' : undefined} onClick={() => setLayout('split')}>Details</button>
          <button type="button" role="tab" id="sv-tab-terminal" aria-selected={tab === 'terminal'} className={tab === 'terminal' ? 'on' : undefined} onClick={() => setLayout('terminal')}>Terminal</button>
        </div>
      )}
      {showDetails && (
        <div ref={details} className="sv-details" role={narrow ? 'tabpanel' : undefined} aria-labelledby={narrow ? 'sv-tab-details' : undefined}
          style={!narrow && showTerminal ? { flexBasis: `${split * 100}%` } : undefined}>
          {stage
            ? <LinkBase value={root}><StepDetails key={stage.id} runId={runId} stage={stage} index={index} paneId={paneId} onShowTerminal={() => setLayout(layout === 'details' ? 'split' : layout)} /></LinkBase>
            : <div className="ib-empty"><b>This step is gone</b><span>It was removed from the plan.</span></div>}
        </div>
      )}
      {showDetails && showTerminal && !narrow && (
        <div className="sv-split" role="separator" aria-orientation="vertical" aria-label="Resize details and terminal" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(split * 100)}
          tabIndex={0} title="Drag to resize · double-click to reset" onPointerDown={onSplitStart} onKeyDown={onSplitKey} onDoubleClick={() => setSplit(SPLIT_DEFAULT)} />
      )}
      {showTerminal && (
        <div className="sv-term-wrap" role={narrow ? 'tabpanel' : undefined} aria-labelledby={narrow ? 'sv-tab-terminal' : undefined}>
          <StepTerminal runId={runId} stageId={stageId} paneId={paneId} />
        </div>
      )}
    </WideSheet>
  );
}

const ATTEMPT_WORD: Record<StageAttempt['status'], string> = {
  created: 'Starting', running: 'Running', succeeded: 'Succeeded', failed: 'Failed', cancelled: 'Cancelled',
};
const ATTEMPT_MARK: Record<StageAttempt['status'], MarkKind> = {
  created: 'running', running: 'running', succeeded: 'done', failed: 'failed', cancelled: 'skipped',
};
const clock = (ms: number | undefined) => (ms === undefined ? '' : new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }));

function StepDetails({ runId, stage, index, paneId, onShowTerminal }: {
  runId: string;
  stage: Stage;
  index: number;
  paneId: string | null;
  onShowTerminal: () => void;
}) {
  const attempts = usePool((s) => s.attempts);
  const messages = usePool((s) => s.messages);
  const stageEdit = usePool((s) => s.stageEdit);
  const runLocally = usePool((s) => s.stageRunLocally);
  const [localError, setLocalError] = useState<string | null>(null);
  const commandError = usePool((s) => s.stageStatusErrors[stage.id]);
  const hasChecks = usePool((s) => (s.checks ?? []).some((check) => check.run_id === runId && check.stage_id === stage.id));
  const now = useNow(10_000);
  const [editing, setEditing] = useState(false);
  const step = useStepActions(stage.id, { onEdit: () => setEditing(true), onRemove: () => setEditing(false) });
  const history = useMemo(() => stepHistory(attempts, messages, runId, stage.id), [attempts, messages, runId, stage.id]);
  const checksRef = useRef<HTMLElement>(null);
  if (!step) return null;
  const { latestAttempt: latest, attempt, actions, moves, tone, word, who, stalled } = step;
  const waitingReason = attempt?.status === 'created' ? attempt.exit_reason : undefined;
  const failure = stage.status === 'failed' && latest?.status === 'failed' ? latest.exit_reason : undefined;
  const saveEdit = (fields: StepEditFields) => stageEdit(stage.id, fields).then((refusal) => {
    if (!refusal) setEditing(false);
    return refusal;
  });
  return (
    <div className="sv-read" data-tone={tone}>
      <header className="sv-head">
        <p className="sp-kicker">
          <span className="num">{index + 1}</span>
          <span>{KIND_LABEL[stage.kind] ?? stage.kind}</span>
          {stage.parallelGroup && <span className="num" title="Parallel group">∥ {stage.parallelGroup}</span>}
        </p>
        <h2 className="sv-title">{stage.title}</h2>
        <StepChips stage={stage} paneId={paneId} attemptsTotal={history.attempts.length} pendingWord={step?.pendingWord}
          onOpenChecks={() => checksRef.current?.scrollIntoView?.({ block: 'start', behavior: 'smooth' })} />
        <div className="sv-actions" role="group" aria-label={`Step ${index + 1} actions`}>
          {actions.map((action) => <ActionButton key={action.label} action={action} className={'btn sm' + (action.danger ? ' ghost danger' : '')} />)}
          {paneId && <button type="button" className="btn sm ghost sv-terminals" title="This worker's terminal in the Terminals view" onClick={() => usePool.getState().openPane(paneId)}>Open in Terminals</button>}
          {moves.map((action) => <ActionButton key={action.label} action={action} className="btn sm ghost sv-move" />)}
        </div>
        {commandError && <p className="p-command-error" role="alert" title={commandError}>{commandError}</p>}
      </header>
      <StepNeeds runId={runId} stageId={stage.id} variant="full" />
      {waitingReason && (
        <div className="p-error sv-wait" role="status">
          <b>Waiting</b>
          <p>{waitingReason}</p>
          {waitingReason.startsWith(CLOUD_WAIT) && stage.runsOn === 'cloud' && (
            <button type="button" className="btn sm" title="Run this step's worker in a terminal on this PC instead"
              onClick={() => { setLocalError(null); void runLocally(runId, stage.id).then(setLocalError); }}>Run locally</button>
          )}
          {localError && <p className="p-command-error" role="alert" title={localError}>{localError}</p>}
        </div>
      )}
      {stalled !== undefined && (
        <div className="p-error sv-stall" role="status">
          <b>Stalled</b>
          <p>{stalledTitle(stalled, now)}</p>
          {paneId && <button type="button" className="btn sm" onClick={onShowTerminal}>Show terminal</button>}
        </div>
      )}
      {failure && <div className="p-error sv-failure" role="status"><b>Worker attempt failed</b><p>{failure}</p></div>}
      <section className="sv-sec sv-spec" aria-label="Specification">
        <div className="sec-head"><span>Spec</span></div>
        {stage.spec ? <div className="sv-spec-text"><Markdown text={stage.spec} options={SPEC_MARKDOWN} /></div> : <p className="pnote">No specification provided.</p>}
      </section>
      {hasChecks && (
        <section ref={checksRef} className="sv-sec sv-checks" aria-label="Checks of this step">
          <div className="sec-head"><span>Checks</span></div>
          <StepChecks runId={runId} stageId={stage.id} />
        </section>
      )}
      <section className="sv-sec sv-attempts" aria-label="Attempts">
        <div className="sec-head"><span>Attempts</span>{history.attempts.length > 0 && <span className="num">{history.attempts.length}</span>}</div>
        {history.attempts.length
          ? history.attempts.map((entry) => <AttemptBlock key={entry.attempt.id} entry={entry} who={entry.attempt.id === latest?.id ? who : undefined} now={now} />)
          : <p className="pnote">{stage.accepted ? 'No worker has started on this step yet.' : 'Not approved yet: no worker starts before you approve it.'}</p>}
        {history.other.length > 0 && (
          <div className="sv-other">
            <div className="sv-sub">Other messages about this step</div>
            <MessageList messages={history.other} />
          </div>
        )}
      </section>
      <p className="sv-foot faint">{STATUS_LABEL[stage.status] ?? word}{stage.total > 0 ? ` · ${stage.done} of ${stage.total} items` : ''} · <span className="mono">{stage.id}</span></p>
      {editing && step && (
        <StepDetailModal
          stage={stage}
          index={index}
          tone={tone}
          statusWord={word}
          assigned={who}
          setups={latest?.setup ?? []}
          actions={actions}
          agent={null}
          onOpenAgent={() => undefined}
          editing
          onCancelEdit={() => setEditing(false)}
          onSave={saveEdit}
          onClose={() => setEditing(false)}
        />
      )}
    </div>
  );
}

/** A cloud attempt's session (ADR-009): where it runs instead of a terminal. */
function CloudLine({ attempt }: { attempt: AttemptEntry['attempt'] }) {
  const cloud = attempt.cloud;
  if (!cloud?.started_at) return null;
  const live = attempt.status === 'running';
  return (
    <p className="sv-cloud" data-session={cloud.session ?? ''}>
      {live ? 'Running in the cloud' : 'Ran in the cloud'}
      {cloud.url
        ? <>: <a href={cloud.url} target="_blank" rel="noreferrer" className="mono">{cloud.session}</a></>
        : ': session not confirmed yet'}
      {' · '}<span className="mono faint">{cloud.branch}</span>
    </p>
  );
}

function AttemptBlock({ entry, who, now }: { entry: AttemptEntry; who?: string; now: number }) {
  const { attempt, report, messages } = entry;
  const started = parseTime(attempt.started_at);
  const finished = parseTime(attempt.finished_at);
  const live = attempt.status === 'running' || attempt.status === 'created';
  const took = started !== undefined ? (finished ?? (live ? now : undefined)) : undefined;
  const duration = started !== undefined && took !== undefined ? compactDuration(took - started) : '';
  const settled = attempt.status !== 'running' && attempt.status !== 'created';
  return (
    <article className="sv-attempt" data-attempt={attempt.id} data-status={attempt.status}>
      <header className="sv-attempt-head">
        <StatusMark kind={ATTEMPT_MARK[attempt.status]} label={ATTEMPT_WORD[attempt.status]} />
        <b>Attempt <span className="num">{attempt.number}</span></b>
        <span className="sv-attempt-word">{ATTEMPT_WORD[attempt.status]}</span>
        {(attempt.agent_id || who) && <span className="mono faint">{attempt.agent_id || who}</span>}
        <span className="grow" />
        <span className="num faint" title={[attempt.started_at && `started ${clock(started)}`, attempt.finished_at && `finished ${clock(finished)}`].filter(Boolean).join(' · ')}>
          {clock(started)}{duration && ` · ${duration}`}
        </span>
      </header>
      {settled && attempt.exit_reason && attempt.status !== 'succeeded' && <p className="sv-exit">{attempt.exit_reason}</p>}
      <CloudLine attempt={attempt} />
      <SetupRows setups={attempt.setup ?? []} />
      {report
        ? (
          <div className="sv-report" aria-label={`Worker report of attempt ${attempt.number}`}>
            <div className="sv-report-head"><b>Worker report</b><span className="t">{report.subject}</span><span className="num faint">{clock(parseTime(report.created_at))}</span></div>
            {report.body ? <div className="sv-report-body"><Markdown text={report.body} options={SPEC_MARKDOWN} /></div> : <p className="pnote">The report has no text.</p>}
          </div>
        )
        : attempt.status === 'succeeded' && <p className="pnote sv-no-report">No worker report in this snapshot.</p>}
      {settled && attempt.exit_reason && attempt.status === 'succeeded' && !report && <p className="sv-exit quiet">{attempt.exit_reason}</p>}
      {messages.length > 0 && (
        <details className="sv-msgs" open={messages.length <= 3}>
          <summary><span className="num">{messages.length}</span> message{messages.length === 1 ? '' : 's'}</summary>
          <MessageList messages={messages} />
        </details>
      )}
    </article>
  );
}

function MessageList({ messages }: { messages: readonly OrchestrationMessage[] }) {
  return (
    <ol className="sv-msg-list">
      {messages.map((message) => (
        <li key={message.id} className="sv-msg" data-type={message.message_type}>
          <div className="sv-msg-head">
            <span className="chip sv-msg-type">{message.message_type.replace(/_/g, ' ')}</span>
            <span className="t">{message.subject || '(no subject)'}</span>
            <span className="mono faint sv-msg-route">{message.from} → {message.to}</span>
            <RoutedNote message={message} className="sv-msg-routed" />
            <span className="num faint">{clock(parseTime(message.created_at))}</span>
          </div>
          {message.body && <p className="sv-msg-body">{message.body}</p>}
        </li>
      ))}
    </ol>
  );
}

/**
 * The step worker's terminal: the live pane itself (it moves here from its
 * tab while the view is open), the saved screen of a sleeping pane with
 * Wake, or the last screen or note the peek would show.
 */
function StepTerminal({ runId, stageId, paneId }: { runId: string; stageId: string; paneId: string | null }) {
  const view = usePool((s) => s.view);
  // What the model reads, so a sleep, a wake or a new attempt re-renders it.
  usePool((s) => s.conn);
  usePool((s) => s.paneMeta);
  usePool((s) => s.agents);
  usePool((s) => s.attempts);
  usePool((s) => s.runStages);
  const state = usePool.getState();
  const model = peekModel({
    target: { paneId, stepId: stageId, runId }, conn: state.conn, now: Date.now(), runs: state.runs, sessions: state.sessions, runStages: { ...state.runStages, [runId]: state.stages },
    attempts: state.attempts, agents: state.agents, panes: state.core.ordered(), paneMeta: state.paneMeta, paneOutputAt: state.paneOutputAt,
    briefs: state.briefs, attention: state.attention,
    readVisible: (id) => state.handles[id]?.readVisible() ?? '',
    demoScreen,
  });
  // A cloud step's latest attempt runs as a session, not in a terminal.
  const cloudAttempt = state.attempts
    .filter((attempt) => attempt.run_id === runId && attempt.stage_id === stageId)
    .reduce<StageAttempt | undefined>((latest, attempt) => (!latest || attempt.number > latest.number ? attempt : latest), undefined);
  if (cloudAttempt && (cloudAttempt.cloud || (cloudAttempt.status === 'created' && cloudAttempt.exit_reason?.startsWith(CLOUD_WAIT)))) {
    return <CloudAttemptCard runId={runId} stageId={stageId} attempt={cloudAttempt} />;
  }
  const shownPane = model?.paneId ?? paneId;
  const pane = shownPane ? state.core.ordered().find((candidate) => candidate.id === shownPane) : undefined;
  const sleep = shownPane && state.paneMeta[shownPane]?.lifecycle === 'sleeping' ? state.paneMeta[shownPane]?.sleep : undefined;
  const mark = <StatusMark kind={PEEK_MARK[model?.state ?? 'idle']} label={wordLabel(PEEK_WORD[model?.state ?? 'idle'])} />;
  return (
    <section className="sv-term" aria-label="Worker terminal" data-pane={shownPane ?? undefined} data-screen={sleep ? 'asleep' : model?.screen.kind ?? 'none'}>
      <header className="sv-term-head">
        {mark}
        <b>{pane?.title ?? 'Worker terminal'}</b>
        {shownPane && <code className="mono faint">{shownPane}</code>}
        <span className="grow" />
        {model && <span className="faint sv-term-foot">{model.word}{model.when ? ` · ${model.when}` : ''} · {model.foot}</span>}
      </header>
      <div className="sv-term-body">
        {pane && sleep
          ? <SleepingPane paneId={pane.id} title={pane.title} sleep={sleep} />
          : pane && model?.screen.kind === 'live'
            ? (view !== 'work' && <ErrorBoundary key={pane.id} name={pane.title} compact><LazyPaneView id={pane.id} title={pane.title} /></ErrorBoundary>)
            : model?.screen.kind === 'text'
              ? <pre className="sv-screen" aria-label={`${pane?.title ?? 'Worker'} last screen`}>{model.screen.text.replace(/\r/g, '').replace(/\n+$/, '')}</pre>
              : <p className="sv-term-note">{model?.screen.kind === 'none' ? model.screen.note : 'No worker yet'}</p>}
      </div>
    </section>
  );
}
