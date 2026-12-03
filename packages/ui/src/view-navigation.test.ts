// @ts-expect-error Node types are intentionally absent from the browser bundle.
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';

const app = readFileSync(new URL('./App.tsx', import.meta.url), 'utf8');
const topBar = readFileSync(new URL('./TopBar.tsx', import.meta.url), 'utf8');
const store = readFileSync(new URL('./store.ts', import.meta.url), 'utf8');
const palette = readFileSync(new URL('./Palette.tsx', import.meta.url), 'utf8');
const board = readFileSync(new URL('./Board.tsx', import.meta.url), 'utf8');

describe('view navigation', () => {
  it('exposes the Overview plus the Plan and Terminals tabs', () => {
    expect(store).toContain("export type ViewMode = 'home' | 'orch' | 'work'");
    expect(app).toContain('<ErrorBoundary name="Overview"><MemoOverview /></ErrorBoundary>');
    expect(topBar).toContain("tab('orch', 'Plan', `${modifier}1`");
    expect(topBar).toContain("tab('work', 'Terminals', `${modifier}2`, 'terminal'");
    expect(topBar).not.toContain("'Status'");
    expect(topBar).not.toContain("'Orchestrator'");
    expect(topBar).not.toContain('3`');
    expect(app).toContain("{view === 'work' && <WorkFilterBar />}");
    expect(app).toContain('<MemoOrchView barSlot={planSlot} />');
    expect(app).toContain('<MemoBoard onLaunch={setLaunchKind} />');
    expect(topBar).not.toContain('selectRun');
    expect(board).not.toContain("'status'");
  });

  it('keeps keyboard and palette shortcuts aligned with those views', () => {
    expect(app).toContain("const VIEWS: ViewMode[] = ['orch', 'work']");
    expect(app).toContain("e.key >= '1' && e.key <= '2'");
    expect(app).not.toContain("e.key <= '3'");
    expect(app).toContain("const HOME_TABS: HomeTab[] = ['plans', 'terminals']");
    // v4 Palette: the three views carry the keys that do the same outside it (Ctrl+Shift+D, Ctrl+1, Ctrl+2).
    expect(palette).toContain("{ id: 'home', label: 'Overview', keys: [mod, 'Shift', 'D'] }, { id: 'orch', label: 'Plan', keys: [mod, '1'] }, { id: 'work', label: 'Terminals', keys: [mod, '2'] }");
    expect(palette).not.toContain("'status'");
    expect(palette).not.toContain("'runs'");
  });
});
