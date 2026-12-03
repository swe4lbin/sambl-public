import { useEffect, useId, useRef, useState, type MouseEvent } from 'react';
import { usePlanStatus, usePool, type LandPreviewState } from './store';
import { Icon } from './icons';
import { useDialogFocus } from './use-dialog-focus';
import {
  aheadBehindLabel, branchStatuses, branchSummary, changedRepos, landCommitCount, landDisabledReason, landPreviewKey, landState, mayDeploy,
  previewBlocking, previewWarnings, remainingRepos, repoStatusLabel, staleVerificationWarning,
  type LandingPreview, type LandState, type RepoBranchStatus, type RepoLandingPreview,
} from './landing';
import type { PlanRepoBranch } from './wire/snapshot';

const NO_BRANCHES: PlanRepoBranch[] = [];
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;
const commits = (n: number) => plural(n, 'commit');
const unique = (values: string[]) => [...new Set(values)];

/**
 * The selected plan's landing preview, refetched whenever its branches may
 * have moved (an attempt changed state, a landing happened). Plans without a
 * plan branch have nothing to preview.
 */
export function useLandPreview(runId: string | null): LandPreviewState | undefined {
  const branches = usePool((s) => s.runs.find((run) => run.id === runId)?.branches ?? NO_BRANCHES);
  const live = usePool((s) => s.conn === 'live');
  const key = usePool((s) => (runId ? landPreviewKey(branches, s.attempts, runId) : ''));
  const state = usePool((s) => (runId ? s.landPreviews[runId] : undefined));
  useEffect(() => {
    if (!runId || !live || !branches.length) return;
    if (usePool.getState().landPreviews[runId]?.key === key) return;
    void usePool.getState().fetchLandPreview(runId, key);
  }, [runId, live, key, branches.length]);
  return state;
}

/** Why Land is unavailable for a plan right now, or null. */
export function useLandDisabledReason(runId: string, preview?: LandingPreview): string | null {
  const conn = usePool((s) => s.conn);
  const branches = usePool((s) => s.runs.find((run) => run.id === runId)?.branches?.length ?? 0);
  const activeAttempts = usePool((s) => s.attempts.filter((attempt) => attempt.run_id === runId && (attempt.status === 'created' || attempt.status === 'running')).length);
  const plan = usePlanStatus(runId);
  const reason = landDisabledReason({ conn, branches, activeAttempts, plan });
  if (reason || !preview) return reason;
  return landCommitCount(preview) === 0 ? previewBlocking(preview)[0] ?? null : null;
}

function statusTitle(statuses: RepoBranchStatus[]): string {
  return statuses.map((status) => {
    const diff = aheadBehindLabel(status);
    return `${status.repo ? `${status.repo}: ` : ''}${status.branch} into ${status.base}${diff ? ` · ${diff}` : ''}`;
  }).join('\n');
}

/** Landed repos and all repos the plan changed, for "1 of 2". */
function landedOf(statuses: RepoBranchStatus[]): [number, number] {
  const changed = changedRepos(statuses);
  return [changed.filter((status) => status.landed && !status.ahead).length, changed.length];
}

/**
 * Plan header line: the plan branch, its base, and how far apart they are.
 * A multi-repo plan lists every repo's base and status under it, and says
 * when only some repos landed.
 */
export function PlanBranchLine({ runId, preview }: { runId: string; preview?: LandingPreview }) {
  const branches = usePool((s) => s.runs.find((run) => run.id === runId)?.branches ?? NO_BRANCHES);
  const ref = useRef<HTMLDetailsElement>(null);
  const [open, setOpen] = useState(false);
  // An open detail closes on Escape and on a click anywhere else.
  useEffect(() => {
    if (!open) return;
    const close = () => { if (ref.current) ref.current.open = false; };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      close();
      ref.current?.querySelector('summary')?.focus();
    };
    const onDown = (e: PointerEvent) => { if (!ref.current?.contains(e.target as Node)) close(); };
    window.addEventListener('keydown', onKey);
    window.addEventListener('pointerdown', onDown);
    return () => { window.removeEventListener('keydown', onKey); window.removeEventListener('pointerdown', onDown); };
  }, [open]);
  if (!branches.length) return null;
  const statuses = branchStatuses(branches, preview);
  const summary = branchSummary(statuses);
  const state = landState(statuses, preview);
  const diff = aheadBehindLabel(summary);
  const names = unique(statuses.map((status) => status.branch));
  const bases = unique(statuses.map((status) => status.base));
  const multi = statuses.length > 1 || statuses.some((status) => status.repo !== '');
  // One chip ("into main · 3 ahead", "4 repos · 144 ahead"); the branch names and each repo open from it.
  return (
    <details ref={ref} className="orch-branch-status" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary className="orch-branch" title={`${statusTitle(statuses)}\nClick for the branch and each repo`}>
        <Icon name="branch" />
        {multi
          ? <span className="orch-branch-repos">{plural(statuses.length, 'repo')}</span>
          : <span className="orch-branch-base">into {bases.join(', ')}</span>}
        {state === 'partial'
          ? <span className="orch-branch-state" data-state="partial">partially landed · {landedOf(statuses).join(' of ')}</span>
          : diff && <span className="orch-branch-diff" data-behind={summary.behind || undefined}>{diff}</span>}
      </summary>
      <div className="pop orch-branch-pop" role="group" aria-label="Plan branch">
        <p className="orch-branch-full">
          <span className="orch-branch-name">{names.join(', ')}</span>
          <span className="orch-branch-into">into {bases.join(', ')}</span>
        </p>
        {multi && (
          <ul className="orch-branch-per-repo" aria-label="Branch status per repo">
            {statuses.map((status) => (
              <li key={status.repo} data-landed={(status.landed && !status.ahead) || undefined}>
                <span className="orch-branch-repo">{status.repo || 'root'}</span>
                <span>{repoStatusLabel(status)}</span>
              </li>
            ))}
          </ul>
        )}
      </div>
    </details>
  );
}

