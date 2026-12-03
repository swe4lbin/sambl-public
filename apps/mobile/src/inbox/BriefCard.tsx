/*
 * The Inbox's cards (app-design, "Inbox"): each brief answerable in place,
 * one tap on its head opens the full brief. A plan with three or more open
 * briefs stacks them under a quiet, collapsible plan head. A refused answer
 * brings the card back with the daemon's reason; a refused answer to a brief
 * that has closed meanwhile leaves a notice row instead. Swipe left to
 * Dismiss (the daemon takes the default answer when there is one), right for
 * Later (hidden on this phone for an hour); neither for blocking approvals.
 * Across homes each card sits in its own home's ConnectionProvider and
 * carries the home's name.
 */
import { useRouter } from 'expo-router';
import { memo, useMemo, useState } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';

import { chatHref } from '@/chat/ConversationList';
import { Button } from '@/components/Button';
import { haptic } from '@/components/feedback';
import { StatusMark } from '@/components/StatusMark';
import { SwipeRow } from '@/components/SwipeRow';
import { Text } from '@/components/Text';
import { ConnectionProvider, useConnection } from '@/homes/connection';
import type { Home } from '@/homes/store';
import type { HomeSync } from '@/sync/home-sync';
import type { OutboxItem } from '@/sync/outbox';
import { useHomeSync, useSyncSelector, useTicker } from '@/sync/react';
import { agentById, briefById, conversationByRun } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { color, radius, space } from '@/theme/tokens';
import type { Brief } from '@/wire/app';
import type { BriefAnswer } from '@/wire/command';
import { AnswerControls } from './AnswerControls';
import { answerLabel, bodyPreview, controlOf, kindWord, permit, refusal } from './model';
import { age, groupTitle, type HomeInboxItem, type InboxItem, parseTime } from './order';
import { answerFor, planTitle } from './select';
import { ANSWER_HOLD, LATER_MS } from './undo';

/** What a swipe to Dismiss says: the daemon takes the default answer when the brief has one. */
export function dismissLabel(brief: Brief): string {
  return brief.default_answer ? `Dismissed: takes the default (${answerLabel(brief, brief.default_answer)})` : 'Dismissed';
}

/** Swipes are for briefs that can wait or go: never a blocking approval, never one for the desk. */
export function canSwipe(brief: Brief): boolean {
  const control = controlOf(brief);
  if (control === 'desk') return false;
  return !(control === 'approval' && brief.urgency === 'blocking');
}

/** Who asks, in words: Sambl for the daemon, the agent's role, else its id. */
export function askerOf(brief: Brief, s: SyncState): string {
  if (brief.from === 'daemon') return 'Sambl';
  const agent = agentById(brief.from)(s);
  if (agent) return agent.role === 'worker' ? agent.title || 'worker' : agent.role;
  return brief.from;
}

export function useOpenBrief() {
  const router = useRouter();
  const { home } = useConnection();
  return (id: string) => home && router.push({ pathname: '/brief/[id]', params: { id, home: home.id } });
}

/** The daemon's reason for a refused answer, with OK to let it go. */
export function RefusalNote({ sync, item, title }: { sync: HomeSync; item: OutboxItem; title?: string }) {
  const why = refusal(item.error);
  return (
    <View style={styles.refusal} testID={`brief-refused-${item.briefId}`} accessibilityRole="alert">
      <StatusMark status="failed" label="Not sent" />
      <View style={styles.flex}>
        <Text variant="secondary" tone={color.text}>{title ? `${why.title}: ${title}` : why.title}</Text>
        {why.detail ? <Text variant="secondary" tone={color.faint}>{why.detail}</Text> : null}
      </View>
      <Button kind="plain" label="OK" onPress={() => sync.dropAnswer(item.clientId)} testID={`brief-refused-ok-${item.briefId}`} />
    </View>
  );
}

