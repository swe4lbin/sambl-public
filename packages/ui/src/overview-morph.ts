/**
 * overview-morph: the Overview's Plans <-> Terminals transition, a
 * shared-element FLIP as in the approved mockup (superapp/design/home-cards.html).
 * Opening and closing the Overview itself do not morph: it fades in and
 * closes at once, so a row click lands in the plan without a wait.
 *
 * Rows and terminal group headers carry the same keys: `data-m="<owner>|<part>"`
 * on the parts that travel (status dot, title, count, badge, workspace
 * initials and name, session meta) and `data-mbg="<owner>"` on the row or
 * header surface. A switch is measured once, in two reads: the source before
 * the state changes (beginTabMorph, called synchronously from the store
 * change) and the destination after React committed it (finishTabMorph, from
 * a layout effect, before paint). Then only writes: ghosts (clones wearing
 * the computed look of their end) ride a fixed layer from one rect to the
 * other while both ends stay hidden; the rest fades. Only transform and
 * opacity animate (Web Animations). Reduced motion, or no Web Animations,
 * switches at once.
 */

export type TabDir = 'plans' | 'terminals';

const EASE = 'cubic-bezier(.2,.8,.2,1)';
const TAB_MS = 420;
const STAGGER_MS = 14;
const STAGGER_MAX_MS = 150;

type Mode = 'text' | 'point' | 'box';
const MODE: Record<string, Mode> = { title: 'text', meta: 'text', count: 'text', dot: 'point', badge: 'point', ic: 'point', bar: 'box', seg: 'box', pill: 'box', ov: 'box' };
const GHOST_PROPS = ['display', 'align-items', 'justify-content', 'place-items', 'gap', 'flex-direction', 'font-family', 'font-size', 'font-weight', 'font-style', 'line-height', 'letter-spacing', 'text-transform', 'font-variant-numeric', 'color', 'background-color', 'border-top', 'border-right', 'border-bottom', 'border-left', 'border-radius', 'box-shadow', 'white-space', 'overflow', 'text-overflow', 'padding-top', 'padding-right', 'padding-bottom', 'padding-left', 'text-align', 'min-width', 'margin-top', 'margin-right', 'margin-bottom', 'margin-left', 'stroke', 'fill'];

interface Snap { css: string; kids: Snap[] }
interface Found { el: HTMLElement; r: DOMRect }
/** Elements the transitions need, from the Overview layer. */
export interface MorphRoots {
  home: HTMLElement;
  ghosts: HTMLElement;
  bgs: HTMLElement;
}

interface Running {
  kind: 'tab';
  dir: TabDir;
  anims: Animation[];
  token: object;
  cleanup: () => void;
  /** Called with the final direction once the animations end or are settled. */
  after: (dir: TabDir) => void;
}

let current: Running | null = null;

/** Whether transitions animate: Web Animations exist and the user did not ask for reduced motion. */
export function motionEnabled(): boolean {
  if (typeof Element === 'undefined' || typeof Element.prototype.animate !== 'function') return false;
  return !(typeof matchMedia === 'function' && matchMedia('(prefers-reduced-motion: reduce)').matches);
}

/** Jump the running transition to its end. */
export function settleMorph(): void {
  current?.cleanup();
}

/** Whether a transition runs right now (clicks are ignored meanwhile, as in the mockup). */
export function morphRunning(): boolean {
  return current !== null;
}

function visibleRect(el: HTMLElement): DOMRect | null {
  const r = el.getBoundingClientRect();
  if (r.width === 0 || r.height === 0) return null;
  if (r.right <= 0 || r.left >= innerWidth || r.bottom <= 0 || r.top >= innerHeight) return null;
  // Rows scrolled out of the sidebar's own scroller have no visible source.
  const scroller = el.closest('.scroll');
  if (scroller) {
    const c = scroller.getBoundingClientRect();
    if (r.bottom <= c.top || r.top >= c.bottom) return null;
  }
  return r;
}

const partOf = (key: string) => key.slice(key.lastIndexOf('|') + 1);
const ownerOf = (key: string) => key.slice(0, key.lastIndexOf('|'));

