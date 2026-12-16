/*
 * The Claude usage meter on the Plans tab (docs/investigations/2026-12-
 * usage-display.md), as the desktop's sidebar meter: per account two thin
 * bars, "5h 42% · resets 4pm" and "week 61% · resets Dec 17", with "as of
 * 10:12" muted. Neutral grey; amber only near a limit, red at a hit. The
 * account name shows only with more than one account; nothing shows while
 * the home sends no usage (before the first reading, an older Sambl).
 * A tap opens the breakdown sheet: who spent the tokens.
 */
import { memo, useCallback, useEffect, useMemo, useState } from 'react';
import { Pressable, ScrollView, StyleSheet, View } from 'react-native';

import type { HomeChat } from '@/chat/model';
import { Button } from '@/components/Button';
import { Chip, ChipRow } from '@/components/Chip';
import { Sheet } from '@/components/Sheet';
import { Text } from '@/components/Text';
import type { HomeSync } from '@/sync/home-sync';
import { useHomeSync } from '@/sync/react';
import { color, radius, space } from '@/theme/tokens';
import type { ClaudeAccountStatus, UsageSnapshot } from '@/wire/app';
import type { UsagePane, UsagePlan, UsageReport } from '@/wire/usage_report';
import {
  accountName, accountStateText, accountsOf, asOfTime, BREAKDOWN_WINDOWS, meterAccount, meterAccounts, paneLabel, rankedPanes, rankedPlans, reportAccount, sharePct, tokenCount, usageOf, usd,
  type BreakdownWindow, type MeterAccount, type MeterState, type MeterWindow,
} from './model';

const TONE: Record<MeterState, string> = { unknown: color.sec, reset: color.sec, normal: color.sec, near: color.want, hit: color.bad };
const FILL: Record<MeterState, string> = { unknown: color.run, reset: color.run, normal: color.run, near: color.want, hit: color.bad };

/** Asks the home for the breakdown of one window (`usage`, read-only: phones may send it). */
export type LoadUsage = (window: '5h' | '7d' | 'plan') => Promise<UsageReport>;

/** The meters of the homes the Plans tab shows (all, or the chosen one); the home's name only with several. */
export function UsageMeters({ homes, filter, now }: { homes: readonly HomeChat[]; filter: string; now: number }) {
  const shown = homes.filter((h) => (filter === 'all' || h.homeId === filter) && usageOf(h.state.data.reads.plans.data));
  if (!shown.length) return null;
  return (
    <View testID="usage-meters">
      {shown.map((h) => (
        <HomeUsageMeter key={h.homeId} homeId={h.homeId} homeName={shown.length > 1 ? h.homeName : null} usage={usageOf(h.state.data.reads.plans.data)!} accounts={accountsOf(h.state.data.reads.plans.data)} now={now} />
      ))}
    </View>
  );
}

/** One home's meter and its breakdown sheet, sent through that home's engine. */
const HomeUsageMeter = memo(function HomeUsageMeter({ homeId, homeName, usage, accounts, now }: { homeId: string; homeName: string | null; usage: UsageSnapshot; accounts: ClaudeAccountStatus[]; now: number }) {
  const sync = useHomeSync(homeId);
  const [open, setOpen] = useState(false);
  const load = useCallback<LoadUsage>((window) => runUsage(sync, window), [sync]);
  return (
    <>
      <UsageMeter usage={usage} now={now} title={homeName} onPress={() => setOpen(true)} testID={`usage-meter-${homeId}`} />
      {/* Mounted while open only: each opening reads the breakdown afresh. */}
      {open ? <UsageSheet usage={usage} accounts={accounts} now={now} load={load} onClose={() => setOpen(false)} /> : null}
    </>
  );
});

function runUsage(sync: HomeSync | null, window: '5h' | '7d' | 'plan'): Promise<UsageReport> {
  if (!sync) return Promise.reject(new Error('This computer is not paired'));
  return sync.run<UsageReport>({ kind: 'usage', window });
}

/** The compact meter: one block per account, the whole of it one button. */
export function UsageMeter({ usage, now, title, onPress, testID }: { usage: UsageSnapshot; now: number; title?: string | null; onPress: () => void; testID?: string }) {
  const accounts = useMemo(() => meterAccounts(usage, now), [usage, now]);
  if (!accounts.length) return null;
  const label = ['Claude usage', title, ...accounts.flatMap((a) => [a.name, ...a.windows.map((w) => w.text)])].filter(Boolean).join('. ');
  return (
    <Pressable
      testID={testID}
      onPress={onPress}
      accessibilityRole="button"
      accessibilityLabel={label}
      accessibilityHint="Shows who spent it"
      style={({ pressed }) => [styles.meter, pressed && styles.pressed]}
    >
      {title ? <Text variant="section">{title.toUpperCase()}</Text> : null}
      {accounts.map((account) => <MeterBlock key={account.account || 'own'} account={account} />)}
    </Pressable>
  );
}

