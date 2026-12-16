import { useMemo } from 'react';
import { usePool } from './store';
import { COORDINATOR, isProduction, releaseKey, shortSha, toMs, workspaceReleases, type ReleaseView } from './roles-model';
import { relativeTime } from './home-model';
import { BriefCard } from './BriefCard';
import { StatusMark, type MarkKind } from './StatusMark';
import { Icon } from './icons';
import { useNow } from './use-now';
import type { CheckState } from './wire/snapshot';

/*
 * The release train (ADR-008 section 10): per workspace repo, the landed
 * plans and commits its remote lacks, what a push would trigger (deploys,
 * production ones and migrations highlighted), each plan's after-landing
 * check, the last push, the last release that went through (a repo still
 * at its tree is unchanged: nothing to release), and Propose release, which raises the release
 * brief; the open brief shows here with its Push / Not yet. Sambl pushes
 * only on the user's Push in that brief.
 */

const CHECK_MARK: Record<CheckState, { kind: MarkKind; label: string }> = {
  pass: { kind: 'done', label: 'Passed' },
  fail: { kind: 'failed', label: 'Failed' },
  timeout: { kind: 'failed', label: 'Timed out' },
  interrupted: { kind: 'failed', label: 'Interrupted' },
  cancelled: { kind: 'failed', label: 'Cancelled' },
  running: { kind: 'running', label: 'Running' },
};

export function ReleaseTrain({ workspaceId }: { workspaceId: string }) {
  const releases = usePool((s) => s.releases);
  const views = useMemo(() => workspaceReleases(releases, workspaceId), [releases, workspaceId]);
  const coordinatorRun = usePool((s) => s.roles.find((role) => role.workspace_id === workspaceId && role.id === COORDINATOR)?.run_id);
  const allBriefs = usePool((s) => s.briefs);
  const briefs = useMemo(() => allBriefs.filter((brief) => brief.kind === 'release' && brief.status === 'open' && !!coordinatorRun && brief.run_id === coordinatorRun), [allBriefs, coordinatorRun]);
  return (
    <div className="rt" aria-label="Release train">
      <p className="rl-hint">Landed work waits on the local base until you push it. Sambl pushes only when you answer Push in a release brief, and checks first that nothing moved.</p>
      {briefs.length > 0 && (
        <div className="rt-briefs" aria-label="Open release briefs">
          {briefs.map((brief) => <BriefCard key={brief.id} brief={brief} headingLevel={3} />)}
        </div>
      )}
      {!views.some((view) => view.pending) && <p className="rt-empty">Nothing landed waits for a push.</p>}
      {views.map((view) => <RepoRelease key={view.release.repo} view={view} workspaceId={workspaceId} />)}
    </div>
  );
}

