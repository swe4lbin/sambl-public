import { afterEach, describe, expect, it, vi } from 'vitest';
import { CmdTimeoutError, postCmd } from './daemon';

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

describe('postCmd', () => {
  it('gives up on a stalled daemon with a retryable error', async () => {
    vi.useFakeTimers();
    let aborted = false;
    vi.stubGlobal('fetch', vi.fn((_url: string, init: RequestInit) => new Promise(() => {
      init.signal?.addEventListener('abort', () => { aborted = true; });
    })));
    const answer = postCmd('http://daemon.test', { kind: 'brief-answer', brief_id: 'brief-1', answer: { choice: 'a' } });
    const caught = answer.catch((error: unknown) => error);
    await vi.advanceTimersByTimeAsync(15_000);
    const error = await caught;
    expect(error).toBeInstanceOf(CmdTimeoutError);
    expect((error as CmdTimeoutError).retryable).toBe(true);
    expect((error as Error).message).toContain('try again');
    expect(aborted).toBe(true);
  });

  it('waits as long as it takes for commands that may run for minutes', async () => {
    vi.useFakeTimers();
    let answer: (value: Response) => void = () => {};
    vi.stubGlobal('fetch', vi.fn(() => new Promise<Response>((resolve) => { answer = resolve; })));
    const land = postCmd('http://daemon.test', { kind: 'run-land', run_id: 'run-1', expect: ['x'] });
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    answer(new Response(JSON.stringify({ jsonrpc: '2.0', id: 1, result: { ok: true } })));
    await expect(land).resolves.toMatchObject({ result: { ok: true } });
  });
});
