/*
 * The web build has no Keychain. It exists for tests and screenshots only
 * (ADR-010 section 2; never served to phones), so tokens live in
 * sessionStorage and go with the tab.
 */
import type { Secrets } from './secrets';

export type { Secrets } from './secrets';

const store = () => (typeof sessionStorage === 'undefined' ? null : sessionStorage);

export const secrets: Secrets = {
  get: async (key) => store()?.getItem(key) ?? null,
  set: async (key, value) => store()?.setItem(key, value),
  remove: async (key) => store()?.removeItem(key),
};
