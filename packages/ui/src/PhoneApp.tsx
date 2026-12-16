import { lazy, Suspense, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { create } from 'zustand';
import { findOrchestrator, paneActivityState, usePool, UNPAIRED_REASON } from './store';
import { WAITING } from './attention-model';
import { Markdown } from './markdown';
import { NeedsInbox, focusBriefCard, needCountFor, useBriefFocusReady } from './NeedsDrawer';
import { LandDialog } from './LandControl';
import { AGENT_REPLY } from './plan-status';
import { daemonBase, postCmd, sendSession } from './daemon';
import { isPaired, isRemoteUi, useDevice } from './remote';
import { enablePush, pushSupport, sendTestPush, setPushEnabled } from './push';
import { isIos, setAppLinks, useAppLinks } from './app-links';
import { formatMinute } from './notify-model';
import { notificationSettings } from './runs-model';
import { rolePaneId } from './roles-model';
import { useNow } from './use-now';
import { relativeTime } from './home-model';
import {
  COMMAND_LINE_NOTE, COMPOSITION_WAIT_MS, LATE_COMMIT_MS, PHONE_QUERY, PHONE_TABS, TERMINAL_KEYS, agentCards, chatCommand, chatFeed, chatTargets, chatWorking, conversationList,
  freshRequestId, isLateCommit, isLongReply, keyboardInset, latestReply, markChatSeen, pendingLine, previewText, refusedByDaemon, replyStatus, senderLabel, startsAsCommand,
  unsettledPending,
  type AgentCard, type ChatSeen, type ChatSide, type ChatTarget, type Conversation, type PendingLine, type PhoneTab,
} from './phone-model';
import type { ScreenControls } from './PhoneTermScreen';
import { blobName, DEFAULT_ATTACHMENT_MAX_MB, pathsText, uploadAttachment } from './attachments';
import './phone.css';
import { Brand } from './Logo';
import { StatusMark, type MarkKind } from './StatusMark';
import { PhonePlan, PhonePlanList } from './PhonePlans';
import { BackButton, CHAT_LIST, TabIcon, openChat, openTab, usePhone } from './phone-nav';

export { openChat, usePhone } from './phone-nav';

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

/**
 * The phone layout: a header with the connection state, one screen per tab,
 * and the bottom tab bar (Briefs, the default, with its badge; Plans;
 * Agents; Chat). Below PHONE_QUERY it replaces the desktop shell.
 */
export function PhoneApp() {
  const tab = usePhone((s) => s.tab);
  const briefs = usePool(needCountFor);
  const keyboard = useKeyboardViewport();
  useEffect(() => followSelections(), []);
  return (
    <div className="phone" data-keyboard={keyboard ? '' : undefined}
      style={keyboard ? { height: `${keyboard.height}px`, transform: `translateY(${keyboard.top}px)` } : undefined}>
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
            onClick={() => (tab === id ? usePhone.setState(id === 'plans' ? { planId: null } : id === 'agents' ? { paneId: null } : id === 'chat' ? { chatId: CHAT_LIST } : {}) : openTab(id))}>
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

/**
 * While the on-screen keyboard is up (iOS): the visual viewport's height
 * and top, so the phone layout fits above the keyboard with the composer
 * on top of it. Null while it is down.
 */
function useKeyboardViewport(): { height: number; top: number } | null {
  const [state, setState] = useState<{ height: number; top: number } | null>(null);
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!viewport) return;
    const update = () => {
      const up = keyboardInset(window.innerHeight, viewport) > 0;
      setState((current) => {
        if (!up) return null;
        const next = { height: Math.round(viewport.height), top: Math.round(viewport.offsetTop) };
        return current && current.height === next.height && current.top === next.top ? current : next;
      });
    };
    viewport.addEventListener('resize', update);
    viewport.addEventListener('scroll', update);
    update();
    return () => { viewport.removeEventListener('resize', update); viewport.removeEventListener('scroll', update); };
  }, []);
  return state;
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
  return <PhonePlanList />;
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
    <li className="ph-card-row">
      <button type="button" className="ph-card" data-agent={card.agentId} onClick={() => usePhone.setState({ paneId: card.paneId })}>
        <span className={'sdot ' + (activity === 'Working' ? 'run' : activity === 'Waiting' ? 'need' : activity === 'Sleeping' ? 'sleep' : '')} aria-hidden="true" />
        <span className="ph-card-main">
          <b>{card.title}</b>
          <small>{card.role} · {card.runTitle} · {card.workspace}</small>
        </span>
        <span className="ph-card-state">{activity}</span>
      </button>
      {/* Workers talk through their plan's orchestrator; the orchestrator and a session's agent have a conversation. */}
      {card.role !== 'Worker' ? (
        <button type="button" className="ib ph-card-chat" aria-label={`Chat with ${card.title}`} title="Chat" data-chat={card.runId} onClick={() => openChat(card.runId)}>
          <TabIcon tab="chat" />
        </button>
      ) : <span className="ph-card-chat" aria-hidden="true" />}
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
      <LatestReplyPanel card={card} />
      <Suspense fallback={<div className="ph-term-view" />}>
        <PhoneTermScreen agentId={card.agentId} paneId={card.paneId} size={size} follow={follow} onFollowChange={setFollow} controls={controls} />
      </Suspense>
      {allow
        ? <TerminalInput agentId={card.agentId} paneId={card.paneId} controls={controls} />
        : <p className="ph-readonly" data-readonly="">Read-only. To type here, turn on "Allow terminal input" for this device in Settings, Remote access, on the computer.</p>}
    </section>
  );
}

