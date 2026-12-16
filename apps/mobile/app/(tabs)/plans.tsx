// Plans: every home's Coordinators on top, then its plans by workspace, each workspace folding away
// under its head (kept on the phone) (app-design, "Plans"). Swipe a plan row right for its chat, left
// to pause or resume it (with terminal input). New plan opens the sheet. Above them, each home's
// Claude usage meter, whose tap opens who spent it.
import { useRouter } from 'expo-router';
import { useMemo, useState } from 'react';
import { Pressable } from 'react-native';

import { useHomeChats } from '@/chat/hooks';
import { Chip, ChipRow } from '@/components/Chip';
import { EmptyState } from '@/components/EmptyState';
import { Text } from '@/components/Text';
import { color, space } from '@/theme/tokens';
import { TabScreen } from '@/components/TabScreen';
import { useHomes } from '@/homes';
import { coordinatorRows } from '@/plans/coordinators';
import { useCollapsedSections } from '@/plans/hooks';
import { planSections } from '@/plans/model';
import { PlanList } from '@/plans/PlanList';
import { useTicker } from '@/sync/react';
import { UsageMeters } from '@/usage/UsageMeter';

export default function PlansScreen() {
  const router = useRouter();
  const { homes, activeId } = useHomes();
  const states = useHomeChats();
  const [filter, setFilter] = useState<string>('all');
  // "Now: … · 12m" moves on each minute.
  const now = useTicker(true, 60_000);
  const sections = useMemo(() => planSections(states, filter, now), [states, filter, now]);
  const coordinators = useMemo(() => coordinatorRows(states, filter), [states, filter]);
  const [collapsed, toggle] = useCollapsedSections();
  return (
    <TabScreen
      title="Plans"
      testID="screen-plans"
      action={
        homes.length ? (
          <Pressable
            testID="plans-new"
            accessibilityRole="button"
            accessibilityLabel="New plan"
            hitSlop={8}
            style={{ paddingTop: space.s }}
            onPress={() => router.push({ pathname: '/new-plan', params: filter !== 'all' ? { home: filter } : activeId ? { home: activeId } : {} })}
          >
            <Text tone={color.text2}>+ New plan</Text>
          </Pressable>
        ) : null
      }
      chips={
        <ChipRow>
          <Chip label="All" selected={filter === 'all'} onPress={() => setFilter('all')} testID="plans-all" />
          {homes.length > 1 ? homes.map((h) => <Chip key={h.id} label={h.name} selected={filter === h.id} onPress={() => setFilter(h.id)} testID={`plans-home-${h.name}`} />) : null}
        </ChipRow>
      }
    >
      <UsageMeters homes={states} filter={filter} now={now} />
      {sections.length || coordinators.length ? (
        <PlanList coordinators={coordinators} sections={sections} collapsed={collapsed} onToggle={toggle} />
      ) : (
        <EmptyState testID="empty-plans" title="No plans here yet" detail="Plans with their steps, agents and checks show here." />
      )}
    </TabScreen>
  );
}
