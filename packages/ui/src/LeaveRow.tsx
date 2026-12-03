import type { HTMLAttributes, ReactNode } from 'react';
import type { LeavePhase } from './use-leaving';

/**
 * A row of a list whose cards leave (use-leaving): marked with its key and
 * phase for focus moves and the collapse (briefs.css `.leave-row`), and
 * `data-updated` for a moment when it came back or changed. While it leaves
 * it can hold the focus that fell from its controls.
 */
export function LeaveRow({ as: Tag = 'div', leaveKey, phase, updated, className, children, ...rest }: {
  as?: 'div' | 'li';
  leaveKey: string;
  phase: LeavePhase;
  updated?: boolean;
  className?: string;
  children: ReactNode;
} & HTMLAttributes<HTMLElement> & Record<`data-${string}`, string | undefined>) {
  return (
    <Tag {...rest} className={'leave-row' + (className ? ` ${className}` : '')} data-leave-key={leaveKey} data-leave={phase}
      data-updated={updated || undefined} tabIndex={phase === 'live' ? undefined : -1} aria-hidden={phase === 'leaving' || undefined}>
      <div className="leave-inner">{children}</div>
    </Tag>
  );
}
