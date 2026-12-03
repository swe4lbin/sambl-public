import { describe, expect, test } from 'vitest';
import { tileClass } from './layout';

describe('tileClass', () => {
  test('focus never changes pane geometry', () => {
    expect(tileClass('work', 'p1', 'p1')).toBe('tile focus');
    expect(tileClass('orch', 'p1', 'p1')).toBe('tile focus');
  });

  test('unfocused tiles keep the base class', () => {
    expect(tileClass('work', 'p2', 'p1')).toBe('tile');
  });
});
