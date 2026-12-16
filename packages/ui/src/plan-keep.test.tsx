// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from './Sidebar';
import { ArchiveSuggestionsSection } from './ArchiveSuggestions';
import { contactHint, suggestionWhy } from './contact-model';
import { usePool } from './store';
import { DEFAULT_PLAN_SETTINGS, type RunSummary } from './runs-model';
import type { ArchiveSuggestion } from './wire/archive_suggestions';

vi.mock('./daemon', () => ({
  daemonBase: () => 'http://daemon.test',
  // No snapshot in these tests: the store's refresh after a command fails quietly.
  fetchSnapshot: vi.fn(async () => { throw new Error('no snapshot here'); }),
  postCmd: vi.fn(async () => ({})),
}));
import { postCmd } from './daemon';

const NOW = Date.UTC(2026, 11, 13, 12, 0, 0);
const DAY = 86_400_000;
const ago = (ms: number) => String(NOW - ms);

describe('contactHint', () => {
  it('says how long ago the user talked to the plan, the kind in the tooltip', () => {
    const hint = contactHint({ at: ago(3 * DAY), kind: 'chat' }, true, NOW);
    expect(hint).toMatchObject({ state: 'talked', text: 'talked 3d ago' });
    expect(hint.title).toMatch(/^Last contact: chat, /);
    expect(contactHint({ at: ago(2 * 3_600_000), kind: 'pane_input' }, true, NOW).title).toMatch(/^Last contact: pane input, /);
    expect(contactHint({ at: ago(5 * 60_000), kind: 'brief_answer' }, true, NOW)).toMatchObject({ text: 'talked 5m ago' });
    expect(contactHint({ at: ago(10_000), kind: 'brief_answer' }, true, NOW).text).toBe('talked just now');
  });

  it('marks a backfilled contact as backfilled', () => {
    const hint = contactHint({ at: ago(20 * DAY), kind: 'brief_answer', backfilled: true }, false, NOW);
    expect(hint).toMatchObject({ state: 'backfilled', text: 'backfilled 20d ago' });
    expect(hint.title).toContain('brief answer');
    expect(hint.title).toContain('not recorded live');
  });

  it('never makes up a time: no contact is "no recorded contact", never or unknown in the tooltip', () => {
    const never = contactHint(null, true, NOW);
    expect(never).toMatchObject({ state: 'never', text: 'no recorded contact' });
    expect(never.title).toContain('since it began');
    const unknown = contactHint(undefined, false, NOW);
    expect(unknown).toMatchObject({ state: 'unknown', text: 'no recorded contact' });
    expect(unknown.title).toContain('unknown');
    // A time that does not parse counts as none.
    expect(contactHint({ at: 'soon', kind: 'chat' }, true, NOW)).toMatchObject({ state: 'never', text: 'no recorded contact' });
  });

  it('gives a suggestion its why: contact with kind, landed, released', () => {
    const suggestion: ArchiveSuggestion = {
      run_id: 'p1', title: 'Old plan', root: 'C:/one', workspace_id: 'root:c:/one', after_days: 7,
      landed_at: ago(10 * DAY), released: { state: 'released', at: ago(8 * DAY) },
      last_user_contact: { at: ago(9 * DAY), kind: 'chat' }, contact_recorded: true,
    };
    expect(suggestionWhy(suggestion, NOW)).toBe('talked 9d ago (chat) · landed 10d ago · released 8d ago');
    expect(suggestionWhy({ ...suggestion, last_user_contact: null, contact_recorded: false, released: { state: 'not_applicable' } }, NOW))
      .toBe('no recorded contact · landed 10d ago · no release train');
  });
});

let host: HTMLDivElement;
let root: Root;

const plan = (id: string, extra: Partial<RunSummary> = {}): RunSummary => ({
  id, title: `Plan ${id}`, root: 'C:/one', attention: 0, artifacts: 0, settings: DEFAULT_PLAN_SETTINGS, ...extra,
});
const q = <T extends HTMLElement = HTMLButtonElement>(selector: string): T => {
  const el = host.querySelector<T>(selector);
  if (!el) throw new Error(`Missing element: ${selector}`);
  return el;
};
const click = async (el: HTMLElement) => { await act(async () => { el.click(); await Promise.resolve(); }); };
const flush = async () => { for (let i = 0; i < 5; i += 1) await act(async () => { await Promise.resolve(); }); };

