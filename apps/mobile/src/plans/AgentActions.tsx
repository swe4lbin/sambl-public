/*
 * An agent row's actions (app-design, "Agents list"): Sleep or Wake and Kill under the row, and
 * swipes (right opens the terminal, left sleeps or wakes), all terminal-level: shown only while
 * the device may type into terminals.
 */
import { useState } from 'react';

import { Button } from '@/components/Button';
import { terminalInputHint } from '@/components/terminal-input';
import { Text } from '@/components/Text';
import { color, space } from '@/theme/tokens';
import { SwipeRow } from '@/components/SwipeRow';
import { useHomeSync, useSyncSelector } from '@/sync/react';
import { terminalAllowed } from '@/sync/select';
import type { SyncState } from '@/sync/types';
import { useActions } from './hooks';
import { allowed, cannotResume, killAgent, sleepPane, wakePane, type AgentRow } from './model';
import { AgentListRow, RowActions } from './rows';

const selectLive = (s: SyncState) => s.status === 'live';

/**
 * Sleep or Wake, and Kill (asks "Kill <agent>?" on a second tap), for a device with terminal input
 * (`pane-sleep`, `pane-wake`, `agent-kill` are terminal-level).
 */
export function PaneActions({ row }: { row: AgentRow }) {
  const sync = useHomeSync(row.homeId);
  const actions = useActions(sync);
  const [confirmKill, setConfirmKill] = useState(false);
  const can = allowed(useSyncSelector(sync, terminalAllowed), useSyncSelector(sync, selectLive));
  if (!can.panes) return null;
  const key = row.sleeping ? 'wake' : 'sleep';
  return (
    <RowActions testID={`agent-actions-${row.agentId}`} error={actions.errors[key] ?? actions.errors.kill}>
      <Button
        label={row.sleeping ? 'Wake' : 'Sleep'}
        busy={actions.busy === key}
        onPress={() => void actions.run(key, row.sleeping ? wakePane(row.paneId) : sleepPane(row.paneId))}
        testID={`agent-${key}-${row.agentId}`}
      />
      {row.sleeping && cannotResume(actions.errors.wake) ? (
        <Button
          label="New conversation"
          busy={actions.busy === 'wake'}
          onPress={() => void actions.run('wake', wakePane(row.paneId, true))}
          testID={`agent-wake-fresh-${row.agentId}`}
        />
      ) : null}
      {/* A sleeping pane has no agent to kill. */}
      {row.sleeping ? null : <Button
        kind="danger"
        label={confirmKill ? `Kill ${row.title}?` : 'Kill'}
        busy={actions.busy === 'kill'}
        onPress={() => {
          if (!confirmKill) {
            setConfirmKill(true);
            return;
          }
          setConfirmKill(false);
          void actions.run('kill', killAgent(row.agentId));
        }}
        testID={`agent-kill-${row.agentId}`}
      />}
    </RowActions>
  );
}

/** An agent row with swipes: right opens its terminal; left sleeps or wakes it (terminal input only). */
export function AgentSwipeRow({ row, onTerminal }: { row: AgentRow; onTerminal: () => void }) {
  const sync = useHomeSync(row.homeId);
  const actions = useActions(sync);
  const can = allowed(useSyncSelector(sync, terminalAllowed), useSyncSelector(sync, selectLive));
  const left = can.panes ? { label: row.sleeping ? 'Wake' : 'Sleep', run: () => void actions.run(row.sleeping ? 'wake' : 'sleep', row.sleeping ? wakePane(row.paneId) : sleepPane(row.paneId)) } : null;
  return (
    <SwipeRow left={left} right={{ label: 'Terminal', run: onTerminal }} testID={`agent-swipe-${row.agentId}`}>
      <AgentListRow row={row} onTerminal={onTerminal} actions={<PaneActions row={row} />} />
    </SwipeRow>
  );
}

/**
 * Above the agents list while a live home does not let this phone type into terminals: Sleep,
 * Wake and Kill are missing for its agents, and this says where to allow them.
 */
export function TerminalInputNote({ homes }: { homes: readonly { homeName: string; state: SyncState }[] }) {
  const without = homes.filter((h) => h.state.status === 'live' && h.state.whoami && !h.state.whoami.allow_terminal_input);
  if (!without.length) return null;
  const which = homes.length > 1 ? ` on ${without.map((h) => h.homeName).join(', ')}` : '';
  return (
    <Text variant="secondary" tone={color.faint} style={noteStyle} testID="agents-terminal-note">
      {terminalInputHint(`Sleep, Wake and Kill${which}`)}
    </Text>
  );
}

const noteStyle = { paddingHorizontal: space.l, paddingVertical: space.s };
