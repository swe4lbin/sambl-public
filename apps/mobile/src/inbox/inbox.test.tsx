// The Inbox and the brief screen against a fake daemon: every answer kind goes out through the
// outbox as the right brief-answer, optimistically; refusals roll back with the daemon's reason;
// briefs that close elsewhere leave live; device permissions hold.
import { act, fireEvent, render, screen, within } from '@testing-library/react-native';
import type { ReactNode } from 'react';

import { ConnectionProvider } from '@/homes/connection';
import type { Home } from '@/homes/store';
import { brief, FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { memoryKv } from '@/test-utils';
import { InboxList } from './BriefCard';
import { BriefScreen } from './BriefScreen';
import * as f from './fixtures';
import { RefusedNotices, SentToast, UpdatesList } from './InboxParts';
import { needsYouItems } from './select';
import { ANSWER_HOLD } from './undo';

const mockRouter = { push: jest.fn(), back: jest.fn(), canGoBack: jest.fn(() => true), setParams: jest.fn() };
jest.mock('expo-router', () => ({ useRouter: () => mockRouter }));

jest.useFakeTimers();
const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(i === 0 ? ms : 0));
};

const HOME: Home = { id: 'home', name: 'Desk', baseUrl: 'https://home.example.ts.net', deviceId: 'device-home', pairedAt: 1 } as Home;

async function setup(briefs: ReturnType<typeof brief>[], opts: { terminal?: boolean } = {}) {
  const daemon = new FakeDaemon('home');
  daemon.briefs = briefs;
  daemon.allowTerminalInput = !!opts.terminal;
  let n = 0;
  const sync = new HomeSync({ homeId: 'home', baseUrl: HOME.baseUrl, token: async () => 'token-home', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, newId: () => `r${++n}` });
  await sync.start();
  await settle();
  expect(sync.getState().status).toBe('live');
  const manager = { subscribe: () => () => {}, getVersion: () => 1, get: () => sync, all: () => [sync] } as unknown as SyncManager;
  const wrap = (children: ReactNode) => (
    <SyncContext.Provider value={manager}>
      <ConnectionProvider home={HOME}>{children}</ConnectionProvider>
    </SyncContext.Provider>
  );
  function Inbox() {
    return (
      <>
        <SentToast sync={sync} />
        <RefusedNotices sync={sync} />
        <InboxList sync={sync} items={needsYouItems(sync.getState())} />
      </>
    );
  }
  return { daemon, sync, wrap, Inbox };
}

/** The last brief-answer the daemon applied. */
const lastAnswer = (daemon: FakeDaemon, sync: HomeSync) => {
  const item = sync.getState().outbox.findLast((i) => i.kind === 'answer');
  return { applied: daemon.applied.filter((a) => a.kind === 'brief-answer').length, command: item?.command, state: item?.state };
};

// These tests send at once; the Undo window has its own tests (across.test.tsx).
beforeEach(() => {
  ANSWER_HOLD.ms = 0;
});

afterEach(() => {
  jest.clearAllTimers();
  mockRouter.back.mockClear();
  mockRouter.push.mockClear();
});