function RepoRelease({ view, workspaceId }: { view: ReleaseView; workspaceId: string }) {
  const { release } = view;
  const key = releaseKey(workspaceId, release.repo);
  const pending = usePool((s) => !!s.rolePending[key]);
  const error = usePool((s) => s.roleErrors[key]);
  const now = useNow(30_000);
  const checks = new Map((release.checks ?? []).map((check) => [check.run_id, check] as const));
  const propose = () => {
    void usePool.getState().roleCommand(key, { kind: 'release-propose', workspace_id: workspaceId, repo: release.repo || null });
  };
  const migrations = release.pending_migrations ?? [];
  const last = release.last_push;
  const released = release.last_release;
  const unchanged = !!release.unchanged_since_release;
  return (
    <section className="rt-repo" data-repo={release.repo} data-pending={view.pending || undefined} aria-label={`Release of ${view.label}`}>
      <header className="rt-h">
        <b>{view.label}</b>
        <code className="rt-range" title="origin/base..local base">{release.base_branch} {shortSha(release.origin_sha) || 'new'}..{shortSha(release.local_sha)}</code>
        <span className="rt-ahead">{unchanged ? 'unchanged since its last release' : view.pending ? `${release.ahead} commit${release.ahead === 1 ? '' : 's'} to push` : 'up to date'}{(release.behind ?? 0) > 0 ? ` · ${release.behind} behind` : ''}</span>
        <span className="rl-grow" />
        <button type="button" className="btn p sm rt-propose" disabled={!!view.blocked || pending} title={view.blocked ?? 'Raise the release brief: you decide Push or Not yet there'} onClick={propose}>
          {pending ? 'Proposing…' : 'Propose release'}
        </button>
      </header>
      {error && <p className="rl-err" role="alert">{error}</p>}
      {release.error && <p className="rl-err">{release.error}</p>}
      {(release.warnings?.length ?? 0) > 0 && (
        <ul className="rt-warn" aria-label="Before you push">{release.warnings!.map((warning) => <li key={warning}>{warning}</li>)}</ul>
      )}
      {(release.plans?.length ?? 0) > 0 && (
        <div className="rt-sec">
          <h4>Landed plans <span className="n">{release.plans!.length}</span></h4>
          <ul className="rl-list">
            {release.plans!.map((plan) => {
              const check = checks.get(plan.run_id);
              const mark = check ? CHECK_MARK[check.status] : null;
              const landed = toMs(plan.landed_at);
              return (
                <li key={plan.run_id} className="rt-plan" data-check={check?.status ?? 'missing'}>
                  <span className="rl-tx">{plan.title}</span>
                  <span className="rt-age">{Number.isFinite(landed) ? `landed ${relativeTime(landed, now)}` : ''}</span>
                  <span className={'rt-check' + (mark?.kind === 'failed' ? ' bad' : '')} title={check?.failing_command ?? undefined}>
                    {mark ? <><StatusMark kind={mark.kind} label={mark.label} />After landing: {mark.label.toLowerCase()}</> : <>No after-landing check</>}
                  </span>
                </li>
              );
            })}
          </ul>
        </div>
      )}
      {(release.commits?.length ?? 0) > 0 && (
        <div className="rt-sec">
          <h4>Commits <span className="n">{release.ahead ?? release.commits!.length}</span></h4>
          <ul className="rl-list rt-commits">
            {release.commits!.map((commit) => <li key={commit.sha}><code>{shortSha(commit.sha)}</code><span className="rl-tx">{commit.subject}</span></li>)}
          </ul>
        </div>
      )}
      {view.pending && (
        <div className="rt-sec">
          <h4>A push triggers</h4>
          {!view.deploys.length && !view.ci.length && !(release.other_ci?.length) && <p className="rl-none">No workflows run on a push.</p>}
          <ul className="rl-list">
            {view.deploys.map((trigger) => {
              const prod = isProduction(trigger);
              return (
                <li key={trigger.file + trigger.name} className={'rt-trigger deploy' + (prod ? ' prod' : '')} title={trigger.evidence}>
                  <span className="rt-tag">{prod ? 'production deploy' : 'deploy'}</span><span className="rl-tx">{trigger.name}</span><code>{trigger.file}</code>
                </li>
              );
            })}
            {view.ci.map((trigger) => (
              <li key={trigger.file + trigger.name} className="rt-trigger" title={trigger.evidence}>
                <span className="rt-tag quiet">{trigger.class === 'ci' ? 'ci' : 'workflow'}</span><span className="rl-tx">{trigger.name}</span><code>{trigger.file}</code>
              </li>
            ))}
            {(release.other_ci ?? []).map((file) => <li key={file} className="rt-trigger"><span className="rt-tag quiet">other ci</span><code>{file}</code></li>)}
          </ul>
          {migrations.length > 0 && (
            <ul className="rl-list rt-migrations" aria-label="Migrations">
              {migrations.map((migration) => (
                <li key={migration.path} className="rt-migration">
                  <span className="rt-tag">migration</span><code>{migration.path}</code>
                  <span className="rt-age">{migration.applied_by ? `applied by ${migration.applied_by}` : 'nothing applies it'}</span>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {released && (
        <p className="rt-released" data-released={released.commit} data-unchanged={unchanged || undefined} title={`tree ${released.tree}`}>
          <Icon name="land" />Last release {shortSha(released.commit)} to {released.branch} {Number.isFinite(toMs(released.at)) ? relativeTime(toMs(released.at), now) : ''}{released.brief_id ? ` (${released.brief_id})` : ''}, tree {shortSha(released.tree)}
          {unchanged ? ': unchanged since, nothing to release' : ''}
          {released.check_id ? `. Checks reuse ${released.check_id} while it is unchanged` : ''}
        </p>
      )}
      {last && (
        <p className="rt-last" data-pushed={last.to}>
          <Icon name="land" />Last pushed {last.base_branch} {shortSha(last.from) || 'new'}..{shortSha(last.to)} {Number.isFinite(toMs(last.at)) ? relativeTime(toMs(last.at), now) : ''}, approved by {last.by === 'user' ? 'you' : last.by}
        </p>
      )}
    </section>
  );
}
