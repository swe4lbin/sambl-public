import { lazy, Suspense, useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { create } from 'zustand';
import { paneActivityState, usePlanStatus, usePool, UNPAIRED_REASON } from './store';
import { NeedsInbox, focusBriefCard, needCountFor, useBriefFocusReady } from './NeedsDrawer';
import { BoardColumn, CardNavContext, type CardNavigation } from './Overview';
import { LandButton, LandDialog, useLandPreview } from './LandControl';
import { PLAN_STATUS_LABEL, stagesForRun } from './plan-status';
import { daemonBase, postCmd, sendSession } from './daemon';
import { isPaired, isRemoteUi, useDevice } from './remote';
import { enablePush, pushSupport, sendTestPush, setPushEnabled } from './push';
import { isIos, setAppLinks, useAppLinks } from './app-links';
import { formatMinute } from './notify-model';
import { notificationSettings } from './runs-model';
import { useNow } from './use-now';
import { relativeTime } from './home-model';
import {
  COMMAND_LINE_NOTE, PHONE_QUERY, PHONE_TABS, TERMINAL_KEYS, agentCards, chatCommand, chatFeed, chatTargets, startsAsCommand,
  type AgentCard, type PhoneTab,
} from './phone-model';
import type { Stage } from './pipeline-model';
import type { ScreenControls } from './PhoneTermScreen';
import { blobName, DEFAULT_ATTACHMENT_MAX_MB, pathsText, uploadAttachment } from './attachments';
import { BusyLabel, SlowHint, StageCommandButton, useInflight, useStageInflight } from './Busy';
import { runKey, stageKey } from './inflight';
import './phone.css';
import { Brand } from './Logo';

const PhoneTermScreen = lazy(() => import('./PhoneTermScreen').then((m) => ({ default: m.PhoneTermScreen })));

/** Whether the window is phone-sized (PHONE_QUERY); follows rotation and resizes. */
export function useIsPhone(): boolean {
  const query = () => typeof window !== 'undefined' && typeof window.matchMedia === 'function' && window.matchMedia(PHONE_QUERY).matches;
  const [phone, setPhone] = useState(query);
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return;
    const list = window.matchMedia(PHONE_QUERY);
    const onChange = () => setPhone(list.matches);
    list.addEventListener?.('change', onChange);
    onChange();
    return () => list.removeEventListener?.('change', onChange);
  }, []);
  return phone;
}

interface PhoneNav {
  tab: PhoneTab;
  /** The plan the Plans tab shows (its steps); null = the board. */
  planId: string | null;
  /** The pane whose terminal the Agents tab shows; null = the agent cards. */
  paneId: string | null;
  /** The plan or session the Chat tab talks to; null = the selected plan. */
  chatId: string | null;
}

export const usePhone = create<PhoneNav>(() => ({ tab: 'briefs', planId: null, paneId: null, chatId: null }));

const openTab = (tab: PhoneTab) => usePhone.setState({ tab });

/** Selecting a plan, a session or a pane anywhere (a brief's actions, a deep link) opens it on the phone. */
function followSelections(): () => void {
  return usePool.subscribe((s, prev) => {
    // The phone has no drawer: what opens it opens the Briefs tab (its filter kept).
    if (s.needsOpen) {
      usePool.setState({ needsOpen: false });
      openTab('briefs');
    }
    if (s.selectionRevision === prev.selectionRevision && s.view === prev.view) return;
    if (s.view === 'session' || s.view === 'work') {
      const paneId = s.core.focusedId;
      if (paneId && s.agents.some((agent) => agent.pane_id === paneId)) usePhone.setState({ tab: 'agents', paneId });
      return;
    }
    if (s.view === 'orch' && s.runId && s.selectionRevision !== prev.selectionRevision) usePhone.setState({ tab: 'plans', planId: s.runId });
  });
}

const PHONE_NAV: CardNavigation = {
  plan: (runId) => {
    usePool.getState().selectRun(runId, 'orch');
    usePhone.setState({ tab: 'plans', planId: runId });
  },
  session: (sessionId) => {
    const state = usePool.getState();
    const agent = state.agents.find((candidate) => candidate.run_id === sessionId);
    state.selectSession(sessionId);
    if (agent) usePhone.setState({ tab: 'agents', paneId: agent.pane_id });
  },
  needs: (runId) => {
    usePool.setState({ needsRunFilter: runId });
    openTab('briefs');
  },
};

