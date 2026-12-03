import { describe, expect, test } from 'vitest';
import { limiter } from './limit';

describe('limiter', () => {
  test('runs at most max tasks at once, the rest in arrival order', async () => {
    const limit = limiter(2);
    const started: number[] = [];
    const releases: Array<() => void> = [];
    const results = [0, 1, 2, 3].map((n) => limit.run(() => new Promise<number>((resolve) => {
      started.push(n);
      releases.push(() => resolve(n));
    })));
    await Promise.resolve();
    await Promise.resolve();
    expect(started).toEqual([0, 1]);
    expect(limit.queued).toBe(2);
    releases[0]!();
    await results[0];
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(started).toEqual([0, 1, 2]);
    releases[1]!();
    releases[2]!();
    await new Promise((resolve) => setTimeout(resolve, 0));
    releases[3]!();
    expect(await Promise.all(results)).toEqual([0, 1, 2, 3]);
    expect(limit.active).toBe(0);
  });

  test('a failing or throwing task frees its slot', async () => {
    const limit = limiter(1);
    await expect(limit.run(() => Promise.reject(new Error('tail failed')))).rejects.toThrow('tail failed');
    await expect(limit.run(() => { throw new Error('sync'); })).rejects.toThrow('sync');
    expect(await limit.run(async () => 'next')).toBe('next');
    expect(limit.active).toBe(0);
  });
});
