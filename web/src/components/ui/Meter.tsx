import { cx } from '../../lib/cx';

/** A thin horizontal gauge: mint, amber past 70 %, red past 90 %. */
export function Meter({ value, className }: { value: number; className?: string }) {
  const pct = Math.max(0, Math.min(100, value * 100));
  return (
    <span className={cx('meter', pct >= 90 ? 'crit' : pct >= 70 ? 'warn' : '', className)} aria-hidden="true">
      <i style={{ width: `${pct}%` }} />
    </span>
  );
}