/**
 * The phone layout: a header with the connection state, one screen per tab,
 * and the bottom tab bar (Briefs, the default, with its badge; Plans;
 * Agents; Chat). Below PHONE_QUERY it replaces the desktop shell.
 */
export function PhoneApp() {
  const tab = usePhone((s) => s.tab);
  const briefs = usePool(needCountFor);
  useEffect(() => followSelections(), []);
  return (
    <div className="phone">
      <PhoneHeader />
      <main className="ph-main" aria-label={PHONE_TABS.find((t) => t.id === tab)?.label}>
        {tab === 'briefs' && <BriefsTab />}
        {tab === 'plans' && <PlansTab />}
        {tab === 'agents' && <AgentsTab />}
        {tab === 'chat' && <ChatTab />}
      </main>
      <nav className="ph-tabs" role="tablist" aria-label="Sections">
        {PHONE_TABS.map(({ id, label }) => (
          <button key={id} type="button" role="tab" aria-selected={tab === id} data-tab={id} className={tab === id ? 'on' : undefined}
            onClick={() => (tab === id ? usePhone.setState(id === 'plans' ? { planId: null } : id === 'agents' ? { paneId: null } : {}) : openTab(id))}>
            <TabIcon tab={id} />
            <span>{label}</span>
            {id === 'briefs' && briefs > 0 && <span className="ph-badge" aria-label={`${briefs} need you`}>{briefs}</span>}
          </button>
        ))}
      </nav>
      <LandDialog />
    </div>
  );
}

function TabIcon({ tab }: { tab: PhoneTab }) {
  const paths: Record<PhoneTab, string> = {
    briefs: 'M5 4h14v16l-7-4-7 4z',
    plans: 'M4 6h16M4 12h10M4 18h13',
    agents: 'M4 5h16v14H4zM8 10l3 2-3 2M13 15h4',
    chat: 'M4 5h16v11H9l-5 4z',
  };
  return <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d={paths[tab]} fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>;
}

/** The online state the browser reports; a phone drops off networks often. */
function useOnline(): boolean {
  const [online, setOnline] = useState(() => typeof navigator === 'undefined' || navigator.onLine !== false);
  useEffect(() => {
    const update = () => setOnline(navigator.onLine !== false);
    window.addEventListener('online', update);
    window.addEventListener('offline', update);
    return () => { window.removeEventListener('online', update); window.removeEventListener('offline', update); };
  }, []);
  return online;
}

/** Brand and the connection state; offline and reconnecting are spelled out, with a retry. */
function PhoneHeader() {
  const conn = usePool((s) => s.conn);
  const reason = usePool((s) => s.connReason);
  const reconnecting = usePool((s) => s.reconnecting);
  const online = useOnline();
  const retry = () => usePool.getState().connect();
  let banner: { tone: 'info' | 'warn' | 'bad'; text: string; retry?: boolean } | null = null;
  if (!online) banner = { tone: 'bad', text: 'No network. Showing what was last loaded; Sambl reconnects when the phone is back online.' };
  else if (conn === 'boot') banner = { tone: 'info', text: 'Connecting to Sambl…' };
  else if (conn === 'offline' && reason?.startsWith(UNPAIRED_REASON)) banner = { tone: 'bad', text: 'This device is no longer paired.' };
  else if (conn === 'offline' && reconnecting) banner = { tone: 'warn', text: 'Reconnecting to Sambl… Showing what was last loaded.', retry: true };
  else if (conn === 'offline') banner = { tone: 'bad', text: `Offline: ${reason ?? 'Sambl is not reachable'}.`, retry: true };
  const [alerts, setAlerts] = useState(false);
  return (
    <header className="ph-head">
      <div className="ph-brand"><Brand /></div>
      <span className={'sdot ph-conn conn-' + (online ? conn : 'offline') + (reconnecting ? ' reconnecting' : '')} aria-hidden="true" />
      {isRemoteUi() && (
        <button type="button" className="ib ph-bell" aria-label="Notifications" aria-expanded={alerts} onClick={() => setAlerts(!alerts)}>
          <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 16V11a6 6 0 0 1 12 0v5l1.5 2h-15zM10 20h4" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
        </button>
      )}
      {alerts && <PhoneNotifications onClose={() => setAlerts(false)} />}
      {banner && (
        <div className={'ph-banner ' + banner.tone} role="status">
          <span>{banner.text}</span>
          {banner.retry && <button type="button" className="btn sm" onClick={retry}>Retry</button>}
        </div>
      )}
    </header>
  );
}

