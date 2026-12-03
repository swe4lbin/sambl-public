// The Coordinator shortcut in every tab's header: hidden without a Coordinator, straight to its chat
// with one, to the chooser with several (workspaces or homes); its badge sums unread replies and
// needs-you. The chooser opens the picked Coordinator's chat in its place.
import { fireEvent, render, screen } from '@testing-library/react-native';
import type { ReactElement } from 'react';

import CoordinatorsScreen from '../../app/coordinators';
import { chatHref } from '@/chat/ConversationList';
import type { HomeChat } from '@/chat/model';
import type { SyncManager } from '@/sync/manager';
import { SyncContext } from '@/sync/react';
import { emptyData, type SyncState } from '@/sync/types';
import type { AppConversation } from '@/wire/app';
import { CoordinatorButton } from './CoordinatorButton';
import { coordinatorBadge, coordinatorRows, coordinatorTarget } from './coordinators';
import { T0 } from './fixtures';

const mockRouter = { push: jest.fn(), replace: jest.fn(), back: jest.fn() };
jest.mock('expo-router', () => ({ useRouter: () => mockRouter }));

const reply = (run_id: string) => ({ side: 'agent', message: { id: `m-${run_id}`, run_id, from: 'role:coordinator', to: 'user', body: 'Two plans wait for you.', created_at: String(T0) } });
const coordinator = (run_id: string, workspace: string, extra: Partial<AppConversation> = {}) =>
  ({ run_id, title: 'Coordinator', kind: 'role', recipient: 'role:coordinator', workspace_id: `root:c:/work/${workspace}`, workspace_name: workspace, last: reply(run_id), ...extra }) as AppConversation;
const plan = (run_id: string) => ({ run_id, title: 'Billing export', kind: 'plan', recipient: 'orchestrator', workspace_id: 'root:c:/work/acme-web' }) as AppConversation;

function home(homeId: string, conversations: AppConversation[], seen: Record<string, number> = {}): HomeChat {
  const data = emptyData();
  data.reads.conversations = { data: { cursor: 1, conversations }, cursor: 1, etag: null, at: 1 };
  data.seen = seen;
  return { homeId, homeName: homeId, state: { homeId, data, outbox: [], older: {} } as unknown as SyncState };
}

function managerOf(homes: HomeChat[]): SyncManager {
  const syncs = homes.map((h) => ({ getState: () => h.state, subscribe: () => () => {} }));
  return { subscribe: () => () => {}, getVersion: () => 1, get: (id: string) => syncs.find((s) => s.getState().homeId === id), all: () => syncs } as unknown as SyncManager;
}

async function mount(homes: HomeChat[], ui: ReactElement) {
  return render(<SyncContext.Provider value={managerOf(homes)}>{ui}</SyncContext.Provider>);
}

// acme-web's reply is unseen; web-shop has a brief for the user.
const web = coordinator('role-web', 'acme-web');
const shop = coordinator('role-shop', 'web-shop', { needs_you: 1 });
const SEEN = { 'role-web|role:coordinator': T0 - 1, 'role-shop|role:coordinator': T0 };

beforeEach(() => jest.clearAllMocks());

describe('the shortcut target', () => {
  it('is nothing without a Coordinator, the chat with one, and the chooser with several (workspaces or homes)', () => {
    expect(coordinatorTarget(coordinatorRows([home('pc', [plan('run-a')])], 'all'))).toEqual({ kind: 'none' });
    expect(coordinatorTarget(coordinatorRows([home('pc', [plan('run-a'), web])], 'all'))).toEqual({ kind: 'chat', homeId: 'pc', runId: 'role-web' });
    expect(coordinatorTarget(coordinatorRows([home('pc', [web, shop])], 'all'))).toEqual({ kind: 'choose' });
    expect(coordinatorTarget(coordinatorRows([home('pc', [web]), home('mac', [coordinator('role-docs', 'docs')])], 'all'))).toEqual({ kind: 'choose' });
  });

  it('sums the unread replies and the needs-you briefs of every Coordinator', () => {
    expect(coordinatorBadge(coordinatorRows([home('pc', [web, shop, plan('run-a')], SEEN)], 'all'))).toEqual({ unread: 1, needsYou: 1 });
    expect(coordinatorBadge([])).toEqual({ unread: 0, needsYou: 0 });
  });
});

describe('the header button', () => {
  it('is hidden while no home lists a Coordinator', async () => {
    await mount([home('pc', [plan('run-a')])], <CoordinatorButton />);
    expect(screen.queryByTestId('coordinator-shortcut')).toBeNull();
  });

  it('opens the only Coordinator\'s chat in one tap, with its unread count', async () => {
    await mount([home('pc', [plan('run-a'), web], SEEN)], <CoordinatorButton />);
    expect(screen.getByTestId('coordinator-shortcut-unread')).toHaveTextContent('1');
    expect(screen.getByTestId('coordinator-shortcut').props.accessibilityLabel).toBe('Coordinator chat. 1 unread.');
    await fireEvent.press(screen.getByTestId('coordinator-shortcut'));
    expect(mockRouter.push).toHaveBeenCalledWith(chatHref('pc', 'role-web'));
  });

  it('opens the chooser with several, the amber dot when one needs the user', async () => {
    await mount([home('pc', [web, shop], SEEN)], <CoordinatorButton />);
    expect(screen.getByTestId('coordinator-shortcut-needs')).toBeTruthy();
    expect(screen.queryByTestId('coordinator-shortcut-unread')).toBeNull();
    await fireEvent.press(screen.getByTestId('coordinator-shortcut'));
    expect(mockRouter.push).toHaveBeenCalledWith('/coordinators');
  });
});

describe('the chooser', () => {
  it('lists every home\'s Coordinators and opens the picked one\'s chat in its place', async () => {
    await mount([home('pc', [web, shop, plan('run-a')]), home('mac', [coordinator('role-docs', 'docs')])], <CoordinatorsScreen />);
    const rows = screen.queryAllByTestId(/^coordinator-row-[a-z-]+$/).map((r) => String(r.props.testID).replace('coordinator-row-', '')).filter((id) => !id.endsWith('-line'));
    expect(rows).toEqual(['role-web', 'role-shop', 'role-docs']);
    await fireEvent.press(screen.getByTestId('coordinator-row-role-docs'));
    expect(mockRouter.replace).toHaveBeenCalledWith(chatHref('mac', 'role-docs'));
  });

  it('says so when there is none', async () => {
    await mount([home('pc', [plan('run-a')])], <CoordinatorsScreen />);
    expect(screen.getByTestId('empty-coordinators')).toBeTruthy();
  });
});
