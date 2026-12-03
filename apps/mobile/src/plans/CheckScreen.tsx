/*
 * A check (app-design, "Checks"): what it is, its status and duration,
 * where it ran, its commands with status and duration each, and the log
 * tail with the failing lines on top. Cancel and Rerun show only with
 * terminal input allowed. Found in its plan's detail (`run`) or in the
 * check list, whichever this phone has.
 */
import { Stack } from 'expo-router';
import { useMemo } from 'react';
import { ScrollView, StyleSheet, View } from 'react-native';

import { Button } from '@/components/Button';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { StatusMark } from '@/components/StatusMark';
import { ConnectionBanner } from '@/components/TabScreen';
import { Text } from '@/components/Text';
import { ConnectionProvider } from '@/homes/connection';
import type { HomeSync } from '@/sync/home-sync';
import { useSyncSelector, useTicker } from '@/sync/react';
import { CHECKS_PATH, checkList, planDetail, planPath, terminalAllowed } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { color, font, space } from '@/theme/tokens';
import type { Check } from '@/wire/app';
import { useActions, useRouteHome, useWatchView } from './hooks';
import { allowed, cancelCheck, checkDuration, checkLine, checkMark, checkTail, checkTitle, checkWord, commandRows, rerunCheck, type CommandRow } from './model';

const selectLive = (s: SyncState) => s.status === 'live';

const COMMAND_MARK: Record<CommandRow['status'], Parameters<typeof StatusMark>[0]['status']> = {
  pending: 'offline',
  running: 'live',
  pass: 'done',
  fail: 'failed',
  timeout: 'failed',
  cancelled: 'offline',
  interrupted: 'offline',
};

export function CheckScreen() {
  const { params, home, sync } = useRouteHome<{ id?: string; run?: string; home?: string }>();
  return (
    <ConnectionProvider home={home}>
      <CheckView sync={sync} checkId={String(params.id ?? '')} runId={params.run ? String(params.run) : null} />
    </ConnectionProvider>
  );
}

export function CheckView({ sync, checkId, runId }: { sync: HomeSync | null; checkId: string; runId: string | null }) {
  useWatchView(sync, runId ? planPath(runId) : CHECKS_PATH);
  const select = useMemo(
    () => (s: SyncState): { check: Check; stageTitle: string | null; runTitle: string } | null => {
      const detail = runId ? planDetail(runId)(s) : null;
      const inPlan = detail?.checks.find((c) => c.id === checkId);
      if (inPlan && detail) return { check: inPlan, stageTitle: detail.stages.find((x) => x.id === inPlan.stage_id)?.title ?? null, runTitle: detail.run.title };
      const card = checkList(s)?.checks.find((c) => c.check.id === checkId);
      return card ? { check: card.check, stageTitle: card.stage_title ?? null, runTitle: card.run_title } : null;
    },
    [checkId, runId],
  );
  const found = useSyncSelector(sync, select, (a, b) => a?.check === b?.check && a?.stageTitle === b?.stageTitle && a?.runTitle === b?.runTitle);
  const terminal = useSyncSelector(sync, terminalAllowed);
  const live = useSyncSelector(sync, selectLive);
  const can = allowed(terminal, live);
  const actions = useActions(sync);
  const running = found?.check.status === 'running';
  // A running check's time moves each second.
  const now = useTicker(running, 1_000);

  if (!found) {
    return (
      <>
        <Stack.Screen options={{ title: 'Check' }} />
        <View style={styles.fill} testID="screen-check">
          <ConnectionBanner />
          <EmptyState testID="check-missing" title="Check not found" detail="It may belong to an archived plan, or this phone has not loaded it yet." />
        </View>
      </>
    );
  }

  const { check, stageTitle, runTitle } = found;
  const { failing, tail } = checkTail(check);
  const where = check.remote ? `on ${check.remote.host}${check.remote.fallback ? ` (${check.remote.fallback})` : ''}` : null;
  return (
    <>
      <Stack.Screen options={{ title: checkTitle(check), headerBackTitle: 'Back' }} />
      <View style={styles.fill} testID="screen-check">
        <ConnectionBanner />
        <ScrollView contentContainerStyle={styles.scroll}>
          <View style={styles.pad}>
            <Text variant="largeTitle" accessibilityRole="header">{checkTitle(check)}</Text>
            <Text variant="secondary">{[stageTitle, runTitle].filter(Boolean).join(' · ')}</Text>
            <View style={styles.row}>
              <StatusMark status={checkMark(check)} />
              <Text variant="secondary" testID="check-status" tone={checkMark(check) === 'failed' ? color.bad : undefined}>{`${checkWord(check)} · ${checkDuration(check, now)}`}</Text>
            </View>
            <Text variant="meta" testID="check-line">{[checkLine(check), where].filter(Boolean).join(' · ')}</Text>
            {can.checks ? (
              <View style={styles.buttons}>
                {running ? <Button label="Cancel" kind="danger" busy={actions.busy === 'cancel'} onPress={() => void actions.run('cancel', cancelCheck(check.id))} testID="check-cancel" /> : null}
                {!running ? <Button label="Rerun" busy={actions.busy === 'rerun'} onPress={() => void actions.run('rerun', rerunCheck(check.id))} testID="check-rerun" /> : null}
              </View>
            ) : null}
            {actions.errors.cancel || actions.errors.rerun ? <Text variant="secondary" tone={color.bad} testID="check-action-error">{actions.errors.cancel ?? actions.errors.rerun}</Text> : null}
          </View>

          <SectionHead>Commands</SectionHead>
          {commandRows(check, now).map((c) => (
            <View key={c.index} style={styles.command} testID={`check-command-${c.index}`}>
              <StatusMark status={COMMAND_MARK[c.status]} label={c.status} />
              <View style={styles.flex}>
                <Text style={styles.mono} numberOfLines={2}>{c.command}</Text>
                {c.detail || c.host ? <Text variant="meta">{[c.detail, c.host ? `on ${c.host}` : null].filter(Boolean).join(' · ')}</Text> : null}
              </View>
              {c.duration ? <Text variant="meta">{c.duration}</Text> : null}
            </View>
          ))}

          {failing.length ? (
            <View testID="check-failing">
              <SectionHead>What failed</SectionHead>
              <Text style={[styles.log, styles.failing]} selectable>{failing.join('\n')}</Text>
            </View>
          ) : null}

          {tail.length ? (
            <View testID="check-tail">
              <SectionHead>{running ? 'Output so far' : 'Last output'}</SectionHead>
              <Text style={styles.log} selectable>{tail.join('\n')}</Text>
            </View>
          ) : null}
        </ScrollView>
      </View>
    </>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  scroll: { paddingBottom: space.xxl },
  pad: { padding: space.l, gap: space.s },
  row: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  buttons: { flexDirection: 'row', gap: space.s, paddingTop: space.s },
  command: { minHeight: 48, paddingHorizontal: space.l, paddingVertical: space.s, flexDirection: 'row', alignItems: 'center', gap: space.m, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  flex: { flex: 1, minWidth: 0 },
  mono: { fontFamily: font.mono, fontSize: 13, lineHeight: 18, color: color.text },
  log: { fontFamily: font.mono, fontSize: 12, lineHeight: 17, color: color.text2, backgroundColor: color.bg, marginHorizontal: space.l, padding: space.m },
  failing: { color: color.bad },
});