/**
 * This phone's notifications: on/off (the first time asks the browser and
 * subscribes), a test push, and the quiet hours the computer sets.
 */
export function PhoneNotifications({ onClose }: { onClose: () => void }) {
  const enabled = useDevice((s) => s.pushEnabled ?? null);
  // Select the stored settings, not a fresh merged object (zustand 5 would re-render forever).
  const global = usePool((s) => s.globalSettings);
  const notify = useMemo(() => notificationSettings(global), [global]);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const support = typeof navigator === 'undefined' ? 'unsupported' : pushSupport();
  const run = (work: () => Promise<void>, done?: string) => {
    setBusy(true);
    setError(null);
    setNote(null);
    work().then(() => { if (done) setNote(done); }, (e: unknown) => setError(e instanceof Error ? e.message : String(e))).finally(() => setBusy(false));
  };
  const toggle = () => run(() => (enabled ? setPushEnabled(false) : enabled === false ? setPushEnabled(true) : enablePush()));
  const quiet = notify.quiet_hours;
  const appLinks = useAppLinks((s) => s.on);
  const ios = typeof navigator !== 'undefined' && isIos();
  return (
    <section className="ph-alerts" role="dialog" aria-label="Notifications">
      <div className="ph-alerts-head">
        <b>Notifications</b>
        <button type="button" className="btn sm" onClick={onClose}>Done</button>
      </div>
      {support === 'install' && <p>On iPhone, add Sambl to the Home Screen first (Share, Add to Home Screen), then open it from there to turn notifications on.</p>}
      {support === 'unsupported' && <p>This browser cannot receive notifications.</p>}
      {support === 'denied' && <p>Notifications are blocked for Sambl in this browser's settings. Allow them there, then come back.</p>}
      {support === 'ready' && (
        <>
          <label className="ph-switch">
            <input type="checkbox" checked={!!enabled} disabled={busy} onChange={toggle} />
            <span>Notifications on this phone</span>
          </label>
          <p className="ph-hint">Briefs that need you, even with Sambl closed: blocking ones at once, several together as one. Nothing while Sambl is open in front. Only the title and who asks go through the push service.</p>
          {enabled && <button type="button" className="btn sm" disabled={busy} onClick={() => run(sendTestPush, 'Test notification sent.')}>Send a test notification</button>}
        </>
      )}
      {(ios || appLinks) && (
        <>
          <label className="ph-switch">
            <input type="checkbox" checked={appLinks} onChange={() => setAppLinks(!appLinks)} />
            <span>This phone has the Sambl app</span>
          </label>
          <p className="ph-hint">Brief cards offer Open in the app, and a notification tap tries the app too. Open one brief in the app once: while the app is open, this phone is then not notified twice.</p>
        </>
      )}
      <p className="ph-hint">
        {quiet
          ? `Quiet hours ${formatMinute(quiet.start_minute)}–${formatMinute(quiet.end_minute)}${notify.quiet_hours_blocking ? ', blocking briefs still come through' : ''}.`
          : 'No quiet hours.'}
        {' '}Quiet hours and the fyi digest are set in Settings, Notifications, on the computer.
      </p>
      {note && <p className="ph-hint" role="status">{note}</p>}
      {error && <p className="settings-error" role="alert">{error}</p>}
    </section>
  );
}

/* ------------------------------------------------------------------ */
/* Briefs                                                              */
/* ------------------------------------------------------------------ */

/** The Needs-you sheet, as the tab's whole screen. */
function BriefsTab() {
  const ref = useRef<HTMLElement>(null);
  const focusId = usePool((s) => s.briefFocusId);
  const focusReady = useBriefFocusReady();
  useEffect(() => { if (focusId) focusBriefCard(ref.current); }, [focusId, focusReady]);
  return <section ref={ref} className="ph-screen ph-briefs" aria-labelledby="needs-title"><NeedsInbox inline /></section>;
}

/* ------------------------------------------------------------------ */
/* Plans                                                               */
/* ------------------------------------------------------------------ */

function PlansTab() {
  const planId = usePhone((s) => s.planId);
  const exists = usePool((s) => !!planId && s.runs.some((run) => run.id === planId));
  if (planId && exists) return <PhonePlan key={planId} runId={planId} />;
  return (
    <section className="ph-screen ph-board" aria-label="Plans">
      <CardNavContext.Provider value={PHONE_NAV}><BoardColumn /></CardNavContext.Provider>
    </section>
  );
}

const STAGE_STATUS: Record<string, string> = { queued: 'Queued', running: 'Running', blocked: 'Blocked', done: 'Done', failed: 'Failed', skipped: 'Skipped' };
/** A plan status as a shared .sdot class: colour only as a small mark (running accent, needs you amber, failed red, done grey). */
const STATUS_DOT: Record<string, string> = { running: 'run', 'needs-approval': 'need', blocked: 'need', failed: 'bad', done: 'done', paused: 'sleep', waiting: 'sleep' };

/** The 40 px back chevron of a sub-screen (plan, terminal). */
function BackButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <button type="button" className="ib ph-back" aria-label={label} onClick={onClick}>
      <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="m14 6-6 6 6 6" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
    </button>
  );
}

