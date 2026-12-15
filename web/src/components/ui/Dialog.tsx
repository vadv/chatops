import { X } from 'lucide-react';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { settleText, useTextAsk } from '../../lib/askText';
import { settle, useAsk } from '../../lib/confirm';
import { cx } from '../../lib/cx';
import { IconButton } from './IconButton';

/** How much of the page a modal takes. */
export type ModalVariant = 'wide' | 'large' | 'editor';

/** A modal over a dimmed page. Clicking the backdrop or pressing Esc closes it. */
export function Modal({
  open,
  title,
  onClose,
  children,
  footer,
  variant,
  wide,
}: {
  open: boolean;
  /** No title means no header: the body speaks for itself, as in a confirmation. */
  title?: ReactNode;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  /** `wide` — a form with room; `page` — most of the page, for a list; `editor` — a
   * window of its own, as tall as the page allows. */
  variant?: ModalVariant;
  wide?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) dialog.showModal();
    if (!open && dialog.open) dialog.close();
  }, [open]);

  return (
    <dialog
      ref={ref}
      className={cx('dialog', wide && 'wide', variant)}
      onCancel={(e) => {
        // A cancel bubbles: a dialog opened over this one must close alone, not both.
        e.stopPropagation();
        e.preventDefault();
        onClose();
      }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      {open && (
        <>
          {title && (
            <header className="dialog-head">
              <h2>{title}</h2>
              <IconButton label="Close" icon={<X size={15} />} onClick={onClose} />
            </header>
          )}
          <div className="dialog-body">{children}</div>
          {footer && <footer className="dialog-foot">{footer}</footer>}
        </>
      )}
    </dialog>
  );
}

/** Mount once, near the root: the dialog behind `confirm()` from lib/confirm. */
export function ConfirmHost() {
  const ask = useAsk();

  return (
    <Modal
      open={ask !== null}
      onClose={() => settle(false)}
      footer={
        <>
          <button type="button" className="btn btn-default btn-m" onClick={() => settle(false)}>
            Cancel
          </button>
          <button type="button" className="btn btn-danger btn-m" onClick={() => settle(true)}>
            {ask?.verb ?? 'Confirm'}
          </button>
        </>
      }
    >
      <p className="confirm-text">{ask?.message}</p>
    </Modal>
  );
}

export { confirm } from '../../lib/confirm';

/** Mount once, near the root: the one-field dialog behind `askText()` from lib/askText. */
export function TextPromptHost() {
  const ask = useTextAsk();
  const [value, setValue] = useState('');
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    setValue(ask?.initial ?? '');
    // Focused and selected on open: the answer is typed over the suggestion.
    requestAnimationFrame(() => {
      input.current?.focus();
      input.current?.select();
    });
  }, [ask]);

  const error = ask?.validate?.(value) ?? null;
  const canSubmit = value.trim().length > 0 && !error;

  return (
    <Modal open={ask !== null} title={ask?.title} onClose={() => settleText(null)}>
      {ask && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (canSubmit) settleText(value.trim());
          }}
        >
          <label className="field">
            <span className="field-label">{ask.label}</span>
            <input
              ref={input}
              className="input"
              autoFocus
              spellCheck={false}
              autoComplete="off"
              value={value}
              onChange={(e) => setValue(e.target.value)}
            />
          </label>
          {error && value.trim() && <p className="ask-error">{error}</p>}
          <div className="row-actions ask-actions">
            <button type="button" className="btn btn-default btn-m" onClick={() => settleText(null)}>
              Cancel
            </button>
            <button type="submit" className="btn btn-primary btn-m" disabled={!canSubmit}>
              {ask.verb}
            </button>
          </div>
        </form>
      )}
    </Modal>
  );
}
