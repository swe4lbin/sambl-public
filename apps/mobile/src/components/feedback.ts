/*
 * Light haptics on send, answer and failure (app-design, "Chat"; expo-haptics
 * needs no entitlement, so it works in a free Personal Team build), and the
 * clipboard. Both are best effort: a phone without a Taptic Engine, the web
 * build or a denied clipboard just do nothing.
 */
import * as Clipboard from 'expo-clipboard';
import * as Haptics from 'expo-haptics';
import { Platform } from 'react-native';

export type HapticKind = 'send' | 'answer' | 'failure';

export function haptic(kind: HapticKind): void {
  if (Platform.OS === 'web') return;
  const done = kind === 'failure'
    ? Haptics.notificationAsync(Haptics.NotificationFeedbackType.Error)
    : Haptics.impactAsync(Haptics.ImpactFeedbackStyle.Light);
  void done?.catch?.(() => {});
}

/** Copies `text`; false when the platform refused. */
export async function copyText(text: string): Promise<boolean> {
  try {
    return (await Clipboard.setStringAsync(text)) !== false;
  } catch {
    return false;
  }
}

interface Watched {
  subscribe: (listener: () => void) => () => void;
  all: () => { subscribe: (listener: () => void) => () => void; getState: () => { outbox: readonly { clientId: string; state: string }[] } }[];
}

/**
 * Buzzes once for each send or answer of any home that the daemon refused (an outbox item
 * turning failed). Returns the unsubscribe. The app's root layout runs it; nothing re-renders.
 */
export function watchFailures(manager: Watched, buzz: (kind: HapticKind) => void = haptic): () => void {
  let failed = new Set<string>();
  const failedNow = () => new Set(manager.all().flatMap((s) => s.getState().outbox.filter((i) => i.state === 'failed').map((i) => i.clientId)));
  failed = failedNow();
  const check = () => {
    const now = failedNow();
    if ([...now].some((id) => !failed.has(id))) buzz('failure');
    failed = now;
  };
  let unsubs: (() => void)[] = [];
  const follow = () => {
    for (const u of unsubs) u();
    unsubs = manager.all().map((s) => s.subscribe(check));
  };
  follow();
  const off = manager.subscribe(() => {
    follow();
    check();
  });
  return () => {
    off();
    for (const u of unsubs) u();
  };
}
