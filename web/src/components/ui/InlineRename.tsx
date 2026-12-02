// A name edited where it stands: a double-click on the title, or the row's Rename,
// swaps the label for this input with everything selected. Enter or leaving commits,
// Escape cancels, an empty or unchanged name saves nothing. No browser prompt() —
// a rename is a small edit, not a modal event.

import { useEffect, useRef, useState } from 'react';
import { cx } from '../../lib/cx';

export function InlineRename({
  initial,
  onSave,
  onDone,
  className,
  label,
}: {
  initial: string;
  /** The new name, when it is non-empty and actually changed. Reports its own errors. */
  onSave: (next: string) => void;
  /** However it ended, the label comes back. */
  onDone: () => void;
  className?: string;
  label: string;
}) {
  const [text, setText] = useState(initial);
  const ref = useRef<HTMLInputElement>(null);
  const done = useRef(false);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.focus();
    el.select();
  }, []);

  function finish(save: boolean) {
    // Enter unmounts the input; the blur that follows must not commit a second time.
    if (done.current) return;
    done.current = true;
    const next = text.trim();
    if (save && next && next !== initial) onSave(next);
    onDone();
  }

  return (
    <input
      ref={ref}
      className={cx('input', 'inline-rename', className)}
      aria-label={label}
      value={text}
      spellCheck={false}
      autoComplete="off"
      onChange={(e) => setText(e.target.value)}
      onClick={(e) => e.stopPropagation()}
      onDoubleClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        // The row under the input and the page's shortcuts are not for an edit.
        e.stopPropagation();
        if (e.key === 'Enter') {
          e.preventDefault();
          finish(true);
        }
        if (e.key === 'Escape') {
          e.preventDefault();
          finish(false);
        }
      }}
      onBlur={() => finish(true)}
    />
  );
}
