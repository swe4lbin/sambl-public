import { useEffect, useId, useState } from 'react';
import { formatBytes } from './attention-model';
import { fetchScratch, scratchRows, scratchTotal, type ScratchRow } from './scratch-model';

type Load = { status: 'loading' } | { status: 'ready'; rows: ScratchRow[] } | { status: 'error'; error: string };

/** Settings: each pane's scratch folder (SAMBL_SCRATCH_DIR) and its size. */
export function ScratchSection({ live }: { live: boolean }) {
  const headingId = useId();
  const [load, setLoad] = useState<Load>({ status: 'loading' });
  useEffect(() => {
    if (!live) return;
    let current = true;
    fetchScratch()
      .then((listing) => { if (current) setLoad({ status: 'ready', rows: scratchRows(listing) }); })
      .catch((error: unknown) => { if (current) setLoad({ status: 'error', error: error instanceof Error ? error.message : String(error) }); });
    return () => { current = false; };
  }, [live]);
  if (!live) return null;
  return (
    <section className="settings-section" aria-labelledby={headingId}>
      <div className="settings-section-head">
        <span className="eyebrow">Disk</span>
        <h3 id={headingId}>Scratch folders</h3>
      </div>
      <small>Every agent pane gets a scratch folder (SAMBL_SCRATCH_DIR) for repo copies, extra build targets and investigation files. Sambl removes it once the pane is closed, its plan archived, its session landed or discarded, or its worker attempt settled two hours ago. `sambl scratch list --temp` also shows test folders under %TEMP%.</small>
      {load.status === 'loading' && <p className="muted">Loading…</p>}
      {load.status === 'error' && <p role="alert">Scratch folders could not be read: {load.error}</p>}
      {load.status === 'ready' && (load.rows.length === 0 ? (
        <p className="muted">No scratch folders.</p>
      ) : (
        <>
          <p>{formatBytes(scratchTotal(load.rows))} in {load.rows.length} folder{load.rows.length === 1 ? '' : 's'}</p>
          <ul className="scratch-list" aria-label="Scratch folders by owner">
            {load.rows.map((row) => (
              <li key={row.path} title={row.path}>
                <strong>{row.owner}</strong> <span className="muted">{row.kind}</span>{' '}
                <span>{formatBytes(row.bytes)}</span>{' '}
                <small>{row.removable ? `removed next sweep: ${row.reason}` : row.reason}</small>
              </li>
            ))}
          </ul>
        </>
      ))}
    </section>
  );
}
