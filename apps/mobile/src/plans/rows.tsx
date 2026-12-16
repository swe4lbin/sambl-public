/*
 * The Plans area's rows in the v6 look: flat 56 px rows with a status mark,
 * one line of title and one quiet line under it, amber only for needs-you
 * counts and red only for failures.
 */
import { memo, type ReactNode } from 'react';
import { Pressable, StyleSheet, View } from 'react-native';
import Svg, { Path } from 'react-native-svg';

import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { color, radius, size, space } from '@/theme/tokens';
import type { SummaryPart } from './collapse';
import type { CoordinatorRow } from './coordinators';
import type { AgentRow, CheckRow, Mark, PlanRow, StepRow } from './model';

/** A pressable two-line row: mark, title with its right side, a second line with its right side. */
function Row({ mark, markLabel, title, right, line, lineRight, onPress, testID, label, children, nested }: {
  mark: Mark;
  markLabel?: string;
  title: string;
  right?: ReactNode;
  line?: string | null;
  lineRight?: ReactNode;
  onPress?: () => void;
  testID: string;
  label: string;
  children?: ReactNode;
  /** A subplan: indented under its plan. */
  nested?: boolean;
}) {
  const body = (
    <>
      <View style={styles.main}>
        <View style={styles.mark}>
          <StatusMark status={mark} label={markLabel} />
        </View>
        <View style={styles.body}>
          <View style={styles.line}>
            <Text numberOfLines={1} style={styles.title}>{title}</Text>
            {right}
          </View>
          {line || lineRight ? (
            <View style={styles.line}>
              <Text variant="secondary" numberOfLines={1} style={styles.title} testID={`${testID}-line`}>{line ?? ''}</Text>
              {lineRight}
            </View>
          ) : null}
        </View>
      </View>
      {children}
    </>
  );
  // No action: a plain View, so controls inside it (Accept, Terminal) stay enabled.
  if (!onPress) {
    return (
      <View testID={testID} accessibilityLabel={label} style={[styles.row, nested && styles.nested]}>
        {body}
      </View>
    );
  }
  return (
    <Pressable testID={testID} onPress={onPress} accessibilityRole="button" accessibilityLabel={label} style={({ pressed }) => [styles.row, nested && styles.nested, pressed && styles.pressed]}>
      {body}
    </Pressable>
  );
}

const Meta = ({ children, tone, testID }: { children: string; tone?: string; testID?: string }) => (
  <Text variant="meta" tone={tone} testID={testID}>{children}</Text>
);

/** A pushpin on a 24-unit grid, as on the desktop (PlanContact.tsx). */
const PIN_PATH = 'M9.5 4.5h5l-.8 5.5 2.8 3H7.5l2.8-3-.8-5.5ZM12 13v6.5';

/** The small faint pin on a kept plan's row (and next to the plan screen's Keep toggle). */
export function PinMark({ testID, tone = color.faint, size: side = 13 }: { testID?: string; tone?: string; size?: number }) {
  return (
    <View testID={testID} accessible accessibilityLabel="Kept" style={styles.pin}>
      <Svg width={side} height={side} viewBox="0 0 24 24">
        <Path d={PIN_PATH} stroke={tone} strokeWidth={1.8} fill="none" strokeLinecap="round" strokeLinejoin="round" />
      </Svg>
    </View>
  );
}

export const PlanListRow = memo(function PlanListRow({ row, onPress }: { row: PlanRow; onPress: (row: PlanRow) => void }) {
  return (
    <Row
      testID={`plan-row-${row.runId}`}
      mark={row.mark}
      markLabel={row.statusWord}
      title={row.title}
      right={
        <View style={styles.right}>
          {row.kept ? <PinMark testID={`plan-kept-${row.runId}`} /> : null}
          {row.needsYou ? <Meta tone={color.want} testID={`plan-needs-${row.runId}`}>{`● ${row.needsYou}`}</Meta> : null}
          <Meta>{row.progress}</Meta>
        </View>
      }
      line={row.now}
      lineRight={<Meta tone={color.faint} testID={`plan-contact-${row.runId}`}>{row.contact.text}</Meta>}
      nested={row.nested}
      onPress={() => onPress(row)}
      label={`${row.nested ? 'Subplan: ' : ''}${row.title}. ${row.statusWord}. ${row.progress} steps.${row.needsYou ? ` ${row.needsYou} need you.` : ''}${row.kept ? ' Kept.' : ''} ${row.now}. ${row.contact.detail}.`}
    />
  );
});

/**
 * A Coordinator on top of the Plans tab: its state mark, "Coordinator · workspace", the amber
 * needs-you count and its unread replies; Terminal › when it has a pane. A tap opens its chat.
 */
