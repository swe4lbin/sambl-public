/*
 * The Homes sheet (app-design, "Homes"): every paired computer; tap to switch,
 * "…" to rename or unpair; pair another computer; Notifications (Settings).
 */
import { useRouter } from 'expo-router';
import { useState } from 'react';
import { Pressable, ScrollView, StyleSheet, View } from 'react-native';

import { hostOf } from '@/api/client';
import { Button } from '@/components/Button';
import { ListRow, SectionHead } from '@/components/ListRow';
import { Sheet } from '@/components/Sheet';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { TextField } from '@/components/TextField';
import { homes as store, useHomes, type Home } from '@/homes';
import { color, space } from '@/theme/tokens';

export default function HomesScreen() {
  const router = useRouter();
  const { homes, activeId } = useHomes();
  const [editing, setEditing] = useState<Home | null>(null);
  const [name, setName] = useState('');
  const [confirmUnpair, setConfirmUnpair] = useState(false);

  const open = (home: Home) => {
    setEditing(home);
    setName(home.name);
    setConfirmUnpair(false);
  };
  const close = () => setEditing(null);

  return (
    <View style={styles.fill} testID="screen-homes">
      <ScrollView>
        <SectionHead>Paired computers</SectionHead>
        {homes.map((home) => (
          <ListRow
            key={home.id}
            testID={`home-row-${home.name}`}
            title={home.name}
            subtitle={`${hostOf(home.baseUrl)}${home.refused ? ' · pair again' : ''}`}
            selected={home.id === activeId}
            leading={<StatusMark status={home.refused ? 'blocking' : home.id === activeId ? 'live' : 'waiting'} label={home.refused ? 'Unpaired' : home.id === activeId ? 'Current' : 'Paired'} />}
            onPress={async () => {
              if (home.refused) return router.replace({ pathname: '/pair', params: { home: home.id } });
              await store.setActive(home.id);
              router.back();
            }}
            trailing={
              <Pressable onPress={() => open(home)} accessibilityRole="button" accessibilityLabel={`Edit ${home.name}`} testID={`home-edit-${home.name}`} hitSlop={12} style={styles.more}>
                <Text variant="heading" tone={color.sec}>…</Text>
              </Pressable>
            }
          />
        ))}
        <ListRow
          testID="homes-pair-another"
          title="Pair another computer"
          leading={<Text variant="heading" tone={color.sec}>+</Text>}
          onPress={() => router.push('/pair')}
        />
        <ListRow
          testID="homes-notifications"
          title="Notifications"
          subtitle="How briefs reach this phone"
          chevron
          onPress={() => router.push('/settings')}
        />
        <Text variant="secondary" tone={color.faint} style={styles.note}>
          Each computer runs its own Sambl. Unpairing here forgets this phone's token; revoke the phone on the computer too.
        </Text>
      </ScrollView>

      <Sheet visible={!!editing} title={editing?.name ?? ''} onClose={close} testID="home-sheet">
        {editing && !confirmUnpair ? (
          <>
            <TextField label="Name" value={name} onChangeText={setName} testID="home-name" returnKeyType="done" onSubmitEditing={async () => {
              await store.rename(editing.id, name);
              close();
            }} />
            <Button kind="primary" label="Save name" disabled={!name.trim() || name.trim() === editing.name} testID="home-save" onPress={async () => {
              await store.rename(editing.id, name);
              close();
            }} />
            <Button kind="danger" label="Unpair this computer…" testID="home-unpair" onPress={() => setConfirmUnpair(true)} />
          </>
        ) : null}
        {editing && confirmUnpair ? (
          <>
            <Text>Unpair {editing.name}? This phone forgets its token. Revoke it on the computer too.</Text>
            <Button kind="primary" label={`Unpair ${editing.name}`} testID="home-unpair-confirm" onPress={async () => {
              await store.remove(editing.id);
              close();
              if (store.getState().homes.length === 0) router.replace('/pair');
            }} />
            <Button kind="plain" label="Keep it" onPress={() => setConfirmUnpair(false)} />
          </>
        ) : null}
      </Sheet>
    </View>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  more: { paddingHorizontal: space.s, minHeight: 44, justifyContent: 'center' },
  note: { padding: space.l },
});