export const BriefCard = memo(function BriefCard({ sync, id, homeLabel }: { sync: HomeSync; id: string; homeLabel?: string | null }) {
  const { home, status, whoami } = useConnection();
  const brief = useSyncSelector(sync, useMemo(() => briefById(id), [id]));
  const answer = useSyncSelector(sync, useMemo(() => answerFor(id), [id]));
  const plan = useSyncSelector(sync, useMemo(() => planTitle(brief?.run_id), [brief?.run_id]));
  const asker = useSyncSelector(sync, useMemo(() => (s: SyncState) => (brief ? askerOf(brief, s) : ''), [brief]));
  const chat = useSyncSelector(sync, useMemo(() => conversationByRun(brief?.run_id ?? ''), [brief?.run_id]));
  const now = useTicker(true, 60_000);
  const open = useOpenBrief();
  const router = useRouter();
  if (!brief) return null;
  const control = controlOf(brief);
  const allowed = permit(brief, { live: status === 'live', homeName: home?.name ?? 'your computer' });
  const onAnswer = (a: BriefAnswer) => {
    if (answer?.state === 'failed') sync.dropAnswer(answer.clientId);
    sync.answerBrief(brief.id, a, brief.run_id ?? null, answerLabel(brief, a), ANSWER_HOLD.ms);
    haptic('answer');
  };
  const swipe = canSwipe(brief);
  const dismiss = swipe && allowed.ok
    ? {
        label: 'Dismiss',
        danger: true,
        run: () => {
          if (answer?.state === 'failed') sync.dropAnswer(answer.clientId);
          sync.dismissBrief(brief.id, brief.run_id ?? null, dismissLabel(brief), ANSWER_HOLD.ms);
          haptic('answer');
        },
      }
    : null;
  const later = swipe
    ? {
        label: 'Later',
        run: () => {
          sync.snoozeBrief(brief.id, Date.now() + LATER_MS);
          haptic('answer');
        },
      }
    : null;
  const folded = control === 'approval' || control === 'desk' || control === 'actions' || control === 'ack' ? bodyPreview(brief) : '';
  const meta = [homeLabel, kindWord(brief), asker, plan].filter(Boolean).join(' · ');
  return (
    <SwipeRow left={dismiss} right={later} testID={`brief-swipe-${brief.id}`}>
    <View testID={`brief-row-${brief.id}`} style={styles.card}>
      <Pressable onPress={() => open(brief.id)} accessibilityRole="button" accessibilityLabel={`${brief.title}, ${meta}`} testID={`brief-open-${brief.id}`} style={styles.head}>
        <View style={styles.metaRow}>
          <StatusMark status={brief.urgency === 'blocking' ? 'blocking' : 'soon'} />
          <Text variant="meta" numberOfLines={1} style={styles.flex}>{meta}</Text>
          <Text variant="meta">{age(parseTime(brief.created_at), now)}</Text>
        </View>
        <View style={styles.metaRow}>
          <Text variant="heading" numberOfLines={2} style={styles.flex}>{brief.title}</Text>
          {chat ? (
            // The brief's conversation: where the agent that raised it can be asked about it.
            <Pressable testID={`brief-chat-${brief.id}`} accessibilityRole="button" accessibilityLabel="Open its chat" hitSlop={8} onPress={() => router.push(chatHref(sync.getState().homeId, chat.run_id))}>
              <Text variant="secondary" tone={color.text2}>Chat</Text>
            </Pressable>
          ) : null}
        </View>
        {brief.escalation_note ? <Text variant="secondary" numberOfLines={2}>Orchestrator: {brief.escalation_note}</Text> : null}
        {folded ? <Text variant="secondary" numberOfLines={2}>{folded}</Text> : null}
      </Pressable>
      {answer?.state === 'failed' ? <RefusalNote sync={sync} item={answer} /> : null}
      <AnswerControls brief={brief} permit={allowed} allowTerminalInput={!!whoami?.allow_terminal_input} compact onAnswer={onAnswer} onOpen={() => open(brief.id)} />
    </View>
    </SwipeRow>
  );
});