export const CoordinatorListRow = memo(function CoordinatorListRow({ row, onPress, onTerminal, actions }: {
  row: CoordinatorRow;
  onPress: (row: CoordinatorRow) => void;
  onTerminal: ((row: CoordinatorRow) => void) | null;
  actions?: ReactNode;
}) {
  return (
    <Row
      testID={`coordinator-row-${row.runId}`}
      mark={row.mark}
      markLabel={row.state}
      title={row.title}
      right={
        <View style={styles.right}>
          {row.needsYou ? <Meta tone={color.want} testID={`coordinator-needs-${row.runId}`}>{`● ${row.needsYou}`}</Meta> : null}
          {row.unread ? (
            <View style={styles.count} testID={`coordinator-unread-${row.runId}`}>
              <Meta tone={color.text}>{row.unread > 99 ? '99+' : String(row.unread)}</Meta>
            </View>
          ) : null}
        </View>
      }
      line={row.sleeping || !row.paneId ? `${row.state} · a message wakes it` : row.state}
      lineRight={
        onTerminal && row.paneId ? (
          <Pressable testID={`coordinator-terminal-${row.runId}`} accessibilityRole="link" accessibilityLabel="Open its terminal" hitSlop={8} onPress={() => onTerminal(row)}>
            <Text variant="secondary" tone={color.text2}>Terminal ›</Text>
          </Pressable>
        ) : undefined
      }
      onPress={() => onPress(row)}
      label={`${row.title}. ${row.state}.${row.unread ? ` ${row.unread} unread.` : ''}${row.needsYou ? ` ${row.needsYou} need you.` : ''} Opens its chat.`}
    >
      {actions}
    </Row>
  );
});

/**
 * A workspace's head on the Plans tab: a tap folds or unfolds its plans; the chevron says which.
 * Folded, it still says how many plans it holds and how many need the user, failed or run.
 */
export function WorkspaceHead({ title, collapsed, summary, onToggle, testID }: { title: string; collapsed: boolean; summary: readonly SummaryPart[]; onToggle: () => void; testID: string }) {
  return (
    <Pressable
      testID={testID}
      onPress={onToggle}
      accessibilityRole="button"
      accessibilityLabel={`${title}. ${summary.map((p) => p.text).join(', ')}`}
      accessibilityHint={collapsed ? 'Shows its plans' : 'Hides its plans'}
      accessibilityState={{ expanded: !collapsed }}
      style={({ pressed }) => [styles.head, pressed && styles.pressed]}
    >
      <View style={styles.headLine}>
        <Text variant="section" tone={color.faint} style={styles.chevron} testID={`${testID}-chevron`}>{collapsed ? '▸' : '▾'}</Text>
        <Text variant="section" numberOfLines={1} style={styles.headTitle}>{title.toUpperCase()}</Text>
      </View>
      {collapsed ? (
        <Text variant="meta" numberOfLines={1} style={styles.summary} testID={`${testID}-summary`}>
          {summary.map((part, i) => (
            <Text key={part.text} variant="meta" tone={part.tone === 'want' ? color.want : part.tone === 'bad' ? color.bad : undefined}>
              {i ? ` · ${part.text}` : part.text}
            </Text>
          ))}
        </Text>
      ) : null}
    </Pressable>
  );
}

export function StepListRow({ row, onPress, actions }: { row: StepRow; onPress?: () => void; actions?: ReactNode }) {
  const line = [row.waits ?? (row.worker ? [row.worker, row.running].filter(Boolean).join(' · ') : null)].filter(Boolean).join('');
  return (
    <Row
      testID={`step-row-${row.stageId}`}
      mark={row.mark}
      markLabel={row.statusWord}
      title={`${row.number}  ${row.title}`}
      right={
        <View style={styles.right}>
          <Meta tone={row.mark === 'failed' ? color.bad : row.mark === 'blocking' ? color.want : undefined} testID={`step-status-${row.stageId}`}>{row.statusWord}</Meta>
          {row.progress ? <Meta>{row.progress}</Meta> : null}
        </View>
      }
      line={line || row.kind}
      onPress={onPress}
      label={`Step ${row.number}, ${row.title}. ${row.statusWord}.${row.progress ? ` ${row.progress}.` : ''}${line ? ` ${line}.` : ''}`}
    >
      {actions}
    </Row>
  );
}

export function CheckListRow({ row, onPress }: { row: CheckRow; onPress: () => void }) {
  return (
    <Row
      testID={`check-row-${row.check.id}`}
      mark={row.mark}
      markLabel={row.word}
      title={row.title}
      right={<Meta>{row.time}</Meta>}
      line={row.line}
      lineRight={<Meta tone={row.mark === 'failed' ? color.bad : undefined}>{row.word}</Meta>}
      onPress={onPress}
      label={`${row.title}. ${row.word}, ${row.time}. ${row.line}`}
    />
  );
}

