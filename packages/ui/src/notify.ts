/**
 * Desktop notifications for agents waiting for a reply and for new briefs
 * (see notify-model).
 *
 * In the desktop shell they go through its `notify_agent` command (Windows
 * toasts whose click focuses the window and emits
 * `sambl://notification-click` with the target; tauri-plugin-notification
 * elsewhere). The browser/dev UI falls back to the Web Notifications API
 * when permission is granted (asked once), else shows nothing. A click
 * opens the agent's own terminal, the same target as Reply, or for a brief
 * the brief in context (focusBrief, as the /brief/<id> deep link).
 */
import { BriefNotifier, WaitingNotifier, type BriefNotifyEnv, type NotifyEnv, type NotifyTarget, type Toast } from './notify-model';
import { replyTarget, usePool, type PoolState } from './store';
import { notificationSettings } from './runs-model';
import { openSessions } from './sessions-model';
import { stagesForRun } from './plan-status';
import type { AttentionItem } from './attention-model';
import type { Brief } from './briefs-model';

export interface NotificationApi {
  show(toast: Toast): void;
  /** Subscribe to clicks; the target is the one `show` got. Returns an unsubscribe. */
  onClick(handler: (target: NotifyTarget) => void): () => void;
}

export const NOTIFICATION_CLICK_EVENT = 'sambl://notification-click';

const isTauri = () => !!(globalThis as unknown as { isTauri?: boolean }).isTauri;

function parseTarget(payload: unknown): NotifyTarget | null {
  try {
    const value = typeof payload === 'string' ? JSON.parse(payload) : payload;
    return value && typeof value === 'object' ? value as NotifyTarget : null;
  } catch {
    return null;
  }
}

/** The desktop shell's toasts. */
export function tauriNotificationApi(): NotificationApi {
  return {
    show(toast) {
      void import('@tauri-apps/api/core')
        .then(({ invoke }) => invoke('notify_agent', { title: toast.title, body: toast.body, target: JSON.stringify(toast.target) }))
        .catch(() => { /* no shell or no permission: nothing to show */ });
    },
    onClick(handler) {
      let unlisten: (() => void) | undefined;
      let closed = false;
      void import('@tauri-apps/api/event')
        .then(({ listen }) => listen<string>(NOTIFICATION_CLICK_EVENT, (event) => {
          const target = parseTarget(event.payload);
          if (target) handler(target);
        }))
        .then((stop) => { if (closed) stop(); else unlisten = stop; })
        .catch(() => {});
      return () => { closed = true; unlisten?.(); };
    },
  };
}

/** The browser's Notification API, or null where there is none or it is denied. */
export function webNotificationApi(): NotificationApi | null {
  const Api = (globalThis as unknown as { Notification?: typeof Notification }).Notification;
  if (!Api || Api.permission === 'denied') return null;
  const handlers = new Set<(target: NotifyTarget) => void>();
  return {
    show(toast) {
      const send = () => {
        const notification = new Api(toast.title, { body: toast.body, tag: toast.ids.join(',') });
        notification.onclick = () => {
          window.focus();
          handlers.forEach((handler) => handler(toast.target));
          notification.close();
        };
      };
      if (Api.permission === 'granted') send();
      else if (Api.permission === 'default') void Api.requestPermission().then((result) => { if (result === 'granted') send(); });
    },
    onClick(handler) {
      handlers.add(handler);
      return () => handlers.delete(handler);
    },
  };
}

/** "Orchestrator of Checkout", "<session title>", "Worker of Build parser", "Agent in Checkout". */
export function agentName(item: AttentionItem, state: PoolState): string {
  const session = openSessions(state.sessions).find((candidate) => candidate.id === item.runId);
  if (session) return session.title;
  const plan = state.runs.find((run) => run.id === item.runId)?.title ?? 'a plan';
  if (item.stageId) {
    const stage = item.runId ? stagesForRun(state, item.runId).find((candidate) => candidate.id === item.stageId) : undefined;
    return `Worker of ${stage?.title ?? 'a step'}`;
  }
  return replyTarget(item, state)?.kind === 'pane' ? `Agent in ${plan}` : `Orchestrator of ${plan}`;
}