/** A plan's stack: "3 from WF Migration", collapsible. */
export function GroupHead({ sync, item, open, onToggle, homeLabel }: { sync: HomeSync; item: Extract<InboxItem, { type: 'group' }>; open: boolean; onToggle: () => void; homeLabel?: string | null }) {
  const plan = useSyncSelector(sync, useMemo(() => planTitle(item.runId), [item.runId]));
  const title = homeLabel && plan ? `${plan} · ${homeLabel}` : plan;
  return (
    <Pressable onPress={onToggle} testID={`inbox-group-${item.runId}`} accessibilityRole="button" accessibilityState={{ expanded: open }} style={styles.group}>
      <StatusMark status={item.urgency === 'blocking' ? 'blocking' : 'soon'} />
      <Text variant="section" style={styles.flex}>{groupTitle(item.ids.length, title).toUpperCase()}</Text>
      <Text variant="meta">{open ? '˄' : '˅'}</Text>
    </Pressable>
  );
}

export function InboxList({ sync, items }: { sync: HomeSync; items: InboxItem[] }) {
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const toggle = (run: string) => setClosed((c) => {
    const next = new Set(c);
    if (next.has(run)) next.delete(run);
    else next.add(run);
    return next;
  });
  return (
    <View testID="brief-list">
      {items.map((item) =>
        item.type === 'brief' ? (
          <BriefCard key={item.id} sync={sync} id={item.id} />
        ) : (
          <View key={`g-${item.runId}`} testID={`inbox-stack-${item.runId}`}>
            <GroupHead sync={sync} item={item} open={!closed.has(item.runId)} onToggle={() => toggle(item.runId)} />
            {closed.has(item.runId) ? null : item.ids.map((id) => <BriefCard key={id} sync={sync} id={id} />)}
          </View>
        ),
      )}
    </View>
  );
}

/** One card or stack of a home, on that home's connection (status, whoami, answers). */
function HomeEntry({ home, label, item, closed, onToggle }: { home: Home; label: string | null; item: HomeInboxItem; closed: boolean; onToggle: () => void }) {
  const sync = useHomeSync(home.id);
  if (!sync) return null;
  return (
    <ConnectionProvider home={home}>
      {item.type === 'brief' ? (
        <BriefCard sync={sync} id={item.id} homeLabel={label} />
      ) : (
        <View testID={`inbox-stack-${item.runId}`}>
          <GroupHead sync={sync} item={item} open={!closed} onToggle={onToggle} homeLabel={label} />
          {closed ? null : item.ids.map((id) => <BriefCard key={id} sync={sync} id={id} homeLabel={label} />)}
        </View>
      )}
    </ConnectionProvider>
  );
}

/**
 * The Needs-you list of every paired home in one order; each card answers through its own home
 * and, when more than one home is paired, carries the home's name.
 */
export function InboxAcross({ homes, items }: { homes: readonly Home[]; items: readonly HomeInboxItem[] }) {
  const [closed, setClosed] = useState<Set<string>>(new Set());
  const byId = useMemo(() => new Map(homes.map((h) => [h.id, h])), [homes]);
  const labelled = homes.length > 1;
  const toggle = (key: string) =>
    setClosed((c) => {
      const next = new Set(c);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  return (
    <View testID="brief-list">
      {items.map((item) => {
        const home = byId.get(item.homeId);
        if (!home) return null;
        const key = item.type === 'brief' ? `${item.homeId}:${item.id}` : `${item.homeId}:g-${item.runId}`;
        return <HomeEntry key={key} home={home} label={labelled ? home.name : null} item={item} closed={closed.has(key)} onToggle={() => toggle(key)} />;
      })}
    </View>
  );
}

const styles = StyleSheet.create({
  card: { paddingHorizontal: space.l, paddingVertical: space.m, gap: space.s, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  head: { gap: space.xs },
  metaRow: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  flex: { flex: 1, minWidth: 0 },
  group: { flexDirection: 'row', alignItems: 'center', gap: space.s, paddingHorizontal: space.l, paddingTop: space.l, paddingBottom: space.s },
  refusal: { flexDirection: 'row', alignItems: 'center', gap: space.m, padding: space.m, borderRadius: radius.row, backgroundColor: color.bg2, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line3 },
});
