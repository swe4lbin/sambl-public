/*
 * New plan from the phone (app-design, "New plan"): the workspaces a home
 * offers, newest first, and the commands Create sends. What the desktop's
 * New plan dialog and `sambl plan create` + `sambl plan start` do: a plan
 * in the workspace's folder (`run-create`), then `run-start` with the
 * request, so the workspace's orchestrator plans it. "Create only" keeps
 * the request as the plan notes, which the orchestrator reads when the plan
 * starts. A session is one `session-create` in the folder. All of them are
 * terminal-level on the daemon (docs/remote-access.md): a device needs
 * "Allow terminal input". Pure: the sheet renders it, the tests check it.
 */
import { terminalInputHint } from '@/components/terminal-input';
import type { AppPlanCard } from '@/wire/app';
import type { AgentCli, Command } from '@/wire/command';
import { workspaceLabel } from './model';

/** The longest request `run-start` carries (the daemon's `REQUEST_MAX_CHARS`). */
export const REQUEST_MAX = 4000;

export interface WorkspaceChoice {
  id: string;
  name: string;
  /** A plan (else a session) of the workspace: its detail names the workspace's folder. */
  runId: string;
}

/**
 * The home's workspaces, the one of its newest plan first (the default), then by their newest plan,
 * then those with only sessions. The plan list is in journal order, plans before sessions.
 */
export function workspaceChoices(cards: readonly AppPlanCard[]): WorkspaceChoice[] {
  const out: WorkspaceChoice[] = [];
  const seen = new Set<string>();
  const newestFirst = cards.filter((c) => c.kind !== 'session').reverse().concat(cards.filter((c) => c.kind === 'session').reverse());
  for (const card of newestFirst) {
    if (seen.has(card.workspace_id)) continue;
    seen.add(card.workspace_id);
    out.push({ id: card.workspace_id, name: card.workspace_name || workspaceLabel(card.workspace_id), runId: card.run_id });
  }
  return out;
}

export type NewKind = 'plan' | 'session';

export interface NewPlan {
  kind: NewKind;
  title: string;
  /** The workspace's folder on the computer. */
  root: string;
  request: string;
  /** Start now (`run-start`), else create only. Sessions always start. */
  start: boolean;
  /** A session's agent CLI. */
  cli: AgentCli;
}

/** Why Create is off, or null when it may go. */
export function createProblem(p: NewPlan, { terminal, live, rootError }: { terminal: boolean; live: boolean; rootError?: string | null }): string | null {
  if (!terminal) return terminalInputHint('Creating plans');
  if (!live) return 'Not connected to this computer.';
  if (rootError) return rootError;
  if (!p.root) return 'Reading the workspace…';
  if (p.kind === 'plan' && !p.title.trim()) return 'Give the plan a title.';
  if (p.kind === 'plan' && p.request.trim().length > REQUEST_MAX) return `The request is ${p.request.trim().length} characters; the limit is ${REQUEST_MAX}.`;
  return null;
}

/** The command that makes it: `run-create` or `session-create`. */
export function createCommand(p: NewPlan): Command {
  if (p.kind === 'session') return { kind: 'session-create', root: p.root, title: p.title.trim(), agent_cli: p.cli, mode: 'worktree', panes: 1 };
  return { kind: 'run-create', name: p.title.trim(), root: p.root, base_branches: [] };
}

/** What follows once the plan exists: its start with the request, or the request kept as its notes. */
export function followUp(p: NewPlan, runId: string): Command | null {
  if (p.kind === 'session') return null;
  const request = p.request.trim();
  if (p.start) return { kind: 'run-start', run_id: runId, ...(request ? { request } : {}) };
  return request ? { kind: 'run-set-notes', run_id: runId, notes: request } : null;
}

/** The new run's id from `/cmd`'s answer (`{ run_id }`, as `sambl plan create` reads it). */
export function createdRunId(result: unknown): string | null {
  const id = (result as { run_id?: unknown } | null)?.run_id;
  return typeof id === 'string' && id ? id : null;
}

/**
 * Whether the plan screen offers Start: a plan (not a session) that is not paused, done or
 * archived, with no orchestrator agent yet (the daemon launches one, or wakes a sleeping one).
 */
export function canStart(detail: { run: { kind?: string | null; paused?: boolean; status: string; archived?: boolean }; agents: readonly { role: string }[] }): boolean {
  const run = detail.run;
  if ((run.kind ?? 'plan') !== 'plan' || run.paused || run.archived || run.status === 'done') return false;
  return !detail.agents.some((a) => a.role === 'orchestrator');
}

export const startPlan = (runId: string): Command => ({ kind: 'run-start', run_id: runId });
