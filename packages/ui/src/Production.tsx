import { useEffect, useState } from 'react';
import { usePool } from './store';
import { shortSha, toMs } from './roles-model';
import { relativeTime } from './home-model';
import { StatusMark } from './StatusMark';
import { useNow } from './use-now';
import type { ProdShow } from './wire/prod_show';
import type { ProdLog, ProdRun, ReleasePushRecord } from './wire/prod_log';

/*
 * The Coordinator's Production tab (ADR-008 amendment part 5): the
 * workspace's production config (repos a release by SHA pushes to, in
 * order; the named commands with their last run), then the audit: every
 * production run and push, newest first. Read-only: the config is the
 * user's, edited with `sambl workspace prod` in their own shell; a release
 * runs only on the user's Push in its brief (the Release train tab).
 */

type Run = ProdRun;
type Push = ReleasePushRecord;

const WHEN_LABEL: Record<Run['when'], string> = { read: 'read', 'pre-push': 'pre-push', deploy: 'deploy', 'post-push': 'post-push' };
const ACTIVITY_MAX = 30;

function repoLabel(repo: string | null | undefined): string {
  if (repo === undefined || repo === null) return 'workspace root';
  return repo === '' ? 'the repo' : repo;
}

function RunMark({ run }: { run: Run }) {
  const passed = !run.error && run.exit_code === 0;
  return (
    <span className={'rt-check' + (passed ? '' : ' bad')} title={run.error ?? undefined}>
      <StatusMark kind={passed ? 'done' : 'failed'} label={passed ? 'Passed' : 'Failed'} />{passed ? 'passed' : run.error ?? 'failed'}
    </span>
  );
}

export function Production({ workspaceId }: { workspaceId: string }) {
  const [data, setData] = useState<{ show: ProdShow; log: ProdLog } | null | undefined>(undefined);
  const now = useNow(60_000);
  useEffect(() => {
    let live = true;
    void usePool.getState().fetchProduction(workspaceId).then((result) => { if (live) setData(result); });
    return () => { live = false; };
  }, [workspaceId]);
  if (data === undefined) return <p className="rl-none" role="status">Loading production…</p>;
  if (data === null) return <p className="rl-none">Production is shown once the daemon answers.</p>;
  const { config = {}, last_runs: lastRuns } = data.show;
  const repos = [...(config.repos ?? [])].sort((a, b) => (a.order ?? 0) - (b.order ?? 0));
  const checks = config.checks ?? [];
  const activity: ({ kind: 'run'; at: number; run: Run } | { kind: 'push'; at: number; push: Push })[] = [
    ...(data.log.runs ?? []).map((run) => ({ kind: 'run' as const, at: toMs(run.at), run })),
    ...(data.log.pushes ?? []).map((push) => ({ kind: 'push' as const, at: toMs(push.at), push })),
  ].sort((a, b) => b.at - a.at).slice(0, ACTIVITY_MAX);
  const when = (at: number) => (Number.isFinite(at) ? relativeTime(at, now) : '');
  return (
    <div className="rt prod" aria-label="Production">
      <p className="rl-hint">Agents run only the read checks you named here, never a worker. A release by SHA pushes only on your Push in its brief: fast-forward, in this order, never forced, and it stops at the first failure. You change this with <code>sambl workspace prod</code> in your own shell.</p>
      <section className="rt-repo" aria-label="Release branches">
        <div className="rt-sec">
          <h4>Release branches <span className="n">{repos.length}</span></h4>
          {repos.length === 0
            ? <p className="rl-none">None yet: <code>sambl workspace prod set --repo &lt;rel&gt; --release-branch &lt;branch&gt;</code></p>
            : (
              <ol className="rl-list">
                {repos.map((repo) => (
                  <li key={repo.repo} data-repo={repo.repo}>
                    <span className="rt-tag quiet">{repo.order}</span><span className="rl-tx">{repoLabel(repo.repo)}</span><code>origin/{repo.release_branch}</code>
                  </li>
                ))}
              </ol>
            )}
        </div>
        <div className="rt-sec">
          <h4>Named commands <span className="n">{checks.length}</span></h4>
          {checks.length === 0
            ? <p className="rl-none">None yet: <code>sambl workspace prod check add --name &lt;n&gt; --command '…' --when read</code></p>
            : (
              <ul className="rl-list">
                {checks.map((check) => {
                  const last = lastRuns?.find((run) => run.name === check.name);
                  return (
                    <li key={check.name} className="prod-check" data-when={check.when}>
                      <span className={'rt-tag' + (check.when === 'read' ? ' quiet' : '')}>{WHEN_LABEL[check.when]}</span>
                      <span className="rl-tx" title={check.command}><b>{check.name}</b> <code>{check.command}</code></span>
                      <span className="rt-age">{repoLabel(check.repo)}{check.write_confirmed ? ' · a write you confirmed' : ''}</span>
                      {last ? <RunMark run={last} /> : <span className="rt-check">never run</span>}
                    </li>
                  );
                })}
              </ul>
            )}
        </div>
      </section>
      <section className="rt-sec" aria-label="Runs and pushes">
        <h4>Runs and pushes <span className="n">{activity.length}</span></h4>
        {activity.length === 0 && <p className="rl-none">Nothing ran in production yet.</p>}
        <ul className="rl-list">
          {activity.map((item) => item.kind === 'run'
            ? (
              <li key={`run-${item.run.at}-${item.run.name}`} className="prod-run" data-name={item.run.name}>
                <span className="rt-tag quiet">{WHEN_LABEL[item.run.when]}</span>
                <span className="rl-tx" title={item.run.log}>{item.run.name}{item.run.brief_id ? ` for ${item.run.brief_id}` : ''} · by {item.run.by === 'user' ? 'you' : item.run.by}</span>
                <span className="rt-age">{when(item.at)}</span>
                <RunMark run={item.run} />
              </li>
            )
            : (
              <li key={`push-${item.push.at}-${item.push.repo}`} className="prod-push rt-trigger deploy" data-repo={item.push.repo}>
                <span className="rt-tag">push</span>
                <span className="rl-tx">{repoLabel(item.push.repo)} {item.push.target_branch ?? item.push.base_branch} {shortSha(item.push.from) || 'new'}..{shortSha(item.push.to)}{item.push.brief_id ? ` for ${item.push.brief_id}` : ''}</span>
                <span className="rt-age">{when(item.at)}, approved by {item.push.by === 'user' ? 'you' : item.push.by}</span>
              </li>
            ))}
        </ul>
      </section>
    </div>
  );
}