beforeEach(() => {
  vi.mocked(postCmd).mockReset().mockResolvedValue({});
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  usePool.setState({
    conn: 'live', view: 'orch', runId: null, attention: [], stages: [], runStages: {}, messages: [], attempts: [], briefs: [],
    archivingPlanIds: [], archivePlanError: null, keepPending: {}, keepError: null, archiveSuggestions: null,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe('sidebar plan rows', () => {
  it('pin a kept plan and put the last contact in the row tooltip', () => {
    usePool.setState({ runs: [
      plan('a', { kept: true, lastUserContact: { at: String(Date.now() - 3 * DAY), kind: 'chat' }, contactRecorded: true }),
      plan('b', { lastUserContact: { at: String(Date.now() - 20 * DAY), kind: 'brief_answer', backfilled: true } }),
      plan('c'),
    ] });
    act(() => root.render(<Sidebar />));
    const row = (id: string) => q(`.plan-row[data-plan="${id}"]`);
    expect(row('a').querySelector('.pin-mark')?.getAttribute('aria-label')).toBe('Kept');
    expect(row('b').querySelector('.pin-mark')).toBeNull();
    expect(row('a').querySelector('.plan-item')?.getAttribute('title')).toMatch(/^Plan a · kept\ntalked 3d ago\. Last contact: chat, /);
    expect(row('b').querySelector('.plan-item')?.getAttribute('title')).toMatch(/^Plan b\nbackfilled 20d ago\. /);
    expect(row('c').querySelector('.plan-item')?.getAttribute('title')).toContain('no recorded contact. No recorded contact: unknown');
  });

  it('toggle the keep pin from the plan menu with the keep request', async () => {
    usePool.setState({ runs: [plan('a'), plan('b', { kept: true })] });
    act(() => root.render(<Sidebar />));
    const keep = q('[aria-label="Keep plan Plan a"]');
    expect(keep.getAttribute('aria-pressed')).toBe('false');
    await click(keep);
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'run-set-kept', run_id: 'a', kept: true });
    const stop = q('[aria-label="Stop keeping plan Plan b"]');
    expect(stop.getAttribute('aria-pressed')).toBe('true');
    await click(stop);
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'run-set-kept', run_id: 'b', kept: false });
  });

  it('show a refused keep under the row', async () => {
    vi.mocked(postCmd).mockRejectedValueOnce(new Error('unknown run a'));
    usePool.setState({ runs: [plan('a')] });
    act(() => root.render(<Sidebar />));
    await click(q('[aria-label="Keep plan Plan a"]'));
    await flush();
    expect(q('.plan-slot .plan-note[role="alert"]').textContent).toBe('unknown run a');
  });
});