function collect(roots: readonly (Element | null | undefined)[]): { parts: Map<string, Found>; bgs: Map<string, Found> } {
  const parts = new Map<string, Found>();
  const bgs = new Map<string, Found>();
  for (const root of roots) {
    if (!root) continue;
    for (const el of root.querySelectorAll<HTMLElement>('[data-m]')) {
      const r = visibleRect(el);
      if (r) parts.set(el.dataset.m!, { el, r });
    }
    for (const el of root.querySelectorAll<HTMLElement>('[data-mbg]')) {
      const r = visibleRect(el);
      if (r) bgs.set(el.dataset.mbg!, { el, r });
    }
  }
  return { parts, bgs };
}

/** Read phase only: the computed look of an element and its descendants. */
function snapshot(el: Element, root = true): Snap {
  const cs = getComputedStyle(el);
  let css = '';
  for (const prop of GHOST_PROPS) css += `${prop}:${cs.getPropertyValue(prop)};`;
  if (!root) css += `width:${cs.width};height:${cs.height};flex:none;`;
  return { css, kids: [...el.children].map((child) => snapshot(child, false)) };
}

/** Write phase only: a positioned clone wearing a snapshot. */
function buildGhost(clone: HTMLElement, snap: Snap, r: DOMRect): HTMLElement {
  const dress = (node: Element, s: Snap) => {
    (node as HTMLElement).style.cssText = s.css;
    [...node.children].forEach((child, i) => { if (s.kids[i]) dress(child, s.kids[i]); });
  };
  for (const node of [clone, ...clone.querySelectorAll('[data-m],[data-mbg],[id]')]) {
    node.removeAttribute('data-m');
    node.removeAttribute('data-mbg');
    node.removeAttribute('id');
  }
  dress(clone, snap);
  clone.setAttribute('aria-hidden', 'true');
  clone.style.cssText += `position:fixed;left:${r.left}px;top:${r.top}px;width:${r.width}px;height:${r.height}px;margin:0;box-sizing:border-box;transform-origin:0 0;max-width:none;visibility:visible;pointer-events:none;`;
  return clone;
}

/** Transform that makes an element laid out at `e` appear over rect `r`. */
function mapTo(e: DOMRect, r: DOMRect, mode: Mode, fontRatio: number): string {
  if (mode === 'box') return `translate(${r.left - e.left}px, ${r.top - e.top}px) scale(${r.width / e.width}, ${r.height / e.height})`;
  if (mode === 'point') {
    const s = Math.min(r.width / e.width, r.height / e.height);
    return `translate(${r.left + r.width / 2 - (e.left + e.width * s / 2)}px, ${r.top + r.height / 2 - (e.top + e.height * s / 2)}px) scale(${s})`;
  }
  return `translate(${r.left - e.left}px, ${r.top + r.height / 2 - (e.top + e.height * fontRatio / 2)}px) scale(${fontRatio})`;
}

const fontSize = (el: Element) => parseFloat(getComputedStyle(el).fontSize) || 12;

function startRunning(kind: Running['kind'], dir: Running['dir'], anims: Animation[], cleanupWrites: () => void, after: Running['after']) {
  const token = {};
  const running: Running = {
    kind, dir, anims, token, after,
    cleanup: () => {
      if (current !== running) return;
      current = null;
      for (const anim of anims) anim.cancel();
      cleanupWrites();
      document.body.classList.remove('hc-busy');
      running.after(running.dir);
    },
  };
  current = running;
  const arm = () => {
    Promise.all(anims.map((anim) => anim.finished)).then(() => {
      if (current === running && running.token === token) running.cleanup();
    }, () => {});
  };
  arm();
  return running;
}

export interface TabMorphStart {
  to: TabDir;
  fromEl: HTMLElement;
  fromRect: DOMRect;
  innerRect: DOMRect;
  from: Map<string, Found>;
  fromBgs: Map<string, Found>;
}

