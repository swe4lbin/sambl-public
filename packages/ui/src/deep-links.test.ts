import { describe, expect, test } from 'vitest';
import { briefIdFromPath, parseDeepLink, formatDeepLink, resolveView } from './deep-links';

describe('deep-links', () => {
  test('brief links: sambl://brief/<id> and the web path /brief/<id>', () => {
    expect(parseDeepLink('sambl://brief/brief-42')).toEqual({ runId: null, view: 'home', paneId: null, briefId: 'brief-42' });
    expect(parseDeepLink('sambl:///brief/brief-42')?.briefId).toBe('brief-42');
    expect(formatDeepLink({ runId: null, view: 'home', paneId: null, briefId: 'brief-42' })).toBe('sambl://brief/brief-42');
    expect(briefIdFromPath('/brief/brief-42')).toBe('brief-42');
    expect(briefIdFromPath('/brief/')).toBeNull();
    expect(briefIdFromPath('/run/brief-42')).toBeNull();
  });

  test('parses run link with view and pane', () => {
    expect(parseDeepLink('sambl://run/run-214?view=orch&pane=pane-1')).toEqual({
      runId: 'run-214',
      view: 'orch',
      paneId: 'pane-1',
    });
  });

  test('unknown view falls back to work, never null', () => {
    expect(parseDeepLink('sambl://run/r1?view=bogus')?.view).toBe('work');
  });

  test('rejects non-sambl urls and empty ids', () => {
    expect(parseDeepLink('https://example.com/run/r1')).toBeNull();
    expect(parseDeepLink('sambl://run/?view=work')).toBeNull();
    expect(parseDeepLink('not a url')).toBeNull();
  });

  test('removed runs view falls back to work', () => {
    expect(parseDeepLink('sambl://run/run-7?view=runs')?.view).toBe('work');
  });
  test('removed status view falls back to work with the agents filter', () => {
    expect(parseDeepLink('sambl://run/run-7?view=status&pane=p-2')).toEqual({
      runId: 'run-7',
      view: 'work',
      paneId: 'p-2',
      terminalFilter: 'agents',
    });
    expect(parseDeepLink('sambl://run/run-7?view=work')).not.toHaveProperty('terminalFilter');
  });

  test('resolves stored view ids to the current views', () => {
    expect(resolveView('orch')).toEqual({ view: 'orch' });
    expect(resolveView('work')).toEqual({ view: 'work' });
    expect(resolveView('status')).toEqual({ view: 'work', terminalFilter: 'agents' });
    expect(resolveView(null)).toEqual({ view: 'work' });
  });

  test('Home links, and links to the removed dashboard, open Home', () => {
    const home = { runId: null, view: 'home', paneId: null };
    expect(parseDeepLink('sambl://home')).toEqual(home);
    expect(parseDeepLink('sambl:///home')).toEqual(home);
    expect(parseDeepLink('sambl://dashboard')).toEqual(home);
    expect(parseDeepLink('sambl://run/run-7?view=dashboard')).toEqual({ runId: 'run-7', view: 'home', paneId: null });
    expect(resolveView('agents')).toEqual({ view: 'home' });
    expect(resolveView('plans')).toEqual({ view: 'home' });
    expect(resolveView('home')).toEqual({ view: 'home' });
    expect(formatDeepLink(home as never)).toBe('sambl://home');
  });

  test('format round-trips parse', () => {
    const route = { runId: 'run-7', view: 'orch' as const, paneId: null };
    expect(parseDeepLink(formatDeepLink(route))).toEqual(route);
  });
});