/** One account: its name (with several), the 5h and week bars, "as of" beside the first. */
export function MeterBlock({ account }: { account: MeterAccount }) {
  const testName = account.name ?? 'own';
  return (
    <View style={styles.account} testID={`usage-account-${testName}`}>
      {account.name ? <Text variant="meta" tone={color.text2} numberOfLines={1}>{account.name}</Text> : null}
      {account.windows.map((w, i) => <MeterBar key={w.key} window={w} asOf={i === 0 ? account.asOf : null} testID={`usage-window-${testName}-${w.key}`} />)}
    </View>
  );
}

function MeterBar({ window: w, asOf, testID }: { window: MeterWindow; asOf: string | null; testID: string }) {
  return (
    <View style={styles.window}>
      <View style={styles.windowLine}>
        <Text variant="meta" tone={TONE[w.state]} style={styles.windowText} testID={testID}>{w.text}</Text>
        {asOf ? <Text variant="meta" tone={color.faint}>as of {asOf}</Text> : null}
      </View>
      <View style={styles.track}>
        {w.pct !== null ? <View testID={`${testID}-fill`} style={[styles.fill, { width: `${w.pct}%`, backgroundColor: FILL[w.state] }]} /> : null}
      </View>
    </View>
  );
}

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * Who spent the tokens: an account switch (with several), a window switch
 * (5h / week / plan lifetime), plans by their share of tokens, each opening
 * to its panes and roles, then "outside Sambl" and "cloud: not measured".
 * The API-price estimate is a muted second column, never the number a row
 * is ranked by.
 */
export function UsageSheet({ usage, accounts = [], now, load, onClose }: { usage: UsageSnapshot; accounts?: ClaudeAccountStatus[]; now: number; load: LoadUsage; onClose: () => void }) {
  const meters = useMemo(() => meterAccounts(usage, now), [usage, now]);
  const [window, setWindow] = useState<BreakdownWindow>('five_hour');
  const [account, setAccount] = useState<string | null>(meters[0]?.account ?? null);
  const [report, setReport] = useState<UsageReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let alive = true;
    setError(null);
    const arg = BREAKDOWN_WINDOWS.find((w) => w.key === window)?.arg ?? '5h';
    load(arg).then(
      (found) => alive && setReport(found),
      (e: unknown) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [window, load, attempt]);

  const shown = reportAccount(report, account);
  const current = shown?.account ?? account;
  // A report of the window before the switch stays off screen until the new one comes.
  const spend = shown?.spend.window === window ? shown.spend : null;
  const plans = useMemo(() => rankedPlans(spend), [spend]);
  const names = report?.accounts.map((a) => a.account) ?? meters.map((a) => a.account);
  const meter = meters.find((a) => a.account === current) ?? (shown ? meterAccount(shown, now, false) : meters[0]);
  const toggle = (runId: string) => setExpanded((was) => ({ ...was, [runId]: !was[runId] }));

  return (
    <Sheet visible title="Claude usage" onClose={onClose} tall testID="usage-sheet">
      <ScrollView contentContainerStyle={styles.sheetBody}>
        {accounts.length ? <ClaudeAccountsList accounts={accounts} /> : null}
        {names.length > 1 ? (
          <View testID="usage-accounts">
            <ChipRow>
              {names.map((name) => (
                <Chip key={name} label={accountName(name)} selected={name === current} onPress={() => setAccount(name)} testID={`usage-account-chip-${accountName(name)}`} />
              ))}
            </ChipRow>
          </View>
        ) : null}
        {meter ? <View style={styles.sheetMeter}><MeterBlock account={{ ...meter, name: null }} /></View> : null}
        <View testID="usage-windows">
          <ChipRow>
            {BREAKDOWN_WINDOWS.map((w) => (
              <Chip key={w.key} label={w.label} selected={w.key === window} onPress={() => setWindow(w.key)} testID={`usage-window-chip-${w.arg}`} />
            ))}
          </ChipRow>
        </View>
        {error ? (
          <View style={styles.note}>
            <Text variant="secondary" tone={color.bad} accessibilityRole="alert" testID="usage-error">{error}</Text>
            <View style={styles.retry}><Button label="Try again" onPress={() => setAttempt((n) => n + 1)} testID="usage-retry" /></View>
          </View>
        ) : !spend ? (
          <Text variant="secondary" tone={color.faint} style={styles.note} testID="usage-loading">Loading…</Text>
        ) : (
          <View testID="usage-breakdown">
            <View style={styles.cols}>
              <Text variant="meta" tone={color.faint} style={styles.colsLeft}>share of tokens</Text>
              <Text variant="meta" tone={color.faint} style={styles.colsRight} accessibilityHint={spend.estimate} testID="usage-usd-head">API-price estimate (not billed)</Text>
            </View>
            {plans.map((plan) => <PlanRow key={plan.run_id} plan={plan} open={!!expanded[plan.run_id]} onToggle={toggle} />)}
            {plans.length ? null : <Text variant="secondary" tone={color.faint} style={styles.note} testID="usage-no-plans">No plan spent tokens in this window.</Text>}
            <ShareRow label="outside Sambl" share={spend.outside_sambl.share} usdValue={spend.outside_sambl.api_usd_estimate} testID="usage-outside" />
            <View style={styles.row} testID="usage-cloud">
              <View style={styles.rowLine}>
                <View style={styles.caret} />
                <Text variant="secondary" tone={color.text2} style={styles.rowTitle}>cloud: not measured</Text>
                <Text variant="meta" tone={color.faint} style={styles.pct}>-</Text>
                <View style={styles.usd} />
              </View>
            </View>
            <Text variant="meta" tone={color.faint} style={styles.foot} testID="usage-foot">
              {tokenCount(spend.total_tokens)} tokens
              {spend.scanned_at && Number.isFinite(Date.parse(spend.scanned_at)) ? ` · scanned ${asOfTime(Date.parse(spend.scanned_at))}` : ''}
              {spend.backfilling ? ' · still reading the last 7 days' : ''}
            </Text>
          </View>
        )}
      </ScrollView>
    </Sheet>
  );
}