/** Read the source of a Plans <-> Terminals switch inside the Overview, before it renders. */
export function beginTabMorph(to: TabDir, home: HTMLElement | null): TabMorphStart | null {
  settleMorph();
  if (!home || !motionEnabled()) return null;
  const fromEl = home.querySelector<HTMLElement>(to === 'terminals' ? '.hc-plans' : '.hc-terms');
  const inner = home.querySelector<HTMLElement>('.hc-inner');
  if (!fromEl || !inner || fromEl.hidden) return null;
  const from = collect([fromEl]);
  return { to, fromEl, fromRect: fromEl.getBoundingClientRect(), innerRect: inner.getBoundingClientRect(), from: from.parts, fromBgs: from.bgs };
}

/**
 * Plans <-> Terminals: rows and group headers are the same things seen two
 * ways. Each row's surface folds into its group header (and back), its dot,
 * title and badge travel along, and the terminal tiles rise in under their
 * headers. Call from a layout effect once the new tab committed.
 */
export function finishTabMorph(start: TabMorphStart | null, to: TabDir, roots: MorphRoots, after: (to: TabDir) => void): void {
  if (!start || start.to !== to) {
    after(to);
    return;
  }
  const { home, ghosts, bgs } = roots;
  const D = TAB_MS;
  const toEl = home.querySelector<HTMLElement>(start.to === 'terminals' ? '.hc-terms' : '.hc-plans');
  if (!toEl) {
    after(start.to);
    return;
  }
  const { fromEl } = start;
  // The source stays exactly where it was, out of flow, while the destination lays out.
  fromEl.hidden = false;
  fromEl.style.cssText = `position:absolute;left:${start.fromRect.left - start.innerRect.left}px;top:${start.fromRect.top - start.innerRect.top}px;width:${start.fromRect.width}px;pointer-events:none;`;

  // READ (destination).
  const dest = collect([toEl]);
  const homeRect = home.getBoundingClientRect();
  const pairs = [...start.from].flatMap(([key, a]) => {
    const b = dest.parts.get(key);
    if (!b) return [];
    const part = partOf(key);
    return [{ key, a, b, part, fa: MODE[part] === 'text' ? fontSize(a.el) : 12, fb: MODE[part] === 'text' ? fontSize(b.el) : 12, snap: snapshot(b.el), clone: b.el.cloneNode(true) as HTMLElement }];
  });
  const order = new Map<string, number>();
  toEl.querySelectorAll<HTMLElement>('[data-mbg]').forEach((el, i) => order.set(el.dataset.mbg!, i));
  const delayFor = (key: string | undefined) => Math.min((order.get(key ?? '') ?? 0) * STAGGER_MS, STAGGER_MAX_MS);
  const bgPairs = [...dest.bgs].filter(([key]) => start.fromBgs.has(key)).map(([key, b]) => ({ key, a: start.fromBgs.get(key)!, b }));
  const destCards = [...toEl.querySelectorAll<HTMLElement>('.hc-card')];
  const tiles = [...toEl.querySelectorAll<HTMLElement>('.hc-tiles .tile')];
  const heads = [...toEl.querySelectorAll<HTMLElement>('.hc-sec-h [data-fade]')];
  const tileKey = (tile: Element) => tile.closest('.hc-tgroup')?.querySelector<HTMLElement>('[data-mbg]')?.dataset.mbg;

  // WRITE.
  document.body.classList.add('hc-busy');
  const anims: Animation[] = [];
  const hidden: HTMLElement[] = [];
  const hide = (el: HTMLElement | null) => { if (el) { el.classList.add('m-hide'); hidden.push(el); } };
  const anim = (el: Element, keyframes: Keyframe[], options: KeyframeAnimationOptions = {}) => {
    const animation = el.animate(keyframes, { duration: D, easing: EASE, fill: 'both', ...options });
    anims.push(animation);
    return animation;
  };
  const frag = document.createDocumentFragment();
  const bgFrag = document.createDocumentFragment();
  const jobs = pairs.map((pair) => {
    const g = buildGhost(pair.clone, pair.snap, pair.b.r);
    frag.append(g);
    return { ...pair, g };
  });
  const surface = (r: DOMRect) => {
    const g = document.createElement('div');
    g.className = 'hc-bg-ghost';
    g.style.cssText = `left:${r.left - homeRect.left}px;top:${r.top - homeRect.top}px;width:${r.width}px;height:${r.height}px;`;
    bgFrag.append(g);
    return g;
  };
  const bgJobs = bgPairs.map((pair) => ({ ...pair, ga: surface(pair.a.r), gb: surface(pair.b.r) }));
  ghosts.append(frag);
  bgs.append(bgFrag);
  for (const job of jobs) { hide(job.a.el); hide(job.b.el); }
  for (const job of bgJobs) { hide(job.a.el.querySelector<HTMLElement>('.hc-card-bg')); hide(job.b.el.querySelector<HTMLElement>('.hc-card-bg')); }

  anim(fromEl, [{ opacity: 1 }, { opacity: 0 }], { duration: D * 0.35, easing: 'linear' });
  for (const job of jobs) {
    anim(job.g, [{ transform: mapTo(job.b.r, job.a.r, MODE[job.part] ?? 'box', job.fa / job.fb) }, { transform: 'none' }], { delay: delayFor(ownerOf(job.key)) });
  }
  const to2 = (e: DOMRect, r: DOMRect) => ({ transform: `translate(${r.left - e.left}px, ${r.top - e.top}px) scale(${r.width / e.width}, ${r.height / e.height})` });
  for (const job of bgJobs) {
    const delay = delayFor(job.key);
    anim(job.ga, [{ transform: 'none' }, to2(job.a.r, job.b.r)], { delay });
    anim(job.gb, [to2(job.b.r, job.a.r), { transform: 'none' }], { delay });
    anim(job.ga, [{ opacity: 1 }, { opacity: 1, offset: 0.2 }, { opacity: 0, offset: 0.8 }, { opacity: 0 }], { delay, easing: 'linear' });
    anim(job.gb, [{ opacity: 0 }, { opacity: 0, offset: 0.2 }, { opacity: 1, offset: 0.8 }, { opacity: 1 }], { delay, easing: 'linear' });
  }
  const pairedBgs = new Set(bgPairs.map((pair) => pair.key));
  for (const card of destCards) {
    const delay = delayFor(card.dataset.mbg);
    if (pairedBgs.has(card.dataset.mbg ?? '')) anim(card, [{ opacity: 0 }, { opacity: 0, offset: 0.35 }, { opacity: 1 }], { delay, easing: 'linear' });
    else anim(card, [{ opacity: 0, transform: 'translateY(10px) scale(.985)' }, { opacity: 1, transform: 'none' }], { delay: delay + D * 0.2, duration: D * 0.7 });
  }
  for (const el of heads) anim(el, [{ opacity: 0 }, { opacity: 1 }], { delay: D * 0.4, duration: D * 0.5, easing: 'linear' });
  for (const tile of tiles) anim(tile, [{ opacity: 0, transform: 'translateY(12px)' }, { opacity: 1, transform: 'none' }], { delay: D * 0.3 + delayFor(tileKey(tile)), duration: D * 0.65 });

  startRunning('tab', start.to, anims, () => {
    for (const el of hidden) el.classList.remove('m-hide');
    ghosts.replaceChildren();
    bgs.replaceChildren();
    fromEl.style.cssText = '';
    fromEl.hidden = true;
  }, after as Running['after']);
}

/* Keyboard users keep a visible ring on programmatic focus (browsers drop it after modifier shortcuts). */
let keyNav = false;
if (typeof window !== 'undefined') {
  window.addEventListener('keydown', () => { keyNav = true; }, true);
  window.addEventListener('pointerdown', () => { keyNav = false; }, true);
}

/** Focus a control after a transition; re-focus if it already has focus, with a ring for keyboard users. */
export function refocus(el: HTMLElement | null | undefined): void {
  if (!el) return;
  if (el === document.activeElement) el.blur();
  el.focus({ preventScroll: true });
  if (keyNav) {
    el.classList.add('hc-ring');
    el.addEventListener('blur', () => el.classList.remove('hc-ring'), { once: true });
  }
}