const REPLY_MARK: Record<string, MarkKind> = { Working: 'running', 'Waits on you': 'need', Replied: 'waiting', Waiting: 'waiting', Sleeping: 'asleep', Stopped: 'skipped', Idle: 'queued' };

/**
 * The agent's latest reply, readable: the terminal draws at the PTY's
 * desktop width, so its text is tiny on a phone. Its last turn-end reply
 * (else its waiting text) as markdown at the normal size, with its time and
 * status; folds to one line, the terminal below keeps the raw output.
 */
function LatestReplyPanel({ card }: { card: AgentCard }) {
  const messages = usePool((s) => s.messages);
  const attention = usePool((s) => s.attention);
  const meta = usePool((s) => s.paneMeta[card.paneId]);
  const outputAt = usePool((s) => s.paneOutputAt[card.paneId]);
  const open = usePhone((s) => s.replyOpen);
  const now = useNow(15_000);
  const bodyId = useId();
  const reply = useMemo(() => latestReply({ agentId: card.agentId, paneId: card.paneId, messages, attention }), [card.agentId, card.paneId, messages, attention]);
  const activity = paneActivityState(meta, outputAt, now);
  const status = reply ? replyStatus(reply, activity) : activity;
  const peek = reply ? reply.text.replace(/[`*_#>]/g, '').replace(/\s+/g, ' ').trim() : '';
  return (
    <section className="ph-reply" aria-label="Latest reply" data-open={open || undefined} data-status={status} data-empty={reply ? undefined : ''}>
      <button type="button" className="ph-reply-head" aria-expanded={reply ? open : undefined} aria-controls={reply && open ? bodyId : undefined} disabled={!reply}
        onClick={() => usePhone.setState({ replyOpen: !open })}>
        <StatusMark kind={REPLY_MARK[status] ?? 'queued'} label={status} />
        <span className="ph-reply-t">{reply ? 'Latest reply' : 'No reply yet'}</span>
        <span className="ph-reply-meta num">{status}{reply?.at !== undefined && <> · <time dateTime={new Date(reply.at).toISOString()}>{relativeTime(reply.at, now)}</time></>}</span>
        {reply && <svg className="icon ph-reply-caret" viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" /></svg>}
      </button>
      {reply && (open
        ? <div id={bodyId} className="ph-reply-body"><Markdown text={reply.text} /></div>
        : <p className="ph-reply-peek">{peek}</p>)}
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

const CHAT_SEEN_KEY = 'sambl:chat-seen';

/** Read marks from the last visit; the first one starts them now, so older replies do not read as new. */
function loadChatSeen(): ChatSeen {
  try {
    const stored = JSON.parse(window.localStorage?.getItem(CHAT_SEEN_KEY) ?? 'null') as Partial<ChatSeen> | null;
    if (stored && typeof stored.baseline === 'number' && stored.marks && typeof stored.marks === 'object') return { baseline: stored.baseline, marks: stored.marks };
  } catch {
    // Storage can be disabled; the marks then last this visit.
  }
  const seen = { baseline: Date.now(), marks: {} };
  try { window.localStorage?.setItem(CHAT_SEEN_KEY, JSON.stringify(seen)); } catch { /* as above */ }
  return seen;
}

/** When the user last read each conversation, kept on this device. */
export const useChatSeen = create<{ seen: ChatSeen; markRead: (id: string, at: number) => void }>((set, get) => ({
  seen: typeof window === 'undefined' ? { baseline: 0, marks: {} } : loadChatSeen(),
  markRead: (id, at) => {
    const seen = markChatSeen(get().seen, id, at);
    if (seen === get().seen) return;
    set({ seen });
    try { window.localStorage?.setItem(CHAT_SEEN_KEY, JSON.stringify(seen)); } catch { /* see loadChatSeen */ }
  },
}));

function useChatTargets(): ChatTarget[] {
  const runs = usePool((s) => s.runs);
  const roles = usePool((s) => s.roles);
  const sessions = usePool((s) => s.sessions);
  const agents = usePool((s) => s.agents);
  return useMemo(() => chatTargets(runs, sessions, agents, roles), [runs, sessions, agents, roles]);
}

/** Whether the agent behind a conversation (a Coordinator's pane, a plan's orchestrator, a session's agent) is in a turn: chatWorking. */
function useChatWorking(target: ChatTarget, lastSide: ChatSide | undefined, pending: boolean): boolean {
  const agent = usePool((s) => (target.kind === 'role'
    ? s.agents.find((candidate) => candidate.pane_id === rolePaneId({ run_id: target.id }))
    : target.kind === 'plan'
      ? findOrchestrator(target.id, s.agents, s.attempts, s.core.ordered())
        ?? s.agents.find((candidate) => candidate.run_id === target.id && candidate.pane_id === s.orchestratorPaneId)
      : s.agents.find((candidate) => candidate.id === target.recipient)));
  const meta = usePool((s) => (agent ? s.paneMeta[agent.pane_id] : undefined));
  const outputAt = usePool((s) => (agent ? s.paneOutputAt[agent.pane_id] : undefined));
  const waiting = usePool((s) => !!agent && s.attention.some((item) => item.kind === WAITING && (item.paneId === agent.pane_id || item.agentId === agent.id)));
  const now = useNow(5_000);
  return chatWorking({ lastSide, pending, waiting, activity: agent ? paneActivityState(meta, outputAt, now) : undefined });
}

/**
 * The Chat tab: the open conversation, or the conversation list (each
 * workspace's Coordinator first). It opens on the Coordinator, the main
 * chat; Back and the Chat tab show the list.
 */
function ChatTab() {
  const chatId = usePhone((s) => s.chatId);
  const targets = useChatTargets();
  const target = chatId
    ? targets.find((candidate) => candidate.id === chatId)
    : chatId === null ? targets.find((candidate) => candidate.kind === 'role') : undefined;
  if (target) return <ChatConversation key={target.id} target={target} />;
  return <ChatList targets={targets} />;
}

/** Every conversation, the most recently active first, with its last line, time and an unread mark. */
function ChatList({ targets }: { targets: ChatTarget[] }) {
  const messages = usePool((s) => s.messages);
  const seen = useChatSeen((s) => s.seen);
  const now = useNow(30_000);
  const list = useMemo(() => conversationList(targets, messages, seen), [targets, messages, seen]);
  return (
    <section className="ph-screen ph-chats" aria-label="Chat">
      {!list.length && <p className="ph-empty">No plans or sessions to talk to yet.</p>}
      <ul className="ph-convs" aria-label="Conversations">
        {list.map((conversation) => <ConversationRow key={conversation.target.id} conversation={conversation} now={now} />)}
      </ul>
    </section>
  );
}

/** What a conversation is, under its title: the Coordinator's workspace, a plan's orchestrator, a session. */
const chatSubtitle = (target: ChatTarget) => (target.kind === 'role' ? target.workspace : target.kind === 'plan' ? `Orchestrator · ${target.workspace}` : 'Session');

function ConversationRow({ conversation: { target, last, unread }, now }: { conversation: Conversation; now: number }) {
  const working = useChatWorking(target, last?.side, false);
  return (
    <li>
      <button type="button" className="ph-conv" data-conversation={target.id} data-unread={unread || undefined} onClick={() => openChat(target.id)}>
        <span className="ph-conv-main">
          <span className="ph-conv-top">
            <b>{target.title}</b>
            {last?.at !== undefined && <time className="num">{relativeTime(last.at, now)}</time>}
          </span>
          <span className="ph-conv-sub">{chatSubtitle(target)}</span>
          <span className="ph-conv-last">{working ? <em>working…</em> : previewText(last) || <span className="dim">No messages yet</span>}</span>
        </span>
        {unread && <span className="ph-unread" role="img" aria-label="Unread" />}
      </button>
    </li>
  );
}

/** Lines shown in a conversation; "Load older messages" asks for the full history. */
const CONVERSATION_LINES = 200;

/**
 * One conversation as a messenger: the agent's replies (markdown, long ones
 * folded) and the user's lines as bubbles, oldest at the top, kept scrolled
 * to the newest; "working…" while the agent's turn runs; the composer below.
 */
function ChatConversation({ target }: { target: ChatTarget }) {
  const messages = usePool((s) => s.messages);
  const conn = usePool((s) => s.conn);
  const older = usePool((s) => s.omittedMessages[target.id] ?? 0);
  const feed = useMemo(() => chatFeed(messages, target, CONVERSATION_LINES), [messages, target]);
  const attempts = usePool((s) => s.attempts);
  const workers = useMemo(() => new Set(attempts.flatMap((attempt) => (attempt.run_id === target.id && attempt.agent_id ? [attempt.agent_id] : []))), [attempts, target.id]);
  const [pending, setPending] = useState<PendingLine[]>([]);
  const shown = useMemo(() => unsettledPending(feed, pending), [feed, pending]);
  // A line that failed to go out started no turn.
  const sending = shown.some((line) => !line.failed);
  const lastSide = sending ? 'user' : feed[feed.length - 1]?.side;
  const working = useChatWorking(target, lastSide, sending);
  const now = useNow(30_000);
  const feedRef = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const markRead = useChatSeen((s) => s.markRead);
  const lastAt = feed[feed.length - 1]?.at;
  // Read up to the newest line while it is open.
  useEffect(() => { markRead(target.id, Math.max(Date.now(), lastAt ?? 0)); }, [markRead, target.id, lastAt]);
  // Older messages come with the full snapshot, refetched on every event: only while this conversation shows them.
  useEffect(() => () => usePool.getState().closeFullHistory(), []);
  // Lines the daemon's copy settled leave the pending list.
  useEffect(() => { if (shown.length !== pending.length) setPending((current) => current.filter((line) => shown.includes(line))); }, [shown, pending]);
  // Keep the newest line in view, unless the user scrolled up to read.
  useLayoutEffect(() => {
    const el = feedRef.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [feed.length, shown.length, working]);
  const onScroll = () => {
    const el = feedRef.current;
    if (el) stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
  };
  const partner = target.kind === 'role' ? `the ${target.title}` : target.kind === 'plan' ? 'the orchestrator' : 'the agent';
  // One Send is one message: each gets one idempotency key, and Retry resends under it unless the
  // daemon refused the send (then it applied nothing and keeps that refusal for the key).
  const send = (text: string, requestId = freshRequestId()): boolean => {
    const command = chatCommand(target, text);
    if (!command) return false;
    const at = Date.now();
    const line = { ...pendingLine(`pending-${at}-${Math.random().toString(36).slice(2, 7)}`, command.body, feed), requestId };
    stick.current = true;
    if (conn === 'demo') {
      usePool.setState((s) => ({ messages: [...s.messages, { id: `message-demo-${at}`, ...command, created_at: String(at) }] }));
      demoReply(target, command.body);
      return true;
    }
    setPending((current) => [...current, line]);
    postCmd(daemonBase(), command, { requestId }).catch((e: unknown) => {
      const failed = e instanceof Error ? e.message : String(e);
      const refused = refusedByDaemon(e);
      setPending((current) => current.map((candidate) => (candidate.id === line.id ? { ...candidate, failed, refused } : candidate)));
    });
    return true;
  };
  const retry = (line: PendingLine) => {
    setPending((current) => current.filter((candidate) => candidate.id !== line.id));
    send(line.body, line.refused ? undefined : line.requestId);
  };
  return (
    <section className="ph-screen ph-chat" aria-labelledby="ph-chat-title">
      <div className="ph-subhead ph-chat-head">
        <BackButton label="All conversations" onClick={() => usePhone.setState({ chatId: CHAT_LIST })} />
        <div className="ph-subtitle">
          <h1 id="ph-chat-title">{target.title}</h1>
          <small>{chatSubtitle(target)}</small>
        </div>
      </div>
      <div ref={feedRef} className="ph-feed" aria-live="polite" onScroll={onScroll}>
        {older > 0 && <button type="button" className="btn ghost sm ph-older" onClick={() => usePool.getState().loadFullHistory()}>Load older messages</button>}
        {!feed.length && !shown.length && <p className="ph-empty">No messages with {partner} yet. Ask it anything; it answers here.</p>}
        {feed.map((line) => (
          <ChatBubble key={line.message.id} id={line.message.id} side={line.side} body={line.message.body}
            subject={line.side === 'agent' && line.message.message_type !== AGENT_REPLY ? line.message.subject : ''}
            meta={<>{senderLabel(line, target, workers)}{line.at !== undefined && <> · {relativeTime(line.at, now)}</>}</>} />
        ))}
        {shown.map((line) => (
          <ChatBubble key={line.id} id={line.id} side="user" body={line.body} pending
            meta={line.failed
              ? <span className="ph-msg-failed">Not sent: {line.failed} · <button type="button" className="ph-retry" onClick={() => retry(line)}>Retry</button></span>
              : 'Sending…'} />
        ))}
        {working && <p className="ph-working" role="status" data-working=""><span className="spinner" aria-hidden="true" />working…</p>}
      </div>
      <ChatComposer target={target} partner={partner} onSend={send} />
    </section>
  );
}

/** A bubble: the agent's markdown (folded when long) or the user's text. */
function ChatBubble({ id, side, body, subject, meta, pending }: { id: string; side: ChatSide; body: string; subject?: string; meta: ReactNode; pending?: boolean }) {
  const long = side === 'agent' && isLongReply(body);
  const [open, setOpen] = useState(false);
  return (
    <article className={'ph-msg ' + side} data-message={pending ? undefined : id} data-pending={pending || undefined} data-folded={long && !open ? '' : undefined}>
      {subject && <b>{subject}</b>}
      {side === 'agent'
        ? <div className="ph-msg-body"><Markdown text={body} /></div>
        : <p>{body}</p>}
      {long && <button type="button" className="ph-more" aria-expanded={open} onClick={() => setOpen(!open)}>{open ? 'Show less' : 'Show more'}</button>}
      <small>{meta}</small>
    </article>
  );
}

/** Demo: the agent "works" a moment, then answers. */
function demoReply(target: ChatTarget, body: string) {
  const from = target.kind === 'plan' ? 'orchestrator' : target.recipient ?? 'agent';
  setTimeout(() => {
    const at = Date.now();
    usePool.setState((s) => ({
      messages: [...s.messages, {
        id: `message-demo-reply-${at}`, run_id: target.id, from, to: 'user', message_type: AGENT_REPLY, subject: 'Noted.',
        body: `Noted: "${body.length > 80 ? `${body.slice(0, 79)}…` : body}". This is the demo, so nothing runs; with Sambl connected the agent answers here.`,
        created_at: String(at),
      }],
    }));
  }, 1_600);
}

/** The composer: a growing multiline field (Return is a new line), Send; Ctrl/⌘+Enter sends from a keyboard. */
function ChatComposer({ target, partner, onSend }: { target: ChatTarget; partner: string; onSend: (text: string) => boolean }) {
  const [text, setTextState] = useState('');
  // The text as of the last change, ahead of the render: a second submit handled before that
  // render (a double tap, taps queued on a busy page) finds the box already taken.
  const latest = useRef('');
  const setText = (next: string) => {
    latest.current = next;
    setTextState(next);
  };
  const conn = usePool((s) => s.conn);
  const allowTerminal = useDevice((s) => s.allowTerminalInput);
  const field = useRef<HTMLTextAreaElement>(null);
  const sendable = (value: string) => (conn === 'live' || conn === 'demo') && !!target.recipient && !!value.trim() && (allowTerminal || !startsAsCommand(value));
  // A slash or shell line goes only from a device with terminal input; the daemon refuses it too.
  const commandLine = !allowTerminal && startsAsCommand(text);
  const canSend = sendable(text);
  useLayoutEffect(() => {
    const el = field.current;
    if (!el) return;
    el.style.height = 'auto';
    if (el.scrollHeight) el.style.height = `${Math.min(el.scrollHeight + 2, 140)}px`;
  }, [text]);
  // Send sends what is on screen (run-450575). Send keeps the field focused, so the keyboard may
  // still be composing a word (predictive text, autocorrect, dictation): a submit then waits for
  // compositionend, when the field holds the committed word. The text is read from the field
  // itself, not the state's copy, and taken and the box emptied in one synchronous step (one Send
  // is one message). A commit that still lands in the emptied box is dropped, so the sent word's
  // tail is not glued onto the next message.
  const composing = useRef(false);
  const waiting = useRef<ReturnType<typeof setTimeout> | null>(null);
  const sent = useRef<{ text: string; timer: ReturnType<typeof setTimeout> } | null>(null);
  const disarm = () => {
    if (sent.current) clearTimeout(sent.current.timer);
    sent.current = null;
  };
  const take = () => {
    if (waiting.current) clearTimeout(waiting.current);
    waiting.current = null;
    const el = field.current;
    const value = el ? el.value : latest.current;
    if (!sendable(value) || !onSend(value)) return;
    if (el) el.value = '';
    setText('');
    disarm();
    sent.current = { text: value, timer: setTimeout(disarm, LATE_COMMIT_MS) };
  };
  // Timers call the latest render's take: its conn, target and onSend.
  const takeNow = useRef(take);
  takeNow.current = take;
  useEffect(() => () => {
    if (waiting.current) clearTimeout(waiting.current);
    disarm();
  }, []);
  const submit = (event?: FormEvent) => {
    event?.preventDefault();
    if (waiting.current) return;
    if (composing.current) waiting.current = setTimeout(() => takeNow.current(), COMPOSITION_WAIT_MS);
    else take();
  };
  const change = (next: string, el: HTMLTextAreaElement) => {
    const late = sent.current;
    if (late && !latest.current && isLateCommit(late.text, next)) {
      el.value = '';
      return;
    }
    disarm();
    setText(next);
  };
  return (
    <div className="ph-chat-foot">
      {commandLine && <p className="ph-readonly" role="status" data-command-line="">{COMMAND_LINE_NOTE}</p>}
      <form className="ph-compose ph-chat-compose" onSubmit={submit}>
        <textarea ref={field} aria-label={`Message ${partner}`} rows={1} value={text} placeholder={target.recipient ? `Message ${partner}` : 'No agent is running in this session'}
          disabled={!target.recipient} onChange={(event) => change(event.target.value, event.target)}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => {
            composing.current = false;
            if (waiting.current) take();
          }}
          onKeyDown={(event) => { if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) submit(); }} />
        {/* Keeps the keyboard up: the field does not lose focus to the button. */}
        <button type="submit" className="btn p" disabled={!canSend} onPointerDown={(event) => event.preventDefault()}>Send</button>
      </form>
    </div>
  );
}
