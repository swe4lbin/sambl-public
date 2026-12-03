import { useEffect, useId, useRef, useState, type MouseEvent } from 'react';
import { SessionMark } from './StatusMark';
import { usePool, type LandPreviewState } from './store';
import { Icon } from './icons';
import { useDialogFocus } from './use-dialog-focus';
import { RepoPreview } from './LandControl';
import { landCommitCount, previewBlocking } from './landing';
import { claudeTrustAutoAccepted, workspaceKey, workspaceLabel } from './runs-model';
import {
  CLAUDE_TRUST_HINT, MAIN_MODE_WARNING, changedFilesCount, claudeTrustPromptShown, discardConsequence, promoteConsequence, sessionAgentLabel, sessionBranchLabel,
  sessionLandDisabledReason, sessionLive, sessionModeLabel, sessionOutputAt, startingSessionStep, startingSessionTitle, type SessionSummary, type StartingSession,
} from './sessions-model';

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;
/** How often an open worktree session's changed files are re-read while it is on screen. */
const PREVIEW_REFRESH_MS = 30_000;

/**
 * A worktree session's landing preview: what its branch changed against the
 * base. The agent commits without the snapshot saying so, but its pane
 * prints while it works: each output (at most once a second per pane) asks
 * for a branch tip check, and the preview is re-read once the tip moved, so
 * Land enables within seconds of a commit. The full preview is also re-read
 * every PREVIEW_REFRESH_MS, for base changes and commits made elsewhere.
 * Main sessions have no branch.
 */
export function useSessionPreview(session: SessionSummary | undefined): LandPreviewState | undefined {
  const live = usePool((s) => s.conn === 'live');
  const id = session?.id ?? null;
  const branch = session?.mode === 'worktree' ? session.branch : undefined;
  const state = usePool((s) => (id ? s.landPreviews[id] : undefined));
  const outputAt = usePool((s) => (id && branch ? sessionOutputAt(id, s.agents, s.paneOutputAt) : undefined));
  useEffect(() => {
    if (!id || !live || !branch) return;
    const fetch = () => { void usePool.getState().fetchLandPreview(id, branch); };
    if (usePool.getState().landPreviews[id]?.key !== branch) fetch();
    const timer = window.setInterval(fetch, PREVIEW_REFRESH_MS);
    return () => window.clearInterval(timer);
  }, [id, live, branch]);
  useEffect(() => {
    if (!id || !live || !branch || outputAt === undefined) return;
    usePool.getState().checkBranchTips(id, branch);
  }, [id, live, branch, outputAt]);
  return state;
}

/**
 * How long after a pane's recorded output its screen is read: xterm parses
 * writes asynchronously, and output is recorded at most once a second.
 */
const SCREEN_SETTLE_MS = 1_200;

/**
 * True while one of a Claude session's panes shows Claude's folder trust
 * prompt. The visible screens are re-read after the session's panes print,
 * at most once per SCREEN_SETTLE_MS.
 */
export function useClaudeTrustPrompt(session: SessionSummary): boolean {
  const outputAt = usePool((s) => sessionOutputAt(session.id, s.agents, s.paneOutputAt));
  const [asking, setAsking] = useState(false);
  const pending = useRef<number | null>(null);
  useEffect(() => {
    if (session.agentCli !== 'claude' || outputAt === undefined || pending.current !== null) return;
    pending.current = window.setTimeout(() => {
      pending.current = null;
      const { agents, handles } = usePool.getState();
      setAsking(agents.some((agent) => {
        if (agent.run_id !== session.id) return false;
        try { return claudeTrustPromptShown(handles[agent.pane_id]?.readVisible()); } catch { return false; }
      }));
    }, SCREEN_SETTLE_MS);
  }, [session.id, session.agentCli, outputAt]);
  useEffect(() => () => { if (pending.current !== null) window.clearTimeout(pending.current); }, []);
  return asking;
}

