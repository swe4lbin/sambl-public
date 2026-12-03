/*
 * The homes this phone is paired with (app-design, "Homes"; ADR-010 section 7).
 * Each home's token is a secret under `home.<id>.token`; the list (id, name,
 * address, device id) is plain app storage. Plain TS with injected storage,
 * so it is tested without a device.
 */
import type { KeyValue } from '@/storage/kv';
import type { Secrets } from '@/storage/secrets';

export interface Home {
  id: string;
  /** What the user calls it ("Windows PC"); editable. */
  name: string;
  /** The home's public address, origin only. */
  baseUrl: string;
  /** The device id the home gave this phone. */
  deviceId: string;
  pairedAt: number;
  /** The home answered 401: the token is gone, the home waits for "Pair again". */
  refused?: boolean;
  /**
   * The device id of this home's web app on the same phone, handed over by its "Open in the app"
   * link (docs/mobile/notifications.md): while the app is in front, that device gets no Web Push.
   */
  webDeviceId?: string;
}

export interface HomesState {
  homes: Home[];
  activeId: string | null;
  /** False until the list was read from storage. */
  loaded: boolean;
}

const LIST_KEY = 'sambl.homes.v1';
export const tokenKey = (id: string) => `home.${id}.token`;

export interface HomesDeps {
  kv: KeyValue;
  secrets: Secrets;
  now?: () => number;
  newId?: () => string;
}

const randomId = () => `h${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;

export class HomesStore {
  private state: HomesState = { homes: [], activeId: null, loaded: false };
  private listeners = new Set<() => void>();
  private loading: Promise<void> | null = null;
  private readonly now: () => number;
  private readonly newId: () => string;

  constructor(private readonly deps: HomesDeps) {
    this.now = deps.now ?? Date.now;
    this.newId = deps.newId ?? randomId;
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  getState = () => this.state;

  active(): Home | null {
    return this.state.homes.find((h) => h.id === this.state.activeId) ?? null;
  }

  /** Reads the list once; later calls wait for the same read. */
  load(): Promise<void> {
    this.loading ??= (async () => {
      let homes: Home[] = [];
      let activeId: string | null = null;
      try {
        const raw = await this.deps.kv.get(LIST_KEY);
        if (raw) {
          const parsed = JSON.parse(raw) as { homes?: Home[]; activeId?: string | null };
          homes = Array.isArray(parsed.homes) ? parsed.homes.filter((h) => h && typeof h.id === 'string' && typeof h.baseUrl === 'string') : [];
          activeId = parsed.activeId ?? null;
        }
      } catch {
        // An unreadable list is an empty one: the user pairs again.
      }
      if (!homes.some((h) => h.id === activeId)) activeId = homes[0]?.id ?? null;
      this.set({ homes, activeId, loaded: true });
    })();
    return this.loading;
  }

  token(id: string): Promise<string | null> {
    return this.deps.secrets.get(tokenKey(id));
  }

  /**
   * Stores a new pairing and makes it the active home. Pairing again with a
   * home already in the list (same address) replaces its token and device and
   * keeps its id and name.
   */
  async add(input: { name: string; baseUrl: string; deviceId: string; token: string }): Promise<Home> {
    await this.load();
    const existing = this.state.homes.find((h) => h.baseUrl === input.baseUrl);
    const home: Home = existing
      ? { ...existing, deviceId: input.deviceId, pairedAt: this.now(), refused: false }
      : { id: this.newId(), name: input.name.trim() || input.baseUrl, baseUrl: input.baseUrl, deviceId: input.deviceId, pairedAt: this.now() };
    await this.deps.secrets.set(tokenKey(home.id), input.token);
    const homes = existing ? this.state.homes.map((h) => (h.id === home.id ? home : h)) : [...this.state.homes, home];
    await this.save({ ...this.state, homes, activeId: home.id });
    return home;
  }

  async rename(id: string, name: string): Promise<void> {
    const trimmed = name.trim();
    if (!trimmed) return;
    await this.save({ ...this.state, homes: this.state.homes.map((h) => (h.id === id ? { ...h, name: trimmed } : h)) });
  }

  /** Forgets the home and its token (the computer still lists the device until it is revoked there). */
  async remove(id: string): Promise<void> {
    await this.deps.secrets.remove(tokenKey(id));
    const homes = this.state.homes.filter((h) => h.id !== id);
    const activeId = this.state.activeId === id ? (homes[0]?.id ?? null) : this.state.activeId;
    await this.save({ ...this.state, homes, activeId });
  }

  async setActive(id: string): Promise<void> {
    if (!this.state.homes.some((h) => h.id === id) || this.state.activeId === id) return;
    await this.save({ ...this.state, activeId: id });
  }

  /** Links (or with null unlinks) the home's web app on this phone; false when nothing changed. */
  async setWebDevice(id: string, webDeviceId: string | null): Promise<boolean> {
    const home = this.state.homes.find((h) => h.id === id);
    const next = webDeviceId?.trim() || undefined;
    if (!home || home.webDeviceId === next || next === home.deviceId) return false;
    const homes = this.state.homes.map((h) => {
      if (h.id !== id) return h;
      const { webDeviceId: _old, ...rest } = h;
      return next ? { ...rest, webDeviceId: next } : rest;
    });
    await this.save({ ...this.state, homes });
    return true;
  }

  /** The home answered 401: drop the dead token and mark it for "Pair again". Other homes stay. */
  async markRefused(id: string): Promise<void> {
    const home = this.state.homes.find((h) => h.id === id);
    if (!home || home.refused) return;
    await this.deps.secrets.remove(tokenKey(id));
    await this.save({ ...this.state, homes: this.state.homes.map((h) => (h.id === id ? { ...h, refused: true } : h)) });
  }

  private async save(next: HomesState) {
    this.set(next);
    await this.deps.kv.set(LIST_KEY, JSON.stringify({ homes: next.homes, activeId: next.activeId }));
  }

  private set(next: HomesState) {
    this.state = next;
    for (const listener of this.listeners) listener();
  }
}