/**
 * The home's Claude accounts, read-only: label, state (tinted only when one
 * needs setup or is a duplicate), who it is signed in as and its folder.
 * Adding, renaming and signing in happen at the PC (Settings › Claude accounts).
 */
export function ClaudeAccountsList({ accounts }: { accounts: ClaudeAccountStatus[] }) {
  return (
    <View testID="claude-accounts" style={styles.accounts}>
      <Text variant="section">CLAUDE ACCOUNTS</Text>
      {accounts.map((account) => {
        const needs = account.state === 'needs-setup' || account.state === 'duplicate';
        const who = [account.email, account.organization].filter(Boolean).join(' · ');
        return (
          <View key={account.id} style={styles.accountRow} testID={`claude-account-${account.id}`}>
            <View style={styles.rowLine}>
              <Text variant="secondary" tone={color.text} numberOfLines={1} style={styles.rowTitle}>{account.label}{account.default ? ' (default)' : ''}</Text>
              <Text variant="meta" tone={needs ? color.want : color.text2} testID={`claude-account-state-${account.id}`}>{accountStateText(account)}</Text>
            </View>
            {who ? <Text variant="meta" tone={color.text2} numberOfLines={1}>{who}</Text> : null}
            <Text variant="meta" tone={color.faint} numberOfLines={1}>{account.folder}</Text>
          </View>
        );
      })}
      <Text variant="meta" tone={color.faint}>Add accounts and sign in at the PC: Settings › Claude accounts.</Text>
    </View>
  );
}

/** A plan: caret, title, share and the muted estimate over its bar; a tap opens its panes. */
const PlanRow = memo(function PlanRow({ plan, open, onToggle }: { plan: UsagePlan; open: boolean; onToggle: (runId: string) => void }) {
  const title = plan.title || plan.run_id;
  return (
    <View testID={`usage-plan-${plan.run_id}`}>
      <Pressable
        onPress={() => onToggle(plan.run_id)}
        accessibilityRole="button"
        accessibilityState={{ expanded: open }}
        accessibilityLabel={`${title}, ${sharePct(plan.share)} of tokens`}
        testID={`usage-plan-row-${plan.run_id}`}
        style={({ pressed }) => [styles.row, pressed && styles.pressed]}
      >
        <View style={styles.rowLine}>
          <Text variant="meta" tone={color.faint} style={styles.caret}>{open ? '▾' : '▸'}</Text>
          <Text variant="secondary" tone={color.text} numberOfLines={1} style={styles.rowTitle}>{title}</Text>
          <Text variant="meta" tone={color.text2} style={styles.pct}>{sharePct(plan.share)}</Text>
          <Text variant="meta" tone={color.faint} style={styles.usd}>{usd(plan.api_usd_estimate)}</Text>
        </View>
        <ShareBar share={plan.share} />
      </Pressable>
      {open ? (
        <View testID={`usage-panes-${plan.run_id}`} style={styles.panes}>
          {rankedPanes(plan).map((pane, i) => <PaneRow key={`${pane.pane_id ?? 'none'}-${i}`} pane={pane} />)}
        </View>
      ) : null}
    </View>
  );
});