/** Collapsed plan rail: ahead/behind in a few characters, full detail in the title. */
export function railBranchText(runBranches: readonly PlanRepoBranch[], preview?: LandingPreview): { text: string; title: string } | null {
  if (!runBranches.length) return null;
  const statuses = branchStatuses(runBranches, preview);
  const summary = branchSummary(statuses);
  if (landState(statuses, preview) === 'partial') {
    return { text: `${landedOf(statuses).join('/')} landed`, title: `Partially landed
${statusTitle(statuses)}` };
  }
  const text = summary.ahead === undefined ? ''
    : [summary.ahead ? `+${summary.ahead}` : '', summary.behind ? 'behind' : ''].filter(Boolean).join(' ') || (summary.landed ? 'landed' : '');
  return { text, title: statusTitle(statuses) };
}

/** Whether the plan landed in some repos but not all. */
function usePlanLandState(runId: string, preview?: LandingPreview): LandState {
  const branches = usePool((s) => s.runs.find((run) => run.id === runId)?.branches ?? NO_BRANCHES);
  return landState(branchStatuses(branches, preview), preview);
}

/**
 * Land: a quiet header action that opens the confirm dialog. Unavailable
 * while attempts run or the plan is incomplete; it stays focusable then, and
 * says why on hover and keyboard focus.
 */
export function LandButton({ runId, title, preview }: { runId: string; title: string; preview?: LandingPreview }) {
  const reason = useLandDisabledReason(runId, preview);
  const partial = usePlanLandState(runId, preview) === 'partial';
  const whyId = useId();
  return (
    <span className="land-control">
      <button
        type="button"
        className="land-btn"
        aria-label={partial ? `Land the remaining repos of ${title}` : `Land ${title}`}
        aria-haspopup="dialog"
        aria-disabled={reason ? true : undefined}
        aria-describedby={reason ? whyId : undefined}
        onClick={() => { if (!reason) usePool.getState().openLand(runId); }}
      >
        <Icon name="land" />
        <span>{partial ? 'Land rest' : 'Land'}</span>
      </button>
      {reason && <span id={whyId} role="tooltip" className="land-why">{reason}</span>}
    </span>
  );
}

/** The open Land dialog, if any. */
export function LandDialog() {
  const runId = usePool((s) => s.landDialogRunId);
  return runId ? <LandDialogBody key={runId} runId={runId} /> : null;
}

/** What a push of the base would run after landing; deploys first, with the line that says so. */
function PushTriggers({ repo }: { repo: RepoLandingPreview }) {
  const triggers = [...repo.push_triggers].sort((a, b) => Number(mayDeploy(b)) - Number(mayDeploy(a)));
  const other = repo.other_ci ?? [];
  if (!triggers.length && !other.length) {
    return <p className="land-note">A push of {repo.base_branch} triggers no GitHub workflow.</p>;
  }
  return (
    <div className="land-push">
      {triggers.length > 0 && (
        <>
          <p className="land-sub">A later push of <b>{repo.base_branch}</b> would run</p>
          <ul className="land-triggers">
            {triggers.map((trigger) => (
              <li key={trigger.file} className="land-trigger" data-class={trigger.class} data-deploy={mayDeploy(trigger) || undefined}>
                <span className="land-trigger-name">{trigger.name}</span>
                <span className="land-trigger-class">{TRIGGER_CLASS[trigger.class] ?? trigger.class}</span>
                <code className="land-evidence" title={trigger.evidence}>{trigger.evidence}</code>
              </li>
            ))}
          </ul>
        </>
      )}
      {other.length > 0 && <p className="land-note">Also found, not analysed: {other.join(', ')}</p>}
    </div>
  );
}

