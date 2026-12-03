import type { ViewMode } from './store';

/**
 * tileClass keeps visual focus independent of grid geometry so selecting a
 * terminal never moves it onto a different row.
 */
export function tileClass(_view: ViewMode, paneId: string, focusedId: string | null): string {
  return 'tile' + (paneId === focusedId ? ' focus' : '');
}
