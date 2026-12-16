import { useState } from 'react';
import { usePool } from './store';
import { workspaceKey } from './runs-model';
import { parseTime } from './plan-status';
import { CLOUD_WAIT } from './RunsOnChip';
import {
  CLOUD_STATE_LABEL,
  REPO_APPROVED, RUN_LOCALLY, SESSION_CHECKS_LABEL, attachedRepos, attemptAsking, cloudRepoBranches, cloudState, cloudWorkersOn,
  githubBranchUrl, repoApprovalOf, sessionCheckLine, sessionChecksLogUrl,
} from './cloud-model';
import type { CloudSessionChecks, RunsOn, StageAttempt } from './wire/snapshot';

/*
 * Cloud workers in the UI (docs/adr/009-cloud-workers.md): the Local/Cloud
 * choice of a step being added or edited (only where cloud workers are on)
 * and the cloud attempt card the step view shows instead of a terminal. The
 * settings (the machine's switch and caps, a workspace's own switch, push
 * approval and extra secret paths) are in CloudWorkersSettings.tsx, which
 * only the private build has (private-parts.ts).
 */

/** A short local date and time, or "" for none. */
export const clock = (ms: number | undefined) => (ms === undefined ? '' : new Date(ms).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }));

/** Whether the plan's workspace offers cloud workers (its own choice, else Settings). */
export function useCloudWorkersOn(runId: string | null): boolean {
  const run = usePool((s) => (runId ? s.runs.find((candidate) => candidate.id === runId) : undefined));
  const global = usePool((s) => s.globalSettings.cloud_workers);
  const own = usePool((s) => (run ? s.workspaceCloudWorkers[workspaceKey(run.root, run.id)] : undefined));
  return cloudWorkersOn(global, own);
}

/**
 * The editable Local/Cloud chip of a step form: the level chip's look, a
 * click switches where the step's worker runs. Offered only while cloud
 * workers are on for the workspace.
 */
export function RunsOnPicker({ value, onChange, disabled }: { value: RunsOn; onChange: (next: RunsOn) => void; disabled?: boolean }) {
  const cloud = value === 'cloud';
  const label = cloud ? 'Cloud' : 'Local';
  return (
    <button type="button" className={'plevel prun' + (cloud ? ' own' : '')} data-runs-on={value} data-runs-on-picker="" disabled={disabled}
      aria-label={`Runs on: ${label}. Switch to ${cloud ? 'Local' : 'Cloud'}`}
      title={cloud
        ? 'Runs as a Claude Code cloud session: Sambl pushes a sambl/cloud/* branch to GitHub (one per repo of the step) and lands the result here. Click to run it in a terminal on this PC.'
        : 'Runs in a terminal on this PC. Click to run it as a Claude Code cloud session.'}
      onClick={() => onChange(cloud ? 'local' : 'cloud')}>{label}</button>
  );
}

/**
 * A cloud attempt, where a local one shows its terminal: the session link,
 * what it is doing (its mailbox and intake), its last status note, the
 * branches left on GitHub per repo (stray claude/* ones too), the approval
 * a multi-repo session waits for on claude.ai, and the way to run the step
 * here or (after a usage limit) start it again.
 */
