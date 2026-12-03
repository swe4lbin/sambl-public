/*
 * One brief in full (app-design, "Inbox": the brief sheet; "Land preview
 * and confirm"): who asks and where, the title, the body (markdown, images
 * fetched with the device token, mermaid as its source, diffs, tables), the
 * answer controls with every option, and for land and release briefs the
 * preview with what exactly goes (the SHAs the daemon will land or push) and
 * a hold-to-confirm button. Answering goes back to the Inbox, where the
 * answer's toast shows (or the card comes back with the daemon's refusal).
 */
import { useRouter } from 'expo-router';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Pressable, ScrollView, StyleSheet, View } from 'react-native';

import { freshRequestId } from '@/api/client';
import { Banner } from '@/components/Banner';
import { EmptyState } from '@/components/EmptyState';
import { SectionHead } from '@/components/ListRow';
import { StatusMark } from '@/components/StatusMark';
import { haptic } from '@/components/feedback';
import { Text } from '@/components/Text';
import { useConnection } from '@/homes/connection';
import { useSyncSelector, useTicker } from '@/sync/react';
import { briefById } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { terminalHref } from '@/terminal/select';
import { color, radius, size, space } from '@/theme/tokens';
import type { Brief } from '@/wire/app';
import type { BriefAnswer } from '@/wire/command';
import { AnswerControls } from './AnswerControls';
import { BriefBody } from './BriefBody';
import { askerOf, RefusalNote } from './BriefCard';
import { departureText } from './InboxParts';
import { actionAnswer, answerLabel, controlOf, kindWord, LAND, landPreview, permit, RELEASE, releasePreview } from './model';
import { age, parseTime } from './order';
import { answerFor, planTitle } from './select';
import { ANSWER_HOLD } from './undo';

/** How long the confirm button must be held. */
const HOLD_MS = 600;

function HoldButton({ label, onConfirm, disabled, testID }: { label: string; onConfirm: () => void; disabled?: boolean; testID: string }) {
  const [hint, setHint] = useState(false);
  return (
    <View style={styles.hold}>
      <Pressable
        testID={testID}
        accessibilityRole="button"
        accessibilityLabel={`${label}, hold to confirm`}
        accessibilityHint="Touch and hold to confirm"
        accessibilityActions={[{ name: 'activate', label }]}
        onAccessibilityAction={() => !disabled && onConfirm()}
        disabled={disabled}
        delayLongPress={HOLD_MS}
        onLongPress={onConfirm}
        onPress={() => setHint(true)}
        style={({ pressed }) => [styles.holdButton, pressed && styles.holdPressed, disabled && styles.off]}
      >
        <Text variant="heading" tone={color.onLight}>{label}</Text>
      </Pressable>
      <Text variant="secondary" tone={hint ? color.want : color.faint} style={styles.center}>
        {hint ? 'Hold the button to confirm.' : 'Hold to confirm. What is listed above is what goes; a newer tip asks again.'}
      </Text>
    </View>
  );
}

function LandPreviewPanel({ brief }: { brief: Brief }) {
  const repos = landPreview(brief);
  return (
    <View testID="land-preview" style={styles.panel}>
      {repos.map((r) => (
        <View key={r.repo} style={styles.repo}>
          <View style={styles.rowBetween}>
            <Text>{r.repo === '.' ? 'This repo' : r.repo}</Text>
            <Text variant="meta" tone={r.status && r.status !== 'ready' ? color.want : color.faint}>{r.status}</Text>
          </View>
          <Text variant="meta" tone={color.text2}>{r.branches}</Text>
          <Text variant="meta" testID={`land-shas-${r.repo}`}>{[r.base, r.baseSha && r.planSha ? `${r.baseSha} → ${r.planSha}` : null].filter(Boolean).join('  ')}</Text>
          <Text variant="meta">{[r.commits && `${r.commits} commits`, r.files && `${r.files} files`].filter(Boolean).join(' · ')}</Text>
        </View>
      ))}
    </View>
  );
}

