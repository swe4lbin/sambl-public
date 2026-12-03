// A plan: /plan/<run>?home=<home id> (deep link `sambl://<home>/plan/<run>`): its steps, briefs,
// checks and agents, Land through its land brief, and its orchestrator's chat one tap away.
import { PlanScreen } from '@/plans/PlanScreen';

export default function PlanRoute() {
  return <PlanScreen />;
}
