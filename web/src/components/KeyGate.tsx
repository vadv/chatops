// Shown when the service answers 401: the page is public, the data needs a key.

import { ApiError, key, messageOf } from '../lib/api';
import { store } from '../lib/store';
import { useState, type FormEvent } from 'react';
import { Button, Spinner } from './ui';

export function KeyGate({ onDone }: { onDone: () => void }) {
  const [value, setValue] = useState(() => key.get() ?? '');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!value.trim()) return;
    setBusy(true);
    setError(null);
    key.set(value.trim());
    try {
      await store.load();
      onDone();
    } catch (err) {
      key.set(null);
      setError(err instanceof ApiError && err.status === 401 ? 'That key is not accepted.' : messageOf(err));
      setBusy(false);
    }
  }

  return (
    <div className="gate">
      <form className="gate-card" onSubmit={submit}>
        <div className="gate-brand">
          <span className="brand-mark">◆</span>
          <span>chat</span>
        </div>
        <h1>Access key</h1>
        <p className="gate-text">The page is public, the data is not. Paste an access key — it stays in this browser.</p>
        <div className="gate-row">
          <input
            className="input code"
            type="password"
            autoComplete="off"
            autoFocus
            spellCheck={false}
            placeholder="chat-…"
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
          <Button type="submit" variant="primary" disabled={busy || !value.trim()}>
            {busy ? <Spinner size={12} /> : 'Continue'}
          </Button>
        </div>
        {error && <div className="inline-error">{error}</div>}
        <p className="gate-hint">
          Keys live in <code>data/keys</code>. The first one was printed when the service started.
        </p>
      </form>
    </div>
  );
}
