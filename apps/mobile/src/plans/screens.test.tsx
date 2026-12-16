// The plan, step and check screens against the fake daemon: steps with their status and waits, a
// proposed step accepted and rejected from its row, Pause only with terminal input, Land through the
// land brief, and a failed check's failing lines on top.
import { act, fireEvent, renderRouter, screen } from 'expo-router/testing-library';

import type { Fetch } from '@/api/client';
import { FakeDaemon } from '@/sync/fake-daemon';
import { HomeSync } from '@/sync/home-sync';
import type { SyncManager } from '@/sync/manager';
import { SyncContext, useSyncSelector } from '@/sync/react';
import { memoryKv } from '@/test-utils';
import type { AppPlanDetail } from '@/wire/app';
import { AgentSwipeRow } from './AgentActions';
import { CheckView } from './CheckScreen';
import { brief, planDetail, RUN } from './fixtures';
import { agentGroups, killAgent } from './model';
import { PlanView } from './PlanScreen';
import { StepView } from './StepScreen';

const advance = (ms: number) => act(() => jest.advanceTimersByTimeAsync(ms));

/** The fake as a daemon that lets this device type into terminals (or not). */
function withTerminal(daemon: FakeDaemon, allow: boolean): Fetch {
  return async (input, init) => {
    if (new URL(input).pathname === '/remote/whoami') {
      return new Response(JSON.stringify({ device_id: 'device-pc', allow_terminal_input: allow }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    return daemon.fetch(input, init);
  };
}

async function setup(view: (sync: HomeSync) => React.ReactElement, { terminal = false, detail = planDetail(), agents }: { terminal?: boolean; detail?: AppPlanDetail; agents?: (daemon: FakeDaemon) => void } = {}) {
  const daemon = new FakeDaemon('pc');
  agents?.(daemon);
  const { cursor: _cursor, ...body } = detail;
  daemon.planDetails.set(RUN, body);
  daemon.onCommand = (params) => {
    const plan = daemon.planDetails.get(RUN)!;
    const stages = plan.stages as AppPlanDetail['stages'];
    if (params.kind === 'plan-accept-proposed') plan.stages = stages.map((s) => (s.id === params.stage_id ? { ...s, accepted: true } : s));
    if (params.kind === 'plan-remove-stage') plan.stages = stages.filter((s) => s.id !== params.stage_id);
    if (params.kind === 'run-set-paused') plan.run = { ...(plan.run as object), paused: params.paused };
    if (params.kind === 'run-set-kept') plan.run = { ...(plan.run as object), kept: params.kept };
    if (params.kind === 'plan-edit-stage') plan.stages = stages.map((s) => (s.id === params.stage_id ? { ...s, title: params.title as string, spec: params.spec as string } : s));
  };
  let n = 0;
  const sync = new HomeSync({ homeId: 'pc', baseUrl: 'https://pc.example.ts.net', token: async () => 'token-pc', kv: memoryKv(), transport: daemon.transport, fetch: withTerminal(daemon, terminal), newId: () => `r${++n}` });
  await renderRouter({ index: () => view(sync) }, { initialUrl: '/' });
  await act(() => sync.start());
  await advance(200);
  return { daemon, sync };
}

const text = (id: string) => {
  const children = screen.getByTestId(id).props.children;
  return Array.isArray(children) ? children.join('') : String(children);
};

describe('the plan screen', () => {
  it('shows the steps with status and waits, and accepts and rejects a proposed step from its row', async () => {
    const detail = planDetail();
    detail.stages.push({ ...detail.stages[3]!, id: 'stage-5', title: 'Docs pass' });
    detail.run.pipeline.stages.push('stage-5');
    const { daemon } = await setup((sync) => <PlanView sync={sync} homeId="pc" homeName={null} runId={RUN} />, { detail });
    expect(await screen.findByTestId('step-row-stage-2')).toBeTruthy();
    expect(text('plan-status')).toBe('Needs you · 1/3');
    expect(text('step-status-stage-1')).toBe('Done');
    expect(text('step-status-stage-4')).toBe('Proposed');
    expect(text('step-row-stage-3-line')).toBe('Waits for step 2');
    expect(screen.getByTestId('plan-brief-brief-1')).toBeTruthy();
    expect(screen.getByTestId('check-row-check-2')).toBeTruthy();
    // No terminal input: no Pause; no land brief: no Land.
    expect(screen.queryByTestId('plan-pause')).toBeNull();
    expect(screen.queryByTestId('plan-land')).toBeNull();

    await fireEvent.press(screen.getByTestId('step-accept-stage-4'));
    await advance(200);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['plan-accept-proposed']);
    expect(text('step-status-stage-4')).toBe('Queued');
    expect(screen.queryByTestId('step-accept-stage-4')).toBeNull();

    await fireEvent.press(screen.getByTestId('step-reject-stage-5'));
    await advance(200);
    expect(daemon.applied.at(-1)?.kind).toBe('plan-remove-stage');
    expect(screen.queryByTestId('step-row-stage-5')).toBeNull();

    // A refusal stays next to the buttons.
    daemon.planDetails.get(RUN)!.stages = [...(daemon.planDetails.get(RUN)!.stages as AppPlanDetail['stages']), { ...detail.stages[3]!, id: 'stage-6', title: 'Another', accepted: false }];
    daemon.event('stage-added', 'plans', { run_id: RUN });
    await advance(200);
    daemon.refuse = 'plan-accept-proposed';
    await fireEvent.press(screen.getByTestId('step-accept-stage-6'));
    await advance(200);
    expect(text('step-actions-stage-6-error')).toBe('refused: plan-accept-proposed');
  });

  it('pauses and resumes only with terminal input, and lands through the land brief', async () => {
    const detail = planDetail({ briefs: [brief('land-1', 'Land WF Migration?', { kind: 'land', urgency: 'soon' })] });
    const { daemon } = await setup((sync) => <PlanView sync={sync} homeId="pc" homeName="Windows PC" runId={RUN} />, { terminal: true, detail });
    expect(await screen.findByTestId('plan-land')).toBeTruthy();
    expect(text('plan-status')).toContain('Windows PC');
    await fireEvent.press(screen.getByTestId('plan-pause'));
    await advance(200);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['run-set-paused']);
    expect(text('plan-status')).toMatch(/^Paused · /);
  });

  it('keeps and stops keeping the plan without terminal input, and shows its last contact', async () => {
    const detail = planDetail();
    detail.run = { ...detail.run, contact_recorded: true, last_user_contact: { at: String(Date.now() - 3 * 24 * 3600_000 - 3_600_000), kind: 'chat' } };
    const { daemon } = await setup((sync) => <PlanView sync={sync} homeId="pc" homeName={null} runId={RUN} />, { detail });
    expect(await screen.findByTestId('plan-keep')).toHaveTextContent('Keep');
    expect(text('plan-contact')).toBe('Last contact 3d ago (chat)');
    expect(screen.queryByTestId('plan-kept')).toBeNull();

    await fireEvent.press(screen.getByTestId('plan-keep'));
    await advance(200);
    expect(daemon.commands.filter((c) => c.kind === 'run-set-kept')).toEqual([expect.objectContaining({ kind: 'run-set-kept', run_id: RUN, kept: true })]);
    expect(screen.getByTestId('plan-keep')).toHaveTextContent('Stop keeping');
    expect(screen.getByTestId('plan-kept')).toBeTruthy();

    await fireEvent.press(screen.getByTestId('plan-keep'));
    await advance(200);
    expect(daemon.commands.filter((c) => c.kind === 'run-set-kept').map((c) => c.kept)).toEqual([true, false]);
    expect(screen.getByTestId('plan-keep')).toHaveTextContent('Keep');
    expect(screen.queryByTestId('plan-kept')).toBeNull();

    // A refusal stays under the line.
    daemon.refuse = 'run-set-kept';
    await fireEvent.press(screen.getByTestId('plan-keep'));
    await advance(200);
    expect(text('plan-keep-error')).toBe('refused: run-set-kept');
  });

  it('says so when the home has no such plan', async () => {
    await setup((sync) => <PlanView sync={sync} homeId="pc" homeName={null} runId="run-gone" />);
    expect(await screen.findByTestId('plan-missing')).toBeTruthy();
  });
});

describe('the step screen', () => {
  it('shows status, worker, waits and the folded spec of a proposed step with Accept', async () => {
    const { daemon } = await setup((sync) => <StepView sync={sync} homeId="pc" runId={RUN} stageId="stage-4" />);
    expect(await screen.findByTestId('step-spec')).toBeTruthy();
    expect(text('step-status')).toBe('Proposed');
    expect(text('step-waits')).toBe('Proposed: accept or reject it');
    expect(text('step-spec').split('\n')).toHaveLength(12);
    await fireEvent.press(screen.getByTestId('step-spec-toggle'));
    expect(text('step-spec').split('\n')).toHaveLength(20);
    await fireEvent.press(screen.getByTestId('step-accept'));
    await advance(200);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['plan-accept-proposed']);
  });

  it('links a running step to its terminal and its checks', async () => {
    await setup((sync) => <StepView sync={sync} homeId="pc" runId={RUN} stageId="stage-2" />);
    expect(await screen.findByTestId('step-open-terminal')).toBeTruthy();
    expect(text('step-meta')).toMatch(/^implementor · implementor · omp · attempt 1 · /);
    expect(screen.getByTestId('check-row-check-2')).toBeTruthy();
  });
});