describe('answering from the Inbox cards', () => {
  it('sends a choice with a note, hides the card at once and shows the toast', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.choiceBrief(), f.textBrief()]);
    const view = await render(wrap(<Inbox />));
    const card = screen.getByTestId('brief-row-b-choice');
    expect(within(card).getByText('rec')).toBeTruthy();
    expect(screen.getByTestId('brief-send-b-choice').props.accessibilityState.disabled).toBe(true);
    await fireEvent.press(screen.getByTestId('brief-option-b-choice-keep'));
    await fireEvent.press(screen.getByTestId('brief-add-note-b-choice'));
    await fireEvent.changeText(screen.getByTestId('brief-note-b-choice'), 'only for admin jobs');
    await fireEvent.press(screen.getByTestId('brief-send-b-choice'));
    // Optimistic: gone from the list before the daemon answers.
    expect(needsYouItems(sync.getState()).map((i) => i.type === 'brief' && i.id)).toEqual(['b-text']);
    await view.rerender(wrap(<Inbox />));
    expect(screen.queryByTestId('brief-row-b-choice')).toBeNull();
    await settle(100);
    expect(lastAnswer(daemon, sync)).toEqual({ applied: 1, state: 'answered', command: { kind: 'brief-answer', brief_id: 'b-choice', answer: { choice: 'keep', text: 'only for admin jobs' } } });
    expect(screen.getByTestId('answer-toast')).toHaveTextContent(/Sent: Keep the cap at 3/);
    // The brief left the inbox from this phone; Updates says so.
    await render(wrap(<UpdatesList sync={sync} />));
    expect(screen.getByTestId('departed-row-b-choice')).toHaveTextContent(/Answered from this phone/);
    await settle(5_000);
    await view.rerender(wrap(<Inbox />));
    expect(screen.queryByTestId('answer-toast')).toBeNull();
  });

  it('sends free text and a checklist', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.textBrief(), f.checklistBrief()]);
    await render(wrap(<Inbox />));
    await fireEvent.changeText(screen.getByTestId('brief-text-b-text'), ' Billing first ');
    await fireEvent.press(screen.getByTestId('brief-send-b-text'));
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-text', answer: { text: 'Billing first' } });
    // The checklist starts with its checked items; toggling adds one.
    await fireEvent.press(screen.getByTestId('brief-check-b-check-api'));
    await fireEvent.press(screen.getByTestId('brief-send-b-check'));
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-check', answer: { checked: ['web', 'api'] } });
  });

  it('asks a second tap before approving, declines at once', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.approvalBrief('deploy'), f.approvalBrief('merge')]);
    await render(wrap(<Inbox />));
    await fireEvent.press(screen.getByTestId('brief-option-b-deploy-approve'));
    expect(daemon.applied).toHaveLength(0);
    expect(screen.getByText('Approve deploy?')).toBeTruthy();
    await fireEvent.press(screen.getByTestId('brief-option-b-deploy-approve'));
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-deploy', answer: { choice: 'approve' } });
    await fireEvent.press(screen.getByTestId('brief-option-b-merge-decline'));
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-merge', answer: { choice: 'decline' } });
  });

  it('answers a permission prompt without "Always allow" on a phone without terminal input', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.permissionBrief()]);
    await render(wrap(<Inbox />));
    expect(screen.queryByTestId('brief-option-b-perm-always')).toBeNull();
    await fireEvent.press(screen.getByTestId('brief-option-b-perm-allow'));
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-perm', answer: { choice: 'allow' } });
  });

  it('acknowledges, runs typed actions, says Not yet to land and release', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.ackBrief(), f.actionsBrief(), f.landBrief(), f.releaseBrief()]);
    await render(wrap(<Inbox />));
    expect(screen.getByTestId('brief-summary-b-land')).toHaveTextContent('2 repos · 14 commits · ready');
    expect(screen.getByTestId('brief-summary-b-release')).toHaveTextContent('push main 1111111..2222222');
    await fireEvent.press(screen.getByTestId('brief-ok-b-ack'));
    await fireEvent.press(screen.getByTestId('brief-action-b-actions-ok'));
    await fireEvent.press(screen.getByTestId('brief-not-yet-b-land'));
    await fireEvent.press(screen.getByTestId('brief-not-yet-b-release'));
    await settle(200);
    const answers = sync.getState().outbox.map((i) => i.command);
    expect(answers).toEqual([
      { kind: 'brief-answer', brief_id: 'b-ack', answer: {} },
      { kind: 'brief-answer', brief_id: 'b-actions', answer: { action: 'ok' } },
      { kind: 'brief-answer', brief_id: 'b-land', answer: { action: 'not-yet' } },
      { kind: 'brief-answer', brief_id: 'b-release', answer: { action: 'not-yet' } },
    ]);
    expect(daemon.applied).toHaveLength(4);
    // Review and land opens the brief, it never lands from the card.
    expect(mockRouter.push).not.toHaveBeenCalled();
  });

  it('opens land and release briefs for review rather than landing from the card', async () => {
    const { daemon, wrap, Inbox } = await setup([f.landBrief()]);
    await render(wrap(<Inbox />));
    await fireEvent.press(screen.getByTestId('brief-review-b-land'));
    expect(mockRouter.push).toHaveBeenCalledWith({ pathname: '/brief/[id]', params: { id: 'b-land', home: 'home' } });
    expect(daemon.applied).toHaveLength(0);
  });

  it('shows credentials as "Needs your computer" with no answer controls', async () => {
    const { wrap, Inbox } = await setup([f.credentialsBrief()]);
    await render(wrap(<Inbox />));
    expect(screen.getByTestId('brief-permit-b-cred')).toHaveTextContent('Needs your computer: answer it on Desk.');
    expect(screen.queryByTestId('brief-send-b-cred')).toBeNull();
  });

  it('locks answering while the home is not live', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.choiceBrief()]);
    daemon.kill();
    await settle(10);
    expect(sync.getState().status).not.toBe('live');
    await render(wrap(<Inbox />));
    expect(screen.getByText('Reconnect to answer')).toBeTruthy();
    expect(screen.getByTestId('brief-option-b-choice-drop').props.accessibilityState.disabled).toBe(true);
  });
});

