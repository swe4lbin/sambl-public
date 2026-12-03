import { createContext } from 'react';

/** How a step's row opens the step big: the Plan view's step view (StepView). Absent outside the Plan view. */
export interface StepViewApi {
  open: (stageId: string) => void;
}

export const StepViewContext = createContext<StepViewApi | null>(null);