/** "3 files changed", or null until the preview is in (and always for main sessions). */
export function changedFilesLabel(session: SessionSummary, preview: LandPreviewState | undefined): string | null {
  if (session.mode === 'main') return null;
  const count = changedFilesCount(preview?.preview);
  return count === undefined ? null : `${plural(count, 'file')} changed`;
}

const PENDING_LABEL = { land: 'Landing…', discard: 'Discarding…', promote: 'Promoting…' } as const;

/**
 * Session view header: what the session is (agent, mode, branch, live or
 * idle, changed files) with Land, Promote to plan and Discard. Land follows the plan Land
 * control: a quiet button that says why it is unavailable, opening a dialog
 * with the preview. Discard always confirms first. The panes render below in
 * the Board.
 */
export function SessionView() {
  const sessionId = usePool((s) => s.sessionId);
  const session = usePool((s) => s.sessions.find((candidate) => candidate.id === sessionId));
  // A New session the daemon is still creating has the view to itself.
  const starting = usePool((s) => (s.sessionId ? null : s.sessionStarting));
  if (!session) return starting ? <StartingHeader starting={starting} /> : null;
  return <SessionHeader key={session.id} session={session} />;
}

/** The Session view header of a session still starting: what it will be, with no actions yet. */
function StartingHeader({ starting }: { starting: StartingSession }) {
  const workspaceName = usePool((s) => s.workspaceNames[workspaceKey(starting.root, starting.root)]);
  return (
    <section className="session-head" aria-label="Session starting" aria-busy="true" data-starting="">
      <div className="session-head-main">
        <div className="session-title">
          <span className="eyebrow">Session · {workspaceLabel(starting.root, starting.root, workspaceName)}</span>
          <h2>{startingSessionTitle(starting)}</h2>
          <p className="session-facts">
            <SessionMark state="starting" />
            <span className="session-live">Starting</span>
            <span>{sessionAgentLabel(starting)}</span>
            <span>{sessionModeLabel(starting.mode)}</span>
          </p>
          <p className="orch-branch session-branch" title={starting.root}>
            <Icon name="branch" />
            <span className="orch-branch-name">{startingSessionStep(starting)}</span>
          </p>
        </div>
      </div>
    </section>
  );
}

