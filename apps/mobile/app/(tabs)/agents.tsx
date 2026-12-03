// Agents: a search field and the terminals opened last, then every live agent grouped by plan with
// its state and terminal; the Checks segment lists running and queued checks, then recent results
// (app-design, "Agents list", "Checks").
import { useFocusEffect, useRouter } from 'expo-router';
import { useCallback, useMemo, useState } from 'react';
import { View } from 'react-native';

import { useHomeChats } from '@/chat/hooks';
import { Chip, ChipRow } from '@/components/Chip';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { TabScreen } from '@/components/TabScreen';
import { useHomes } from '@/homes';
import { AgentSwipeRow, TerminalInputNote } from '@/plans/AgentActions';
import { useWatchViewEverywhere } from '@/plans/hooks';
import { agentCount, agentGroups, checkHref, checkSections, failedChecks, paneHref, searchAgents } from '@/plans/model';
import { CheckListRow } from '@/plans/rows';
import { useSyncManager, useTicker } from '@/sync/react';
import { CHECKS_PATH, checkList } from '@/sync/select';
import { liveRecent, useRecentTerminals } from '@/terminal/recent';
import { RecentTerminalsRow, SearchField } from '@/terminal/RecentRow';

export default function AgentsScreen() {
  const router = useRouter();
  const { homes } = useHomes();
  const states = useHomeChats();
  const [segment, setSegment] = useState<'agents' | 'checks'>('agents');
  const [filter, setFilter] = useState<string>('all');
  const [query, setQuery] = useState('');
  useWatchViewEverywhere(CHECKS_PATH);
  // Wake, Sleep and Kill need terminal input, which may have been allowed on the computer meanwhile.
  const manager = useSyncManager();
  useFocusEffect(
    useCallback(() => {
      for (const sync of manager?.all() ?? []) void sync.refreshWhoami();
    }, [manager]),
  );
  // Activity times and check durations move on.
  const now = useTicker(true, segment === 'checks' ? 5_000 : 60_000);
  const all = useMemo(() => agentGroups(states, filter, now), [states, filter, now]);
  const groups = useMemo(() => searchAgents(all, query), [all, query]);
  const recentPanes = useRecentTerminals();
  const recent = useMemo(
    () => liveRecent(recentPanes, new Map(states.filter((h) => filter === 'all' || filter === h.homeId).map((h) => [h.homeId, { homeName: h.homeName, agents: h.state.data.reads.agents.data?.agents ?? [] }]))),
    [recentPanes, states, filter],
  );
  const checkHomes = useMemo(() => states.map((h) => ({ homeId: h.homeId, homeName: h.homeName, checks: checkList(h.state)?.checks ?? [] })), [states]);
  const sections = useMemo(() => checkSections(checkHomes, filter, now), [checkHomes, filter, now]);
  const failed = failedChecks(sections);
  const missing = states.filter((h) => h.state.data.views?.[CHECKS_PATH]?.missing).map((h) => h.homeName);
  return (
    <TabScreen
      title="Agents"
      testID="screen-agents"
      chips={
        <View>
          <ChipRow>
            <Chip label="Agents" count={agentCount(all) || undefined} selected={segment === 'agents'} onPress={() => setSegment('agents')} testID="agents-agents" />
            <Chip label="Checks" count={failed || undefined} tone={failed ? 'bad' : undefined} selected={segment === 'checks'} onPress={() => setSegment('checks')} testID="agents-checks" />
          </ChipRow>
          {homes.length > 1 ? (
            <ChipRow>
              <Chip label="All" selected={filter === 'all'} onPress={() => setFilter('all')} testID="agents-all" />
              {homes.map((h) => <Chip key={h.id} label={h.name} selected={filter === h.id} onPress={() => setFilter(h.id)} />)}
            </ChipRow>
          ) : null}
        </View>
      }
    >
      {segment === 'agents' ? (
        <View>
          <SearchField value={query} onChange={setQuery} placeholder="Search plan, step, agent or home" testID="agents-search" />
          <TerminalInputNote homes={states} />
          {query ? null : <RecentTerminalsRow items={recent} onOpen={(r) => router.push(paneHref(r.homeId, r.paneId))} />}
        </View>
      ) : null}
      {segment === 'agents' ? (
        groups.length ? (
          <View testID="agent-list">
            {groups.map((g) => (
              <View key={g.key}>
                <SectionHead>{g.title}</SectionHead>
                {g.rows.map((row) => <AgentSwipeRow key={row.key} row={row} onTerminal={() => router.push(paneHref(row.homeId, row.paneId))} />)}
              </View>
            ))}
          </View>
        ) : query.trim() && all.length ? (
          <EmptyState testID="agents-no-match" title="No agent matches" detail="Search looks in plan and step titles, the agent's kind and CLI, and the home." />
        ) : (
          <EmptyState testID="empty-agents" title="No live agents" detail="Every live agent, grouped by plan, with its terminal." />
        )
      ) : sections.length ? (
        <View testID="check-list">
          {sections.map((s) => (
            <View key={s.key}>
              <SectionHead>{s.title}</SectionHead>
              {s.rows.map((row) => <CheckListRow key={row.key} row={row} onPress={() => router.push(checkHref(row.homeId, row.check.id))} />)}
            </View>
          ))}
        </View>
      ) : (
        <EmptyState
          testID="empty-checks"
          title="No checks"
          detail={missing.length ? `Update Sambl on ${missing.join(' and ')} to see its checks here.` : 'Running and queued checks, then recent results.'}
        />
      )}
    </TabScreen>
  );
}