function ReleasePreviewPanel({ brief }: { brief: Brief }) {
  const steps = releasePreview(brief);
  return (
    <View testID="release-preview" style={styles.panel}>
      {steps.map((s, i) => (
        <View key={`${s.repo}-${i}`} style={styles.repo}>
          <Text>{s.repo === '.' ? 'This repo' : s.repo}</Text>
          <Text variant="meta" tone={color.text2} testID={`release-range-${i}`}>push {s.branch} {s.from ?? '…'}..{s.to ?? '…'}</Text>
        </View>
      ))}
    </View>
  );
}

export function BriefScreen({ id }: { id: string }) {
  const router = useRouter();
  const { home, sync, status, whoami } = useConnection();
  const live = useSyncSelector(sync, useMemo(() => briefById(id), [id]));
  // A brief that left the inbox stays readable here, with why it left.
  const seen = useRef<Brief | null>(null);
  if (live) seen.current = live;
  const brief = live ?? seen.current;
  const answer = useSyncSelector(sync, useMemo(() => answerFor(id), [id]));
  const departure = useSyncSelector(sync, useMemo(() => (s: SyncState) => s.departed.find((d) => d.briefId === id) ?? null, [id]));
  const plan = useSyncSelector(sync, useMemo(() => planTitle(brief?.run_id), [brief?.run_id]));
  const asker = useSyncSelector(sync, useMemo(() => (s: SyncState) => (brief ? askerOf(brief, s) : ''), [brief]));
  // The asking agent's live terminal, one tap away.
  const paneId = useSyncSelector(sync, useMemo(() => (s: SyncState) => (brief ? askingPane(brief, s) : null), [brief]));
  const [reviewing, setReviewing] = useState(false);
  const [deskNote, setDeskNote] = useState<string | null>(null);
  const now = useTicker(true, 60_000);
  useEffect(() => setReviewing(false), [id]);

  if (!brief) {
    return <EmptyState testID="brief-missing" title="This brief is not open" detail="It was answered, withdrawn or expired, or this home has not loaded it yet." />;
  }
  const control = controlOf(brief);
  const closed = !live;
  const allowed = permit(brief, { live: status === 'live', homeName: home?.name ?? 'your computer' });
  const answering = answer && answer.state !== 'failed' ? answer : null;
  const answered = (a: BriefAnswer) => {
    if (!sync) return;
    if (answer?.state === 'failed') sync.dropAnswer(answer.clientId);
    sync.answerBrief(brief.id, a, brief.run_id ?? null, answerLabel(brief, a), ANSWER_HOLD.ms);
    haptic('answer');
    if (router.canGoBack()) router.back();
  };
  const needsDesk = async () => {
    try {
      await sync?.api?.cmd({ kind: 'brief-set-needs-desk', brief_id: brief.id, needs_desk: true }, { requestId: freshRequestId() });
      setDeskNote('Marked: it waits for you at the computer.');
    } catch (e) {
      setDeskNote(e instanceof Error ? e.message : String(e));
    }
  };
  const meta = [kindWord(brief), asker, plan, home?.name].filter(Boolean).join(' · ');
  const land = control === 'land';
  const release = control === 'release';
  const repos = land ? landPreview(brief).length : release ? releasePreview(brief).length : 0;

  return (
    <ScrollView testID={`screen-brief-${brief.id}`} contentContainerStyle={styles.content}>
      <View style={styles.metaRow}>
        <StatusMark status={closed ? 'offline' : brief.urgency === 'blocking' ? 'blocking' : brief.urgency === 'soon' ? 'soon' : 'waiting'} />
        <Text variant="meta" style={styles.flex}>{meta}</Text>
        <Text variant="meta">{age(parseTime(brief.created_at), now)}</Text>
      </View>
      {paneId && home ? (
        <Pressable testID="brief-open-terminal" accessibilityRole="link" accessibilityLabel="Open the asking agent's terminal" hitSlop={8} onPress={() => router.push(terminalHref(home.id, paneId))} style={styles.terminalLink}>
          <Text variant="secondary" tone={color.text2}>Terminal ›</Text>
        </Pressable>
      ) : null}
      <Text variant="largeTitle" style={styles.title} accessibilityRole="header">{brief.title}</Text>
      {brief.escalation_note ? <Text variant="secondary">Orchestrator: {brief.escalation_note}</Text> : null}
      {closed ? (
        <Banner testID="brief-closed" status="offline" text={departure ? departureText(departure) : 'No longer open'} detail={answer?.state === 'answered' ? `Your answer: ${answerLabel(brief, (answer.command as { answer?: BriefAnswer }).answer ?? {})}` : undefined} />
      ) : null}
      {sync && answer?.state === 'failed' ? <RefusalNote sync={sync} item={answer} /> : null}
      {answering && !closed ? (
        <Text variant="secondary" testID="brief-answering">{answering.state === 'answered' ? 'Sent' : 'Sending'}: {answerLabel(brief, (answering.command as { answer?: BriefAnswer }).answer ?? {})}</Text>
      ) : null}
      {brief.blocks?.length ? <BriefBody sync={sync} briefId={brief.id} blocks={brief.blocks} /> : null}
      {land || release ? (
        <>
          <SectionHead>{land ? 'What lands' : 'What is pushed'}</SectionHead>
          {land ? <LandPreviewPanel brief={brief} /> : <ReleasePreviewPanel brief={brief} />}
        </>
      ) : null}
      {closed || answering ? null : reviewing && (land || release) ? (
        <HoldButton
          testID={`brief-confirm-${brief.id}`}
          label={land ? `Land ${repos} ${repos === 1 ? 'repo' : 'repos'}` : `Push ${repos} ${repos === 1 ? 'repo' : 'repos'}`}
          disabled={!allowed.ok}
          onConfirm={() => answered(actionAnswer(land ? LAND.land : RELEASE.push))}
        />
      ) : (
        <View style={styles.controls}>
          <AnswerControls brief={brief} permit={allowed} allowTerminalInput={!!whoami?.allow_terminal_input} onAnswer={answered} onReview={() => setReviewing(true)} onNeedsDesk={needsDesk} />
          {deskNote ? <Text variant="secondary" testID="brief-desk-note">{deskNote}</Text> : null}
        </View>
      )}
    </ScrollView>
  );
}