function SessionHeader({ session }: { session: SessionSummary }) {
  const conn = usePool((s) => s.conn);
  const live = usePool((s) => sessionLive(session.id, s.agents));
  const pending = usePool((s) => s.sessionPending[session.id]);
  const error = usePool((s) => s.sessionErrors[session.id]);
  const preview = useSessionPreview(session);
  const trustPrompt = useClaudeTrustPrompt(session);
  // With auto-accept on, the daemon answers the prompt itself.
  const autoTrust = usePool((s) => claudeTrustAutoAccepted(s.workspaceClaudeTrust[workspaceKey(session.root, session.id)], s.globalSettings));
  const workspaceName = usePool((s) => s.workspaceNames[workspaceKey(session.root, session.id)]);
  const [dialog, setDialog] = useState<'land' | 'discard' | 'promote' | null>(null);
  const whyId = useId();
  const canAct = conn === 'live' || conn === 'demo';
  const landReason = pending ? PENDING_LABEL[pending]
    : conn === 'demo' && session.mode === 'worktree' ? null
    : sessionLandDisabledReason(session, conn, preview?.preview);
  const files = changedFilesLabel(session, preview);
  const facts = [sessionAgentLabel(session), sessionModeLabel(session.mode), files].filter(Boolean);

  return (
    <section className="session-head" aria-label={`Session ${session.title}`} data-session={session.id}>
      <div className="session-head-main">
        <div className="session-title">
          <span className="eyebrow">Session · {workspaceLabel(session.root, session.root, workspaceName)}</span>
          <h2 title={session.title}>{session.title}</h2>
          <p className="session-facts">
            <SessionMark state={live ? 'live' : 'idle'} />
            <span className="session-live">{live ? 'Live' : 'Idle'}</span>
            {facts.map((fact) => <span key={fact}>{fact}</span>)}
          </p>
          <p className="orch-branch session-branch" title={session.cwd}>
            <Icon name="branch" />
            <span className="orch-branch-name">{sessionBranchLabel(session)}</span>
            {session.mode === 'worktree' && session.baseBranch && <span className="orch-branch-base">into {session.baseBranch}</span>}
          </p>
        </div>
        <div className="session-actions">
          <span className="land-control">
            <button
              type="button"
              className="land-btn"
              aria-label={`Land ${session.title}`}
              aria-haspopup="dialog"
              aria-disabled={landReason ? true : undefined}
              aria-describedby={landReason ? whyId : undefined}
              onClick={() => { if (!landReason) setDialog('land'); }}
            >
              <Icon name="land" />
              <span>Land</span>
            </button>
            {landReason && <span id={whyId} role="tooltip" className="land-why">{landReason}</span>}
          </span>
          <button
            type="button"
            className="btn sm"
            aria-haspopup="dialog"
            disabled={!canAct || !!pending}
            title={canAct ? 'Turn this session into a plan; its agent becomes the orchestrator' : 'Connect to the daemon to promote sessions'}
            onClick={() => setDialog('promote')}
          >
            {pending === 'promote' ? 'Promoting…' : 'Promote to plan'}
          </button>
          <button
            type="button"
            className="btn sm danger"
            aria-haspopup="dialog"
            disabled={!canAct || !!pending}
            title={canAct ? 'End the session' : 'Connect to the daemon to discard sessions'}
            onClick={() => setDialog('discard')}
          >
            {pending === 'discard' ? 'Discarding…' : 'Discard'}
          </button>
        </div>
      </div>
      {session.mode === 'main' && <p className="session-warning" role="note">{MAIN_MODE_WARNING}</p>}
      {trustPrompt && !autoTrust && <p className="session-warning session-trust" role="status">{CLAUDE_TRUST_HINT}</p>}
      {error && <p className="session-error" role="alert">{error}</p>}
      {dialog === 'land' && <SessionLandDialog session={session} onClose={() => setDialog(null)} />}
      {dialog === 'discard' && <DiscardConfirm session={session} onClose={() => setDialog(null)} />}
      {dialog === 'promote' && <PromoteDialog session={session} onClose={() => setDialog(null)} />}
    </section>
  );
}

/** Confirm a session landing with a fresh preview; sends `session-land`. */
function SessionLandDialog({ session, onClose }: { session: SessionSummary; onClose: () => void }) {
  const conn = usePool((s) => s.conn);
  const state = usePool((s) => s.landPreviews[session.id]);
  const pending = usePool((s) => s.sessionPending[session.id] === 'land');
  const error = usePool((s) => s.sessionErrors[session.id]);
  const ref = useDialogFocus<HTMLDivElement>(true, onClose);
  const titleId = useId();
  const [fresh, setFresh] = useState(conn !== 'live');
  useEffect(() => {
    if (conn !== 'live') return;
    void usePool.getState().fetchLandPreview(session.id, session.branch).finally(() => setFresh(true));
  }, [conn, session.id, session.branch]);
  const preview = fresh && !state?.loading ? state?.preview : undefined;
  const count = preview ? landCommitCount(preview) : 0;
  const refusal = conn === 'demo' ? null : sessionLandDisabledReason(session, conn, preview) ?? (preview ? previewBlocking(preview)[0] ?? null : null);
  const canLand = (conn === 'demo' || !!preview) && !refusal && !pending;
  const land = () => {
    if (!canLand) return;
    void usePool.getState().landSession(session.id).then((ok) => { if (ok) onClose(); });
  };
  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };
  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <div ref={ref} className="launch-dialog land-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} aria-busy={!fresh || pending || undefined}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">Land session</span>
            <h2 id={titleId}>Land {session.title}?</h2>
          </div>
        </div>
        <div className="land-body">
          <p className="land-local">Landing is local: it moves {session.baseBranch ?? 'the base branch'} and nothing is pushed. The session's panes close and its worktree is removed.</p>
          {!preview && !state?.error && conn === 'live' && <p className="land-note" role="status">Checking what landing would do…</p>}
          {state?.error && fresh && <p className="land-problem" role="alert">Could not preview the landing: {state.error}</p>}
          {preview && <>
            <p className="land-lead">{count ? <>Adds <b>{plural(count, 'commit')}</b> to <b>{session.baseBranch}</b>.</> : 'Nothing to land.'}</p>
            {preview.repos.map((repo) => (
              <RepoPreview key={repo.repo} repo={repo} multi={preview.repos.length > 1} skipped={!repo.commits.length} landed={false} />
            ))}
          </>}
          {error && <p className="settings-error" role="alert">Not landed: {error}</p>}
        </div>
        <div className="launch-actions">
          {refusal && preview && <p className="land-refusal">{refusal}</p>}
          <button type="button" className="btn ghost" onClick={onClose}>Cancel</button>
          <button type="button" className="btn p" disabled={!canLand} aria-busy={pending || undefined} onClick={land}>
            {pending ? 'Landing…' : count ? `Land ${plural(count, 'commit')}` : 'Land session'}
          </button>
        </div>
      </div>
    </div>
  );
}

