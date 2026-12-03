// One-shot: the revealed .kbd badge still overlapped the longest tab label
// ("Orchestrator"). Widen the fixed 4-up control, widen the equal gutters, and
// slim the badge so the lane is exclusively the badge's. Deleted after use.
import { readFileSync, writeFileSync } from 'node:fs';

const file = 'src/app.css';
const edits = [
  { from: '.seg{width:536px}', to: null },
  { from: '.seg{width:496px}', to: '.seg{width:536px}' },
  {
    from: 'padding-left:22px;padding-right:22px}',
    to: 'padding-left:24px;padding-right:24px}',
  },
  {
    from: '.seg button .kbd{position:absolute;right:5px;top:50%;transform:translateY(-50%);opacity:0;pointer-events:none}',
    to: '.seg button .kbd{position:absolute;right:4px;top:50%;transform:translateY(-50%);font-size:9px;padding:1px 3px;opacity:0;pointer-events:none}',
  },
];

for (const e of edits) {
  if (e.to === null) continue;
  const src = readFileSync(file, 'utf8');
  const hits = src.split(e.from).length - 1;
  if (hits !== 1) throw new Error(`expected exactly 1 match, got ${hits}: ${e.from}`);
  writeFileSync(file, src.replace(e.from, e.to));
  console.log('ok:', e.to);
}