export function AgentListRow({ row, onTerminal, actions }: { row: AgentRow; onTerminal: () => void; actions?: ReactNode }) {
  return (
    <Row
      testID={`agent-row-${row.agentId}`}
      mark={row.mark}
      markLabel={row.activity}
      title={row.role === 'coordinator' || row.title.toLowerCase().startsWith(row.roleLabel.toLowerCase()) ? row.title : `${row.roleLabel} · ${row.title}`}
      right={
        <View style={styles.right}>
          {row.account ? (
            <View style={styles.account} testID={`agent-account-${row.agentId}`}>
              <Meta tone={color.text2}>{row.account}</Meta>
            </View>
          ) : null}
          <Meta tone={row.mark === 'blocking' ? color.want : undefined} testID={`agent-activity-${row.agentId}`}>{row.activity}</Meta>
        </View>
      }
      line={row.line}
      lineRight={
        <Pressable testID={`agent-terminal-${row.agentId}`} accessibilityRole="link" accessibilityLabel="Open its terminal" hitSlop={8} onPress={onTerminal}>
          <Text variant="secondary" tone={color.text2}>Terminal ›</Text>
        </Pressable>
      }
      label={`${row.roleLabel} ${row.title}. ${row.activity}.${row.account ? ` Claude account ${row.account}.` : ''}${row.line ? ` ${row.line}.` : ''}`}
    >
      {actions}
    </Row>
  );
}

/** Small buttons under a row (Accept, Reject; Sleep, Wake), with a refusal's text after them. */
export function RowActions({ children, error, testID }: { children: ReactNode; error?: string; testID?: string }) {
  return (
    <View style={styles.actions} testID={testID}>
      <View style={styles.actionButtons}>{children}</View>
      {error ? <Text variant="secondary" tone={color.bad} testID={testID ? `${testID}-error` : undefined}>{error}</Text> : null}
    </View>
  );
}


/** The plan's step bar: one segment per accepted step, done solid, running half, failed red, pending dim. */
export function SegmentBar({ segments }: { segments: readonly ('done' | 'running' | 'failed' | 'pending')[] }) {
  if (!segments.length) return null;
  return (
    <View style={styles.bar} testID="plan-segments" accessibilityLabel={`${segments.filter((s) => s === 'done').length} of ${segments.length} steps done`}>
      {segments.map((s, i) => (
        <View key={i} style={[styles.segment, s === 'done' ? styles.segDone : s === 'running' ? styles.segRunning : s === 'failed' ? styles.segFailed : styles.segPending]} />
      ))}
    </View>
  );
}

const styles = StyleSheet.create({
  row: {
    minHeight: size.row,
    paddingHorizontal: space.l,
    paddingVertical: space.s,
    gap: space.s,
    justifyContent: 'center',
    borderBottomWidth: StyleSheet.hairlineWidth,
    borderBottomColor: color.line2,
  },
  // The subplan's mark lines up under its plan's title, as the desktop nests them.
  nested: { paddingLeft: space.l + 20 + space.m },
  pressed: { backgroundColor: color.bg3 },
  main: { flexDirection: 'row', alignItems: 'center', gap: space.m },
  mark: { width: 20, alignItems: 'center' },
  body: { flex: 1, minWidth: 0, gap: 2 },
  line: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  title: { flex: 1 },
  right: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  pin: { flexShrink: 0 },
  actions: { paddingLeft: 20 + space.m, gap: space.xs },
  account: { paddingHorizontal: 6, borderRadius: radius.pill, backgroundColor: color.ghost },
  count: { minWidth: 22, height: 22, paddingHorizontal: 6, borderRadius: radius.pill, backgroundColor: color.ghost, alignItems: 'center', justifyContent: 'center' },
  head: { paddingHorizontal: space.l, paddingTop: space.xl, paddingBottom: space.s, gap: 2 },
  headLine: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  chevron: { width: 12 },
  headTitle: { flex: 1 },
  summary: { paddingLeft: 12 + space.s },
  actionButtons: { flexDirection: 'row', gap: space.s, flexWrap: 'wrap' },
  bar: { flexDirection: 'row', gap: 3, height: 4 },
  segment: { flex: 1, borderRadius: radius.row / 3 },
  segDone: { backgroundColor: color.text2 },
  segRunning: { backgroundColor: color.run, opacity: 0.6 },
  segFailed: { backgroundColor: color.bad },
  segPending: { backgroundColor: color.ghost },
});
