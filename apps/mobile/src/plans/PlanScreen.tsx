/*
 * A plan (app-design, "Plan"): header with status, steps done and home, the
 * step bar, then Needs you (its briefs), Now, Steps (proposed ones with
 * Accept and Reject), Checks, a fold with its live agents, and Land when its
 * land brief is open. Chat with its orchestrator and its terminal are the
 * header's first buttons; Start (a plan with no orchestrator yet) and
 * Pause/Resume show only with terminal input allowed. Under the status: the
 * user's last contact and the keep pin's toggle (Keep / Stop keeping, any
 * paired phone while live).
 */
import { Stack, useRouter } from 'expo-router';
import { useEffect, useMemo, useState } from 'react';
import { Pressable, ScrollView, StyleSheet, View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';
import { Button } from '@/components/Button';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { StatusMark } from '@/components/StatusMark';
import { ConnectionBanner } from '@/components/TabScreen';
import { Text } from '@/components/Text';
import { ConnectionProvider } from '@/homes/connection';
import type { HomeSync } from '@/sync/home-sync';
import { useSyncSelector, useTicker } from '@/sync/react';
import { conversationByRun, planByRun, planDetail, planPath, terminalAllowed, viewSlot } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { color, space } from '@/theme/tokens';
import { canStart, startPlan } from './create';
import { useActions, useRouteHome, useWatchView } from './hooks';
import {
  acceptStep,
  accountLine,
  agentRow,
  allowed,
  briefHref,
  checkHref,
  checkRow,
  contactHint,
  KEPT_HINT,
  landBrief,
  needsYouCount,
  paneHref,
  planHeader,
  rejectStep,
  segments,
  setKept,
  setPaused,
  stepHref,
  stepRows,
} from './model';
import { AgentListRow, CheckListRow, PinMark, RowActions, SegmentBar, StepListRow } from './rows';

const selectLive = (s: SyncState) => s.status === 'live';

export function PlanScreen() {
  const { params, home, sync, homes } = useRouteHome<{ run?: string; home?: string }>();
  return (
    <ConnectionProvider home={home}>
      <PlanView sync={sync} homeId={home?.id ?? ''} homeName={homes.length > 1 ? (home?.name ?? null) : null} runId={String(params.run ?? '')} />
    </ConnectionProvider>
  );
}

export function PlanView({ sync, homeId, homeName, runId }: { sync: HomeSync | null; homeId: string; homeName: string | null; runId: string }) {
  const router = useRouter();
  const path = planPath(runId);
  useWatchView(sync, runId ? path : null);
  const detail = useSyncSelector(sync, useMemo(() => planDetail(runId), [runId]));
  const slot = useSyncSelector(sync, useMemo(() => viewSlot(path), [path]));
  const card = useSyncSelector(sync, useMemo(() => planByRun(runId), [runId]));
  const conversation = useSyncSelector(sync, useMemo(() => conversationByRun(runId), [runId]));
  const terminal = useSyncSelector(sync, terminalAllowed);
  const live = useSyncSelector(sync, selectLive);
  const can = allowed(terminal, live);
  // Start and Pause need terminal input, which may have been allowed on the computer meanwhile.
  useEffect(() => void sync?.refreshWhoami(), [sync, live]);
  const actions = useActions(sync);
  const [agentsOpen, setAgentsOpen] = useState(false);
  // Running times move on each minute.
  const now = useTicker(true, 60_000);
  const rows = useMemo(() => (detail ? stepRows(detail, now) : []), [detail, now]);
  const title = detail?.run.title ?? card?.title ?? 'Plan';
  const paused = detail?.run.paused ?? card?.paused ?? false;

  const chatButton = conversation && homeId ? (
    <Pressable testID="plan-open-chat" accessibilityRole="button" accessibilityLabel="Chat with its orchestrator" hitSlop={8} onPress={() => router.push(chatHref(homeId, runId))}>
      <Text tone={color.text2}>Chat ›</Text>
    </Pressable>
  ) : null;
  const orchestrator = detail?.agents.find((a) => a.role === 'orchestrator') ?? null;
  const terminalButton = orchestrator && homeId ? (
    <Pressable testID="plan-open-terminal" accessibilityRole="button" accessibilityLabel="Open its orchestrator's terminal" hitSlop={8} onPress={() => router.push(paneHref(homeId, orchestrator.pane_id))}>
      <Text tone={color.text2}>Terminal</Text>
    </Pressable>
  ) : null;
  const pauseButton = can.pause && detail ? (
    <Pressable
      testID="plan-pause"
      accessibilityRole="button"
      accessibilityLabel={paused ? 'Resume the plan' : 'Pause the plan'}
      hitSlop={8}
      disabled={actions.busy === 'pause'}
      onPress={() => void actions.run('pause', setPaused(runId, !paused))}
    >
      <Text tone={color.text2}>{paused ? 'Resume' : 'Pause'}</Text>
    </Pressable>
  ) : null;
  const header = (
    <Stack.Screen
      options={{
        title,
        headerBackTitle: 'Plans',
      }}
    />
  );

  if (!detail) {
    const missing = !!slot?.missing;
    return (
      <>
        {header}
        <View style={styles.fill} testID="screen-plan">
          <ConnectionBanner />
          {missing ? (
            <EmptyState testID="plan-missing" title="Plan not found" detail="It may be archived, or Sambl on this computer is too old to show it." />
          ) : (
            <View style={styles.content}>
              <View style={styles.titleRow}>
                <Text variant="largeTitle" accessibilityRole="header" style={styles.flex}>{title}</Text>
                {chatButton}
              </View>
              {card ? <Text variant="secondary" testID="plan-status">{`${card.stages_done}/${card.stages_total} steps`}</Text> : null}
              <Text variant="secondary" tone={color.faint} testID="plan-loading">Loading its steps…</Text>
            </View>
          )}
        </View>
      </>
    );
  }

  const head = planHeader(detail, card, homeName);
  // The card also carries contact not journaled yet.
  const contact = contactHint(card ? card.last_user_contact : detail.run.last_user_contact, card ? card.contact_recorded : detail.run.contact_recorded, now);
  const kept = !!(detail.run.kept ?? card?.kept);
  const proposed = rows.filter((r) => r.proposed);
  const nowRows = rows.filter((r) => r.status === 'running' || r.status === 'blocked');
  const land = landBrief(detail.briefs);
  const checks = detail.checks.map((c) => checkRow(homeId, { check: c, run_title: detail.run.title, stage_title: detail.stages.find((s) => s.id === c.stage_id)?.title ?? null }, now, null));
  const agents = detail.agents.map((a) => agentRow(homeId, a, detail.briefs, now));
  const account = accountLine(detail.claude_account);
  const openStep = (stageId: string) => router.push(stepHref(homeId, runId, stageId));

  return (
    <>
      {header}
      <View style={styles.fill} testID="screen-plan">
        <ConnectionBanner />
        <ScrollView contentContainerStyle={styles.scroll}>
          <View style={styles.content}>
            <View style={styles.titleRow}>
              <Text variant="largeTitle" accessibilityRole="header" style={styles.flex}>{title}</Text>
              {chatButton || terminalButton || pauseButton ? <View style={styles.headerRight}>{chatButton}{terminalButton}{pauseButton}</View> : null}
            </View>
            <View style={styles.row}>
              <StatusMark status={head.mark} />
              <Text variant="secondary" testID="plan-status">{paused ? `Paused · ${head.line}` : head.line}</Text>
            </View>
            {account ? <Text variant="secondary" testID="plan-account">{account}</Text> : null}
            <View style={styles.row} testID="plan-keep-row">
              {kept ? <PinMark testID="plan-kept" /> : null}
              <Text variant="secondary" tone={color.faint} style={styles.flex} testID="plan-contact">{contact.detail}</Text>
              {can.keep ? (
                <Pressable
                  testID="plan-keep"
                  accessibilityRole="button"
                  accessibilityLabel={kept ? 'Stop keeping the plan' : 'Keep the plan'}
                  accessibilityHint={kept ? 'Archive suggestions may list it again' : KEPT_HINT}
                  accessibilityState={{ selected: kept, busy: actions.busy === 'keep' }}
                  hitSlop={8}
                  disabled={actions.busy === 'keep'}
                  onPress={() => void actions.run('keep', setKept(runId, !kept))}
                >
                  <Text tone={color.text2}>{kept ? 'Stop keeping' : 'Keep'}</Text>
                </Pressable>
              ) : null}
            </View>
            {actions.errors.keep ? <Text variant="secondary" tone={color.bad} testID="plan-keep-error">{actions.errors.keep}</Text> : null}
            <SegmentBar segments={segments(rows)} />
            {actions.errors.pause ?<Text variant="secondary" tone={color.bad} testID="plan-pause-error">{actions.errors.pause}</Text> : null}
            {can.pause && canStart(detail) ? (
              <View style={styles.start} testID="plan-start-box">
                <Text variant="secondary">{rows.length ? 'No orchestrator runs this plan: Start launches one to run its steps.' : 'Not started: Start launches its orchestrator to plan the steps.'}</Text>
                <Button label="Start" kind="primary" busy={actions.busy === 'start'} onPress={() => void actions.run('start', startPlan(runId))} testID="plan-start" />
                {actions.errors.start ? <Text variant="secondary" tone={color.bad} testID="plan-start-error">{actions.errors.start}</Text> : null}
              </View>
            ) : null}
          </View>

          {detail.briefs.length || proposed.length ? (
            <View testID="plan-needs-you">
              <SectionHead>{`Needs you ${needsYouCount(detail.briefs, proposed.length)}`}</SectionHead>
              {detail.briefs.map((b) => (
                <BriefLine key={b.id} id={b.id} title={b.title} urgency={b.urgency} onPress={() => router.push(briefHref(homeId, b.id))} />
              ))}
              {proposed.length ? <Text variant="secondary" style={styles.note}>{`${proposed.length} proposed step${proposed.length === 1 ? '' : 's'} below: accept or reject`}</Text> : null}
            </View>
          ) : null}

          {nowRows.length ? (
            <View testID="plan-now">
              <SectionHead>Now</SectionHead>
              {nowRows.map((r) => <StepListRow key={r.stageId} row={{ ...r, stageId: `now-${r.stageId}` }} onPress={() => openStep(r.stageId)} />)}
            </View>
          ) : null}

          <SectionHead>Steps</SectionHead>
          {rows.length ? (
            rows.map((r) => (
              <StepListRow
                key={r.stageId}
                row={r}
                onPress={() => openStep(r.stageId)}
                actions={
                  r.proposed && (can.accept || can.reject) ? (
                    <RowActions testID={`step-actions-${r.stageId}`} error={actions.errors[`accept-${r.stageId}`] ?? actions.errors[`reject-${r.stageId}`]}>
                      {can.accept ? <Button label="Accept" kind="primary" busy={actions.busy === `accept-${r.stageId}`} onPress={() => void actions.run(`accept-${r.stageId}`, acceptStep(runId, r.stageId))} testID={`step-accept-${r.stageId}`} /> : null}
                      {can.reject ? <Button label="Reject" busy={actions.busy === `reject-${r.stageId}`} onPress={() => void actions.run(`reject-${r.stageId}`, rejectStep(runId, r.stageId))} testID={`step-reject-${r.stageId}`} /> : null}
                    </RowActions>
                  ) : undefined
                }
              />
            ))
          ) : (
            <Text variant="secondary" style={styles.note} testID="plan-no-steps">No steps yet: its orchestrator plans them.</Text>
          )}

          {checks.length ? (
            <View testID="plan-checks">
              <SectionHead>{detail.omitted_checks ? `Checks (newest ${checks.length})` : 'Checks'}</SectionHead>
              {checks.map((row) => <CheckListRow key={row.key} row={row} onPress={() => router.push(checkHref(homeId, row.check.id, runId))} />)}
            </View>
          ) : null}

          {agents.length ? (
            <View>
              <Pressable testID="plan-agents-toggle" accessibilityRole="button" accessibilityState={{ expanded: agentsOpen }} onPress={() => setAgentsOpen((o) => !o)}>
                <SectionHead>{`${agentsOpen ? '▾' : '▸'} Agents (${agents.length})`}</SectionHead>
              </Pressable>
              {agentsOpen ? agents.map((a) => <AgentListRow key={a.key} row={a} onTerminal={() => router.push(paneHref(homeId, a.paneId))} />) : null}
            </View>
          ) : null}

          {land ? (
            <View style={styles.land}>
              <Button label="Land…" kind="primary" onPress={() => router.push(briefHref(homeId, land.id))} testID="plan-land" />
            </View>
          ) : null}
        </ScrollView>
      </View>
    </>
  );
}

function BriefLine({ id, title, urgency, onPress }: { id: string; title: string; urgency: string; onPress: () => void }) {
  return (
    <Pressable testID={`plan-brief-${id}`} onPress={onPress} accessibilityRole="button" accessibilityLabel={`${title}. ${urgency}.`} style={({ pressed }) => [styles.brief, pressed && styles.pressed]}>
      <StatusMark status={urgency === 'blocking' ? 'blocking' : urgency === 'soon' ? 'soon' : 'waiting'} />
      <Text numberOfLines={1} style={styles.briefTitle}>{title}</Text>
      <Text variant="secondary" tone={color.faint}>›</Text>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  scroll: { paddingBottom: space.xxl },
  content: { padding: space.l, gap: space.s },
  row: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  titleRow: { flexDirection: 'row', alignItems: 'flex-start', gap: space.m },
  flex: { flex: 1 },
  headerRight: { flexDirection: 'row', alignItems: 'center', gap: space.l, paddingTop: 6 },
  note: { paddingHorizontal: space.l, paddingVertical: space.s },
  brief: { minHeight: 48, paddingHorizontal: space.l, flexDirection: 'row', alignItems: 'center', gap: space.m, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  briefTitle: { flex: 1 },
  pressed: { backgroundColor: color.bg3 },
  land: { padding: space.l },
  start: { gap: space.s, paddingTop: space.s },
});