/** One plan: status and progress, Land behind its preview, and its steps; proposed steps are accepted, edited or rejected here. */
function PhonePlan({ runId }: { runId: string }) {
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === runId));
  const stages = usePool((s) => stagesForRun(s, runId));
  const selected = usePool((s) => s.runId === runId);
  const summary = usePlanStatus(runId);
  const preview = useLandPreview(runId)?.preview;
  const conn = usePool((s) => s.conn);
  const proposed = stages.filter((stage) => !stage.accepted);
  const acceptAll = useInflight(runKey(runId, 'accept-all'));
  // Step edits and removals act on the selected plan.
  useEffect(() => { if (!selected) usePool.getState().selectRun(runId, 'orch'); }, [runId, selected]);
  if (!run) return null;
  const canAct = conn === 'live' || conn === 'demo';
  return (
    <section className="ph-screen ph-plan" aria-labelledby="ph-plan-title">
      <div className="ph-subhead">
        <BackButton label="All plans" onClick={() => usePhone.setState({ planId: null })} />
        <div className="ph-subtitle">
          <h1 id="ph-plan-title">{run.title}</h1>
          <span className={'ph-status ' + summary.status}><i className={'sdot ' + STATUS_DOT[summary.status]} aria-hidden="true" />{PLAN_STATUS_LABEL[summary.status]}<span className="num">{summary.done}/{summary.total}</span></span>
        </div>
        <LandButton runId={run.id} title={run.title} preview={preview} />
      </div>
      {(proposed.length > 1 || acceptAll) && (
        <button type="button" className="btn p ph-accept-all" disabled={!canAct || !!acceptAll} aria-busy={acceptAll ? true : undefined}
          onClick={() => void usePool.getState().stageAcceptAll(proposed.map((stage) => stage.id), runId)}>
          {acceptAll ? <BusyLabel label={acceptAll.label} /> : `Accept all ${proposed.length} proposed steps`}
        </button>
      )}
      <SlowHint entry={acceptAll} />
      <ol className="ph-stages" aria-label={`Steps of ${run.title}`}>
        {stages.map((stage) => <PhoneStage key={stage.id} runId={runId} stage={stage} canAct={canAct} />)}
        {!stages.length && <li className="ph-empty">No steps yet. The orchestrator proposes them.</li>}
      </ol>
    </section>
  );
}

