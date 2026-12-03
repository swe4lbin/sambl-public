/*
 * Every paired home's sync engine at once (app-design, "Homes": one
 * connection, cache and outbox per home). Follows the homes list: a new
 * home starts, an unpaired one stops and forgets its cache and outbox, a
 * home that answered 401 stops until it is paired again. Network changes and
 * the app's background/foreground go to every home.
 */
import type { Fetch } from '@/api/client';
import type { Home, HomesStore } from '@/homes/store';
import type { KeyValue } from '@/storage/kv';
import { HomeSync } from './home-sync';
import type { Lifecycle, NetworkMonitor } from './platform';
import type { StreamTransport } from './transport';

export interface SyncManagerDeps {
  homes: HomesStore;
  kv: KeyValue;
  transport: StreamTransport;
  network?: NetworkMonitor;
  lifecycle?: Lifecycle;
  fetch?: Fetch;
  now?: () => number;
  heartbeatSecs?: number;
}

interface Entry {
  sync: HomeSync;
  /** What the engine was started for: a new pairing restarts it. */
  pairedAt: number;
  refused: boolean;
}

export class SyncManager {
  private entries = new Map<string, Entry>();
  private listeners = new Set<() => void>();
  private ready: Promise<void> | null = null;
  private unsubs: (() => void)[] = [];
  private online = true;
  private foreground = true;
  /** Changes whenever a home's engine is added or removed (for useSyncExternalStore). */
  private version = 0;

  constructor(private readonly deps: SyncManagerDeps) {}

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  getVersion = () => this.version;

  get(homeId: string): HomeSync | undefined {
    return this.entries.get(homeId)?.sync;
  }

  all(): HomeSync[] {
    return [...this.entries.values()].map((e) => e.sync);
  }

  /**
   * Loads the homes and every home's cache (so the first frame shows them),
   * then connects in the background. Later calls wait for the same start.
   */
  start(): Promise<void> {
    this.ready ??= (async () => {
      const { homes, network, lifecycle } = this.deps;
      await homes.load();
      const known = network ? await network.current() : null;
      this.online = known !== false;
      await this.follow(homes.getState().homes);
      this.unsubs.push(homes.subscribe(() => void this.follow(homes.getState().homes)));
      if (network) this.unsubs.push(network.subscribe((online) => this.setOnline(online)));
      if (lifecycle) this.unsubs.push(lifecycle.subscribe((fg) => this.setForeground(fg)));
    })();
    return this.ready;
  }

  /** Stops every engine (tests; the app never does). */
  async stop(): Promise<void> {
    for (const unsub of this.unsubs.splice(0)) unsub();
    await Promise.all(this.all().map((s) => s.stop()));
    this.entries.clear();
  }

  setOnline(online: boolean) {
    this.online = online;
    for (const sync of this.all()) sync.setOnline(online);
  }

  setForeground(foreground: boolean) {
    this.foreground = foreground;
    for (const sync of this.all()) {
      if (foreground) sync.resume();
      else sync.pause();
    }
  }

  private async follow(homes: Home[]) {
    const { homes: store } = this.deps;
    const ids = new Set(homes.map((h) => h.id));
    const pending: Promise<void>[] = [];
    for (const [id, entry] of this.entries) {
      if (ids.has(id)) continue;
      this.entries.delete(id);
      this.version += 1;
      pending.push(entry.sync.stop({ clear: true }));
    }
    for (const home of homes) {
      const entry = this.entries.get(home.id);
      if (entry && entry.pairedAt === home.pairedAt && entry.refused === !!home.refused) continue;
      if (entry) {
        // Paired again (new token) or refused: the old engine goes, its cache and outbox stay.
        this.entries.delete(home.id);
        void entry.sync.stop();
      }
      const sync = new HomeSync({
        homeId: home.id,
        baseUrl: home.baseUrl,
        token: () => store.token(home.id),
        kv: this.deps.kv,
        transport: this.deps.transport,
        fetch: this.deps.fetch,
        now: this.deps.now,
        heartbeatSecs: this.deps.heartbeatSecs,
        onRefused: () => void store.markRefused(home.id),
      });
      sync.setOnline(this.online);
      if (!this.foreground) sync.pause();
      this.entries.set(home.id, { sync, pairedAt: home.pairedAt, refused: !!home.refused });
      this.version += 1;
      pending.push(home.refused ? sync.load() : sync.load().then(() => sync.start()).then(() => undefined));
    }
    // The caches are read before start() resolves; connects go on behind.
    await Promise.all(pending.map((p) => p.catch(() => {})));
    this.emit();
  }

  private emit() {
    for (const listener of this.listeners) listener();
  }
}
