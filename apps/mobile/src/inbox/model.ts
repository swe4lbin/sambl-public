/*
 * How the phone answers a brief (app-design, "Answer controls by brief
 * kind"), as pure functions the cards, the brief screen and the tests share.
 *
 * - Which controls a brief gets: choices, free text, a checklist, approval
 *   buttons that ask for a second tap, land and release with their preview
 *   and a confirm, a Claude Code permission prompt, typed actions, OK, or
 *   "Needs your computer" (credentials, login, interactive html blocks).
 * - The `BriefAnswer` each control sends (packages/wire/src/brief.rs): a
 *   choice id with an optional note as `text`, the text, the checked ids, a
 *   typed action (land: `land`, release: `push`), `{}` for OK.
 * - What the device may do: answering needs the home live; "Always allow"
 *   needs "Allow terminal input" for this device (the daemon refuses it
 *   otherwise, packages/daemon/src/remote.rs).
 * - The daemon's refusals in words the user can act on.
 */
import { terminalInputHint } from '@/components/terminal-input';
import type { Brief, BriefAction, BriefBlock, BriefOption } from '@/wire/app';
import type { BriefAnswer, Command } from '@/wire/command';

export type ChoiceBlock = Extract<BriefBlock, { type: 'choice' }>;
export type TextBlock = Extract<BriefBlock, { type: 'text-input' }>;
export type ChecklistBlock = Extract<BriefBlock, { type: 'checklist' }>;

/** Approvals a person decides: a second tap confirms. */
export const APPROVAL_KINDS: ReadonlySet<string> = new Set(['approval', 'merge', 'deploy', 'migration']);
/** Kinds answered at the computer, never on the phone. */
export const DESK_KINDS: ReadonlySet<string> = new Set(['credentials', 'login']);

export const PERMISSION_KIND = 'permission';
export const PERMISSION = { allow: 'allow', always: 'always', deny: 'deny' } as const;

export type Control =
  /** Options as rows with a radio, the recommended one marked; Send; a note. */
  | 'choice'
  | 'text'
  | 'checklist'
  /** Approve / Decline buttons; the approving one asks "Approve deploy?" first. */
  | 'approval'
  /** The daemon's land brief: summary, Not yet, Review and land → preview → confirm. */
  | 'land'
  /** A release brief: Not yet, Review push → preview → confirm. */
  | 'release'
  /** A Claude Code permission prompt: Allow once / Deny (Always allow with terminal input). */
  | 'permission'
  /** Typed actions (a done report's, a failed release's "Seen"). */
  | 'actions'
  | 'ack'
  /** Credentials, login, an html block: "Needs your computer". */
  | 'desk';

export const blockOf = <T extends BriefBlock['type']>(brief: Pick<Brief, 'blocks'>, type: T) =>
  brief.blocks?.find((b): b is Extract<BriefBlock, { type: T }> => b.type === type);

/** The controls a brief gets on the phone. */
export function controlOf(brief: Brief): Control {
  const kind = brief.kind ?? '';
  if (DESK_KINDS.has(kind) || blockOf(brief, 'html')) return 'desk';
  if (kind === 'land') return 'land';
  if (kind === 'release') return 'release';
  if (kind === PERMISSION_KIND && blockOf(brief, 'choice')) return 'permission';
  if (APPROVAL_KINDS.has(kind) && brief.answer_spec === 'choice' && blockOf(brief, 'choice')) return 'approval';
  if (brief.answer_spec === 'action') return brief.actions?.length ? 'actions' : 'desk';
  if (brief.answer_spec === 'choice' && blockOf(brief, 'choice')) return 'choice';
  if (brief.answer_spec === 'checklist' && blockOf(brief, 'checklist')) return 'checklist';
  if (brief.answer_spec === 'text') return 'text';
  if (brief.answer_spec === 'choice') return 'text';
  return 'ack';
}

/** A choice's options, recommended first; a permission's "Always allow" only with terminal input. */
export function optionsOf(brief: Brief, allowTerminalInput: boolean): BriefOption[] {
  const block = blockOf(brief, 'choice');
  if (!block) return [];
  const options = [...block.options];
  const at = options.findIndex((o) => o.id === block.recommended);
  if (at > 0) options.unshift(...options.splice(at, 1));
  if (brief.kind === PERMISSION_KIND && !allowTerminalInput) return options.filter((o) => o.id !== PERMISSION.always);
  return options;
}

/** Whether the permission prompt has an "Always allow" this device may not give. */
export const alwaysWithheld = (brief: Brief, allowTerminalInput: boolean) =>
  brief.kind === PERMISSION_KIND && !allowTerminalInput && !!blockOf(brief, 'choice')?.options.some((o) => o.id === PERMISSION.always);

const NEGATIVE = /^(no|deny|decline|declined|reject|not-yet|cancel|stop|skip|hold)$/i;
/** A "no" answer (Decline, Deny, Not yet): quiet, never asks for a second tap. */
export const isNegative = (id: string) => NEGATIVE.test(id);

