/*
 * Settings › Claude accounts (docs/investigations/2026-12-multi-account.md,
 * sections 2 and 5): each account is its own Claude config folder with its
 * own login. The daemon makes the folder, copies Main's non-secret settings
 * when asked, and watches only the onboarding flag and the signed-in
 * account's name in its `.claude.json`; the login is the user's, in the
 * setup terminal. Never a credential anywhere here.
 */
import type { ClaudeAccountState, ClaudeAccountStatus, UsageSnapshot } from './wire/snapshot';
import { meterAccount, type MeterAccount } from './usage-model';
import { DEMO_ACCOUNTS } from './demo-usage';

export interface NewClaudeAccount {
  /** Empty: the daemon makes one from the label. */
  id: string;
  label: string;
  /** Copy Main's settings.json (without env and auth helpers), CLAUDE.md, skills, agents and commands. */
  copySettings: boolean;
}

export interface ClaudeAccountEdit {
  label?: string;
  enabled?: boolean;
  /** Cloud sessions may start on it: the user ran /web-setup on it. */
  cloudReady?: boolean;
}

/** What the Cloud ready box means (docs/investigations/2026-12-multi-account.md, section 4). */
export const CLOUD_READY_HELP = 'Tick once you ran /web-setup (or connected GitHub on claude.ai/code) in this account\'s setup terminal: cloud steps start only on cloud-ready accounts with room, and move to another one near the limit. Main is cloud ready unless unticked.';

export const STATE_LABEL: Record<ClaudeAccountState, string> = {
  ready: 'ready',
  'needs-setup': 'needs setup',
  duplicate: 'duplicate',
  disabled: 'disabled',
};

/** The state line: "needs setup · not signed in", "duplicate of main". */
export function stateText(account: ClaudeAccountStatus): string {
  if (account.state === 'duplicate') return `duplicate of ${account.duplicate_of ?? 'another account'}`;
  if (account.state === 'needs-setup') {
    const why = account.reason ? ` · ${account.reason}` : '';
    return `needs setup${why}${account.enable_when_ready ? ' · turns on once set up' : ''}`;
  }
  return STATE_LABEL[account.state];
}

/** Who it is signed in as: "w@example.com · Acme". */
export function signedInAs(account: ClaudeAccountStatus): string | null {
  return [account.email, account.organization].filter(Boolean).join(' · ') || null;
}

/** Its 5h and week meter from the usage store, matched by folder; null without readings. */
export function accountMeter(account: ClaudeAccountStatus, usage: UsageSnapshot | null | undefined, now: number): MeterAccount | null {
  const found = usage?.accounts.find((a) => a.account === account.usage_account);
  return found ? meterAccount(found, now, false) : null;
}

/** Which actions a row offers. */
export function rowActions(account: ClaudeAccountStatus): { toggle: 'enable' | 'disable' | null; setup: boolean } {
  const toggle = account.default ? null
    : account.state === 'duplicate' ? null
    : account.enabled ? 'disable'
    : account.enable_when_ready ? null
    : 'enable';
  return { toggle, setup: account.state === 'needs-setup' || account.state === 'duplicate' };
}

/** What a new account's id becomes for a label, as the daemon makes it ("Work (Acme)" → "work-acme"). */
export function idFromLabel(label: string): string {
  let slug = '';
  for (const ch of label.trim().toLowerCase()) {
    if (/[a-z0-9]/.test(ch)) slug += ch;
    else if (slug && !slug.endsWith('-')) slug += '-';
  }
  return slug.slice(0, 24).replace(/-+$/, '');
}

/** An id the daemon takes: 1-24 lowercase letters, digits and dashes, not `main`; '' = from the label. */
export function idProblem(id: string): string | null {
  if (!id) return null;
  if (id === 'main') return '"main" is the default account';
  if (!/^[a-z0-9](?:[a-z0-9-]{0,22}[a-z0-9])?$/.test(id)) return 'Use 1-24 lowercase letters, digits and dashes';
  return null;
}

/** Demo (`?demo=1`): Main and Work ready, or (adding) the new account needing setup. */
export function demoClaudeAccounts(added?: NewClaudeAccount): ClaudeAccountStatus[] {
  if (added) {
    const id = added.id || idFromLabel(added.label) || 'account-2';
    const folder = `C:\\demo\\home\\.claude-${id}`;
    return [{
      id, label: added.label || id, folder, enabled: false, state: 'needs-setup', reason: 'Claude Code was never set up in its folder',
      enable_when_ready: true, usage_account: folder,
    }];
  }
  return [
    { id: 'main', label: 'Main', folder: DEMO_ACCOUNTS[0], default: true, enabled: true, state: 'ready', email: 'me@example.com', organization: 'Personal', cloud_ready: true, usage_account: DEMO_ACCOUNTS[0] },
    { id: 'work', label: 'Work', folder: DEMO_ACCOUNTS[1], enabled: true, state: 'ready', email: 'me@work.example', organization: 'Work Org', usage_account: DEMO_ACCOUNTS[1] },
  ];
}

