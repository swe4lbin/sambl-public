/*
 * New plan (app-design, "New plan"): home and workspace (the active home and
 * the workspace of its newest plan by default), a title, the request (several
 * lines; dictation works in it), and Start now or Create only; or a session
 * with its agent CLI. Create sends what the desktop and `sambl plan create` +
 * `sambl plan start` send (create.ts), then opens the new plan and its
 * orchestrator's chat. Terminal-level on the daemon: without "Allow terminal
 * input" the sheet says so and Create stays off.
 */
import { type ReactNode, useEffect, useMemo, useState } from 'react';
import { ScrollView, StyleSheet, TextInput, View } from 'react-native';

import { Button } from '@/components/Button';
import { Chip, ChipRow } from '@/components/Chip';
import { EmptyState } from '@/components/EmptyState';
import { haptic } from '@/components/feedback';
import { Text } from '@/components/Text';
import { TextField } from '@/components/TextField';
import { useHomeSync, useSyncSelector } from '@/sync/react';
import { planDetail, planPath, terminalAllowed, viewSlot } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { color, font, radius, space } from '@/theme/tokens';
import type { AppPlanCard } from '@/wire/app';
import type { AgentCli } from '@/wire/command';
import { createCommand, createdRunId, createProblem, followUp, REQUEST_MAX, workspaceChoices, type NewKind, type NewPlan } from './create';
import { useWatchView } from './hooks';

const NO_PLANS: readonly AppPlanCard[] = [];
const selectPlans = (s: SyncState) => s.data.reads.plans.data?.plans ?? NO_PLANS;
const selectLive = (s: SyncState) => s.status === 'live';
const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export interface Created {
  homeId: string;
  runId: string;
  kind: NewKind;
  /** Started (a plan with Start now, or a session). */
  started: boolean;
}

