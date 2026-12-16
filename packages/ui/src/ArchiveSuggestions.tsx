import { useEffect, useId, useState } from 'react';
import { usePool } from './store';
import { useNow } from './use-now';
import { suggestionWhy } from './contact-model';
import { Spinner } from './Busy';

/**
 * "Archive suggestions (N)" under the Plans view: done, landed (and
 * released) plans the user has not contacted for a while, as the daemon
 * lists them (`plan-archive-suggestions`). Collapsed by default and shown
 * only while there is one. Only a list: each row archives or keeps its
 * plan on a click, Archive all sends one batch request after a confirm.
 */
export function ArchiveSuggestionsSection() {
  const suggestions = usePool((s) => s.archiveSuggestions);
  const conn = usePool((s) => s.conn);
  const archiving = usePool((s) => s.archivingPlanIds);
  const keeping = usePool((s) => s.keepPending);
  const error = usePool((s) => s.archivePlanError);
  // Asked again when a plan is archived, kept, landed or contacted.
  const changes = usePool((s) => s.runs.map((run) => `${run.id}:${run.archived ? 1 : 0}${run.kept ? 1 : 0}${run.branches?.some((branch) => branch.landed) ? 1 : 0}${run.lastUserContact?.at ?? ''}`).join(','));
  const [open, setOpen] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [refused, setRefused] = useState<Record<string, string>>({});
  const now = useNow(60_000);
  const listId = useId();
  useEffect(() => {
    if (conn === 'live' || conn === 'demo') void usePool.getState().loadArchiveSuggestions();
  }, [conn, changes]);
  const n = suggestions?.length ?? 0;
  if (!n) return null;
  const canAct = conn === 'live' || conn === 'demo';
  const archive = async (ids: string[]) => {
    const results = await usePool.getState().archivePlans(ids);
    if (results) {
      setRefused((current) => {
        const next = { ...current };
        for (const result of results) {
          if (result.refused) next[result.run_id] = result.refused;
          else delete next[result.run_id];
        }
        return next;
      });
    }
    await usePool.getState().loadArchiveSuggestions();
  };
  return (
    <section className="ov-sugg" aria-label="Archive suggestions">
      <button type="button" className="ov-sugg-toggle" aria-expanded={open} aria-controls={listId}
        title="Done, landed plans you have not talked to in a while. Nothing archives until you click."
        onClick={() => { setOpen(!open); setConfirming(false); }}>
        <span className={'ws-caret' + (open ? ' open' : '')} aria-hidden="true">›</span>
        <span>Archive suggestions ({n})</span>
      </button>
      {open && (
        <div id={listId} className="ov-sugg-body">
          <ul className="ov-sugg-list">
            {suggestions!.map((suggestion) => {
              const busy = archiving.includes(suggestion.run_id) || !!keeping[suggestion.run_id];
              return (
                <li key={suggestion.run_id} data-plan={suggestion.run_id}>
                  <span className="t" title={suggestion.title}>{suggestion.title}</span>
                  <small className="ov-sugg-why">{suggestionWhy(suggestion, now)}</small>
                  {refused[suggestion.run_id] && <small className="ov-sugg-err" role="alert">refused: {refused[suggestion.run_id]}</small>}
                  <span className="ov-sugg-acts">
                    {busy && <Spinner />}
                    <button type="button" className="btn ghost sm" aria-label={`Archive ${suggestion.title}`} disabled={!canAct || busy}
                      onClick={() => { void archive([suggestion.run_id]); }}>Archive</button>
                    <button type="button" className="btn ghost sm" aria-label={`Keep ${suggestion.title}`} title="Keep: never suggested again, automatic cleanup skips it" disabled={!canAct || busy}
                      onClick={() => { void usePool.getState().setPlanKept(suggestion.run_id, true); }}>Keep</button>
                  </span>
                </li>
              );
            })}
          </ul>
          <div className="ov-sugg-foot">
            {confirming ? (
              <>
                <span className="ov-sugg-ask">Archive {n === 1 ? 'this plan' : `all ${n} plans`}? They stay in history and can be restored.</span>
                <button type="button" className="btn p sm" disabled={!canAct}
                  onClick={() => { setConfirming(false); void archive(suggestions!.map((suggestion) => suggestion.run_id)); }}>Archive {n}</button>
                <button type="button" className="btn ghost sm" onClick={() => setConfirming(false)}>Cancel</button>
              </>
            ) : (
              <button type="button" className="btn ghost sm" disabled={!canAct} onClick={() => setConfirming(true)}>Archive all</button>
            )}
            {error && <span className="ov-tidy-err" role="alert">{error}</span>}
          </div>
        </div>
      )}
    </section>
  );
}