export function CloudAttemptCard({ runId, stageId, attempt }: { runId: string; stageId: string; attempt: StageAttempt }) {
  const asking = usePool((s) => attemptAsking(s.briefs, attempt.id));
  const approval = usePool((s) => repoApprovalOf(s.briefs, attempt.id));
  const answerBrief = usePool((s) => s.answerBrief);
  const runLocally = usePool((s) => s.stageRunLocally);
  const startAgain = usePool((s) => s.cloudStartRetry);
  const [pending, setPending] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const cloud = attempt.cloud;
  const held = !cloud && attempt.status === 'created' && !!attempt.exit_reason?.startsWith(CLOUD_WAIT);
  const state = cloud ? cloudState(attempt, asking, !!approval) : undefined;
  const run = (action: string, command: () => Promise<string | null>) => {
    if (pending) return;
    setPending(action);
    setError(null);
    void command().then((refusal) => {
      setPending(null);
      if (refusal) setError(refusal);
    });
  };
  const waits = attempt.status === 'created' || attempt.status === 'failed';
  const repos = cloud ? cloudRepoBranches(cloud) : [];
  const multi = repos.length > 1;
  const attaching = cloud ? attachedRepos(cloud) : [];
  const answer = (action: string) => {
    if (!approval) return;
    run(action, () => answerBrief(approval.id, { action }).then((ok) => (ok ? null
      : usePool.getState().briefErrors[approval.id] ?? 'The answer did not reach Sambl; answer it under Needs you.')));
  };
  const noteAt = parseTime(cloud?.status_at);
  return (
    <section className="sv-term sv-cloud-card" aria-label="Cloud worker" data-attempt={attempt.id} data-cloud-state={state ?? (held ? 'waiting' : 'none')}>
      <header className="sv-term-head">
        <b>Cloud worker</b>
        {cloud?.session && <code className="mono faint">{cloud.session}</code>}
      </header>
      <div className="sv-cloud-body">
        <p className="sv-cloud-state" data-cloud-state={state ?? 'waiting'}>
          {state ? CLOUD_STATE_LABEL[state] : 'Waiting for cloud'}
          {cloud?.intake && cloud.intake.round > 1 && <span className="faint"> · round {cloud.intake.round}</span>}
        </p>
        {held && <p className="sv-cloud-reason">{attempt.exit_reason}</p>}
        {cloud?.start_held && <p className="sv-cloud-reason" data-cloud-held="">{cloud.start_held}</p>}
        {cloud && (
          cloud.url
            ? <p className="sv-cloud-session">Session: <a href={cloud.url} target="_blank" rel="noreferrer" className="mono" data-cloud-session-link="">{cloud.url}</a></p>
            : <p className="sv-cloud-session faint">{cloud.start_begun_at ? 'Session not confirmed yet: its status branch will name it.' : 'No session yet.'}</p>
        )}
        {cloud?.status_note && (
          <p className="sv-cloud-note" data-cloud-note="">
            <span className="faint">Last status{noteAt !== undefined ? ` · ${clock(noteAt)}` : ''}: </span>{cloud.status_note}
          </p>
        )}
        {cloud?.intake?.returned && <p className="sv-cloud-reason">Sent back: {cloud.intake.returned}</p>}
        {cloud?.intake?.session_checks && <SessionChecks origin={cloud.origin} checks={cloud.intake.session_checks} />}
        {approval && (
          <div className="sv-cloud-approval" data-cloud-approval={approval.id} role="status">
            <p>
              Waiting for your approval on claude.ai{attaching.length > 0 && <>: <span className="mono">{attaching.join(', ')}</span></>}.
              {' '}Open {cloud?.url
                ? <a href={cloud.url} target="_blank" rel="noreferrer" data-cloud-approval-link="">the session</a>
                : 'the session on claude.ai/code'} and allow add_repo for each repo: one tap per repo. Then tap Approved on claude.ai here or under Needs you.
            </p>
            <small className="faint">The session waits until you do. Sambl sends it nothing meanwhile (a message would close the prompt) and never runs the step locally on its own.</small>
            <div className="sv-cloud-actions" role="group" aria-label="Repo approval">
              <button type="button" className="btn sm p" disabled={!!pending} data-cloud-action="approved"
                onClick={() => answer(REPO_APPROVED)}>{pending === REPO_APPROVED ? 'Sending…' : 'Approved on claude.ai'}</button>
              <button type="button" className="btn sm" disabled={!!pending} data-cloud-action="approval-run-locally"
                title="Stop the session and run this step's worker in a terminal on this PC"
                onClick={() => answer(RUN_LOCALLY)}>{pending === RUN_LOCALLY ? 'Switching…' : 'Run locally'}</button>
            </div>
          </div>
        )}
        {(((waits || cloud?.start_held) && attempt.status !== 'running') || state === 'checks-failed') && (
          <div className="sv-cloud-actions" role="group" aria-label="Cloud worker actions">
            {cloud?.start_held && (
              <button type="button" className="btn sm" disabled={!!pending} data-cloud-action="start-again"
                title="Start the cloud session again: Sambl never retries on its own, as each start may spend usage"
                onClick={() => run('start', () => startAgain(attempt.id))}>{pending === 'start' ? 'Starting…' : 'Start in the cloud again'}</button>
            )}
            <button type="button" className="btn sm" disabled={!!pending} data-cloud-action="run-locally"
              title="Run this step's worker in a terminal on this PC instead"
              onClick={() => run('local', () => runLocally(runId, stageId))}>{pending === 'local' ? 'Switching…' : 'Run locally'}</button>
          </div>
        )}
        {error && <p className="p-command-error" role="alert" title={error}>{error}</p>}
        {repos.some((entry) => entry.branches.length > 0 || entry.stray.length > 0) && (
          <div className="sv-cloud-branches" aria-label="Branches on GitHub">
            <div className="sv-sub">Branches on GitHub</div>
            {repos.map((entry) => (
              <div key={entry.repo} className="sv-cloud-repo" data-cloud-repo={entry.repo}>
                {multi && (
                  <div className="sv-cloud-repo-name">
                    <span className="mono">{entry.repo}</span>
                    {entry.primary && <span className="faint"> · the session starts and reports here</span>}
                  </div>
                )}
                <ul>
                  {entry.branches.map((branch) => <BranchItem key={branch} origin={entry.origin} branch={branch} />)}
                  {entry.stray.map((branch) => <BranchItem key={branch} origin={entry.origin} branch={branch} stray />)}
                </ul>
              </div>
            ))}
            <small className="faint">Sambl never deletes them{repos.some((entry) => entry.stray.length > 0) ? ' (a claude/* one was pushed by the session on its own and is never landed)' : ''}. Delete them on GitHub (each repo's Branches page) once the step has landed, or with <code>git push origin --delete &lt;branch&gt;</code> in each repo.</small>
          </div>
        )}
      </div>
    </section>
  );
}

/**
 * The step checks the session ran in its VM, as its done reported them:
 * self-reported and advisory (Verify plan is the trusted gate), per command,
 * with the full log on GitHub. No file or an unreadable one reads "not run".
 */
function SessionChecks({ origin, checks }: { origin: string; checks: CloudSessionChecks }) {
  const url = sessionChecksLogUrl(origin, checks);
  const commands = checks.commands ?? [];
  return (
    <div className="sv-cloud-checks" aria-label="Checks run in the cloud session" data-session-checks={checks.state}>
      <div className="sv-sub">
        Checks run in the cloud session (self-reported): <b>{SESSION_CHECKS_LABEL[checks.state]}</b>
        {checks.note && <span className="faint"> · {checks.note}</span>}
      </div>
      {commands.length > 0 && (
        <ul>
          {commands.map((check, at) => (
            <li key={at} data-session-check={check.exit_code === 0 ? 'passed' : typeof check.exit_code === 'number' ? 'failed' : 'not-run'}>
              <code className="mono">{check.command}</code>
              {check.repo && <span className="faint"> in {check.repo}</span>}: {sessionCheckLine(check)}
            </li>
          ))}
        </ul>
      )}
      {url
        ? <a href={url} target="_blank" rel="noreferrer" data-session-checks-log="">Full log</a>
        : checks.log && checks.commit && <small className="faint">Full log: <code className="mono">git show {checks.commit.slice(0, 10)}:{checks.log}</code> in the workspace repo</small>}
      <small className="faint">Advisory only: Verify plan (or the after-landing check) runs the trusted checks on this PC or the check host.</small>
    </div>
  );
}

/** One branch on GitHub, linked to its page; `stray` marks a claude/* branch a session's harness pushed. */
function BranchItem({ origin, branch, stray = false }: { origin: string; branch: string; stray?: boolean }) {
  const url = githubBranchUrl(origin, branch);
  return (
    <li data-cloud-branch={branch} data-cloud-stray={stray ? '' : undefined}>
      {url ? <a href={url} target="_blank" rel="noreferrer" className="mono">{branch}</a> : <span className="mono">{branch}</span>}
      {stray && <span className="faint"> · pushed by the session, not landed</span>}
    </li>
  );
}
