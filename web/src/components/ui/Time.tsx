import { useEffect, useReducer, useState } from 'react';
import { fullStamp, relTime } from '../../lib/format';

/** "3m ago", kept current while it is on screen. The exact moment is in the tooltip. */
export function RelTime({ ts, className = '' }: { ts: string; className?: string }) {
  const [, tick] = useReducer((x: number) => x + 1, 0);
  useEffect(() => {
    const timer = setInterval(tick, 30_000);
    return () => clearInterval(timer);
  }, []);
  return (
    <span className={`num ${className}`} data-tip={fullStamp(ts)}>
      {relTime(ts)}
    </span>
  );
}

/** The current time, re-rendering every `ms` for as long as `on` is true. */
export function useNow(ms: number, on: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!on) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(timer);
  }, [ms, on]);
  return now;
}
