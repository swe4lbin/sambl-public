import { useEffect, useState, useSyncExternalStore, type ComponentProps } from 'react';
import type * as Terminals from './terminals';
import { mainView, usePool } from './store';

type TerminalsModule = typeof Terminals;

/*
 * xterm, its addons, PaneView and the Board load as one chunk, so the shell
 * and Home paint without them. Every caller goes through loadTerminals: one
 * import, one PaneView module, one xterm per pane. Once loaded, the slots
 * render the real components synchronously, so the fallback is only ever
 * replaced by a first mount, never a remount.
 */
let loaded: TerminalsModule | null = null;
let loadError: unknown = null;
let pending: Promise<TerminalsModule> | null = null;
const listeners = new Set<() => void>();
const notify = () => { for (const listener of listeners) listener(); };

/** Starts loading the terminals chunk once; after a failure the next call retries. */
export function loadTerminals(): Promise<TerminalsModule> {
  pending ??= import('./terminals').then(
    (module) => {
      loaded = module;
      loadError = null;
      notify();
      return module;
    },
    (error: unknown) => {
      pending = null;
      loadError = error;
      notify();
      throw error;
    },
  );
  return pending;
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
};

function useTerminals(): { module: TerminalsModule | null; error: unknown } {
  const module = useSyncExternalStore(subscribe, () => loaded);
  const error = useSyncExternalStore(subscribe, () => loadError);
  useEffect(() => {
    if (!loaded && !loadError) loadTerminals().catch(() => { /* shown by the fallback */ });
  }, []);
  return { module, error };
}

/** Fast loads stay blank: the loading note only appears after this delay. */
const SHOW_LOADING_AFTER_MS = 250;

function useLate(): boolean {
  const [late, setLate] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => setLate(true), SHOW_LOADING_AFTER_MS);
    return () => window.clearTimeout(timer);
  }, []);
  return late;
}

function LoadFailed({ error }: { error: unknown }) {
  return <>
    <span>Terminals failed to load: {error instanceof Error ? error.message : String(error)}</span>
    <button type="button" className="btn sm" onClick={() => { loadError = null; notify(); void loadTerminals().catch(() => {}); }}>Retry</button>
  </>;
}

/** The Board, once the terminals chunk is in. Until then an empty board keeps its place in the layout. */
export function LazyBoard(props: ComponentProps<TerminalsModule['Board']>) {
  const { module, error } = useTerminals();
  const view = usePool(mainView);
  const late = useLate();
  if (module) return <module.Board {...props} />;
  return (
    <div className={'board' + (view === 'orch' || view === 'role' ? ' pool-hidden' : '')} data-v={view} aria-hidden={view === 'orch' || view === 'role'}>
      {(late || error) ? (
        <div className="empty-state board-empty term-loading" role={error ? 'alert' : 'status'}>
          <span className="eyebrow">Terminals</span>
          {error ? <LoadFailed error={error} /> : <b>Loading terminals…</b>}
        </div>
      ) : null}
    </div>
  );
}

/** A pane's terminal slot, once the terminals chunk is in. */
export function LazyPaneView(props: ComponentProps<TerminalsModule['PaneView']>) {
  const { module, error } = useTerminals();
  const late = useLate();
  if (module) return <module.PaneView {...props} />;
  return (
    <>
      <div className="term" aria-label={`${props.title ?? props.id} terminal`} />
      {(late || error) ? (
        <div className="tphold term-loading" data-state={error ? 'error' : 'waiting'} role={error ? 'alert' : 'status'} aria-live="polite">
          <b>{props.title ?? props.id}</b>
          {error ? <LoadFailed error={error} /> : <span>loading terminal…</span>}
        </div>
      ) : null}
    </>
  );
}
