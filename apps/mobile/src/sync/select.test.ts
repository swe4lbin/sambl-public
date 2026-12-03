// Structural sharing and the connection line.
import { connectionLine } from './select';
import { share } from './share';
import { emptyData } from './types';

describe('share', () => {
  it('keeps unchanged rows, matched by id, and the whole value when nothing changed', () => {
    const prev = { cursor: 1, briefs: [{ id: 'a', title: 'A' }, { id: 'b', title: 'B' }] };
    const same = share(prev, JSON.parse(JSON.stringify(prev)) as typeof prev);
    expect(same).toBe(prev);

    const next = share(prev, { cursor: 2, briefs: [{ id: 'new', title: 'N' }, { id: 'a', title: 'A' }, { id: 'b', title: 'B, edited' }] });
    expect(next).not.toBe(prev);
    expect(next.briefs[1]).toBe(prev.briefs[0]);
    expect(next.briefs[2]).not.toBe(prev.briefs[1]);
    expect(next.briefs[2]).toEqual({ id: 'b', title: 'B, edited' });
  });

  it('matches chat lines by their message id', () => {
    const line = (id: string, delivery: string) => ({ side: 'user', delivery, message: { id, body: id } });
    const prev = { lines: [line('m1', 'sent'), line('m2', 'sent')] };
    const next = share(prev, { lines: [line('m1', 'sent'), line('m2', 'delivered'), line('m3', 'sent')] });
    expect(next.lines[0]).toBe(prev.lines[0]);
    expect(next.lines[1]).not.toBe(prev.lines[1]);
  });
});

describe('connectionLine', () => {
  const at = new Date(2026, 10, 30, 14, 2).getTime();
  const state = (status: Parameters<typeof connectionLine>[0]['status'], since: number, extra = {}) => ({
    status,
    since,
    retryAt: null,
    error: null,
    data: { ...emptyData(), liveAt: at },
    ...extra,
  });

  it('says nothing while live or for a blip under 2 s', () => {
    expect(connectionLine(state('live', at), 'Windows PC', at + 60_000)).toBeNull();
    expect(connectionLine(state('reconnecting', at), 'Windows PC', at + 1_900)).toBeNull();
    expect(connectionLine(state('paused', at), 'Windows PC', at + 60_000)).toBeNull();
  });

  it('then says what is wrong and how old the data is', () => {
    expect(connectionLine(state('reconnecting', at, { retryAt: at + 6_000 }), 'Windows PC', at + 2_000)).toMatchObject({
      testID: 'banner-reconnecting',
      text: 'Reconnecting to Windows PC… (4 s)',
      detail: 'Showing what Sambl had at 14:02.',
    });
    expect(connectionLine(state('offline', at), 'Windows PC', at)).toMatchObject({ text: "You're offline. Showing what Sambl had at 14:02.", retry: false });
    expect(connectionLine(state('unreachable', at), 'Mac mini', at + 40_000)).toMatchObject({ text: "Mac mini isn't answering since 14:02", retry: true });
    expect(connectionLine(state('protocol', at, { error: 'protocol 3' }), 'Mac mini', at)).toMatchObject({ text: 'Update Sambl on Mac mini', detail: 'protocol 3' });
  });

  it('says "Back online" for 1 s after a line was shown', () => {
    expect(connectionLine(state('live', at), 'PC', at + 500, true)).toMatchObject({ testID: 'banner-back-online' });
    expect(connectionLine(state('live', at), 'PC', at + 1_500, true)).toBeNull();
    expect(connectionLine(state('live', at), 'PC', at + 500, false)).toBeNull();
  });
});