describe('archive suggestions', () => {
  // An hour past each day count, so the section's clock (read at mount) still says it.
  const daysAgo = (days: number) => String(Date.now() - days * DAY - 3_600_000);
  const suggestion = (id: string, title: string): ArchiveSuggestion => ({
    run_id: id, title, root: 'C:/one', workspace_id: 'root:c:/one', after_days: 7,
    landed_at: daysAgo(10), released: { state: 'released', at: daysAgo(8) },
    last_user_contact: { at: daysAgo(9), kind: 'chat' }, contact_recorded: true,
  });
  const answer = (list: ArchiveSuggestion[]) => ({ result: { suggestions: list } });
  /** postCmd answering the suggestions query with `list`, the rest with `other`. */
  const daemonWith = (list: () => ArchiveSuggestion[], other: (params: Record<string, unknown>) => unknown = () => ({})) => {
    vi.mocked(postCmd).mockImplementation(async (_base, params) => {
      const p = params as Record<string, unknown>;
      return p.kind === 'plan-archive-suggestions' ? answer(list()) : other(p);
    });
  };
  const kinds = () => vi.mocked(postCmd).mock.calls.map(([, params]) => (params as { kind: string }).kind);
  const render = async () => { act(() => root.render(<ArchiveSuggestionsSection />)); await flush(); };

  it('are hidden when there are none', async () => {
    usePool.setState({ runs: [plan('a')] });
    daemonWith(() => []);
    await render();
    expect(kinds()).toEqual(['plan-archive-suggestions']);
    expect(host.querySelector('.ov-sugg')).toBeNull();
  });

  it('are collapsed by default and say how many; open shows each plan with why', async () => {
    usePool.setState({ runs: [plan('p1'), plan('p2')] });
    daemonWith(() => [suggestion('p1', 'Old export'), suggestion('p2', 'Old search')]);
    await render();
    const toggle = q('.ov-sugg-toggle');
    expect(toggle.textContent).toContain('Archive suggestions (2)');
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(host.querySelector('.ov-sugg-list')).toBeNull();
    await click(toggle);
    expect([...host.querySelectorAll('.ov-sugg-list li')].map((li) => `${li.querySelector('.t')?.textContent} | ${li.querySelector('.ov-sugg-why')?.textContent}`))
      .toEqual(['Old export | talked 9d ago (chat) · landed 10d ago · released 8d ago', 'Old search | talked 9d ago (chat) · landed 10d ago · released 8d ago']);
    // Nothing archived just by looking.
    expect(kinds()).toEqual(['plan-archive-suggestions']);
  });

  it('archive one plan or keep it on a click', async () => {
    let list = [suggestion('p1', 'Old export'), suggestion('p2', 'Old search')];
    usePool.setState({ runs: [plan('p1'), plan('p2')] });
    daemonWith(() => list, (p) => {
      if (p.kind === 'runs-set-archived') list = list.filter((s) => !(p.run_ids as string[]).includes(s.run_id));
      return { result: { seqs: [], plans: (p.run_ids as string[] | undefined)?.map((run_id) => ({ run_id })) } };
    });
    await render();
    await click(q('.ov-sugg-toggle'));
    await click(q('[aria-label="Archive Old export"]'));
    await flush();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'runs-set-archived', run_ids: ['p1'], archived: true });
    expect([...host.querySelectorAll('.ov-sugg-list li')].map((li) => li.getAttribute('data-plan'))).toEqual(['p2']);
    await click(q('[aria-label="Keep Old search"]'));
    await flush();
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'run-set-kept', run_id: 'p2', kept: true });
    expect(host.querySelector('.ov-sugg')).toBeNull();
  });

  it('archive all only after a confirm, in one batch request, and show a refusal per plan', async () => {
    let list = [suggestion('p1', 'Old export'), suggestion('p2', 'Old search')];
    usePool.setState({ runs: [plan('p1'), plan('p2')] });
    daemonWith(() => list, (p) => {
      if (p.kind !== 'runs-set-archived') return {};
      list = list.filter((s) => s.run_id !== 'p1');
      return { result: { seqs: [4], plans: [{ run_id: 'p1' }, { run_id: 'p2', refused: 'unknown run p2' }] } };
    });
    await render();
    await click(q('.ov-sugg-toggle'));
    const all = [...host.querySelectorAll<HTMLButtonElement>('.ov-sugg-foot button')].find((b) => b.textContent === 'Archive all')!;
    await click(all);
    // Asked first: nothing sent yet.
    expect(kinds()).not.toContain('runs-set-archived');
    expect(q('.ov-sugg-ask').textContent).toContain('Archive all 2 plans?');
    // Cancel leaves everything as it was.
    await click([...host.querySelectorAll<HTMLButtonElement>('.ov-sugg-foot button')].find((b) => b.textContent === 'Cancel')!);
    expect(kinds()).not.toContain('runs-set-archived');
    await click([...host.querySelectorAll<HTMLButtonElement>('.ov-sugg-foot button')].find((b) => b.textContent === 'Archive all')!);
    await click([...host.querySelectorAll<HTMLButtonElement>('.ov-sugg-foot button')].find((b) => b.textContent === 'Archive 2')!);
    await flush();
    expect(kinds().filter((kind) => kind === 'runs-set-archived')).toHaveLength(1);
    expect(postCmd).toHaveBeenCalledWith('http://daemon.test', { kind: 'runs-set-archived', run_ids: ['p1', 'p2'], archived: true });
    expect([...host.querySelectorAll('.ov-sugg-list li')].map((li) => li.getAttribute('data-plan'))).toEqual(['p2']);
    expect(q('.ov-sugg-list li[data-plan="p2"] .ov-sugg-err').textContent).toBe('refused: unknown run p2');
  });
});