function PhoneStage({ runId, stage, canAct }: { runId: string; stage: Stage; canAct: boolean }) {
  const [editing, setEditing] = useState(false);
  const [confirmReject, setConfirmReject] = useState(false);
  const [title, setTitle] = useState(stage.title);
  const [spec, setSpec] = useState(stage.spec);
  const accepting = useInflight(stageKey(stage.id, 'accept'));
  const busy = !!useStageInflight(stage.id);
  const proposed = !stage.accepted;
  // Accepting: shown as accepted at once; the snapshot settles it, a refusal reverts it.
  const status = proposed ? (accepting ? 'running' : 'proposed') : stage.status;
  const saving = useInflight(stageKey(stage.id, 'edit'));
  const save = (event: FormEvent) => {
    event.preventDefault();
    if (!title.trim() || saving) return;
    void usePool.getState().stageEdit(stage.id, { kind: stage.kind, title, spec, parallelGroup: stage.parallelGroup ?? undefined })
      .then((refusal) => { if (!refusal) setEditing(false); });
  };
  return (
    <li className="ph-stage" data-stage={stage.id} data-status={status} aria-busy={busy || undefined}>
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
            {status === 'proposed' ? <span className="need-mark ph-stage-dot" role="img" aria-label="Proposed" /> : <span className="sdot ph-stage-dot" aria-hidden="true" />}
            <span className="ph-stage-t">{stage.title}</span>
            <span className="ph-stage-s">{proposed ? (accepting ? 'Approved, starting…' : 'Proposed') : STAGE_STATUS[stage.status] ?? stage.status}{stage.total > 0 && <span className="num">{stage.done}/{stage.total}</span>}</span>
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

/* ------------------------------------------------------------------ */
/* Agents                                                              */
/* ------------------------------------------------------------------ */

function AgentsTab() {
  const paneId = usePhone((s) => s.paneId);
  const core = usePool((s) => s.core);
  const agents = usePool((s) => s.agents);
  const runs = usePool((s) => s.runs);
  const sessions = usePool((s) => s.sessions);
  const attempts = usePool((s) => s.attempts);
  const cards = useMemo(() => agentCards({ agents, panes: core.ordered(), runs, sessions, attempts }), [agents, core, runs, sessions, attempts]);
  const open = paneId ? cards.find((card) => card.paneId === paneId) : undefined;
  if (open) return <PhoneTerminal key={open.paneId} card={open} />;
  return (
    <section className="ph-screen ph-agents" aria-label="Agents">
      {!cards.length && <p className="ph-empty">No agents are running.</p>}
      <ul className="ph-cards">
        {cards.map((card) => <AgentCardView key={card.agentId} card={card} />)}
      </ul>
    </section>
  );
}

function AgentCardView({ card }: { card: AgentCard }) {
  const meta = usePool((s) => s.paneMeta[card.paneId]);
  const outputAt = usePool((s) => s.paneOutputAt[card.paneId]);
  const now = useNow(5_000);
  const activity = paneActivityState(meta, outputAt, now);
  return (
    <li>
      <button type="button" className="ph-card" data-agent={card.agentId} onClick={() => usePhone.setState({ paneId: card.paneId })}>
        <span className={'sdot ' + (activity === 'Working' ? 'run' : activity === 'Waiting' ? 'need' : activity === 'Sleeping' ? 'sleep' : '')} aria-hidden="true" />
        <span className="ph-card-main">
          <b>{card.title}</b>
          <small>{card.role} · {card.runTitle} · {card.workspace}</small>
        </span>
        <span className="ph-card-state">{activity}</span>
      </button>
    </li>
  );
}

/** A live, read-only view of an agent's terminal, with the input bar when this device may type. */
function PhoneTerminal({ card }: { card: AgentCard }) {
  const size = usePool((s) => s.paneMeta[card.paneId]?.size);
  const allow = useDevice((s) => s.allowTerminalInput);
  const [follow, setFollow] = useState(true);
  const controls = useRef<ScreenControls | null>(null);
  // The grant may have changed on the computer since this page loaded.
  useEffect(() => { if (isRemoteUi()) isPaired(daemonBase()).catch(() => {}); }, []);
  const toggleFollow = () => {
    setFollow(!follow);
    if (!follow) controls.current?.scrollToBottom();
  };
  return (
    <section className="ph-screen ph-terminal" aria-labelledby="ph-term-title">
      <div className="ph-subhead">
        <BackButton label="All agents" onClick={() => usePhone.setState({ paneId: null })} />
        <div className="ph-subtitle">
          <h1 id="ph-term-title">{card.title}</h1>
          <small>{card.role} · {card.runTitle}</small>
        </div>
        <button type="button" className="btn sm" aria-pressed={follow} title="Keep the newest output in view" onClick={toggleFollow}>Follow</button>
        <button type="button" className="btn sm icon" aria-label="Jump to bottom" onClick={() => { controls.current?.scrollToBottom(); setFollow(true); }}>
          <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M12 5v14m-6-6 6 6 6-6" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>
        </button>
      </div>
      <Suspense fallback={<div className="ph-term-view" />}>
        <PhoneTermScreen agentId={card.agentId} paneId={card.paneId} size={size} follow={follow} onFollowChange={setFollow} controls={controls} />
      </Suspense>
      {allow
        ? <TerminalInput agentId={card.agentId} paneId={card.paneId} controls={controls} />
        : <p className="ph-readonly" data-readonly="">Read-only. To type here, turn on "Allow terminal input" for this device in Settings, Remote access, on the computer.</p>}
    </section>
  );
}

/** A line to submit (as typed into the agent) and the keys a TUI asks for. */
function TerminalInput({ agentId, paneId, controls }: { agentId: string; paneId: string; controls?: React.MutableRefObject<ScreenControls | null> }) {
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [uploading, setUploading] = useState(0);
  const picker = useRef<HTMLInputElement>(null);
  const live = usePool((s) => s.conn === 'live');
  const maxMb = usePool((s) => s.globalSettings.attachment_max_mb ?? DEFAULT_ATTACHMENT_MAX_MB);
  const fail = (e: unknown) => setError(e instanceof Error ? e.message : String(e));
  // A photo or file from the phone: uploaded to the pane's scratch folder,
  // then its path typed into the agent's input as a paste, without Enter.
  const attach = async (files: File[]) => {
    if (!files.length || !live) return;
    setError(null);
    setUploading(files.length);
    const base = daemonBase();
    const results = await Promise.allSettled(files.map((file) => uploadAttachment(base, paneId, file, blobName(file, 'photo'), maxMb)));
    setUploading(0);
    const paths = results.flatMap((result) => (result.status === 'fulfilled' ? [result.value] : []));
    const failed = results.find((result): result is PromiseRejectedResult => result.status === 'rejected');
    if (failed) fail(failed.reason);
    if (!paths.length) return;
    const typed = pathsText(paths);
    const bracketed = controls?.current?.bracketedPaste() ?? true;
    sendSession(base, agentId, bracketed ? `\x1b[200~${typed}\x1b[201~` : typed).catch(fail);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    // One line in flight: a second Enter on a slow link would submit it twice.
    if (!text.trim() || !live || sending) return;
    setError(null);
    setSending(true);
    postCmd(daemonBase(), { kind: 'session-send', agent_id: agentId, text, raw: false })
      .then(() => setText(''), fail)
      .finally(() => setSending(false));
  };
  const key = (data: string) => {
    if (!live) return;
    setError(null);
    sendSession(daemonBase(), agentId, data).catch(fail);
  };
  return (
    <div className="ph-input" aria-label="Terminal input">
      <div className="ph-keys">
        {TERMINAL_KEYS.map((k) => <button key={k.title} type="button" className="btn ph-key" title={k.title} aria-label={k.title} disabled={!live} onClick={() => key(k.data)}>{k.label}</button>)}
      </div>
      <form className="ph-compose" onSubmit={submit}>
        <button type="button" className="btn icon ph-attach" aria-label="Attach a photo or file" title="Attach a photo or file" disabled={!live || uploading > 0} onClick={() => picker.current?.click()}>
          {uploading > 0 ? <span className="spinner" /> : <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="m20 11-8.5 8.5a5 5 0 0 1-7-7L13 4a3.3 3.3 0 0 1 4.7 4.7L9.5 17a1.7 1.7 0 0 1-2.4-2.4L15 6.7" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>}
        </button>
        <input aria-label="Type into the terminal" value={text} enterKeyHint="send" autoCapitalize="off" autoCorrect="off" onChange={(event) => setText(event.target.value)} />
        <button type="submit" className="btn p" disabled={!live || !text.trim() || sending}>Send</button>
      </form>
      <input ref={picker} type="file" multiple hidden data-attach-picker="" onChange={(event) => {
        const files = Array.from(event.target.files ?? []);
        event.target.value = '';
        void attach(files);
      }} />
      {uploading > 0 && <p className="ph-readonly" role="status" data-uploading="">Uploading {uploading === 1 ? 'file' : `${uploading} files`}…</p>}
      {error && <p className="settings-error" role="alert">{error}</p>}
    </div>
  );
}

/* ------------------------------------------------------------------ */
/* Chat                                                                */
/* ------------------------------------------------------------------ */

/**
 * Talk to a workspace's Coordinator (listed first: the main chat), a plan's
 * orchestrator or a session's agent: its recent replies, and a message box
 * (dictation works).
 */
function ChatTab() {
  const runs = usePool((s) => s.runs);
  const roles = usePool((s) => s.roles);
  const sessions = usePool((s) => s.sessions);
  const agents = usePool((s) => s.agents);
  const messages = usePool((s) => s.messages);
  const selected = usePool((s) => s.runId);
  const chosen = usePhone((s) => s.chatId);
  const conn = usePool((s) => s.conn);
  const targets = useMemo(() => chatTargets(runs, sessions, agents, roles), [runs, sessions, agents, roles]);
  // The conversation picked here, else the Coordinator (the main chat), else the selected plan.
  const target = targets.find((candidate) => candidate.id === chosen)
    ?? targets.find((candidate) => candidate.kind === 'role')
    ?? targets.find((candidate) => candidate.id === selected)
    ?? targets[0];
  const older = usePool((s) => (target ? s.omittedMessages[target.id] ?? 0 : 0));
  const feed = useMemo(() => (target ? chatFeed(messages, target) : []), [messages, target]);
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const allowTerminal = useDevice((s) => s.allowTerminalInput);
  const now = useNow(30_000);
  const end = useRef<HTMLDivElement>(null);
  useEffect(() => { end.current?.scrollIntoView?.({ block: 'end' }); }, [feed.length, target?.id]);
  // Older messages come with the full snapshot, refetched on every event: only while this conversation shows them.
  useEffect(() => () => usePool.getState().closeFullHistory(), [target?.id]);
  if (!target) return <section className="ph-screen ph-chat" aria-label="Chat"><p className="ph-empty">No plans or sessions to talk to yet.</p></section>;
  // A slash or shell line goes only from a device with terminal input; the daemon refuses it too.
  const commandLine = !allowTerminal && startsAsCommand(text);
  const canSend = (conn === 'live' || conn === 'demo') && !!target.recipient && !!text.trim() && !sending && !commandLine;
  const send = (event: FormEvent) => {
    event.preventDefault();
    const command = chatCommand(target, text);
    if (!command || !canSend) return;
    setError(null);
    if (conn === 'demo') {
      usePool.setState((s) => ({ messages: [...s.messages, { id: `message-demo-${Date.now()}`, ...command, created_at: String(Date.now()) }] }));
      setText('');
      return;
    }
    setSending(true);
    postCmd(daemonBase(), command)
      .then(() => setText(''), (e: unknown) => setError(e instanceof Error ? e.message : String(e)))
      .finally(() => setSending(false));
  };
  const partner = target.kind === 'role' ? `the ${target.title}` : target.kind === 'plan' ? 'the orchestrator' : 'the agent';
  return (
    <section className="ph-screen ph-chat" aria-label="Chat">
      <label className="ph-chat-target">
        <span className="sr-only">Conversation</span>
        <select aria-label="Conversation" value={target.id} onChange={(event) => usePhone.setState({ chatId: event.target.value })}>
          {targets.map((candidate) => (
            <option key={candidate.id} value={candidate.id} data-kind={candidate.kind}>{candidate.title} · {candidate.kind === 'session' ? 'Session' : candidate.workspace}</option>
          ))}
        </select>
      </label>
      <div className="ph-feed" aria-live="polite">
        {older > 0 && <button type="button" className="btn ghost sm" onClick={() => usePool.getState().loadFullHistory()}>Load older messages</button>}
        {!feed.length && <p className="ph-empty">No messages with {partner} yet. Ask it anything; it answers here.</p>}
        {/* A role run's replies come from its pane's agent id (`message send --to user`, turn summaries): they are the role's. */}
        {feed.map(({ message, side, at }) => (
          <article key={message.id} className={'ph-msg ' + side} data-message={message.id}>
            {side === 'agent' && message.subject && <b>{message.subject}</b>}
            <p>{message.body}</p>
            <small>{side === 'user' ? 'You' : target.kind === 'role' && message.from !== 'daemon' ? target.title : message.from}{at !== undefined && <> · {relativeTime(at, now)}</>}</small>
          </article>
        ))}
        <div ref={end} />
      </div>
      <form className="ph-compose" onSubmit={send}>
        <textarea aria-label={`Message ${partner}`} rows={2} value={text} enterKeyHint="send" placeholder={target.recipient ? `Message ${partner}` : 'No agent is running in this session'}
          disabled={!target.recipient} onChange={(event) => setText(event.target.value)} />
        <button type="submit" className="btn p" disabled={!canSend}>Send</button>
      </form>
      {commandLine && <p className="ph-readonly" role="status" data-command-line="">{COMMAND_LINE_NOTE}</p>}
      {error && <p className="settings-error" role="alert">{error}</p>}
    </section>
  );
}