describe('refusals roll back', () => {
  it('brings the card back with the reason when the daemon refuses, and retries with a fresh request', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.permissionBrief()], { terminal: false });
    daemon.refuse = 'brief-answer';
    daemon.refuseWith = 'rejected: not allowed from this device: turn on "Allow terminal input" for this device';
    const view = await render(wrap(<Inbox />));
    await fireEvent.press(screen.getByTestId('brief-option-b-perm-allow'));
    await settle(100);
    expect(sync.getState().outbox[0]?.state).toBe('failed');
    await view.rerender(wrap(<Inbox />));
    expect(screen.getByTestId('brief-row-b-perm')).toBeTruthy();
    expect(screen.getByTestId('brief-refused-b-perm')).toHaveTextContent(/Needs the terminal/);
    // Answering again replaces the failed answer.
    daemon.refuse = null;
    await fireEvent.press(screen.getByTestId('brief-option-b-perm-deny'));
    await settle(100);
    expect(sync.getState().outbox.map((i) => [i.state, i.command])).toEqual([['answered', { kind: 'brief-answer', brief_id: 'b-perm', answer: { choice: 'deny' } }]]);
  });

  it('leaves a notice when the brief closed before the answer arrived', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.choiceBrief()]);
    daemon.refuse = 'brief-answer';
    daemon.refuseWith = 'rejected: brief b-choice was already answered by device (device-2); the first answer stands';
    const view = await render(wrap(<Inbox />));
    await fireEvent.press(screen.getByTestId('brief-option-b-choice-drop'));
    // Answered on another phone meanwhile: the daemon closes it and refuses ours.
    daemon.closeBrief('b-choice', 'brief-answered');
    await fireEvent.press(screen.getByTestId('brief-send-b-choice'));
    await settle(200);
    await view.rerender(wrap(<Inbox />));
    expect(screen.queryByTestId('brief-row-b-choice')).toBeNull();
    expect(screen.getByTestId('brief-refused-b-choice')).toHaveTextContent(/Already answered on another device: Keep the v1 retry cap\?/);
    await fireEvent.press(screen.getByTestId('brief-refused-ok-b-choice'));
    expect(sync.getState().outbox).toHaveLength(0);
    await view.rerender(wrap(<Inbox />));
    expect(screen.queryByTestId('brief-refused-b-choice')).toBeNull();
  });

  it.each([
    ['rejected: brief b-text was already withdrawn; the first answer stands', /Withdrawn: the agent no longer needs an answer/],
    ['rejected: unknown brief b-text, or it was resolved', /This brief is gone/],
  ])('says %s plainly', async (error, text) => {
    const { daemon, wrap, Inbox } = await setup([f.textBrief()]);
    daemon.refuse = 'brief-answer';
    daemon.refuseWith = error;
    const view = await render(wrap(<Inbox />));
    await fireEvent.changeText(screen.getByTestId('brief-text-b-text'), 'Billing');
    await fireEvent.press(screen.getByTestId('brief-send-b-text'));
    await settle(100);
    await view.rerender(wrap(<Inbox />));
    expect(screen.getByTestId('brief-refused-b-text')).toHaveTextContent(text);
  });
});

describe('briefs leave live', () => {
  it('drops withdrawn, expired and elsewhere-answered briefs from the list and notes them in Updates', async () => {
    const { daemon, sync, wrap, Inbox } = await setup([f.choiceBrief(), f.textBrief(), f.ackBrief(), brief('b-fyi', 'Nightly digest', { urgency: 'fyi' })]);
    const view = await render(wrap(<Inbox />));
    expect(screen.getByTestId('brief-row-b-text')).toBeTruthy();
    daemon.closeBrief('b-text', 'brief-withdrawn');
    daemon.closeBrief('b-ack', 'brief-expired');
    daemon.closeBrief('b-choice', 'brief-answered');
    await settle(100);
    await view.rerender(wrap(<Inbox />));
    expect(screen.queryByTestId('brief-row-b-text')).toBeNull();
    expect(screen.queryByTestId('brief-row-b-ack')).toBeNull();
    expect(screen.queryByTestId('brief-row-b-choice')).toBeNull();
    await render(wrap(<UpdatesList sync={sync} />));
    expect(screen.getByTestId('update-row-b-fyi')).toBeTruthy();
    expect(screen.getByTestId('departed-row-b-text')).toHaveTextContent(/Withdrawn/);
    expect(screen.getByTestId('departed-row-b-ack')).toHaveTextContent(/Expired/);
    expect(screen.getByTestId('departed-row-b-choice')).toHaveTextContent(/Answered elsewhere/);
  });
});

