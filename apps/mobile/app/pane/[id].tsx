// An agent's terminal: /pane/<pane id>?home=<home id> (deep link `sambl://<home>/pane/<pane id>`),
// opened from an agent row, a plan's steps or a chat. Outside the tabs, so the tab bar hides while
// the user types.
import { useLocalSearchParams } from 'expo-router';

import { useHomes } from '@/homes';
import { ConnectionProvider } from '@/homes/connection';
import { useHomeSync } from '@/sync/react';
import { TerminalScreen } from '@/terminal/TerminalScreen';

export default function PaneScreen() {
  const params = useLocalSearchParams<{ id: string; home?: string }>();
  const { homes, activeId } = useHomes();
  const home = homes.find((h) => h.id === (params.home ?? activeId)) ?? null;
  const sync = useHomeSync(home?.id);
  return (
    <ConnectionProvider home={home}>
      <TerminalScreen sync={sync} paneId={String(params.id ?? '')} />
    </ConnectionProvider>
  );
}
