/*
 * The Plans tab's list (app-design, "Plans"): the Coordinators on top, then
 * each workspace's plans under a head that folds them away. Plan rows swipe
 * right for their chat and left to pause or resume; Coordinator rows open
 * their chat on a tap, swipe right for the terminal and left to wake or
 * sleep, and show Wake while asleep (terminal-level, as on the Agents tab).
 */
import { useRouter } from 'expo-router';
import { memo, useCallback, useMemo } from 'react';
import { View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';
import { Button } from '@/components/Button';
import { SectionHead } from '@/components/ListRow';
import { SwipeRow } from '@/components/SwipeRow';
import { useHomeSync, useSyncSelector } from '@/sync/react';
import { terminalAllowed } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { sectionSummary } from './collapse';
import type { CoordinatorRow } from './coordinators';
import { useActions } from './hooks';
import { allowed, cannotResume, paneHref, planHref, setPaused, sleepPane, wakePane, type PlanRow, type PlanSection } from './model';
import { CoordinatorListRow, PlanListRow, RowActions, WorkspaceHead } from './rows';

const selectLive = (s: SyncState) => s.status === 'live';

/** A plan row with swipes: right opens its orchestrator's chat; left pauses or resumes it (terminal input only). */
function PlanSwipeRow({ row, onPress }: { row: PlanRow; onPress: (row: PlanRow) => void }) {
  const router = useRouter();
  const sync = useHomeSync(row.homeId);
  const actions = useActions(sync);
  const can = allowed(useSyncSelector(sync, terminalAllowed), useSyncSelector(sync, selectLive));
  const left = can.pause ? { label: row.paused ? 'Resume' : 'Pause', run: () => void actions.run('pause', setPaused(row.runId, !row.paused)) } : null;
  return (
    <SwipeRow left={left} right={{ label: 'Chat', run: () => router.push(chatHref(row.homeId, row.runId)) }} testID={`plan-swipe-${row.runId}`}>
      <PlanListRow row={row} onPress={onPress} />
    </SwipeRow>
  );
}

/** A Coordinator row with its pane's actions where this device may type into terminals. */
const CoordinatorSwipeRow = memo(function CoordinatorSwipeRow({ row }: { row: CoordinatorRow }) {
  const router = useRouter();
  const sync = useHomeSync(row.homeId);
  const actions = useActions(sync);
  const can = allowed(useSyncSelector(sync, terminalAllowed), useSyncSelector(sync, selectLive));
  const open = useCallback((r: CoordinatorRow) => router.push(chatHref(r.homeId, r.runId)), [router]);
  const terminal = useCallback((r: CoordinatorRow) => r.paneId && router.push(paneHref(r.homeId, r.paneId)), [router]);
  const pane = row.paneId;
  const key = row.sleeping ? 'wake' : 'sleep';
  const left = can.panes && pane ? { label: row.sleeping ? 'Wake' : 'Sleep', run: () => void actions.run(key, row.sleeping ? wakePane(pane) : sleepPane(pane)) } : null;
  const wake =
    can.panes && pane && row.sleeping ? (
      <RowActions testID={`coordinator-actions-${row.runId}`} error={actions.errors.wake}>
        <Button label="Wake" busy={actions.busy === 'wake'} onPress={() => void actions.run('wake', wakePane(pane))} testID={`coordinator-wake-${row.runId}`} />
        {cannotResume(actions.errors.wake) ? (
          <Button label="New conversation" busy={actions.busy === 'wake'} onPress={() => void actions.run('wake', wakePane(pane, true))} testID={`coordinator-wake-fresh-${row.runId}`} />
        ) : null}
      </RowActions>
    ) : null;
  return (
    <SwipeRow left={left} right={pane ? { label: 'Terminal', run: () => terminal(row) } : null} testID={`coordinator-swipe-${row.runId}`}>
      <CoordinatorListRow row={row} onPress={open} onTerminal={pane ? terminal : null} actions={wake} />
    </SwipeRow>
  );
});

/** One workspace: its head, and its plans unless folded (folded, none of its rows render). */
const WorkspaceSection = memo(function WorkspaceSection({ section, collapsed, onToggle, onOpen }: {
  section: PlanSection;
  collapsed: boolean;
  onToggle: (key: string) => void;
  onOpen: (row: PlanRow) => void;
}) {
  const summary = useMemo(() => sectionSummary(section.rows), [section.rows]);
  return (
    <View testID={`plan-section-${section.key}`}>
      <WorkspaceHead title={section.title} collapsed={collapsed} summary={summary} onToggle={() => onToggle(section.key)} testID={`plan-section-head-${section.key}`} />
      {collapsed ? null : section.rows.map((row) => <PlanSwipeRow key={row.key} row={row} onPress={onOpen} />)}
    </View>
  );
});

export function PlanList({ coordinators, sections, collapsed, onToggle }: {
  coordinators: readonly CoordinatorRow[];
  sections: readonly PlanSection[];
  collapsed: ReadonlySet<string>;
  onToggle: (key: string) => void;
}) {
  const router = useRouter();
  const open = useCallback((row: PlanRow) => router.push(planHref(row.homeId, row.runId)), [router]);
  return (
    <View testID="plan-list">
      {coordinators.length ? (
        <View testID="coordinator-list">
          <SectionHead>{coordinators.length === 1 ? 'Coordinator' : 'Coordinators'}</SectionHead>
          {coordinators.map((row) => <CoordinatorSwipeRow key={row.key} row={row} />)}
        </View>
      ) : null}
      {sections.map((section) => <WorkspaceSection key={section.key} section={section} collapsed={collapsed.has(section.key)} onToggle={onToggle} onOpen={open} />)}
    </View>
  );
}