/** Discard never happens on one click: this names what goes. */
function DiscardConfirm({ session, onClose }: { session: SessionSummary; onClose: () => void }) {
  const pending = usePool((s) => s.sessionPending[session.id] === 'discard');
  const error = usePool((s) => s.sessionErrors[session.id]);
  const ref = useDialogFocus<HTMLDivElement>(true, onClose);
  const titleId = useId();
  const discard = () => {
    if (pending) return;
    void usePool.getState().discardSession(session.id).then((ok) => { if (ok) onClose(); });
  };
  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };
  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <div ref={ref} className="launch-dialog session-discard" role="alertdialog" aria-modal="true" aria-labelledby={titleId}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">Discard session</span>
            <h2 id={titleId}>Discard {session.title}?</h2>
          </div>
        </div>
        <div className="land-body">
          <p>{discardConsequence(session)}</p>
          {error && <p className="settings-error" role="alert">Not discarded: {error}</p>}
        </div>
        <div className="launch-actions">
          <button type="button" className="btn ghost" onClick={onClose}>Cancel</button>
          <button type="button" className="btn p danger" disabled={pending} aria-busy={pending || undefined} onClick={discard}>
            {pending ? 'Discarding…' : 'Discard session'}
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * Name the plan and confirm; sends `session-promote`. On success the store
 * opens the plan, whose orchestrator is this session's agent pane.
 */
function PromoteDialog({ session, onClose }: { session: SessionSummary; onClose: () => void }) {
  const pending = usePool((s) => s.sessionPending[session.id] === 'promote');
  const error = usePool((s) => s.sessionErrors[session.id]);
  const ref = useDialogFocus<HTMLFormElement>(true, onClose);
  const titleId = useId();
  const inputId = useId();
  const [title, setTitle] = useState(session.title);
  const promote = () => {
    if (pending) return;
    void usePool.getState().promoteSession(session.id, title).then((ok) => { if (ok) onClose(); });
  };
  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };
  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <form
        ref={ref}
        className="launch-dialog session-promote"
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        onSubmit={(event) => { event.preventDefault(); promote(); }}
      >
        <div className="launch-head">
          <div>
            <span className="eyebrow">Promote to plan</span>
            <h2 id={titleId}>Turn {session.title} into a plan?</h2>
          </div>
        </div>
        <div className="launch-fields">
          <p className="session-promote-note">{promoteConsequence(session)}</p>
          <label htmlFor={inputId}>
            <span>Plan title</span>
            <input id={inputId} value={title} onChange={(event) => setTitle(event.target.value)} placeholder={session.title} />
          </label>
          {error && <p className="settings-error" role="alert">Not promoted: {error}</p>}
        </div>
        <div className="launch-actions">
          <button type="button" className="btn ghost" onClick={onClose}>Cancel</button>
          <button type="submit" className="btn p" disabled={pending} aria-busy={pending || undefined}>
            {pending ? 'Promoting…' : 'Promote to plan'}
          </button>
        </div>
      </form>
    </div>
  );
}
