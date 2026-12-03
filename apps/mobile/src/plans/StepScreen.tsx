/*
 * A step (app-design, "Step"): title, kind, worker and attempt, status and
 * time; the spec folded after 12 lines; its briefs; its newest attempt's
 * outcome; its checks; Open terminal, and Message the orchestrator about
 * this step (the chat opens with "About step 2: " in the composer). A
 * proposed step can be edited (title and spec, full screen) with terminal
 * input, before Accept.
 */
import { Stack, useRouter } from 'expo-router';
import { useMemo, useState } from 'react';
import { KeyboardAvoidingView, Platform, Pressable, ScrollView, StyleSheet, TextInput, View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';
import { draftKey } from '@/chat/hooks';
import { Button } from '@/components/Button';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { StatusMark } from '@/components/StatusMark';
import { ConnectionBanner } from '@/components/TabScreen';
import { Text } from '@/components/Text';
import { ConnectionProvider } from '@/homes/connection';
import type { HomeSync } from '@/sync/home-sync';
import { kv } from '@/storage/kv';
import { useSyncSelector, useTicker } from '@/sync/react';
import { conversationByRun, planDetail, planPath, terminalAllowed } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { color, font, space } from '@/theme/tokens';
import { useActions, useRouteHome, useWatchView } from './hooks';
import { acceptStep, allowed, briefHref, checkHref, checkRow, editStep, paneHref, rejectStep, since, stepRows } from './model';
import { CheckListRow, RowActions } from './rows';

/** Spec lines shown before "Show all". */
export const SPEC_FOLD_LINES = 12;

const selectLive = (s: SyncState) => s.status === 'live';

export function StepScreen() {
  const { params, home, sync } = useRouteHome<{ run?: string; stage?: string; home?: string }>();
  return (
    <ConnectionProvider home={home}>
      <StepView sync={sync} homeId={home?.id ?? ''} runId={String(params.run ?? '')} stageId={String(params.stage ?? '')} />
    </ConnectionProvider>
  );
}

export function StepView({ sync, homeId, runId, stageId }: { sync: HomeSync | null; homeId: string; runId: string; stageId: string }) {
  const router = useRouter();
  useWatchView(sync, runId ? planPath(runId) : null);
  const detail = useSyncSelector(sync, useMemo(() => planDetail(runId), [runId]));
  const conversation = useSyncSelector(sync, useMemo(() => conversationByRun(runId), [runId]));
  const terminal = useSyncSelector(sync, terminalAllowed);
  const live = useSyncSelector(sync, selectLive);
  const can = allowed(terminal, live);
  const actions = useActions(sync);
  const [specOpen, setSpecOpen] = useState(false);
  // The proposed step's editor: its title and spec while open.
  const [editing, setEditing] = useState<{ title: string; spec: string } | null>(null);
  const now = useTicker(true, 60_000);
  const row = useMemo(() => (detail ? stepRows(detail, now).find((r) => r.stageId === stageId) : undefined), [detail, now, stageId]);
  const stage = detail?.stages.find((s) => s.id === stageId);

  if (!detail || !row || !stage) {
    return (
      <>
        <Stack.Screen options={{ title: 'Step' }} />
        <View style={styles.fill} testID="screen-step">
          <ConnectionBanner />
          {detail ? <EmptyState testID="step-missing" title="Step not found" detail="It may have been removed from the plan." /> : <Text variant="secondary" style={styles.pad} testID="step-loading">Loading…</Text>}
        </View>
      </>
    );
  }

  const spec = (stage.spec ?? '').trim();
  const specLines = spec ? spec.split('\n') : [];
  const folded = !specOpen && specLines.length > SPEC_FOLD_LINES;
  const briefs = detail.briefs.filter((b) => b.stage_id === stageId);
  const checks = detail.checks.filter((c) => c.stage_id === stageId).map((c) => checkRow(homeId, { check: c, run_title: detail.run.title, stage_title: stage.title }, now, null));
  const attempt = row.attempt;
  const meta = [stage.kind, row.worker, attempt ? `attempt ${attempt.number}` : null, row.running ?? (attempt?.finished_at ? `${since(attempt.finished_at, now)} ago` : null)].filter(Boolean).join(' · ');
  const messageOrchestrator = async () => {
    // The chat's composer reads its draft on open: start it with the step.
    await kv.set(draftKey(homeId, runId), `About step ${row.number} (${stage.title}): `).catch(() => {});
    router.push(chatHref(homeId, runId));
  };

  const canEdit = row.proposed && can.pause;
  if (editing) {
    const save = async () => {
      if (!editing.title.trim()) return;
      if (await actions.run('edit', editStep(runId, stageId, editing.title, editing.spec))) setEditing(null);
    };
    return (
      <>
        <Stack.Screen options={{ title: `Edit step ${row.number}`, headerBackTitle: 'Step' }} />
        <KeyboardAvoidingView style={styles.fill} behavior={Platform.OS === 'ios' ? 'padding' : undefined} testID="step-editor">
          <View style={[styles.pad, styles.editHead]}>
            <TextInput testID="step-edit-title" value={editing.title} onChangeText={(title) => setEditing({ ...editing, title })} placeholder="Title" placeholderTextColor={color.faint} style={styles.editTitle} accessibilityLabel="Step title" />
          </View>
          <TextInput
            testID="step-edit-spec"
            value={editing.spec}
            onChangeText={(text) => setEditing({ ...editing, spec: text })}
            multiline
            textAlignVertical="top"
            autoCorrect={false}
            placeholder="Spec"
            placeholderTextColor={color.faint}
            style={[styles.pad, styles.editSpec]}
            accessibilityLabel="Step spec"
          />
          <View style={styles.pad}>
            <RowActions testID="step-edit-actions" error={actions.errors.edit}>
              <Button label="Save" kind="primary" busy={actions.busy === 'edit'} disabled={!editing.title.trim()} onPress={() => void save()} testID="step-edit-save" />
              <Button label="Cancel" onPress={() => setEditing(null)} testID="step-edit-cancel" />
            </RowActions>
          </View>
        </KeyboardAvoidingView>
      </>
    );
  }

  return (
    <>
      <Stack.Screen options={{ title: `Step ${row.number}`, headerBackTitle: 'Plan' }} />
      <View style={styles.fill} testID="screen-step">
        <ConnectionBanner />
        <ScrollView contentContainerStyle={styles.scroll}>
          <View style={styles.pad}>
            <Text variant="largeTitle" accessibilityRole="header">{stage.title}</Text>
            <View style={styles.row}>
              <StatusMark status={row.mark} />
              <Text variant="secondary" testID="step-status">{[row.statusWord, row.progress].filter(Boolean).join(' · ')}</Text>
            </View>
            <Text variant="meta" testID="step-meta">{meta}</Text>
            {row.waits ? <Text variant="secondary" tone={row.mark === 'blocking' ? color.want : color.text2} testID="step-waits">{row.waits}</Text> : null}
          </View>

          {row.proposed && (can.accept || can.reject) ? (
            <View style={styles.pad}>
              <RowActions testID="step-actions" error={actions.errors.accept ?? actions.errors.reject}>
                {can.accept ? <Button label="Accept" kind="primary" busy={actions.busy === 'accept'} onPress={() => void actions.run('accept', acceptStep(runId, stageId))} testID="step-accept" /> : null}
                {can.reject ? <Button label="Reject" busy={actions.busy === 'reject'} onPress={() => void actions.run('reject', rejectStep(runId, stageId)).then((ok) => ok && router.back())} testID="step-reject" /> : null}
                {canEdit ? <Button label="Edit" onPress={() => setEditing({ title: stage.title, spec: stage.spec ?? '' })} testID="step-edit" /> : null}
              </RowActions>
            </View>
          ) : null}

          <View style={[styles.pad, styles.buttons]}>
            {row.paneId ? <Button label="Open terminal" onPress={() => router.push(paneHref(homeId, row.paneId!))} testID="step-open-terminal" /> : null}
            {conversation ? <Button label="Message the orchestrator" onPress={() => void messageOrchestrator()} testID="step-message" /> : null}
          </View>

          {briefs.length ? (
            <View>
              <SectionHead>Needs you</SectionHead>
              {briefs.map((b) => (
                <Pressable key={b.id} testID={`step-brief-${b.id}`} onPress={() => router.push(briefHref(homeId, b.id))} accessibilityRole="button" style={styles.brief}>
                  <StatusMark status={b.urgency === 'blocking' ? 'blocking' : 'soon'} />
                  <Text numberOfLines={2} style={styles.flex}>{b.title}</Text>
                </Pressable>
              ))}
            </View>
          ) : null}

          {spec ? (
            <View>
              <SectionHead>Spec</SectionHead>
              <Text style={[styles.pad, styles.spec]} testID="step-spec" selectable>{folded ? specLines.slice(0, SPEC_FOLD_LINES).join('\n') : spec}</Text>
              {specLines.length > SPEC_FOLD_LINES ? (
                <Pressable testID="step-spec-toggle" onPress={() => setSpecOpen((o) => !o)} accessibilityRole="button" style={styles.padH}>
                  <Text variant="secondary" tone={color.text2}>{specOpen ? 'Show less' : `Show all ${specLines.length} lines`}</Text>
                </Pressable>
              ) : null}
            </View>
          ) : null}

          {attempt && (attempt.exit_reason || attempt.status !== 'running') ? (
            <View testID="step-attempt">
              <SectionHead>{`Attempt ${attempt.number}`}</SectionHead>
              <Text variant="secondary" style={styles.padH}>{[attempt.status, attempt.exit_reason].filter(Boolean).join(': ')}</Text>
            </View>
          ) : null}

          {checks.length ? (
            <View testID="step-checks">
              <SectionHead>Checks</SectionHead>
              {checks.map((c) => <CheckListRow key={c.key} row={c} onPress={() => router.push(checkHref(homeId, c.check.id, runId))} />)}
            </View>
          ) : null}
        </ScrollView>
      </View>
    </>
  );
}

const styles = StyleSheet.create({
  editHead: { paddingTop: space.m },
  editTitle: { color: color.text, fontSize: 20, fontWeight: '500', paddingVertical: space.s, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line3 },
  editSpec: { flex: 1, color: color.text, fontFamily: font.mono, fontSize: 14, lineHeight: 20, paddingTop: space.m },
  fill: { flex: 1, backgroundColor: color.bg1 },
  scroll: { paddingBottom: space.xxl },
  pad: { padding: space.l, gap: space.s },
  padH: { paddingHorizontal: space.l, paddingBottom: space.s },
  row: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  buttons: { flexDirection: 'row', flexWrap: 'wrap' },
  brief: { minHeight: 48, paddingHorizontal: space.l, flexDirection: 'row', alignItems: 'center', gap: space.m, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  flex: { flex: 1 },
  spec: { fontFamily: font.mono, fontSize: 13, lineHeight: 19, color: color.text2 },
});
