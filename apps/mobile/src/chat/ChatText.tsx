/*
 * An agent reply's text (app-design, "Conversation"): light markdown
 * (headings as 500 weight, fenced and inline code in mono, list markers
 * kept, URLs as links; paths stay plain) and a fold past 700 characters or
 * 14 lines with "Show more".
 */
import { useState } from 'react';
import { Linking, Pressable, StyleSheet, View } from 'react-native';

import { Text } from '@/components/Text';
import { color, font, radius, space } from '@/theme/tokens';

export const FOLD_CHARS = 700;
export const FOLD_LINES = 14;

export type Block = { kind: 'code'; text: string } | { kind: 'heading'; text: string } | { kind: 'text'; text: string };

/** Splits a reply into code fences, headings and text paragraphs. */
export function blocks(source: string): Block[] {
  const out: Block[] = [];
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  let text: string[] = [];
  const flush = () => {
    const joined = text.join('\n').replace(/^\n+|\n+$/g, '');
    if (joined) out.push({ kind: 'text', text: joined });
    text = [];
  };
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (/^\s*```/.test(line)) {
      flush();
      const code: string[] = [];
      for (i += 1; i < lines.length && !/^\s*```/.test(lines[i]!); i += 1) code.push(lines[i]!);
      out.push({ kind: 'code', text: code.join('\n') });
      continue;
    }
    const heading = /^\s{0,3}#{1,6}\s+(.*)$/.exec(line);
    if (heading) {
      flush();
      out.push({ kind: 'heading', text: heading[1]!.trim() });
      continue;
    }
    text.push(line);
  }
  flush();
  return out;
}

/** Whether a reply folds. */
export const folds = (source: string) => source.length > FOLD_CHARS || source.split('\n').length > FOLD_LINES;

/** The folded part: whole lines up to the limits. */
export function folded(source: string): string {
  const lines = source.split('\n').slice(0, FOLD_LINES);
  let text = lines.join('\n');
  if (text.length > FOLD_CHARS) text = `${text.slice(0, FOLD_CHARS).replace(/\s+\S*$/, '')}`;
  return `${text.trimEnd()}…`;
}

const SPAN = /(`[^`\n]+`|\*\*[^*\n]+\*\*|https?:\/\/[^\s)>\]]+)/g;

function Inline({ text }: { text: string }) {
  const parts = text.split(SPAN);
  return (
    <Text selectable>
      {parts.map((part, i) => {
        if (!part) return null;
        if (part.startsWith('`') && part.endsWith('`') && part.length > 2) return <Text key={i} style={styles.code}>{part.slice(1, -1)}</Text>;
        if (part.startsWith('**') && part.endsWith('**') && part.length > 4) return <Text key={i} style={styles.strong}>{part.slice(2, -2)}</Text>;
        if (/^https?:\/\//.test(part)) {
          return <Text key={i} style={styles.link} accessibilityRole="link" onPress={() => void Linking.openURL(part)}>{part}</Text>;
        }
        return part;
      })}
    </Text>
  );
}

export function ChatText({ text, testID }: { text: string; testID?: string }) {
  const [open, setOpen] = useState(false);
  const long = folds(text);
  const shown = long && !open ? folded(text) : text;
  return (
    <View style={styles.wrap} testID={testID}>
      {blocks(shown).map((b, i) =>
        b.kind === 'code' ? (
          <Text key={i} selectable style={styles.block}>{b.text}</Text>
        ) : b.kind === 'heading' ? (
          <Text key={i} variant="heading" selectable>{b.text}</Text>
        ) : (
          <Inline key={i} text={b.text} />
        ),
      )}
      {long ? (
        <Pressable onPress={() => setOpen((v) => !v)} accessibilityRole="button" hitSlop={8} testID={testID ? `${testID}-more` : undefined}>
          <Text variant="secondary" tone={color.text2}>{open ? 'Show less' : 'Show more'}</Text>
        </Pressable>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: { gap: space.xs + 2 },
  code: { fontFamily: font.mono, fontSize: 14, color: color.text2 },
  strong: { fontWeight: '500' },
  link: { textDecorationLine: 'underline', color: color.text2 },
  block: { fontFamily: font.mono, fontSize: 13, lineHeight: 18, color: color.text2, backgroundColor: color.bg1, borderRadius: radius.row, padding: space.s },
});
