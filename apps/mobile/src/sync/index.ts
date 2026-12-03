import { Platform } from 'react-native';

import { homes } from '@/homes';
import { kv } from '@/storage/kv';
import { SyncManager } from './manager';
import { appLifecycle, expoNetwork } from './platform';
import { fetchTransport } from './transport';

export { HomeSync } from './home-sync';
export { SyncManager } from './manager';
export type { OutboxItem, OutboxState } from './outbox';
export type { SyncState, SyncStatus } from './types';

/** The app's one sync manager: every paired home, on the device's storage and network. */
export const syncManager = new SyncManager({ homes, kv, transport: fetchTransport, network: expoNetwork, lifecycle: appLifecycle });

// The web build exists for tests and screenshots only (ADR-010 section 2): its e2e script reaches the
// engine here, to send through the outbox before the Chat screens exist and to read outbox states.
if (Platform.OS === 'web' && typeof window !== 'undefined') {
  (window as unknown as { __samblSync?: SyncManager }).__samblSync = syncManager;
}