export function NewPlanView({ homes, initialHomeId, onCreated }: { homes: readonly { id: string; name: string }[]; initialHomeId: string | null; onCreated: (created: Created) => void }) {
  const [homeId, setHomeId] = useState<string | null>(initialHomeId ?? homes[0]?.id ?? null);
  const sync = useHomeSync(homeId);
  const cards = useSyncSelector(sync, selectPlans);
  const workspaces = useMemo(() => workspaceChoices(cards), [cards]);
  const [workspaceId, setWorkspaceId] = useState<string | null>(null);
  const workspace = workspaces.find((w) => w.id === workspaceId) ?? workspaces[0] ?? null;
  // The workspace's folder: in the detail of one of its plans.
  const path = workspace ? planPath(workspace.runId) : null;
  useWatchView(sync, path);
  const detail = useSyncSelector(sync, useMemo(() => planDetail(workspace?.runId ?? ''), [workspace?.runId]));
  const slot = useSyncSelector(sync, useMemo(() => viewSlot(path ?? ''), [path]));
  const terminal = useSyncSelector(sync, terminalAllowed);
  const live = useSyncSelector(sync, selectLive);
  // Terminal input may have been allowed on the computer just now.
  useEffect(() => void sync?.refreshWhoami(), [sync, live]);

  const [kind, setKind] = useState<NewKind>('plan');
  const [title, setTitle] = useState('');
  const [request, setRequest] = useState('');
  const [start, setStart] = useState(true);
  const [cli, setCli] = useState<AgentCli>('claude');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Made, but its start or notes were refused: the plan is there all the same.
  const [made, setMade] = useState<Created | null>(null);

  const root = detail?.run.root ?? '';
  const rootError = slot?.missing ? 'Sambl on this computer did not say where this workspace is: update it, or create the plan at the computer.' : detail && !root ? 'This workspace has no folder to start a plan in.' : null;
  const plan: NewPlan = { kind, title, root, request, start, cli };
  const problem = createProblem(plan, { terminal, live, rootError });
  const pickHome = (id: string) => {
    setHomeId(id);
    setWorkspaceId(null);
    setError(null);
  };

  const create = async () => {
    if (!sync || !homeId || problem || busy) return;
    setBusy(true);
    setError(null);
    try {
      const runId = createdRunId(await sync.run(createCommand(plan)));
      if (!runId) throw new Error('The computer did not say which plan it made: update Sambl on it.');
      const created: Created = { homeId, runId, kind, started: kind === 'session' || start };
      const next = followUp(plan, runId);
      if (next) {
        try {
          await sync.run(next);
        } catch (e) {
          setMade({ ...created, started: false });
          setError(`${kind === 'plan' && start ? 'Created, but not started' : 'Created, but the request was not kept'}: ${errorText(e)}`);
          return;
        }
      }
      haptic('answer');
      onCreated(created);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  if (!homes.length) {
    return <EmptyState testID="new-plan-no-home" title="No computer paired" detail="Pair a computer first; its workspaces show here." />;
  }
  const verb = kind === 'session' ? 'Start session' : start ? 'Create and start' : 'Create';
  const length = request.trim().length;
  return (
    <ScrollView testID="screen-new-plan" contentContainerStyle={styles.content} keyboardShouldPersistTaps="handled">
      {homes.length > 1 ? (
        <Field label="Home">
          <ChipRow>
            {homes.map((h) => <Chip key={h.id} label={h.name} selected={h.id === homeId} onPress={() => pickHome(h.id)} testID={`new-plan-home-${h.id}`} />)}
          </ChipRow>
        </Field>
      ) : null}
      <Field label="Workspace">
        {workspaces.length ? (
          <ChipRow>
            {workspaces.map((w) => <Chip key={w.id} label={w.name} selected={w.id === workspace?.id} onPress={() => setWorkspaceId(w.id)} testID={`new-plan-workspace-${w.name}`} />)}
          </ChipRow>
        ) : (
          <Text variant="secondary" style={styles.inset} testID="new-plan-no-workspace">{sync && !live ? 'Connecting…' : 'No workspace on this computer yet: create its first plan at the computer.'}</Text>
        )}
      </Field>
      <Field label="What">
        <ChipRow>
          <Chip label="Plan" selected={kind === 'plan'} onPress={() => setKind('plan')} testID="new-plan-kind-plan" />
          <Chip label="Session" selected={kind === 'session'} onPress={() => setKind('session')} testID="new-plan-kind-session" />
        </ChipRow>
      </Field>
      <View style={styles.inset}>
        <TextField
          label={kind === 'session' ? 'Title (optional)' : 'Title'}
          value={title}
          onChangeText={setTitle}
          placeholder={kind === 'session' ? 'Look into the flaky login test' : 'Retry policy for case notes'}
          autoCapitalize="sentences"
          autoCorrect
          returnKeyType="next"
          testID="new-plan-title"
        />
      </View>
      {kind === 'plan' ? (
        <>
          <View style={[styles.inset, styles.gap]}>
            <Text variant="secondary">Request</Text>
            <TextInput
              testID="new-plan-request"
              accessibilityLabel="Request: what the orchestrator should plan"
              value={request}
              onChangeText={setRequest}
              placeholder="What should this plan do? Its orchestrator plans the steps from it."
              placeholderTextColor={color.faint}
              multiline
              textAlignVertical="top"
              autoCapitalize="sentences"
              autoCorrect
              style={styles.request}
            />
            <Text variant="meta" tone={length > REQUEST_MAX ? color.bad : undefined}>{length > REQUEST_MAX * 0.8 ? `${length} / ${REQUEST_MAX}` : ' '}</Text>
          </View>
          <Field label="When">
            <ChipRow>
              <Chip label="Start now" selected={start} onPress={() => setStart(true)} testID="new-plan-start-now" />
              <Chip label="Create only" selected={!start} onPress={() => setStart(false)} testID="new-plan-create-only" />
            </ChipRow>
            <Text variant="secondary" tone={color.faint} style={styles.inset}>
              {start ? 'Its orchestrator starts and plans the steps from the request.' : 'Start it later from the plan. The request is kept as its notes.'}
            </Text>
          </Field>
        </>
      ) : (
        <Field label="Agent">
          <ChipRow>
            <Chip label="Claude Code" selected={cli === 'claude'} onPress={() => setCli('claude')} testID="new-plan-cli-claude" />
            <Chip label="omp" selected={cli === 'omp'} onPress={() => setCli('omp')} testID="new-plan-cli-omp" />
          </ChipRow>
          <Text variant="secondary" tone={color.faint} style={styles.inset}>A session of its own, in a worktree of the workspace.</Text>
        </Field>
      )}
      <View style={[styles.inset, styles.gap]}>
        {problem && problem !== 'Give the plan a title.' ? <Text variant="secondary" tone={terminal ? color.sec : color.want} testID="new-plan-problem">{problem}</Text> : null}
        {error ? <Text variant="secondary" tone={color.bad} testID="new-plan-error">{error}</Text> : null}
        {made ? (
          <Button label="Open the plan" onPress={() => onCreated(made)} testID="new-plan-open" />
        ) : (
          <Button label={verb} kind="primary" busy={busy} disabled={!!problem} onPress={() => void create()} testID="new-plan-create" />
        )}
      </View>
    </ScrollView>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <View>
      <Text variant="secondary" style={styles.inset}>{label}</Text>
      {children}
    </View>
  );
}

const styles = StyleSheet.create({
  content: { paddingVertical: space.l, gap: space.m, paddingBottom: space.xxl * 2 },
  inset: { paddingHorizontal: space.l },
  gap: { gap: space.xs + 2 },
  request: {
    minHeight: 132,
    maxHeight: 280,
    paddingHorizontal: space.m,
    paddingVertical: space.s,
    borderRadius: radius.row,
    borderWidth: 1,
    borderColor: color.line3,
    backgroundColor: color.bg2,
    color: color.text,
    fontSize: 16,
    lineHeight: 22,
    fontFamily: font.sans,
  },
});