/*
 * Account choice (docs/investigations/2026-12-multi-account.md, "Account
 * choice"): a fresh Claude session starts on its plan's account, else its
 * parent plans', its workspace's, the global default, the default account.
 * The daemon decides (`resolve_claude_account`); these mirror it for the
 * Inherit rows and the chips.
 */

/** Where an account choice comes from, as the daemon's `ClaudeAccountSource`. */
export type AccountSource = 'plan' | 'parent-plan' | 'workspace' | 'global' | 'default';

export const ACCOUNT_SOURCE_WORDS: Record<AccountSource, string> = {
  plan: 'this plan',
  'parent-plan': 'from parent plan',
  workspace: 'from workspace',
  global: 'from global default',
  default: 'default account',
};

export interface AccountChoice {
  id: string;
  label: string;
  source: AccountSource;
}

/** The default account as the registry reads before any is added. */
const MAIN: Pick<ClaudeAccountStatus, 'id' | 'label' | 'enabled' | 'default'> = { id: 'main', label: 'Main', enabled: true, default: true };

/** Accounts are named on plans and panes only while more than one is enabled. */
export function accountsShown(accounts: readonly ClaudeAccountStatus[]): boolean {
  return accounts.filter((account) => account.enabled).length > 1;
}

/** What a picker offers: enabled accounts that are ready. */
export function pickableAccounts(accounts: readonly ClaudeAccountStatus[]): ClaudeAccountStatus[] {
  return accounts.filter((account) => account.enabled && account.state === 'ready');
}

/** An account's label by id; its id when no longer registered. */
export function accountLabel(accounts: readonly ClaudeAccountStatus[], id: string): string {
  const found = accounts.find((account) => account.id === id) ?? (id === MAIN.id ? MAIN : undefined);
  return found?.label.trim() || id;
}

/**
 * The account a fresh session starts on: the first of `plans` (the plan,
 * then its parents) that picks an enabled account, else the workspace's,
 * else the global default, else the default account. A disabled or removed
 * pick is passed over.
 */
export function resolveAccount(
  accounts: readonly ClaudeAccountStatus[],
  plans: readonly (string | null | undefined)[],
  workspace: string | null | undefined,
  global: string | null | undefined,
): AccountChoice {
  const registry = accounts.length ? accounts : [MAIN];
  const usable = (id: string | null | undefined) => (id ? registry.find((account) => account.id === id.trim() && account.enabled) : undefined);
  const layers: [string | null | undefined, AccountSource][] = [
    ...plans.map((id, index): [string | null | undefined, AccountSource] => [id, index === 0 ? 'plan' : 'parent-plan']),
    [workspace, 'workspace'],
    [global, 'global'],
  ];
  for (const [id, source] of layers) {
    const account = usable(id);
    if (account) return { id: account.id, label: account.label.trim() || account.id, source };
  }
  const main = registry.find((account) => account.default || account.id === MAIN.id) ?? MAIN;
  return { id: main.id, label: main.label.trim() || main.id, source: 'default' };
}

/** A plan's own pick, then its parents' (nearest first), from the runs the UI knows. */
export function planAccountChain(runs: readonly { id: string; parent?: string | null; settings: { claude_account?: string | null } }[], runId: string): (string | null)[] {
  const chain: (string | null)[] = [];
  const seen = new Set<string>();
  let id: string | null | undefined = runId;
  while (id && !seen.has(id)) {
    seen.add(id);
    const run = runs.find((candidate) => candidate.id === id);
    if (!run) break;
    chain.push(run.settings.claude_account ?? null);
    id = run.parent;
  }
  return chain;
}

/** The Inherit row: "Inherit (Work, from workspace)". */
export function inheritLabel(choice: AccountChoice): string {
  return `Inherit (${choice.label}, ${ACCOUNT_SOURCE_WORDS[choice.source]})`;
}

/** Where Claude work switches accounts unless set (`DEFAULT_CLAUDE_SWITCH_AT_PCT`). */
export const SWITCH_AT_DEFAULT = 97;

/** The switch thresholds offered (percent of a usage window), with `value` kept when it is another. */
export function switchAtChoices(value: number): number[] {
  const choices = [75, 80, 85, 90, 95, 97, 98, 99, 100];
  return choices.includes(value) ? choices : [...choices, value].sort((a, b) => a - b);
}

export const SWITCH_AT_HELP = 'When an account reaches this much of its 5-hour or weekly limit, new Claude work starts on the next account with room and its agents move there with their conversations (idle ones at once, busy ones when their turn ends, sleeping ones when they wake). Plans with "Stay on this account" wait for the reset instead. With every account at its limit, work waits for the first reset; nothing buys extra usage. The usage warnings keep their own thresholds.';
