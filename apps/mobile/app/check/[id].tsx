// A check: /check/<check id>?home=<home id>&run=<run> (deep link `sambl://<home>/check/<check id>`).
import { CheckScreen } from '@/plans/CheckScreen';

export default function CheckRoute() {
  return <CheckScreen />;
}
