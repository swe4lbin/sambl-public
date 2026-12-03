/*
 * The active home's connection, for the screens: its sync engine
 * (src/sync), its status and whoami, and Retry. The engine itself runs for
 * every paired home in the SyncManager; a 401 there marks the home refused,
 * which sends it (only it) back to pairing.
 */
import { createContext, type ReactNode, useContext } from 'react';

import type { WhoAmI } from '@/api/client';
import type { HomeSync } from '@/sync/home-sync';
import { useHomeSync, useSyncSelector } from '@/sync/react';
import type { SyncStatus } from '@/sync/types';
import type { Home } from './store';

export type ConnectionStatus = SyncStatus;

export interface Connection {
  home: Home | null;
  status: ConnectionStatus;
  sync: HomeSync | null;
  whoami: WhoAmI | null;
  /** The last failure, for the banner. */
  error: string | null;
  retry: () => void;
}

const idle: Connection = { home: null, status: 'connecting', sync: null, whoami: null, error: null, retry: () => {} };

const ConnectionContext = createContext<Connection>(idle);

export const useConnection = () => useContext(ConnectionContext);

const selectStatus = (s: { status: SyncStatus }) => s.status;
const selectWhoami = (s: { whoami: WhoAmI | null }) => s.whoami;
const selectError = (s: { error: string | null }) => s.error;

export function ConnectionProvider({ home, children }: { home: Home | null; children: ReactNode }) {
  const sync = useHomeSync(home?.id);
  const status = useSyncSelector(sync, selectStatus);
  const whoami = useSyncSelector(sync, selectWhoami);
  const error = useSyncSelector(sync, selectError);
  const value: Connection = {
    home,
    status: home?.refused ? 'refused' : status,
    sync,
    whoami,
    error,
    retry: () => sync?.retry(),
  };
  return <ConnectionContext.Provider value={value}>{children}</ConnectionContext.Provider>;
}
