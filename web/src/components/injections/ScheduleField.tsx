// Where a schedule is written: an input that explains itself as it is typed — in words,
// as a countdown, and as a picture of the next day.

import { Check, TriangleAlert } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api } from '../../lib/api';
import { cx } from '../../lib/cx';
import { countdown, timeOfDay, utcClock } from '../../lib/format';
import type { ScheduleInfo } from '../../lib/types';
import { useNow } from '../ui';

const PICKS: ReadonlyArray<readonly [string, string]> = [
  ['Every 15 min', '*/15 * * * *'],
  ['Hourly', '0 * * * *'],
  ['Every 4 h', 'every 4h'],
  ['Daily 06:00', '0 6 * * *'],
  ['Weekdays 09:00', '0 9 * * 1-5'],
  ['Mondays 09:00', '0 9 * * 1'],
];

const DAY = 86_400_000;
const UNCHECKED: ScheduleInfo = { ok: false, text: '', next: [], upcoming: [], error: 'Could not check the schedule' };

/** The next day as a bar: one tick per run, the hours underneath. */
function DayStrip({ times, now }: { times: string[]; now: number }) {
  const marks = times
    .slice(0, 96)
    .map((t) => ((Date.parse(t) - now) / DAY) * 100)
    .filter((p) => p >= 0 && p <= 100);
  const dense = marks.length >= 96;
  return (
    <div className="strip" aria-hidden="true">
      <div className="strip-track">
        {marks.map((p, i) => (dense ? <i key={i} className="dense" style={{ left: `${p}%` }} /> : <i key={i} style={{ left: `${p}%` }} />))}
      </div>
      <div className="strip-axis">
        {[0, 6, 12, 18, 24].map((h) => (
          <span key={h} className="num" style={{ left: `${(h / 24) * 100}%` }}>
            {utcClock(now + h * 3_600_000)}
          </span>
        ))}
      </div>
    </div>
  );
}

/** "tomorrow 06:00" or "Thursday 06:00" is easier to place than a bare time. */
function when(iso: string, now: number): string {
  const days = Math.floor((Date.parse(iso) - now) / DAY);
  if (days <= 0) return timeOfDay(iso);
  if (days === 1) return `tomorrow ${timeOfDay(iso)}`;
  const weekday = new Date(iso).toLocaleDateString('en-GB', { weekday: 'long', timeZone: 'UTC' });
  return `${weekday} ${timeOfDay(iso)}`;
}

export function ScheduleField({ value, onChange }: { value: string; onChange: (next: string) => void }) {
  const [info, setInfo] = useState<ScheduleInfo | null>(null);
  const now = useNow(15_000, true);
  const spec = value.trim();

  useEffect(() => {
    if (!spec) {
      setInfo(null);
      return;
    }
    let alive = true;
    const timer = setTimeout(() => {
      api.describe(spec).then(
        (r) => alive && setInfo(r),
        () => alive && setInfo(UNCHECKED),
      );
    }, 250);
    return () => {
      alive = false;
      clearTimeout(timer);
    };
  }, [spec]);

  const ok = info?.ok === true;
  const next = info?.next ?? [];

  return (
    <div className="sched">
      <label className="field">
        <span className="field-label">
          Schedule{' '}
          <span className="field-hint">
            a cron expression, <code>every 30m</code> or <code>once 2026-12-01T09:00:00Z</code> — UTC
          </span>
        </span>
        <input
          className={cx('input code', info && !ok && 'bad')}
          value={value}
          spellCheck={false}
          placeholder="0 6 * * *"
          onChange={(e) => onChange(e.target.value)}
        />
      </label>
      <div className="sched-picks">
        {PICKS.map(([label, pick]) => (
          <button type="button" key={pick} className={cx('chip', pick === spec && 'active')} onClick={() => onChange(pick)}>
            {label}
          </button>
        ))}
      </div>
      {info && (
        <div className={cx('sched-info', ok ? 'ok' : 'bad')} role="status">
          {ok ? <Check size={13} /> : <TriangleAlert size={13} />}
          <div className="sched-body">
            {ok ? (
              <>
                <div className="sched-text">{info.text}</div>
                {next.length ? (
                  <>
                    <div className="sched-next num">
                      next <strong>{countdown(next[0], now)}</strong> · {when(next[0], now)} UTC
                    </div>
                    {next.length > 1 && (
                      <div className="sched-then num">
                        then{' '}
                        {next
                          .slice(1, 4)
                          .map((t) => when(t, now))
                          .join(' · ')}
                      </div>
                    )}
                    <DayStrip times={info.upcoming} now={now} />
                  </>
                ) : (
                  <div className="sched-error">That never comes.</div>
                )}
              </>
            ) : (
              <div className="sched-error">{info.error}</div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
