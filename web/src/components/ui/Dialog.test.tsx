// A dialog opened over another one — the sheet's file window over the sheet, say: cancel
// bubbles, so the inner one stops it. Only the innermost dialog closes; unsaved work behind it
// stays where it is.
import { fireEvent, render } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { Modal } from './Dialog';

describe('a nested dialog', () => {
  it('closes the inner one alone when cancel bubbles', () => {
    const onCloseOuter = vi.fn();
    const onCloseInner = vi.fn();
    render(
      <Modal open onClose={onCloseOuter} title="Outer">
        <Modal open onClose={onCloseInner} title="Inner">
          inner body
        </Modal>
      </Modal>,
    );
    const dialogs = document.querySelectorAll('dialog');
    expect(dialogs.length).toBe(2);
    fireEvent(dialogs[1], new Event('cancel', { bubbles: true, cancelable: true })); // the inner one
    expect(onCloseInner).toHaveBeenCalledTimes(1);
    expect(onCloseOuter).not.toHaveBeenCalled();
  });
});