describe('the brief screen', () => {
  it('shows the body: markdown, image fetched with the token, mermaid source, table', async () => {
    const { wrap } = await setup([f.mediaBrief()]);
    await render(wrap(<BriefScreen id="b-media" />));
    await settle();
    expect(screen.getByText('Which layout?')).toBeTruthy();
    expect(screen.getByTestId('brief-md-0')).toHaveTextContent('Two layouts:');
    expect(screen.getByTestId('brief-mermaid')).toHaveTextContent(/flowchart TD/);
    expect(screen.getByTestId('brief-table')).toHaveTextContent(/393/);
    // Native: the image source carries the device token (block index 1 of the brief).
    const image = screen.getByTestId('brief-image-loaded-1');
    expect(image.props.source).toEqual({ uri: 'https://home.example.ts.net/briefs/b-media/images/1', headers: expect.objectContaining({ Authorization: 'Bearer token-home' }) });
  });

  it('lands only after review and a held confirm, with the action that carries the previewed SHAs', async () => {
    const { daemon, sync, wrap } = await setup([f.landBrief()]);
    await render(wrap(<BriefScreen id="b-land" />));
    await settle();
    expect(screen.getByTestId('land-shas-.')).toHaveTextContent('main  3f2a1c0 → 9b7e4d2');
    expect(screen.getByTestId('land-shas-acme-api')).toHaveTextContent(/77ac010 → 01de55f/);
    await fireEvent.press(screen.getByTestId('brief-review-b-land'));
    // A plain tap only explains; holding confirms.
    await fireEvent.press(screen.getByTestId('brief-confirm-b-land'));
    expect(screen.getByText('Hold the button to confirm.')).toBeTruthy();
    expect(daemon.applied).toHaveLength(0);
    expect(screen.getByRole('button', { name: 'Land 2 repos, hold to confirm' })).toBeTruthy();
    await fireEvent(screen.getByTestId('brief-confirm-b-land'), 'longPress');
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-land', answer: { action: 'land' } });
    expect(mockRouter.back).toHaveBeenCalled();
  });

  it('pushes a release after review and a held confirm', async () => {
    const { daemon, sync, wrap } = await setup([f.releaseBrief()]);
    await render(wrap(<BriefScreen id="b-release" />));
    await settle();
    expect(screen.getByTestId('release-range-0')).toHaveTextContent('push main 1111111..2222222');
    await fireEvent.press(screen.getByTestId('brief-review-b-release'));
    await fireEvent(screen.getByTestId('brief-confirm-b-release'), 'longPress');
    await settle(100);
    expect(lastAnswer(daemon, sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-release', answer: { action: 'push' } });
  });

  it('offers "Always allow" in the sheet only with terminal input', async () => {
    const without = await setup([f.permissionBrief()]);
    const first = await render(without.wrap(<BriefScreen id="b-perm" />));
    await settle();
    expect(screen.queryByTestId('brief-option-b-perm-always')).toBeNull();
    expect(screen.getByTestId('brief-always-withheld-b-perm')).toBeTruthy();
    await first.unmount();
    const withInput = await setup([f.permissionBrief()], { terminal: true });
    await render(withInput.wrap(<BriefScreen id="b-perm" />));
    await settle();
    await fireEvent.press(screen.getByTestId('brief-option-b-perm-always'));
    await settle(100);
    expect(lastAnswer(withInput.daemon, withInput.sync).command).toEqual({ kind: 'brief-answer', brief_id: 'b-perm', answer: { choice: 'always' } });
  });

  it('keeps a brief that left readable, with why it left', async () => {
    const { daemon, wrap } = await setup([f.textBrief()]);
    const view = await render(wrap(<BriefScreen id="b-text" />));
    await settle();
    daemon.closeBrief('b-text', 'brief-withdrawn');
    await settle(100);
    await view.rerender(wrap(<BriefScreen id="b-text" />));
    expect(screen.getByTestId('brief-closed')).toHaveTextContent(/Withdrawn/);
    expect(screen.queryByTestId('brief-send-b-text')).toBeNull();
  });
});
