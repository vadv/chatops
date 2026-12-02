import { describe, expect, it } from 'vitest';
import { compact, countdown, duration, humanSize, relTime, stopwatch, utcClock, words } from './format';

const NOW = Date.parse('2026-12-01T10:00:00.000Z');
const ago = (ms: number) => new Date(NOW - ms).toISOString();

describe('numbers as shown', () => {
  it('compact, exact below ten thousand', () => {
    expect(compact(5781)).toBe('5,781');
    expect(compact(32768)).toBe('32.8k');
    expect(compact(150_000)).toBe('150k');
    expect(compact(1_000_000)).toBe('1.0M');
  });

  it('sizes', () => {
    expect(humanSize(916)).toBe('916 B');
    expect(humanSize(1024)).toBe('1.0 kB');
    expect(humanSize(24_500)).toBe('25 kB');
    expect(humanSize(2_500_000)).toBe('2.5 MB');
  });
});

describe('time as shown', () => {
  it('a finished duration', () => {
    expect(duration(0)).toBe('0 ms');
    expect(duration(326)).toBe('326 ms');
    expect(duration(1500)).toBe('1.5 s');
    expect(duration(15_000)).toBe('15 s');
    expect(duration(125_000)).toBe('2m 05s');
  });

  it('a running stopwatch', () => {
    expect(stopwatch(2400)).toBe('00:02.4');
    expect(stopwatch(65_000)).toBe('01:05.0');
    expect(stopwatch(3_661_000)).toBe('01:01:01');
    expect(stopwatch(-5)).toBe('00:00.0');
  });

  it('relative time', () => {
    expect(relTime(ago(10_000), NOW)).toBe('now');
    expect(relTime(ago(120_000), NOW)).toBe('2m ago');
    expect(relTime(ago(3 * 3_600_000), NOW)).toBe('3h ago');
    expect(relTime(ago(2 * 86_400_000), NOW)).toBe('2d ago');
  });

  it('a countdown to a future moment', () => {
    expect(countdown(new Date(NOW + 30_000).toISOString(), NOW)).toBe('in under a minute');
    expect(countdown(new Date(NOW + 12 * 60_000).toISOString(), NOW)).toBe('in 12m');
    expect(countdown(new Date(NOW + 3 * 3_600_000 + 12 * 60_000).toISOString(), NOW)).toBe('in 3h 12m');
    expect(countdown(new Date(NOW - 1).toISOString(), NOW)).toBe('now');
  });

  it('a time of day in UTC', () => {
    expect(utcClock(Date.parse('2026-12-01T06:07:00Z'))).toBe('06:07');
  });
});

it('counts words', () => {
  expect(words('  one two\nthree ')).toBe(3);
  expect(words('')).toBe(0);
});
