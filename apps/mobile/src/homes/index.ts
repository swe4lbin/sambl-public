import { useEffect, useSyncExternalStore } from 'react';

import { kv } from '@/storage/kv';
import { secrets } from '@/storage/secrets';
import { HomesStore, type HomesState } from './store';

export type { Home, HomesState } from './store';
export { HomesStore } from './store';

/** The app's one homes store, on the device's storage. */
export const homes = new HomesStore({ kv, secrets });

/** The homes list, loaded on first use. */
export function useHomes(store: HomesStore = homes): HomesState {
  useEffect(() => void store.load(), [store]);
  return useSyncExternalStore(store.subscribe, store.getState, store.getState);
}
