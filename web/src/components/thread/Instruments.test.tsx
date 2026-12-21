import { render } from '@testing-library/react';
import { expect, it } from 'vitest';
import { StatusInstrument } from './Instruments';

it('while a turn runs, the time and the rate always have their slots — at zero too — in tabular digits', () => {
  const { container } = render(<StatusInstrument running closed={false} waiting={false} phase="thinking" since={1000} rate={0} />);
  const time = container.querySelector('.status-time')!;
  const rate = container.querySelector('.status-rate')!;
  expect(time.classList.contains('num')).toBe(true);
  expect(rate.classList.contains('num')).toBe(true);
  expect(rate.textContent).toBe('~0 tok/s');
});

it('nothing shows while the thread is quiet', () => {
  const { container } = render(<StatusInstrument running={false} closed={false} waiting={false} since={null} rate={0} />);
  expect(container.querySelector('.status')).toBeNull();
});

it('a manual fold shows its phase even while the turn is idle, with no fake rate or stopwatch', () => {
  const { container } = render(
    <StatusInstrument running={false} closed={false} waiting={false} phase="compacting" since={null} rate={0} />,
  );
  const status = container.querySelector('.status')!;
  expect(status).not.toBeNull();
  expect(status.querySelector('.status-phase')?.textContent).toBe('compacting');
  expect(status.querySelector('.pulse')).not.toBeNull();
  expect(status.querySelector('.status-rate')).toBeNull();
  expect(status.querySelector('.status-time')).toBeNull();
});