const TRIGGER_CLASS: Record<string, string> = { deploy: 'deploys', unknown: 'may deploy', ci: 'CI' };

/** Prisma migrations the base would gain, and whether anything applies them. */
function Migrations({ repo }: { repo: RepoLandingPreview }) {
  const warnings = previewWarnings(repo);
  if (!repo.pending_migrations.length && !warnings.length) return null;
  const unapplied = repo.pending_migrations.filter((migration) => !migration.applied_by);
  return (
    <div className="land-migrations" data-unapplied={unapplied.length > 0 || undefined}>
      {repo.pending_migrations.length > 0 && (
        <>
          <p className="land-sub">
            {unapplied.length
              ? <>{plural(unapplied.length, 'Prisma migration')} not applied by any workflow</>
              : <>{plural(repo.pending_migrations.length, 'Prisma migration')}, applied on push</>}
          </p>
          <ul className="land-migration-list">
            {repo.pending_migrations.map((migration) => (
              <li key={migration.path}>
                <code>{migration.path}</code>
                {migration.applied_by && <span className="land-note"> · {migration.applied_by}</span>}
              </li>
            ))}
          </ul>
        </>
      )}
      {warnings.map((warning) => <p key={warning} className="land-warning">{warning}</p>)}
    </div>
  );
}

/** One repo of the preview: what it would gain, why it cannot, what a push would run. */
export function RepoPreview({ repo, multi, skipped, landed }: { repo: RepoLandingPreview; multi: boolean; skipped: boolean; landed: boolean }) {
  const route = `${repo.repo || 'Repository'}: ${repo.plan_branch} into ${repo.base_branch}`;
  const reasons = repo.blocking.filter((reason) => !reason.startsWith('plan '));
  const stale = staleVerificationWarning(repo);
  return (
    <section className="land-repo" data-skipped={skipped || undefined} aria-label={route}>
      <p className="land-route">
        {repo.repo && <span className="land-repo-name">{repo.repo}</span>}
        <span>{repo.plan_branch}</span>
        <span aria-hidden="true">→</span>
        <b>{repo.base_branch}</b>
        <span className="land-count">
          {skipped ? (landed ? 'landed' : 'nothing to land') : `${commits(repo.commits.length)} · ${plural(repo.files.length, 'file')}`}
        </span>
      </p>
      {skipped ? (
        <p className="land-note">{landed ? `Already landed in ${repo.base_branch}; landing again leaves it as it is.` : `${repo.base_branch} already has every commit; this repo is skipped.`}</p>
      ) : (
        <>
          {repo.commits.length > 0 && (
            <ol className="land-commits">
              {repo.commits.slice(0, 6).map((commit) => (
                <li key={commit.sha}><code>{commit.sha.slice(0, 7)}</code> {commit.subject}</li>
              ))}
              {repo.commits.length > 6 && <li className="land-more">and {repo.commits.length - 6} more</li>}
            </ol>
          )}
          {stale && <p className="land-warning land-unverified" role="note">{stale}</p>}
          {reasons.length > 0 && (
            <ul className="land-blocking" aria-label={multi ? `Why ${repo.repo} cannot land` : 'Why it cannot land'}>
              {reasons.map((reason) => <li key={reason}>{reason}</li>)}
            </ul>
          )}
          {repo.commits.length > 0 && <PushTriggers repo={repo} />}
          {repo.commits.length > 0 && <Migrations repo={repo} />}
        </>
      )}
    </section>
  );
}

/**
 * Confirm a landing. Opening fetches a fresh preview; the dialog shows each
 * repo's base branch, the commits and files it would gain, why it cannot
 * land, what a later push of the base would run (deploys first, with the
 * workflow line that decided it) and Prisma migrations nothing applies.
 * Land sends `run-land` with the SHAs of the preview shown, so the daemon
 * refuses if either moved since; a partially landed plan lands only the
 * repos that remain. While landing is refused, Land is disabled and the
 * reason sits beside it.
 */
