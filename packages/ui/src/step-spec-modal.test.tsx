// @vitest-environment jsdom
Object.defineProperty(globalThis, 'IS_REACT_ACT_ENVIRONMENT', { value: true, configurable: true });
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { StepPanel } from './StepPanel';
import { PanePoolCore } from './pool-core';
import { usePool } from './store';

const LONG_SPEC = [
  'Problem: step specs are hard to read.',
  '',
  'Do (packages/ui only):',
  '1) Render specs with the safe renderer `packages/ui/src/markdown.tsx`.',
  '   - labels',
  '   - nested lists',
  '2) Clamp the row and add an Open button.',
  '3) Add a step detail modal.',
  '',
  'Acceptance: vitest tests for the formatter, the clamp and the modal. npm run build passes.',
  '',
  'TESTING POLICY: run only what proves this change.',
].join('\n');

const stage = {
  id: 'step-1', kind: 'implementor', title: 'Readable specs', spec: LONG_SPEC,
  status: 'queued' as const, done: 0, total: 0, owner: '', accepted: true,
  parallelGroup: 'ui-work',
};

let host: HTMLDivElement;
let root: Root;
let stageEdit: Mock<(id: string, fields: { kind: string; title: string; spec: string; parallelGroup?: string }) => Promise<string | null>>;

const buttonNamed = (scope: ParentNode, name: string) => {
  const button = [...scope.querySelectorAll('button')].find((item) => item.textContent?.trim() === name);
  if (!button) throw new Error(`Missing button: ${name}`);
  return button;
};
const click = (el: Element) => act(() => { el.dispatchEvent(new MouseEvent('click', { bubbles: true })); });
const dialog = () => document.querySelector<HTMLElement>('[role="dialog"][data-step-dialog]');
/** Lets useDialogFocus move focus (it waits a microtask). */
const settle = () => act(async () => {});

/** The plan panel's Step tab with the step selected. */
function render() {
  act(() => root.render(<StepPanel stageId="step-1" paneId={null} onOpenStep={() => {}} onOpenTerminal={() => {}} onOpenChecks={() => {}} />));
}

beforeEach(() => {
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  stageEdit = vi.fn(async () => null);
  usePool.setState({
    core: new PanePoolCore(), stages: [stage], attempts: [], agents: [], runId: 'run-1',
    conn: 'live', view: 'orch', stageEdit,
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

describe('step spec in the Step tab', () => {
  it('shows the whole spec formatted: labels as headings, nested lists, code', () => {
    render();
    const spec = host.querySelector('.sp-spec')!;
    expect([...spec.querySelectorAll('h4.md-label')].map((h) => h.textContent)).toEqual(['Problem', 'Do (packages/ui only)', 'Acceptance', 'TESTING POLICY']);
    expect(spec.querySelector('ol li ul li')?.textContent).toBe('labels');
    expect(spec.querySelector('code')?.textContent).toBe('packages/ui/src/markdown.tsx');
  });
});

describe('step edit dialog', () => {
  function open() {
    render();
    click(buttonNamed(host.querySelector('.sp-step-actions')!, 'Edit'));
    return dialog()!;
  }

  it('opens from the Edit action as a labelled modal on the edit form', async () => {
    const modal = open();
    expect(modal.getAttribute('aria-modal')).toBe('true');
    expect(document.getElementById(modal.getAttribute('aria-labelledby')!)?.textContent).toBe('Readable specs');
    expect(modal.querySelector('.eyebrow')?.textContent).toBe('Edit step 1');
    expect(modal.querySelector('form.pedit')).not.toBeNull();
    await settle();
    expect(modal.contains(document.activeElement)).toBe(true);
  });

  it('edits in a large monospace textarea and saves through stageEdit', async () => {
    open();
    await settle();
    const form = dialog()!.querySelector('form.pedit')!;
    expect(document.activeElement?.getAttribute('aria-label')).toBe('Step title');
    const textarea = form.querySelector<HTMLTextAreaElement>('textarea[aria-label="Step specification"]')!;
    expect(textarea.rows).toBeGreaterThanOrEqual(20);
    expect(textarea.classList.contains('step-edit-spec')).toBe(true);
    expect(textarea.value).toBe(LONG_SPEC);

    const setValue = (el: HTMLTextAreaElement | HTMLInputElement, value: string) => {
      const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, value);
      act(() => { el.dispatchEvent(new Event('input', { bubbles: true })); });
    };
    setValue(textarea, 'Problem: shorter.');
    setValue(form.querySelector<HTMLInputElement>('input[aria-label="Parallel group"]')!, 'other');
    click(buttonNamed(form, 'Save changes'));
    expect(stageEdit).toHaveBeenCalledWith('step-1', { kind: 'implementor', title: 'Readable specs', spec: 'Problem: shorter.', parallelGroup: 'other' });
    await settle();
    // Saved: the dialog closes.
    expect(dialog()).toBeNull();
  });

  it('Esc in the edit form cancels without saving, and so does Cancel', async () => {
    open();
    await settle();
    act(() => { document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })); });
    expect(dialog()).toBeNull();
    open();
    click(buttonNamed(dialog()!, 'Cancel'));
    expect(dialog()).toBeNull();
    expect(stageEdit).not.toHaveBeenCalled();
  });
});
