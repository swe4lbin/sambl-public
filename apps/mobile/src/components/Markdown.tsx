/*
 * A small markdown renderer for brief bodies and replies (app-design,
 * "Body blocks in the sheet": markdown at 16 px, headings as 500 weight,
 * code in mono, lists; paths stay plain text, a phone cannot open the
 * computer's files). Blocks: headings, paragraphs, bullet and numbered
 * lists, fenced code, quotes, rules. Inline: **bold**, *italic*, `code`,
 * [text](url) as its text. No HTML, no images (image blocks carry those).
 */
import { Fragment, memo, type ReactNode } from 'react';
import { ScrollView, StyleSheet, View } from 'react-native';

import { color, font, radius, space } from '@/theme/tokens';
import { Text } from './Text';

export type MdBlock =
  | { type: 'heading'; level: number; text: string }
  | { type: 'paragraph'; text: string }
  | { type: 'list'; ordered: boolean; items: string[] }
  | { type: 'code'; text: string }
  | { type: 'quote'; text: string }
  | { type: 'rule' };

/** Splits markdown into blocks. */
export function parseMarkdown(source: string): MdBlock[] {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const blocks: MdBlock[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i] ?? '';
    if (!line.trim()) {
      i += 1;
      continue;
    }
    const fence = /^\s*(```|~~~)/.exec(line);
    if (fence) {
      const body: string[] = [];
      i += 1;
      while (i < lines.length && !(lines[i] ?? '').trim().startsWith(fence[1] ?? '```')) body.push(lines[i++] ?? '');
      i += 1;
      blocks.push({ type: 'code', text: body.join('\n') });
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      blocks.push({ type: 'heading', level: heading[1]!.length, text: heading[2]!.trim() });
      i += 1;
      continue;
    }
    if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      blocks.push({ type: 'rule' });
      i += 1;
      continue;
    }
    if (/^\s*>/.test(line)) {
      const body: string[] = [];
      while (i < lines.length && /^\s*>/.test(lines[i] ?? '')) body.push((lines[i++] ?? '').replace(/^\s*>\s?/, ''));
      blocks.push({ type: 'quote', text: body.join(' ') });
      continue;
    }
    const item = /^\s*([-*+]|\d+[.)])\s+/;
    if (item.test(line)) {
      const ordered = /^\s*\d/.test(line);
      const items: string[] = [];
      while (i < lines.length && (lines[i] ?? '').trim()) {
        const current = lines[i] ?? '';
        if (item.test(current)) items.push(current.replace(item, ''));
        else if (items.length) items[items.length - 1] += ` ${current.trim()}`;
        i += 1;
      }
      blocks.push({ type: 'list', ordered, items });
      continue;
    }
    const body: string[] = [];
    while (i < lines.length && (lines[i] ?? '').trim() && !/^(#{1,6}\s|\s*```|\s*~~~|\s*>)/.test(lines[i] ?? '') && !(body.length && item.test(lines[i] ?? ''))) {
      body.push((lines[i++] ?? '').trim());
    }
    blocks.push({ type: 'paragraph', text: body.join(' ') });
  }
  return blocks;
}

/** Inline spans: bold, italic, code; links read as their text. */
function inline(text: string, key = 'i'): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /(`[^`]+`|\*\*[^*]+\*\*|__[^_]+__|\*[^*\s][^*]*\*|\[[^\]]+\]\([^)]+\))/g;
  let last = 0;
  let n = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const token = m[0];
    const k = `${key}-${n++}`;
    if (token.startsWith('`')) out.push(<Text key={k} style={styles.code}>{token.slice(1, -1)}</Text>);
    else if (token.startsWith('**') || token.startsWith('__')) out.push(<Text key={k} style={styles.bold}>{token.slice(2, -2)}</Text>);
    else if (token.startsWith('[')) out.push(<Text key={k} tone={color.text2}>{token.slice(1, token.indexOf(']'))}</Text>);
    else out.push(<Text key={k} style={styles.italic}>{token.slice(1, -1)}</Text>);
    last = m.index + token.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

export const Markdown = memo(function Markdown({ text, testID }: { text: string; testID?: string }) {
  const blocks = parseMarkdown(text);
  return (
    <View testID={testID} style={styles.wrap}>
      {blocks.map((block, i) => {
        switch (block.type) {
          case 'heading':
            return <Text key={i} variant="heading" accessibilityRole="header">{inline(block.text, `h${i}`)}</Text>;
          case 'paragraph':
            return <Text key={i} tone={color.text2}>{inline(block.text, `p${i}`)}</Text>;
          case 'list':
            return (
              <View key={i} style={styles.list}>
                {block.items.map((item, j) => (
                  <View key={j} style={styles.item}>
                    <Text tone={color.faint} style={styles.bullet}>{block.ordered ? `${j + 1}.` : '•'}</Text>
                    <Text tone={color.text2} style={styles.itemText}>{inline(item, `l${i}-${j}`)}</Text>
                  </View>
                ))}
              </View>
            );
          case 'code':
            return (
              <ScrollView key={i} horizontal style={styles.pre} contentContainerStyle={styles.preInner}>
                <Text variant="meta" tone={color.text2}>{block.text}</Text>
              </ScrollView>
            );
          case 'quote':
            return <View key={i} style={styles.quote}><Text tone={color.sec}>{inline(block.text, `q${i}`)}</Text></View>;
          case 'rule':
            return <View key={i} style={styles.rule} />;
          default:
            return <Fragment key={i} />;
        }
      })}
    </View>
  );
});

const styles = StyleSheet.create({
  wrap: { gap: space.s },
  code: { fontFamily: font.mono, fontSize: 14, color: color.text },
  bold: { fontWeight: '500', color: color.text },
  italic: { fontStyle: 'italic' },
  list: { gap: space.xs },
  item: { flexDirection: 'row', gap: space.s },
  bullet: { minWidth: 16 },
  itemText: { flex: 1 },
  pre: { backgroundColor: color.bg, borderRadius: radius.row, borderWidth: StyleSheet.hairlineWidth, borderColor: color.line2 },
  preInner: { padding: space.m },
  quote: { borderLeftWidth: 2, borderLeftColor: color.line3, paddingLeft: space.m },
  rule: { height: StyleSheet.hairlineWidth, backgroundColor: color.line3 },
});
