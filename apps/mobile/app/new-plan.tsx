// New plan: /new-plan?home=<home id>, a sheet over the tabs (src/plans/NewPlanScreen.tsx). Once
// made it opens the plan, and for a started plan its orchestrator's chat on top.
import { useLocalSearchParams, useRouter } from 'expo-router';

import { chatHref } from '@/chat/ConversationList';
import { useHomes } from '@/homes';
import { planHref } from '@/plans/model';
import { NewPlanView } from '@/plans/NewPlanScreen';

export default function NewPlanRoute() {
  const router = useRouter();
  const params = useLocalSearchParams<{ home?: string }>();
  const { homes, activeId } = useHomes();
  return (
    <NewPlanView
      homes={homes}
      initialHomeId={params.home ?? activeId ?? null}
      onCreated={({ homeId, runId, kind, started }) => {
        if (kind === 'session') {
          router.replace(chatHref(homeId, runId));
          return;
        }
        router.replace(planHref(homeId, runId));
        if (started) router.push(chatHref(homeId, runId));
      }}
    />
  );
}
