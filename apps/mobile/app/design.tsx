/*
 * The design system on one screen (sambl:///design): tokens and every base
 * component, for review and screenshots. Not linked from the tabs.
 */
import { useState } from 'react';
import { ScrollView, StyleSheet, View } from 'react-native';

import { Banner } from '@/components/Banner';
import { Button } from '@/components/Button';
import { ChatBubble } from '@/components/ChatBubble';
import { Chip, ChipRow } from '@/components/Chip';
import { ListRow, SectionHead } from '@/components/ListRow';
import { Brand } from '@/components/Logo';
import { Sheet } from '@/components/Sheet';
import { StatusMark } from '@/components/StatusMark';
import { Text } from '@/components/Text';
import { TextField } from '@/components/TextField';
import { color, radius, space, type TypeVariant } from '@/theme/tokens';

const SWATCHES: (keyof typeof color)[] = ['bg', 'bg1', 'bg2', 'bg3', 'text', 'text2', 'sec', 'faint', 'accent', 'want', 'bad', 'add'];
const TYPES: TypeVariant[] = ['largeTitle', 'title', 'heading', 'body', 'secondary', 'meta', 'section'];

export default function DesignScreen() {
  const [sheet, setSheet] = useState(false);
  return (
    <ScrollView style={styles.fill} contentContainerStyle={styles.content} testID="screen-design">
      <View style={styles.pad}><Brand size={28} /></View>

      <SectionHead>Colour</SectionHead>
      <View style={[styles.pad, styles.swatches]}>
        {SWATCHES.map((key) => (
          <View key={key} style={styles.swatch}>
            <View style={[styles.chipColor, { backgroundColor: color[key] }]} />
            <Text variant="meta">{key}</Text>
          </View>
        ))}
      </View>

      <SectionHead>Type</SectionHead>
      <View style={styles.pad}>
        {TYPES.map((t) => <Text key={t} variant={t}>{t === 'section' ? 'SECTION HEAD' : `${t} · Keep the v1 retry cap?`}</Text>)}
      </View>

      <SectionHead>Chips</SectionHead>
      <ChipRow>
        <Chip label="Needs you" count={3} tone="want" selected />
        <Chip label="Updates" count={2} />
        <Chip label="Checks" count={1} tone="bad" />
      </ChipRow>

      <SectionHead>Rows and marks</SectionHead>
      <ListRow title="Keep the v1 retry cap?" subtitle="question · implementor · WF Migration" leading={<StatusMark status="blocking" />} trailing="9m" chevron onPress={() => {}} />
      <ListRow title="Which plan first tomorrow?" subtitle="question · Coordinator" leading={<StatusMark status="soon" />} trailing="12m" onPress={() => {}} />
      <ListRow title="Nightly import fix" subtitle="Check failed: ng test · 8m" leading={<StatusMark status="failed" />} trailing="2/3" onPress={() => {}} />
      <ListRow title="Shop export" subtitle="Now: Survey · architect" leading={<StatusMark status="live" />} trailing="1/4" onPress={() => {}} />
      <ListRow title="Review handler diffs" subtitle="Queued" leading={<StatusMark status="waiting" />} trailing="0/5" />

      <SectionHead>Banners</SectionHead>
      <Banner status="waiting" text="Reconnecting to Mac mini… (4 s)" />
      <Banner status="offline" text="Mac mini isn't answering since 14:02" detail="Tailscale on? Computer awake?" action={{ label: 'Retry', onPress: () => {} }} />
      <Banner status="blocking" text="Windows PC unpaired this phone" detail="Pair again with a new code from the computer." />

      <SectionHead>Chat</SectionHead>
      <View style={[styles.pad, styles.chat]}>
        <ChatBubble mine text="How far is the retry work?" time="14:01" delivery="delivered" />
        <ChatBubble text="The survey is done: 14 retry literals in 6 handlers." time="14:02" from="orchestrator" />
        <ChatBubble mine text="Leave the admin handlers out for now." time="14:05" delivery="queued" />
        <ChatBubble mine text="Start the Mac build tonight." delivery="waiting" />
      </View>

      <SectionHead>Controls</SectionHead>
      <View style={[styles.pad, styles.controls]}>
        <TextField label="Answer" placeholder="Answer…" />
        <Button kind="primary" label="Send" />
        <Button kind="quiet" label="Open the sheet" onPress={() => setSheet(true)} testID="design-open-sheet" />
        <Button kind="danger" label="Unpair" />
      </View>

      <Sheet visible={sheet} title="Keep the v1 retry cap?" onClose={() => setSheet(false)} testID="design-sheet">
        <Text variant="secondary">question · implementor · WF Migration · 9m</Text>
        <ListRow title="Drop the cap" subtitle="Backoff gives up after 30 minutes." trailing="rec" onPress={() => {}} />
        <ListRow title="Keep the cap at 3" subtitle="Same as v1; a few jobs fail early." onPress={() => {}} />
        <Button kind="primary" label="Send" onPress={() => setSheet(false)} />
      </Sheet>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  fill: { flex: 1, backgroundColor: color.bg1 },
  content: { paddingBottom: 64 },
  pad: { paddingHorizontal: space.l, gap: space.s },
  swatches: { flexDirection: 'row', flexWrap: 'wrap', gap: space.m },
  swatch: { alignItems: 'center', gap: 4, width: 64 },
  chipColor: { width: 40, height: 40, borderRadius: radius.row, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line3 },
  chat: { gap: space.s },
  controls: { gap: space.m },
});