/** The live pane of the agent a brief came from: its own pane, else the asking agent's. */
function askingPane(brief: Brief, s: SyncState): string | null {
  const agents = s.data.reads.agents.data?.agents ?? [];
  return agents.find((a) => !!brief.pane_id && a.pane_id === brief.pane_id)?.pane_id ?? agents.find((a) => a.agent_id === brief.from)?.pane_id ?? null;
}

const styles = StyleSheet.create({
  terminalLink: { alignSelf: 'flex-start' },
  content: { padding: space.l, gap: space.m, paddingBottom: space.xxl * 2 },
  metaRow: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  flex: { flex: 1, minWidth: 0 },
  title: { fontSize: 24, lineHeight: 30 },
  controls: { gap: space.s, paddingTop: space.s },
  panel: { borderRadius: radius.row, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line2, backgroundColor: color.bg2 },
  repo: { padding: space.m, gap: 2, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  rowBetween: { flexDirection: 'row', justifyContent: 'space-between' },
  hold: { gap: space.s, paddingTop: space.m },
  holdButton: { minHeight: size.target + 8, borderRadius: radius.row, backgroundColor: color.text, alignItems: 'center', justifyContent: 'center' },
  holdPressed: { opacity: 0.8 },
  off: { opacity: 0.45 },
  center: { textAlign: 'center' },
});