/** Who asks a brief: "Sambl" for the daemon, a session's title, "Worker of <step>", "Orchestrator of <plan>". */
export function askerName(brief: Brief, state: PoolState): string {
  if (brief.from === 'daemon') return 'Sambl';
  const session = openSessions(state.sessions).find((candidate) => candidate.id === brief.run_id);
  if (session) return session.title;
  const plan = state.runs.find((run) => run.id === brief.run_id)?.title ?? 'a plan';
  if (brief.stage_id && brief.run_id) {
    const stage = stagesForRun(state, brief.run_id).find((candidate) => candidate.id === brief.stage_id);
    return `Worker of ${stage?.title ?? 'a step'}`;
  }
  return brief.attempt_id ? `Agent in ${plan}` : `Orchestrator of ${plan}`;
}

/** Whether the agent's pane is on screen now (the window's focus aside). */
export function paneVisible(item: AttentionItem, state: PoolState): boolean {
  if (typeof document !== 'undefined' && document.visibilityState === 'hidden') return false;
  const target = replyTarget(item, state);
  if (!target) return false;
  switch (target.kind) {
    case 'session':
      return state.view === 'session' && state.sessionId === target.runId;
    case 'orchestrator':
      return state.runId === target.runId && (state.view === 'orch' || (state.view === 'work' && (!state.maximizedId || state.maximizedId === target.paneId)));
    case 'pane':
      return state.runId === target.runId && state.view === 'work' && (!state.maximizedId || state.maximizedId === target.paneId);
    case 'plan':
      return state.runId === target.runId && state.view === 'orch';
  }
}

/**
 * Watch the store's attention queue and briefs and notify through `api`;
 * clicks focus that agent's terminal or open the brief. Starts from the first
 * live snapshot, so items and briefs raised while the UI was closed never
 * notify. Returns a stop function.
 */
export function startWaitingNotifications(api: NotificationApi, options: { now?: () => number; focused?: () => boolean; tickMs?: number } = {}): () => void {
  const now = options.now ?? (() => Date.now());
  const focused = options.focused ?? (() => typeof document === 'undefined' || document.hasFocus());
  const env: NotifyEnv = {
    now,
    focused,
    paneVisible: (item) => paneVisible(item, usePool.getState()),
    settings: () => notificationSettings(usePool.getState().globalSettings),
    agentName: (item) => agentName(item, usePool.getState()),
    show: (toast) => api.show(toast),
  };
  const notifier = new WaitingNotifier(env);
  const briefEnv: BriefNotifyEnv = {
    now,
    focused,
    settings: env.settings,
    askerName: (brief) => askerName(brief, usePool.getState()),
    show: (toast) => api.show(toast),
  };
  const briefNotifier = new BriefNotifier(briefEnv);
  const feed = (state: PoolState, previous?: PoolState) => {
    if (state.conn !== 'live') return;
    const restarted = previous?.conn !== 'live';
    if (restarted || state.attention !== previous.attention) notifier.update(state.attention);
    if (restarted || state.briefs !== previous.briefs || state.attention !== previous.attention) briefNotifier.update(state.briefs, state.attention);
  };
  feed(usePool.getState());
  const unsubscribe = usePool.subscribe((state, previous) => feed(state, previous));
  const timer = setInterval(() => { notifier.tick(); briefNotifier.tick(); }, options.tickMs ?? 1_000);
  const stopClicks = api.onClick((target) => {
    if (target.briefId) usePool.getState().focusBrief(target.briefId);
    else usePool.getState().replyToAgent(target);
  });
  return () => {
    unsubscribe();
    clearInterval(timer);
    stopClicks();
  };
}

/** The platform's notification API: the shell's, the browser's, or none. */
export function platformNotificationApi(): NotificationApi | null {
  return isTauri() ? tauriNotificationApi() : webNotificationApi();
}