describe('the check screen', () => {
  it('shows a failed check with its commands, the failing lines on top and the tail; Rerun only with terminal input', async () => {
    await setup((sync) => <CheckView sync={sync} checkId="check-2" runId={RUN} />);
    expect(await screen.findByTestId('check-failing')).toBeTruthy();
    expect(text('check-status')).toBe('Failed · 8m');
    expect(screen.getByText('test retry::cap_holds ... FAILED\nfailures:\nerror: test failed, to rerun pass `-p handlers --lib`')).toBeTruthy();
    expect(screen.getByTestId('check-tail')).toBeTruthy();
    expect(screen.getByTestId('check-command-0')).toBeTruthy();
    expect(screen.queryByTestId('check-rerun')).toBeNull();
  });

  it('reruns a finished check for a device with terminal input', async () => {
    const { daemon } = await setup((sync) => <CheckView sync={sync} checkId="check-2" runId={RUN} />, { terminal: true });
    await fireEvent.press(await screen.findByTestId('check-rerun'));
    await advance(200);
    expect(daemon.applied.map((a) => a.kind)).toEqual(['check-rerun']);
  });
});

describe('the Claude account', () => {
  it('the plan screen names its account and each agent row its own while the daemon sends them', async () => {
    const detail = planDetail();
    detail.claude_account = { id: 'work', label: 'Work', source: 'workspace', stay: true };
    detail.agents = [
      { ...detail.agents[0]!, claude_account: 'Work' },
      detail.agents[1]!,
    ];
    await setup((sync) => <PlanView sync={sync} homeId="pc" homeName={null} runId={RUN} />, { detail });
    expect(await screen.findByTestId('step-row-stage-2')).toBeTruthy();
    expect(text('plan-account')).toBe('Claude account: Work (from workspace) · stays on it');
    await fireEvent.press(screen.getByTestId('plan-agents-toggle'));
    expect(screen.getByTestId('agent-account-agent-o')).toBeTruthy();
    expect(screen.getByText('Work')).toBeTruthy();
    expect(screen.queryByTestId('agent-account-agent-w')).toBeNull();
  });

  it('one account enabled: no account line, no chips', async () => {
    await setup((sync) => <PlanView sync={sync} homeId="pc" homeName={null} runId={RUN} />);
    expect(await screen.findByTestId('step-row-stage-2')).toBeTruthy();
    expect(screen.queryByTestId('plan-account')).toBeNull();
    await fireEvent.press(screen.getByTestId('plan-agents-toggle'));
    expect(screen.queryByTestId('agent-account-agent-o')).toBeNull();
  });
});

