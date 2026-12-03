// A burst of stream events re-renders only the rows it touched, after one coalesced read.
import { act, render, screen } from '@testing-library/react-native';
import { Profiler } from 'react';

import { BriefList } from '@/components/SyncedLists';
import { memoryKv } from '@/test-utils';
import { brief, FakeDaemon } from './fake-daemon';
import { HomeSync } from './home-sync';

const mockRenders = new Map<string, number>();
jest.mock('@/components/ListRow', () => {
  const { Text } = jest.requireActual('react-native');
  return {
    ListRow: ({ testID, title }: { testID: string; title: string }) => {
      mockRenders.set(testID, (mockRenders.get(testID) ?? 0) + 1);
      return <Text testID={testID}>{title}</Text>;
    },
  };
});

jest.useFakeTimers();
const settle = async (ms = 0) => {
  for (let i = 0; i < 5; i += 1) await act(() => jest.advanceTimersByTimeAsync(i === 0 ? ms : 0));
};

it('renders one row for a burst of 200 events that touch one brief', async () => {
  const daemon = new FakeDaemon();
  daemon.briefs = Array.from({ length: 50 }, (_, i) => brief(`b${i}`, `Brief ${i}`));
  const sync = new HomeSync({ homeId: 'home', baseUrl: 'https://home.example.ts.net', token: async () => 'token-home', kv: memoryKv(), transport: daemon.transport, fetch: daemon.fetch });
  await sync.start();
  await settle();
  expect(sync.getState().status).toBe('live');

  let commits = 0;
  await render(
    <Profiler id="inbox" onRender={() => void (commits += 1)}>
      <BriefList sync={sync} />
    </Profiler>,
  );
  expect(mockRenders.size).toBe(50);
  mockRenders.clear();
  commits = 0;
  daemon.reads = [];

  // 200 events in one burst: b7 changes; everything else is noise in other scopes or a no-op on the inbox.
  const stream = daemon.stream!;
  daemon.briefs = daemon.briefs.map((b) => (b.id === 'b7' ? { ...b, title: 'Brief 7, edited' } : b));
  let frames = '';
  for (let i = 0; i < 200; i += 1) {
    daemon.head += 1;
    const scope = i % 4 === 0 ? 'inbox' : i % 4 === 1 ? 'agents' : i % 4 === 2 ? 'plans' : 'other';
    frames += daemon.frame({ seq: daemon.head, kind: `${scope}-event`, scope, id: scope === 'inbox' ? 'b7' : null });
  }
  stream.channel.push(frames);
  await settle(100);

  expect(screen.getByTestId('brief-row-b7').props.children).toBe('Brief 7, edited');
  // One read per touched list, not one per event.
  expect(daemon.count('inbox')).toBe(1);
  expect(daemon.count('plans')).toBe(1);
  expect(daemon.count('agents')).toBe(1);
  // Only b7's row rendered again; the list itself did not (its ids did not change).
  expect([...mockRenders.entries()]).toEqual([['brief-row-b7', 1]]);
  expect(commits).toBe(1);

  // A new brief at the top renders the list and that row, not the 50 below it.
  mockRenders.clear();
  daemon.addBrief(brief('b-new', 'New'));
  await settle(100);
  expect([...mockRenders.entries()]).toEqual([['brief-row-b-new', 1]]);
  await sync.stop();
});