/** Typed actions with the recommended one first. */
export const orderedActions = (brief: Brief): BriefAction[] => [...(brief.actions ?? [])].sort((a, b) => Number(!!b.recommended) - Number(!!a.recommended));

// ------------------------------------------------------------ answers

export const choiceAnswer = (id: string, note = ''): BriefAnswer => (note.trim() ? { choice: id, text: note.trim() } : { choice: id });
export const textAnswer = (text: string): BriefAnswer => ({ text: text.trim() });
export const checklistAnswer = (checked: readonly string[]): BriefAnswer => ({ checked: [...checked] });
export const actionAnswer = (id: string, note = ''): BriefAnswer => (note.trim() ? { action: id, text: note.trim() } : { action: id });
export const ackAnswer = (): BriefAnswer => ({});

/** The land brief's typed actions (packages/daemon/src/brief_daemon.rs). */
export const LAND = { land: 'land', notYet: 'not-yet', ask: 'ask' } as const;
/** A release brief's (packages/daemon/src/release.rs, prod.rs). */
export const RELEASE = { push: 'push', notYet: 'not-yet' } as const;

/** What an answer says, for "Sent: Drop the cap". */
export function answerLabel(brief: Brief | null, answer: BriefAnswer): string {
  if (answer.choice) {
    const option = brief ? blockOf(brief, 'choice')?.options.find((o) => o.id === answer.choice) : undefined;
    return option?.label ?? answer.choice;
  }
  if (answer.action) {
    const action = brief?.actions?.find((a) => a.id === answer.action);
    return action?.label ?? answer.action;
  }
  if (answer.checked) return answer.checked.length ? `${answer.checked.length} checked` : 'none checked';
  if (answer.text) return answer.text.length > 60 ? `${answer.text.slice(0, 59)}…` : answer.text;
  return 'OK';
}

/** The kind word on a card ("question", "deploy", "land", "sambl"). */
export function kindWord(brief: Pick<Brief, 'kind' | 'from' | 'urgency'>): string {
  if (brief.kind === 'done-report') return 'done report';
  if (brief.kind === 'release-failed') return 'release failed';
  if (brief.kind === 'check-host-power-on') return 'check host';
  if (brief.kind) return brief.kind.replace(/-/g, ' ');
  if (brief.from === 'daemon') return 'sambl';
  return brief.urgency === 'fyi' ? 'fyi' : 'question';
}

/** The second tap's question: "Approve deploy?". */
export function confirmQuestion(brief: Brief, label: string): string {
  const kind = brief.kind && brief.kind !== 'approval' ? ` ${brief.kind}` : '';
  return `${label}${kind}?`;
}

// ------------------------------------------------------------ land and release previews

export interface LandRepo {
  repo: string;
  base: string;
  /** "main ← sambl/plan/…". */
  branches: string;
  commits: string;
  files: string;
  status: string;
  baseSha: string | null;
  planSha: string | null;
}

const short = (sha: unknown) => (typeof sha === 'string' ? sha.slice(0, 7) : null);

/**
 * The land brief's preview: its table (Repo, Branches, Commits, Files,
 * Status) with the SHAs its Land action carries (`run-land` `expect`):
 * exactly what lands; a newer tip makes the daemon refuse and ask again.
 */
export function landPreview(brief: Brief): LandRepo[] {
  const table = blockOf(brief, 'table');
  const command = brief.actions?.find((a) => a.id === LAND.land)?.command as (Command & { expect?: { repo?: string; base_sha?: string; plan_sha?: string }[] }) | null | undefined;
  const expect = command?.expect ?? [];
  const rows = table?.rows ?? [];
  const col = (name: string) => table?.columns.findIndex((c) => c.toLowerCase() === name) ?? -1;
  const [iRepo, iBranches, iCommits, iFiles, iStatus] = ['repo', 'branches', 'commits', 'files', 'status'].map(col);
  const cell = (row: string[], i: number | undefined) => (i !== undefined && i >= 0 ? (row[i] ?? '') : '');
  const repos: LandRepo[] = rows.map((row) => {
    const repo = cell(row, iRepo) || '.';
    const branches = cell(row, iBranches);
    const sha = expect.find((e) => (e.repo || '.') === repo || (repo === '.' && !e.repo));
    return { repo, base: branches.split(/\s*←\s*/)[0] ?? '', branches, commits: cell(row, iCommits), files: cell(row, iFiles), status: cell(row, iStatus), baseSha: short(sha?.base_sha), planSha: short(sha?.plan_sha) };
  });
  if (!repos.length) {
    for (const e of expect) repos.push({ repo: e.repo || '.', base: '', branches: '', commits: '', files: '', status: '', baseSha: short(e.base_sha), planSha: short(e.plan_sha) });
  }
  return repos;
}