describe('agent rows', () => {
  function Agents({ sync, onTerminal }: { sync: HomeSync; onTerminal: () => void }) {
    const state = useSyncSelector(sync, (s) => s);
    const rows = agentGroups([{ homeId: 'pc', homeName: 'PC', state }], 'all', Date.now()).flatMap((g) => g.rows);
    const manager = { subscribe: () => () => {}, getVersion: () => 1, get: () => sync, all: () => [sync] } as unknown as SyncManager;
    return (
      <SyncContext.Provider value={manager}>
        {rows.map((row) => <AgentSwipeRow key={row.key} row={row} onTerminal={onTerminal} />)}
      </SyncContext.Provider>
    );
  }

  it('Kill asks once more, then sends agent-kill; swipes sleep the agent and open its terminal', async () => {
    const onTerminal = jest.fn();
    let daemonRef: FakeDaemon | null = null;
    const { daemon } = await setup((sync) => <Agents sync={sync} onTerminal={onTerminal} />, { terminal: true, agents: (d) => {
      daemonRef = d;
      d.agents = [{ agent_id: 'agent-w', pane_id: 'pane-w', run_id: RUN, run_title: 'Billing export', role: 'worker', title: 'Survey' }];
    } });
    expect(daemonRef).toBe(daemon);
    expect(await screen.findByTestId('agent-kill-agent-w')).toBeTruthy();
    await fireEvent.press(screen.getByTestId('agent-kill-agent-w'));
    expect(daemon.applied.filter((a) => a.kind === 'agent-kill')).toHaveLength(0);
    expect(screen.getByText('Kill Survey?')).toBeTruthy();
    await fireEvent.press(screen.getByTestId('agent-kill-agent-w'));
    await advance(200);
    expect(daemon.applied.filter((a) => a.kind === 'agent-kill')).toHaveLength(1);
    await fireEvent(screen.getByTestId('agent-swipe-agent-w'), 'accessibilityAction', { nativeEvent: { actionName: 'dismiss' } });
    await advance(200);
    expect(daemon.applied.map((a) => a.kind)).toContain('pane-sleep');
    await fireEvent(screen.getByTestId('agent-swipe-agent-w'), 'accessibilityAction', { nativeEvent: { actionName: 'later' } });
    expect(onTerminal).toHaveBeenCalledTimes(1);
  });

  it('an Agents card names its Claude account', async () => {
    await setup((sync) => <Agents sync={sync} onTerminal={jest.fn()} />, { agents: (d) => {
      d.agents = [
        { agent_id: 'agent-w', pane_id: 'pane-w', run_id: RUN, run_title: 'Billing export', role: 'worker', title: 'Survey', claude_account: 'Personal' },
        { agent_id: 'agent-v', pane_id: 'pane-v', run_id: RUN, run_title: 'Billing export', role: 'worker', title: 'Verify' },
      ];
    } });
    expect(await screen.findByTestId('agent-account-agent-w')).toBeTruthy();
    expect(screen.getByText('Personal')).toBeTruthy();
    expect(screen.getByTestId('agent-row-agent-w').props.accessibilityLabel).toContain('Claude account Personal.');
    expect(screen.queryByTestId('agent-account-agent-v')).toBeNull();
  });

  it('without terminal input: no Kill, no Sleep swipe, the terminal swipe stays', async () => {
    const onTerminal = jest.fn();
    await setup((sync) => <Agents sync={sync} onTerminal={onTerminal} />, { agents: (d) => {
      d.agents = [{ agent_id: 'agent-w', pane_id: 'pane-w', run_id: RUN, run_title: 'Billing export', role: 'worker', title: 'Survey' }];
    } });
    expect(await screen.findByTestId('agent-swipe-agent-w')).toBeTruthy();
    expect(screen.queryByTestId('agent-kill-agent-w')).toBeNull();
    await fireEvent(screen.getByTestId('agent-swipe-agent-w'), 'accessibilityAction', { nativeEvent: { actionName: 'later' } });
    expect(onTerminal).toHaveBeenCalledTimes(1);
    expect(killAgent('agent-w')).toEqual({ kind: 'agent-kill', agent_id: 'agent-w' });
  });
});

