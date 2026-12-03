/*
 * A brief's body blocks in the brief screen (app-design, "Body blocks in the
 * sheet"): markdown; images fetched with the device token; mermaid as its
 * source in mono (the daemon sends no rendered diagram); a unified diff with
 * add/del colours, scrolling sideways inside its box only; tables sideways
 * too; an html block is never run here ("Open on the computer to answer").
 * The answer blocks (choice, text input, checklist) are the answer
 * controls' and are skipped.
 */
import { ScrollView, StyleSheet, View } from 'react-native';

import { Markdown } from '@/components/Markdown';
import { Text } from '@/components/Text';
import type { HomeSync } from '@/sync/home-sync';
import { color, font, radius, space } from '@/theme/tokens';
import type { BriefBlock } from '@/wire/app';
import { BriefImage } from './BriefImage';
import { diffStat } from './model';

const ANSWER_BLOCKS = new Set(['choice', 'text-input', 'checklist']);

export function DiffView({ text, path }: { text: string; path?: string | null }) {
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const stat = diffStat(text);
  return (
    <View testID="brief-diff" style={styles.box}>
      <View style={styles.boxHead}>
        <Text variant="meta" numberOfLines={1} style={styles.flex}>{path || 'Diff'}</Text>
        <Text variant="meta"><Text variant="meta" tone={color.add}>+{stat.add}</Text> <Text variant="meta" tone={color.del}>−{stat.del}</Text></Text>
      </View>
      <ScrollView horizontal contentContainerStyle={styles.pad}>
        <View>
          {lines.map((line, i) => (
            <Text
              key={i}
              variant="meta"
              tone={line.startsWith('+') && !line.startsWith('+++') ? color.add : line.startsWith('-') && !line.startsWith('---') ? color.del : line.startsWith('@@') ? color.faint : color.text2}
            >
              {line || ' '}
            </Text>
          ))}
        </View>
      </ScrollView>
    </View>
  );
}

function TableView({ columns, rows }: { columns: string[]; rows: string[][] }) {
  return (
    <ScrollView horizontal testID="brief-table" style={styles.box} contentContainerStyle={styles.pad}>
      <View>
        <View style={styles.tr}>
          {columns.map((c, i) => <Text key={i} variant="secondary" tone={color.text} style={styles.td}>{c}</Text>)}
        </View>
        {rows.map((row, r) => (
          <View key={r} style={[styles.tr, styles.trLine]}>
            {row.map((cell, i) => <Text key={i} variant="secondary" style={styles.td}>{cell}</Text>)}
          </View>
        ))}
      </View>
    </ScrollView>
  );
}

export function BriefBody({ sync, briefId, blocks }: { sync: HomeSync | null; briefId: string; blocks: readonly BriefBlock[] }) {
  return (
    <View style={styles.body}>
      {blocks.map((block, n) => {
        if (ANSWER_BLOCKS.has(block.type)) return null;
        switch (block.type) {
          case 'markdown':
            return <Markdown key={n} text={block.text} testID={`brief-md-${n}`} />;
          case 'image':
            return <BriefImage key={n} sync={sync} briefId={briefId} n={n} alt={block.alt} />;
          case 'mermaid':
            return (
              <View key={n} testID="brief-mermaid" style={styles.box}>
                <View style={styles.boxHead}><Text variant="meta">Diagram (mermaid source; drawn on the computer's Sambl)</Text></View>
                <ScrollView horizontal contentContainerStyle={styles.pad}>
                  <Text variant="meta" tone={color.text2} style={styles.mono}>{block.source}</Text>
                </ScrollView>
              </View>
            );
          case 'diff':
            return <DiffView key={n} text={block.text} path={block.path} />;
          case 'table':
            return <TableView key={n} columns={block.columns} rows={block.rows} />;
          case 'html':
            return (
              <View key={n} testID="brief-html" style={[styles.box, styles.pad]}>
                <Text variant="secondary">This brief has an interactive part the phone does not run. Open it on the computer to answer it.</Text>
              </View>
            );
          default:
            return null;
        }
      })}
    </View>
  );
}

const styles = StyleSheet.create({
  body: { gap: space.m },
  box: { borderRadius: radius.row, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line2, backgroundColor: color.bg },
  boxHead: { flexDirection: 'row', gap: space.s, paddingHorizontal: space.m, paddingVertical: space.s, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: color.line2 },
  flex: { flex: 1 },
  pad: { padding: space.m },
  mono: { fontFamily: font.mono },
  tr: { flexDirection: 'row' },
  trLine: { borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: color.line2 },
  td: { minWidth: 96, paddingVertical: space.xs, paddingRight: space.m },
});
