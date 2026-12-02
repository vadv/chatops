// Transient messages at the bottom of the screen, optionally with one action.

import { Check, Info, TriangleAlert, X } from 'lucide-react';
import { toasts, useToasts } from '../lib/toasts';

export function Toasts() {
  const list = useToasts();

  return (
    <div className="toasts" role="status" aria-live="polite">
      {list.map((t) => {
        const run = t.action?.run;
        return (
          <div key={t.id} className={`toast ${t.kind}`}>
            {t.kind === 'error' ? <TriangleAlert size={14} /> : t.kind === 'ok' ? <Check size={14} /> : <Info size={14} />}
            <span className="toast-text">{t.message}</span>
            {t.action && run && (
              <button
                type="button"
                className="toast-action"
                onClick={() => {
                  toasts.dismiss(t.id);
                  run();
                }}
              >
                {t.action.label}
              </button>
            )}
            <button type="button" className="toast-close" onClick={() => toasts.dismiss(t.id)} aria-label="Dismiss">
              <X size={12} />
            </button>
          </div>
        );
      })}
    </div>
  );
}
