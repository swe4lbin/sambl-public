/*
 * Not notified twice (docs/mobile/notifications.md): on the free path the app gets no push, and
 * the phone's Web Push comes from the Sambl web app. While the app is in front, it tells each home
 * whose web app on this phone it knows (`Home.webDeviceId`) with `push-presence`, as the web app
 * does for itself (packages/ui/src/push.ts): the daemon then holds that device's Web Push back,
 * and the app's banner shows the brief instead. Homes without a link are told nothing.
 */
import type { HomesStore } from '@/homes/store';
import type { Lifecycle } from '@/sync/platform';
import type { HomeSync } from '@/sync/home-sync';
import type { Command } from '@/wire/command';

/** How often an app in front repeats it (the daemon forgets it after 90 s). */
export const PRESENCE_EVERY_MS = 60_000;

export interface PresenceDeps {
  homes: HomesStore;
  manager: { get(homeId: string): HomeSync | undefined; all(): HomeSync[]; subscribe(listener: () => void): () => void };
  lifecycle?: Lifecycle;
  /** `Date.getTimezoneOffset()`: the daemon's quiet hours are the phone's local time. */
  tzOffset?: () => number;
}

/** Starts telling linked homes whether the app is in front. Returns a stop. */
export function startPresence({ homes, manager, lifecycle, tzOffset = () => new Date().getTimezoneOffset() }: PresenceDeps): () => void {
  let foreground = true;
  const told = new Map<string, string>();

  const tellHome = (homeId: string, front: boolean) => {
    const home = homes.getState().homes.find((h) => h.id === homeId);
    const api = manager.get(homeId)?.api;
    if (!home?.webDeviceId || home.refused || !api) return;
    const command: Command = { kind: 'push-presence', foreground: front, tz_offset_minutes: tzOffset(), web_device_id: home.webDeviceId };
    told.set(homeId, `${front}:${home.webDeviceId}`);
    api.cmd(command).catch(() => {
      // Offline or an old daemon: the daemon's foreground mark runs out by itself.
    });
  };
  const tellAll = (front: boolean) => {
    for (const home of homes.getState().homes) tellHome(home.id, front);
  };

  // A link made just now, or a home whose connection came up: tell it at once while in front.
  const follow = () => {
    if (!foreground) return;
    for (const home of homes.getState().homes) {
      const live = manager.get(home.id)?.getState().status === 'live';
      if (home.webDeviceId && live && told.get(home.id) !== `true:${home.webDeviceId}`) tellHome(home.id, true);
    }
  };
  let syncUnsubs: (() => void)[] = [];
  const watchSyncs = () => {
    for (const unsub of syncUnsubs) unsub();
    syncUnsubs = manager.all().map((sync) => sync.subscribe(follow));
    follow();
  };

  const unsubs = [homes.subscribe(follow), manager.subscribe(watchSyncs)];
  if (lifecycle) {
    unsubs.push(lifecycle.subscribe((front) => {
      foreground = front;
      tellAll(front);
    }));
  }
  watchSyncs();
  const timer = setInterval(() => {
    if (foreground) tellAll(true);
  }, PRESENCE_EVERY_MS);

  return () => {
    clearInterval(timer);
    for (const unsub of [...unsubs, ...syncUnsubs]) unsub();
  };
}
