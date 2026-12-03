/* The tab bar's line icons, drawn here (Sambl's own, 24-unit grid, 1.6 stroke). */
import type { ColorValue } from 'react-native';
import Svg, { Path, Rect } from 'react-native-svg';

export type TabIconName = 'inbox' | 'chat' | 'plans' | 'agents';

export function TabIcon({ name, color, size = 24 }: { name: TabIconName; color: ColorValue; size?: number }) {
  const stroke = { stroke: color, strokeWidth: 1.6, fill: 'none', strokeLinecap: 'round', strokeLinejoin: 'round' } as const;
  return (
    <Svg width={size} height={size} viewBox="0 0 24 24">
      {name === 'inbox' ? (
        <>
          <Path d="M4 13.5 6.2 5.6A1.5 1.5 0 0 1 7.6 4.5h8.8a1.5 1.5 0 0 1 1.4 1.1L20 13.5" {...stroke} />
          <Path d="M4 13.5V18a1.5 1.5 0 0 0 1.5 1.5h13A1.5 1.5 0 0 0 20 18v-4.5h-4.5a3.5 3.5 0 0 1-7 0Z" {...stroke} />
        </>
      ) : null}
      {name === 'chat' ? <Path d="M5.5 5h13A1.5 1.5 0 0 1 20 6.5v8a1.5 1.5 0 0 1-1.5 1.5H10l-4.5 3.5V16h0A1.5 1.5 0 0 1 4 14.5v-8A1.5 1.5 0 0 1 5.5 5Z" {...stroke} /> : null}
      {name === 'plans' ? (
        <>
          <Rect x="4" y="5" width="7" height="3" rx="0.8" {...stroke} />
          <Rect x="8" y="10.5" width="7" height="3" rx="0.8" {...stroke} />
          <Rect x="13" y="16" width="7" height="3" rx="0.8" {...stroke} />
        </>
      ) : null}
      {name === 'agents' ? (
        <>
          <Rect x="3.5" y="4.5" width="17" height="15" rx="1.5" {...stroke} />
          <Path d="m7.5 10 2.5 2-2.5 2M12 15h4.5" {...stroke} />
        </>
      ) : null}
    </Svg>
  );
}