describe('editing a proposed step', () => {
  it('with terminal input: Edit opens the editor, Save sends title and spec, the step shows them', async () => {
    let edited: Record<string, unknown> | null = null;
    const { daemon } = await setup((sync) => <StepView sync={sync} homeId="pc" runId={RUN} stageId="stage-4" />, { terminal: true });
    const before = daemon.onCommand!;
    daemon.onCommand = (params) => {
      if (params.kind === 'plan-edit-stage') edited = params;
      before(params);
    };
    await fireEvent.press(await screen.findByTestId('step-edit'));
    expect(screen.getByTestId('step-editor')).toBeTruthy();
    await fireEvent.changeText(screen.getByTestId('step-edit-title'), 'Docs pass, short');
    await fireEvent.changeText(screen.getByTestId('step-edit-spec'), 'Only the README.');
    await fireEvent.press(screen.getByTestId('step-edit-save'));
    await advance(300);
    expect(edited).toMatchObject({ kind: 'plan-edit-stage', run_id: RUN, stage_id: 'stage-4', title: 'Docs pass, short', spec: 'Only the README.' });
    expect(screen.queryByTestId('step-editor')).toBeNull();
    expect(await screen.findByText('Docs pass, short')).toBeTruthy();
  });

  it('without terminal input there is no Edit', async () => {
    await setup((sync) => <StepView sync={sync} homeId="pc" runId={RUN} stageId="stage-4" />);
    expect(await screen.findByTestId('step-accept')).toBeTruthy();
    expect(screen.queryByTestId('step-edit')).toBeNull();
  });
});
