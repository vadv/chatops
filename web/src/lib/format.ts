// Time and size as shown in the interface: exact where it helps, short where it is
// only glanced at.

const pad = (n: number) => String(n).padStart(2, '0');

/** UTC wall-clock part of an RFC 3339 stamp: 12:03:11 */
export function clock(ts: string): string {
  return ts.length >= 19 ? ts.slice(11, 19) : ts;
}

/** Just the time of day of an RFC 3339 stamp: 12:03 */
export function timeOfDay(ts: string): string {
  return clock(ts).slice(0, 5);
}

export function fullStamp(ts: string): string {
  return `${new Date(ts).toLocaleString()} · ${clock(ts)} UTC`;
}

export function relTime(ts: string, now = Date.now()): string {
  const seconds = (now - new Date(ts).getTime()) / 1000;
  if (seconds < 45) return 'now';
  if (seconds < 3600) return `${Math.round(seconds / 60)}m ago`;
  if (seconds < 86_400) return `${Math.round(seconds / 3600)}h ago`;
  if (seconds < 7 * 86_400) return `${Math.round(seconds / 86_400)}d ago`;
  return new Date(ts).toLocaleDateString();
}

/** The same age without "ago", for the narrow right-hand slot of a row: 2m · 3h · 6d. */
export function age(ts: string, now = Date.now()): string {
  const seconds = (now - new Date(ts).getTime()) / 1000;
  if (seconds < 45) return 'now';
  if (seconds < 3600) return `${Math.round(seconds / 60)}m`;
  if (seconds < 86_400) return `${Math.round(seconds / 3600)}h`;
  if (seconds < 30 * 86_400) return `${Math.round(seconds / 86_400)}d`;
  return new Date(ts).toLocaleDateString();
}

/** A finished duration: 0 ms · 840 ms · 1.2 s · 2m 05s */
export function duration(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`;
  return `${Math.floor(ms / 60_000)}m ${pad(Math.round((ms % 60_000) / 1000))}s`;
}

/** A running stopwatch: 00:02.4 */
export function stopwatch(ms: number): string {
  const total = Math.max(0, ms);
  const h = Math.floor(total / 3_600_000);
  const m = Math.floor((total % 3_600_000) / 60_000);
  const s = Math.floor((total % 60_000) / 1000);
  return h ? `${pad(h)}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}.${Math.floor((total % 1000) / 100)}`;
}

/** Until a future moment: "in 12m", "in 3h 12m", "in 2d 05h". */
export function countdown(iso: string, now = Date.now()): string {
  const ms = Date.parse(iso) - now;
  if (!Number.isFinite(ms) || ms <= 0) return 'now';
  const minutes = Math.floor(ms / 60_000);
  const hours = Math.floor(minutes / 60);
  if (hours >= 24) return `in ${Math.floor(hours / 24)}d ${pad(hours % 24)}h`;
  if (hours > 0) return `in ${hours}h ${pad(minutes % 60)}m`;
  if (minutes > 0) return `in ${minutes}m`;
  return 'in under a minute';
}

/** A time of day in UTC, from a Unix timestamp in ms: "06:00" */
export function utcClock(ms: number): string {
  const d = new Date(ms);
  return `${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}`;
}

export function humanSize(bytes: number): string {
  if (bytes < 1000) return `${bytes} B`;
  if (bytes < 1_000_000) return `${(bytes / 1000).toFixed(bytes < 10_000 ? 1 : 0)} kB`;
  return `${(bytes / 1_000_000).toFixed(1)} MB`;
}

/** 32768 → 32k, 1_500_000 → 1.5M */
export function compact(n: number): string {
  if (n < 10_000) return n.toLocaleString();
  if (n < 1_000_000) return `${(n / 1000).toFixed(n < 100_000 ? 1 : 0)}k`;
  return `${(n / 1_000_000).toFixed(1)}M`;
}

export function words(text: string): number {
  return text.trim().match(/\S+/g)?.length ?? 0;
}

/** `3 steps`, `1 call` — the counts a timeline row prints. */
export function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? '' : 's'}`;
}
