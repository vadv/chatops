// The one yes/no question of the page: asked from plain functions, settled from the
// dialog, never left hanging.

import { act, renderHook } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { confirm, settle, useAsk } from './confirm';

describe('confirm', () => {
  it('resolves true when settled so, and false otherwise', async () => {
    const yes = confirm('Delete it?', 'Delete');
    const { result } = renderHook(() => useAsk());
    expect(result.current).toMatchObject({ message: 'Delete it?', verb: 'Delete' });
    act(() => settle(true));
    await expect(yes).resolves.toBe(true);
    expect(result.current).toBeNull();
    const no = confirm('And now?');
    act(() => settle(false));
    await expect(no).resolves.toBe(false);
  });

  it('names the verb Confirm by default', async () => {
    const asked = confirm('Sure?');
    const { result } = renderHook(() => useAsk());
    expect(result.current?.verb).toBe('Confirm');
    act(() => settle(true));
    await asked;
  });
});