/** "2 repos · 14 commits" for the land card. */
export function landSummary(repos: readonly LandRepo[]): string {
  const commits = repos.reduce((n, r) => n + (Number.parseInt(r.commits, 10) || 0), 0);
  const parts = [`${repos.length} ${repos.length === 1 ? 'repo' : 'repos'}`];
  if (commits) parts.push(`${commits} ${commits === 1 ? 'commit' : 'commits'}`);
  const blocked = repos.filter((r) => r.status && r.status !== 'ready');
  parts.push(blocked.length ? `${blocked.length} not ready` : 'ready');
  return parts.join(' · ');
}

export interface ReleaseStep {
  repo: string;
  branch: string;
  from: string | null;
  to: string | null;
}

/** What a release brief's Push does: per repo the branch and the range it pushes. */
export function releasePreview(brief: Brief): ReleaseStep[] {
  const command = brief.actions?.find((a) => a.id === RELEASE.push)?.command as Record<string, unknown> | null | undefined;
  if (!command) return [];
  if (command.kind === 'release-push') {
    return [{ repo: String(command.repo || '.'), branch: String(command.base_branch ?? ''), from: short(command.from), to: short(command.to) }];
  }
  const steps = Array.isArray(command.steps) ? (command.steps as Record<string, unknown>[]) : [];
  return steps.map((s) => ({ repo: String(s.repo || '.'), branch: String(s.release_branch ?? ''), from: short(s.from), to: short(s.sha) }));
}

// ------------------------------------------------------------ what the device may do

export interface Permit {
  ok: boolean;
  /** Why not, in one line. */
  reason?: string;
}

/** Whether this phone can answer now: the home must be live (answers never wait for a connection). */
export function permit(brief: Brief, opts: { live: boolean; homeName: string }): Permit {
  if (controlOf(brief) === 'desk') return { ok: false, reason: `Needs your computer: answer it on ${opts.homeName}.` };
  if (!opts.live) return { ok: false, reason: 'Reconnect to answer' };
  return { ok: true };
}

// ------------------------------------------------------------ refusals

export interface Refusal {
  /** One line: what happened. */
  title: string;
  /** What to do now. */
  detail?: string;
  /** The brief is closed: the answer can never go. */
  closed: boolean;
}

/**
 * The daemon's refusal (a JSON-RPC error, "rejected: …" or "not allowed
 * from this device: …") as a message the user can act on.
 */
export function refusal(error: string | undefined | null): Refusal {
  const text = (error ?? '').replace(/^rejected:\s*/i, '').trim();
  const closed = /\balready (answered|withdrawn|expired|dismissed)\b/i.exec(text);
  if (closed) {
    const state = closed[1]!.toLowerCase();
    const by = /\bby (device|user|orchestrator|timeout|agent|dismissed-default)\b/i.exec(text)?.[1]?.toLowerCase();
    const who = by === 'device' ? ' on another device' : by === 'user' ? ' on the computer' : by === 'orchestrator' ? ' by the orchestrator' : by === 'timeout' ? ' by its timeout' : '';
    const titles: Record<string, string> = {
      answered: `Already answered${who}`,
      withdrawn: 'Withdrawn: the agent no longer needs an answer',
      expired: 'Expired before your answer arrived',
      dismissed: `Already dismissed${who}`,
    };
    return { title: titles[state] ?? `Already ${state}`, detail: 'Your answer was not sent; the first answer stands.', closed: true };
  }
  if (/unknown brief|was resolved/i.test(text)) return { title: 'This brief is gone', detail: 'It was answered or withdrawn before your answer arrived.', closed: true };
  if (/Allow terminal input/i.test(text)) {
    return { title: 'Needs the terminal', detail: `${terminalInputHint('This answer')} Or answer differently.`, closed: false };
  }
  if (/only the computer running Sambl/i.test(text)) return { title: 'Only the computer can do this', detail: 'Answer it on the computer.', closed: false };
  if (/preview again|tips moved|confirmed preview/i.test(text)) {
    return { title: 'The branches moved since this preview', detail: 'Nothing was changed. Sambl raises a new brief with the new tips.', closed: /withdrawn/i.test(text) };
  }
  if (/only the user answers/i.test(text)) return { title: 'Only you can answer this', detail: text, closed: false };
  return { title: "Couldn't answer", detail: text || undefined, closed: false };
}

// ------------------------------------------------------------ small helpers

/** "+412 −88" counts of a unified diff. */
export function diffStat(text: string): { add: number; del: number } {
  let add = 0;
  let del = 0;
  for (const line of text.split('\n')) {
    if (line.startsWith('+') && !line.startsWith('+++')) add += 1;
    else if (line.startsWith('-') && !line.startsWith('---')) del += 1;
  }
  return { add, del };
}

/** The first markdown block's first line, for a folded card body. */
export function bodyPreview(brief: Brief, max = 140): string {
  const md = blockOf(brief, 'markdown')?.text ?? '';
  const line = md.split('\n').map((l) => l.replace(/^\s*(#+|>|[-*+])\s+/, '').replace(/\*\*|`/g, '').trim()).find((l) => l && !l.startsWith('```')) ?? '';
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}