function PaneRow({ pane }: { pane: UsagePane }) {
  return (
    <View style={styles.paneRow} testID={`usage-pane-${pane.pane_id ?? pane.role}`}>
      <View style={styles.rowLine}>
        <Text variant="meta" tone={color.sec} numberOfLines={1} style={styles.rowTitle}>{paneLabel(pane)}</Text>
        <Text variant="meta" tone={color.text2} style={styles.pct}>{sharePct(pane.share)}</Text>
        <Text variant="meta" tone={color.faint} style={styles.usd}>{usd(pane.api_usd_estimate)}</Text>
      </View>
      <ShareBar share={pane.share} under="label" />
    </View>
  );
}

function ShareRow({ label, share, usdValue, testID }: { label: string; share: number; usdValue?: number | null; testID: string }) {
  return (
    <View style={styles.row} testID={testID}>
      <View style={styles.rowLine}>
        <View style={styles.caret} />
        <Text variant="secondary" tone={color.text2} style={styles.rowTitle}>{label}</Text>
        <Text variant="meta" tone={color.text2} style={styles.pct}>{sharePct(share)}</Text>
        <Text variant="meta" tone={color.faint} style={styles.usd}>{usd(usdValue)}</Text>
      </View>
      <ShareBar share={share} />
    </View>
  );
}

/** A share's bar under the row's title (past the caret), or right under a pane's label. */
function ShareBar({ share, under = 'title' }: { share: number; under?: 'title' | 'label' }) {
  return (
    <View style={[styles.track, styles.shareTrack, under === 'title' && styles.pastCaret]}>
      <View style={[styles.fill, { width: `${Math.max(0, Math.min(1, share)) * 100}%`, backgroundColor: color.run }]} />
    </View>
  );
}

const CARET = 14;

const styles = StyleSheet.create({
  meter: { paddingHorizontal: space.l, paddingVertical: space.s, gap: space.m },
  pressed: { backgroundColor: color.bg3 },
  account: { gap: space.xs },
  window: { gap: 3 },
  windowLine: { flexDirection: 'row', alignItems: 'baseline', gap: space.s },
  windowText: { flex: 1, flexShrink: 1 },
  track: { height: 3, borderRadius: radius.row / 3, backgroundColor: color.line3, overflow: 'hidden' },
  fill: { height: 3, borderRadius: radius.row / 3 },
  sheetBody: { paddingBottom: space.xl },
  sheetMeter: { paddingHorizontal: space.l, paddingVertical: space.xs },
  note: { paddingHorizontal: space.l, paddingVertical: space.m, gap: space.s },
  retry: { flexDirection: 'row' },
  cols: { flexDirection: 'row', alignItems: 'flex-end', gap: space.s, paddingHorizontal: space.l, paddingTop: space.s, paddingBottom: space.xs },
  colsLeft: { flex: 1 },
  colsRight: { flexShrink: 1, textAlign: 'right' },
  row: { paddingHorizontal: space.l, paddingVertical: space.s, gap: 4, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  rowLine: { flexDirection: 'row', alignItems: 'center', gap: space.s },
  caret: { width: CARET },
  rowTitle: { flex: 1, minWidth: 0 },
  pct: { minWidth: 36, textAlign: 'right' },
  usd: { width: 64, textAlign: 'right' },
  shareTrack: { marginRight: 64 + space.s },
  pastCaret: { marginLeft: CARET + space.s },
  panes: { paddingBottom: space.xs, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  paneRow: { paddingLeft: space.l + CARET + space.s, paddingRight: space.l, paddingVertical: 6, gap: 3 },
  foot: { paddingHorizontal: space.l, paddingTop: space.m },
  accounts: { paddingHorizontal: space.l, paddingVertical: space.s, gap: space.s },
  accountRow: { gap: 2, paddingVertical: space.xs, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
});
