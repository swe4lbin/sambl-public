// Attachments on screen against the fake daemon, with the pickers mocked: the composer's paperclip,
// thumbnails with remove, the size cap's notice, Send with only a file and the image in the sent
// bubble; the terminal's paperclip putting the pane upload's path in the input line; and the
// "Allow terminal input" path in every hint.
import { act, fireEvent, renderRouter, screen } from 'expo-router/testing-library';
import { Text } from 'react-native';

import { Thread } from '@/chat/Thread';
import { ALLOW_TERMINAL_INPUT_PATH } from '@/components/terminal-input';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import { TerminalScreen } from '@/terminal/TerminalScreen';
import { memoryKv } from '@/test-utils';
import { SHEET_GONE_MS } from './AttachParts';
import { ATTACHED_HEADER, type PickedFile } from './model';
import { pickFiles } from './pick';

const picks: PickedFile[][] = [];
jest.mock('./pick', () => ({ pickFiles: jest.fn(async () => picks.shift() ?? []) }));

jest.useFakeTimers();
const advance = (ms: number) => act(() => jest.advanceTimersByTimeAsync(ms));
const photo = (name: string, size = 800_000): PickedFile => ({ uri: `file:///cache/${name}`, name, mime: 'image/jpeg', size });

function engine(daemon: FakeDaemon) {
  let n = 0;
  return new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch, upload: daemon.upload, newId: () => `r${++n}` });
}

describe('the composer', () => {
  it('attaches a photo, refuses one over the cap, removes one and sends the rest with the message', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.attachmentMaxMb = 5;
    // The orchestrator is asleep: no agent, no pane.
    daemon.conversations = [{ run_id: 'run-1', title: 'Billing export', kind: 'plan', workspace_id: 'w', recipient: 'orchestrator' }];
    const sync = engine(daemon);
    await renderRouter({ index: () => <Thread sync={sync} homeName="Windows PC" runId="run-1" /> }, { initialUrl: '/' });
    await act(() => sync.start());
    await advance(200);

    picks.push([photo('cart.jpg'), photo('huge.jpg', 9 * 1024 * 1024), photo('extra.jpg')]);
    await fireEvent.press(screen.getByTestId('composer-attach'));
    await fireEvent.press(screen.getByTestId('composer-attach-sheet-library'));
    // The picker opens once the sheet has gone (sheet.test.tsx).
    await advance(SHEET_GONE_MS + 10);
    expect(screen.getByTestId('composer-pending-cart.jpg')).toBeTruthy();
    expect(screen.queryByTestId('composer-pending-huge.jpg')).toBeNull();
    expect(screen.getByTestId('composer-attach-notice').props.children).toBe('huge.jpg is too big to attach: 9 MB, the computer takes up to 5 MB.');
    await fireEvent.press(screen.getByTestId('composer-pending-remove-extra.jpg'));
    expect(screen.queryByTestId('composer-pending-extra.jpg')).toBeNull();

    // A file alone is enough to send.
    await fireEvent.press(screen.getByTestId('composer-send'));
    await advance(200);
    expect(screen.queryByTestId('composer-pending-cart.jpg')).toBeNull();
    expect(daemon.uploads.map((u) => u.name)).toEqual(['cart.jpg']);
    const sent = daemon.commands.find((c) => c.kind === 'message-send');
    expect(sent).toMatchObject({ to: 'orchestrator', subject: 'cart.jpg', body: `${ATTACHED_HEADER}\nC:\\Sambl\\chat-files\\run-1\\cart.jpg` });
    const [item] = sync.getState().outbox;
    expect(screen.getByTestId(`chat-files-${item!.clientId}-image-cart.jpg`).props.source).toEqual({ uri: 'file:///cache/cart.jpg' });
    sync.stop();
  });

  it('says why a pick failed instead of doing nothing', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.conversations = [{ run_id: 'run-1', title: 'Billing export', kind: 'plan', workspace_id: 'w', recipient: 'orchestrator' }];
    const sync = engine(daemon);
    await renderRouter({ index: () => <Thread sync={sync} homeName="Windows PC" runId="run-1" /> }, { initialUrl: '/' });
    await act(() => sync.start());
    await advance(200);
    jest.mocked(pickFiles).mockRejectedValueOnce(new Error('Sambl may not use the camera. Allow it in the iPhone Settings > Sambl > Camera.'));
    await fireEvent.press(screen.getByTestId('composer-attach'));
    await fireEvent.press(screen.getByTestId('composer-attach-sheet-camera'));
    await advance(SHEET_GONE_MS + 10);
    expect(jest.mocked(pickFiles)).toHaveBeenLastCalledWith('camera', 10);
    expect(screen.getByTestId('composer-attach-notice').props.children).toBe('Sambl may not use the camera. Allow it in the iPhone Settings > Sambl > Camera.');
    sync.stop();
  });

  it('says where "Allow terminal input" is for a / line', async () => {
    const daemon = new FakeDaemon('pc');
    daemon.conversations = [{ run_id: 'run-1', title: 'Billing export', kind: 'plan', workspace_id: 'w', recipient: 'orchestrator' }];
    const sync = engine(daemon);
    await renderRouter({ index: () => <Thread sync={sync} homeName="Windows PC" runId="run-1" />, 'pane/[id]': () => <Text>pane</Text> }, { initialUrl: '/' });
    await act(() => sync.start());
    await advance(200);
    await fireEvent.changeText(screen.getByTestId('composer-input'), '/compact');
    expect(JSON.stringify(screen.getByTestId('composer-terminal-note').props.children)).toContain(ALLOW_TERMINAL_INPUT_PATH);
    sync.stop();
  });
});

describe('the terminal input', () => {
  async function terminal(allow: boolean) {
    const daemon = new FakeDaemon('pc');
    daemon.allowTerminalInput = allow;
    daemon.agents = [{ agent_id: 'agent-1', pane_id: 'pane-1', run_id: 'run-1', run_title: 'Billing export', role: 'orchestrator', title: 'Orchestrator', cols: 100, rows: 30 }];
    daemon.output('agent-1', 'ready\r\n');
    const sync = engine(daemon);
    await act(() => sync.start());
    await advance(200);
    await renderRouter({ index: () => <TerminalScreen sync={sync} paneId="pane-1" /> }, { initialUrl: '/' });
    await advance(200);
    return { daemon, sync };
  }

  it('uploads into the pane and puts the quoted path in the line', async () => {
    const { daemon, sync } = await terminal(true);
    await fireEvent.changeText(screen.getByTestId('terminal-input'), 'look at');
    picks.push([photo('my shot.jpg')]);
    await fireEvent.press(screen.getByTestId('terminal-attach'));
    await fireEvent.press(screen.getByTestId('terminal-attach-sheet-files'));
    await advance(SHEET_GONE_MS + 50);
    expect(daemon.uploads).toEqual([expect.objectContaining({ url: 'https://pc.example.ts.net/panes/pane-1/attachments', name: 'my shot.jpg', saved: true })]);
    expect(screen.getByTestId('terminal-input').props.value).toBe('look at "C:\\work\\sambl-scratch\\pane-1\\attachments\\my shot.jpg"');
    sync.stop();
  });

  it('is read only without terminal input and says where to allow it', async () => {
    const { sync } = await terminal(false);
    expect(JSON.stringify(screen.getByTestId('terminal-readonly').props.children)).toContain(ALLOW_TERMINAL_INPUT_PATH);
    expect(screen.queryByTestId('terminal-attach')).toBeNull();
    sync.stop();
  });
});