function LandDialogBody({ runId }: { runId: string }) {
  const run = usePool((s) => s.runs.find((candidate) => candidate.id === runId));
  const state = usePool((s) => s.landPreviews[runId]);
  const pending = usePool((s) => !!s.landPending[runId]);
  const landError = usePool((s) => s.landErrors[runId]);
  const close = usePool.getState().closeLand;
  const ref = useDialogFocus<HTMLDivElement>(true, close);
  const titleId = useId();
  const refusalId = useId();
  const [fresh, setFresh] = useState(false);
  const refetch = () => {
    setFresh(false);
    void usePool.getState().fetchLandPreview(runId, usePool.getState().landPreviews[runId]?.key).finally(() => setFresh(true));
  };
  useEffect(refetch, [runId]);

  const preview = fresh && !state?.loading ? state?.preview : undefined;
  const previewError = fresh && !state?.loading ? state?.error : undefined;
  const reason = useLandDisabledReason(runId, preview);
  const blocking = preview ? previewBlocking(preview) : [];
  const count = preview ? landCommitCount(preview) : 0;
  const todo = preview ? remainingRepos(preview) : [];
  const multi = !!preview?.repos.some((repo) => repo.repo !== '');
  const partial = !!preview?.partially_landed && todo.length > 0;
  // Of the repos with nothing to land, only these landed; the rest the plan never changed.
  const landedRepos = new Set((run?.branches ?? []).filter((branch) => branch.landed).map((branch) => branch.repo));
  const bases = unique(todo.map((repo) => repo.base_branch));
  const planReasons = unique((todo.length ? todo : preview?.repos ?? []).flatMap((repo) => repo.blocking.filter((item) => item.startsWith('plan '))));
  const refusal = reason ?? blocking[0] ?? null;
  const canLand = !!preview && !refusal && !pending;
  const deploys = todo.some((repo) => repo.push_triggers.some(mayDeploy));
  // Nothing to land anywhere: one section says why; otherwise every repo, landed ones marked.
  const shown = !preview ? [] : todo.length || multi ? preview.repos : preview.repos.slice(0, 1);

  const dismissBackdrop = (event: MouseEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) close();
  };
  const land = () => {
    if (canLand && preview) void usePool.getState().landPlan(runId, preview);
  };
  const action = pending ? 'Landing…'
    : partial ? `Land remaining ${plural(todo.length, 'repo')}`
    : count ? `Land ${commits(count)}` : 'Land';

  return (
    <div className="launch-layer" onMouseDown={dismissBackdrop}>
      <div ref={ref} className="launch-dialog land-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} aria-busy={!fresh || pending || undefined}>
        <div className="launch-head">
          <div>
            <span className="eyebrow">Land plan</span>
            <h2 id={titleId}>{run ? `Land ${run.title}?` : 'Land plan?'}</h2>
          </div>
        </div>
        <div className="land-body">
          <p className="land-local">
            Landing is local: it moves the base branch in {multi ? 'each repository' : 'your repository'} and nothing is pushed.
            {deploys && ' A later push of the base runs the deploys listed below.'}
          </p>
          {!preview && !previewError && <p className="land-note" role="status">Checking what landing would do…</p>}
          {previewError && (
            <div className="land-problem" role="alert">
              <p>Could not preview the landing: {previewError}</p>
              <button type="button" className="btn sm" onClick={refetch}>Try again</button>
            </div>
          )}
          {preview && (
            <>
              <p className="land-lead">
                {count
                  ? <>Adds <b>{commits(count)}</b> to <b>{bases.join(', ')}</b>{multi && todo.length > 1 ? ` across ${todo.length} repos` : ''}.</>
                  : <>Nothing to land.</>}
              </p>
              {partial && (
                <p className="land-partial">
                  Partially landed: {preview.repos.filter((repo) => !repo.commits.length && landedRepos.has(repo.repo)).map((repo) => repo.repo).join(', ')} already landed.
                  Landing again lands only {todo.map((repo) => repo.repo).join(', ')}.
                </p>
              )}
              {planReasons.length > 0 && (
                <ul className="land-blocking" aria-label="Why the plan cannot land">
                  {planReasons.map((item) => <li key={item}>{item}</li>)}
                </ul>
              )}
              {shown.map((repo) => (
                <RepoPreview key={repo.repo} repo={repo} multi={multi} skipped={todo.length > 0 && !repo.commits.length} landed={partial && !repo.commits.length && landedRepos.has(repo.repo)} />
              ))}
            </>
          )}
          {landError && <p className="settings-error" role="alert">Not landed: {landError}</p>}
        </div>
        <div className="launch-actions">
          {refusal && preview && <p id={refusalId} className="land-refusal">{refusal}</p>}
          <button type="button" className="btn ghost" onClick={close}>Cancel</button>
          <button type="button" className="btn p" disabled={!canLand} aria-busy={pending || undefined}
            aria-describedby={refusal && preview ? refusalId : undefined} title={refusal ?? undefined} onClick={land}>
            {action}
          </button>
        </div>
      </div>
    </div>
  );
}
