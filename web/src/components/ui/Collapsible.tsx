import { cx } from '../../lib/cx';
import type { ReactNode } from 'react';

/** A region that folds away smoothly: its height is animated with a grid row. */
export function Collapsible({ open, children, className }: { open: boolean; children: ReactNode; className?: string }) {
  return (
    <div className={cx('collapse', open && 'open', className)} aria-hidden={!open}>
      <div className="collapse-inner">{children}</div>
    </div>
  );
}
