import { createContext, useContext } from 'react';

/**
 * The Plan view's brief reading sheet, for the cards in its plan panel: a
 * card's Open (or Enter on the focused card) opens its brief in the sheet.
 * Outside the Plan view there is none, and cards show no Open.
 */
export interface BriefSheetApi {
  open: (briefId: string) => void;
}

export const BriefSheetContext = createContext<BriefSheetApi | null>(null);

export function useBriefSheet(): BriefSheetApi | null {
  return useContext(BriefSheetContext);
}
