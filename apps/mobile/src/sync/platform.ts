/*
 * What the sync engine hears from the phone: network changes (expo-network;
 * `online`/`offline` events on web) and the app going to the background and
 * back (AppState). Interfaces, so tests drive them by hand.
 */
import * as Network from 'expo-network';
import { AppState } from 'react-native';

export interface NetworkMonitor {
  /** False only when the phone knows it has no network; null while unknown. */
  current(): Promise<boolean | null>;
  subscribe(listener: (online: boolean) => void): () => void;
}

export interface Lifecycle {
  subscribe(listener: (foreground: boolean) => void): () => void;
}

const isOnline = (state: Network.NetworkState) => state.isConnected !== false;

export const expoNetwork: NetworkMonitor = {
  current: () => Network.getNetworkStateAsync().then(isOnline, () => null),
  subscribe(listener) {
    const sub = Network.addNetworkStateListener((state) => listener(isOnline(state)));
    return () => sub.remove();
  },
};

export const appLifecycle: Lifecycle = {
  subscribe(listener) {
    let last = AppState.currentState;
    const sub = AppState.addEventListener('change', (next) => {
      // `inactive` (the app switcher, a call banner) is neither: the stream stays.
      if (next === 'inactive' || next === last) return;
      last = next;
      listener(next === 'active');
    });
    return () => sub.remove();
  },
};
