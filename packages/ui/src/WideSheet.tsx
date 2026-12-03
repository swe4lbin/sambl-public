import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject } from 'react';

/*
 * A wide sheet over the Plan view's terminal area (left of the plan panel,
 * as tall as the panel, over the plan drawer in a narrow window): a 32 px
 * head and a body that scrolls on its own. Esc closes it (after an image
 * lightbox) and focus goes back to where it came from. The brief reading
 * sheet (PlanBriefSheet) and the step view (StepView) use it.
 *
 * useWideSheet keeps what it shows and where focus returns: `returnTo` names
 * the element for the item last shown (a card in the panel), else focus goes
 * back to whatever had it when the sheet opened, else to `fallback`.
 */

export function useWideSheet<T>({ resetKey, returnTo, fallback }: {
  /** A change (another plan) closes the sheet. */
  resetKey: unknown;
  /** `opener` is the element focus came from when the sheet opened (still in the page), if any. */
  returnTo: (shown: T, opener: HTMLElement | null) => HTMLElement | null | undefined;
  fallback?: () => HTMLElement | null | undefined;
}) {
  const [shown, setShown] = useState<T | null>(null);
  const opener = useRef<HTMLElement | null>(null);
  const closing = useRef<T | null>(null);
  const resolvers = useRef({ returnTo, fallback });
  resolvers.current = { returnTo, fallback };
  useEffect(() => { setShown(null); }, [resetKey]);
  const open = useCallback((item: T) => {
    // Opened again from inside the sheet: the first opener stays.
    const active = document.activeElement;
    if (active instanceof HTMLElement && !active.closest('.wide-sheet')) opener.current = active;
    setShown(() => item);
  }, []);
  const close = useCallback(() => {
    setShown((current) => { closing.current = current; return null; });
  }, []);
  // Once closed: focus back to the item's own element, else the opener, else the fallback.
  useLayoutEffect(() => {
    if (shown !== null || closing.current === null) return;
    const last = closing.current;
    closing.current = null;
    const { returnTo: find, fallback: rest } = resolvers.current;
    const from = opener.current?.isConnected ? opener.current : null;
    const target = find(last, from) || from || rest?.();
    opener.current = null;
    target?.focus({ preventScroll: true });
    target?.scrollIntoView?.({ block: 'nearest' });
  }, [shown]);
  return { shown, open, show: setShown as (item: T) => void, close };
}

export function WideSheet({ label, head, children, onClose, onKeyDown, style, className, bodyRef, bodyClassName, ...data }: {
  label: string;
  head: ReactNode;
  children: ReactNode;
  onClose: () => void;
  /** Keys of the sheet's content (J/K and the like); Esc is the sheet's own. */
  onKeyDown?: (event: ReactKeyboardEvent<HTMLElement>) => void;
  style?: CSSProperties;
  className?: string;
  bodyRef?: RefObject<HTMLDivElement | null>;
  bodyClassName?: string;
} & { [data: `data-${string}`]: string | undefined }) {
  const keys = (event: ReactKeyboardEvent<HTMLElement>) => {
    if (event.key === 'Escape') {
      // The image lightbox closes itself first.
      if (document.querySelector('.brief-zoom')) return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    onKeyDown?.(event);
  };
  return (
    <section className={'wide-sheet' + (className ? ' ' + className : '')} role="dialog" aria-modal="false" aria-label={label} tabIndex={-1} style={style} onKeyDown={keys} {...data}>
      <header className="ws-head">
        {head}
        <button type="button" className="ib sm ws-close" aria-label="Close" title="Close (Esc)" onClick={onClose}>×</button>
      </header>
      <div ref={bodyRef} className={'ws-body' + (bodyClassName ? ' ' + bodyClassName : '')}>{children}</div>
    </section>
  );
}
