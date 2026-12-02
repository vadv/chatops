// Access keys. Every key grants everything; these are ways in, not roles.

import { Copy, KeyRound, Plus, Trash2 } from 'lucide-react';
import { copyText } from '../../lib/clipboard';
import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { toast } from '../../lib/toasts';
import { Button, Field, IconButton } from '../ui';

interface KeyRow {
  key: string;
  source: string;
}

const mask = (key: string) => `${key.slice(0, 9)}${'•'.repeat(10)}${key.slice(-4)}`;

export function Keys() {
  const [keys, setKeys] = useState<KeyRow[]>([]);
  const [revealed, setRevealed] = useState<Record<string, boolean>>({});
  const [custom, setCustom] = useState('');
  const [fresh, setFresh] = useState<string | null>(null);

  const report = (err: unknown) => toast(messageOf(err), 'error');

  useEffect(() => {
    api.keys().then((r) => setKeys(r.keys), report);
  }, []);

  async function add() {
    try {
      const r = await api.addKey(custom.trim() || undefined);
      setFresh(r.key);
      setRevealed((s) => ({ ...s, [r.key]: true }));
      setCustom('');
      setKeys((k) => [...k, { key: r.key, source: 'file' }]);
    } catch (err) {
      report(err);
    }
  }

  async function remove(key: string) {
    if (!(await confirm('Revoke this key? Devices using it stop working immediately.', 'Revoke'))) return;
    try {
      await api.removeKey(key);
      setKeys((k) => k.filter((x) => x.key !== key));
      if (fresh === key) setFresh(null);
    } catch (err) {
      report(err);
    }
  }

  return (
    <section className="panel narrow">
      <div className="panel-head">
        <h2>Access keys</h2>
      </div>
      <p className="panel-note">
        Every key grants full access to everything. Keys that come from the environment are listed but cannot be revoked here.
      </p>

      <ul className="plain-list keys">
        {keys.map(({ key, source }) => (
          <li key={key} className="key-row">
            <KeyRound size={14} />
            <span className="mono key-value">{revealed[key] ? key : mask(key)}</span>
            <span className="badge">{source}</span>
            <Button size="s" variant="ghost" onClick={() => setRevealed((s) => ({ ...s, [key]: !s[key] }))}>
              {revealed[key] ? 'Hide' : 'Reveal'}
            </Button>
            <IconButton
              label="Copy"
              size="s"
              icon={<Copy size={13} />}
              onClick={() =>
                void copyText(key).then(
                  () => toast('Key copied', 'ok'),
                  () => toast('Could not copy', 'error'),
                )
              }
            />
            <IconButton
              label={source === 'env' ? 'Set in the environment' : 'Revoke'}
              danger
              size="s"
              icon={<Trash2 size={13} />}
              disabled={source === 'env'}
              onClick={() => void remove(key)}
            />
          </li>
        ))}
      </ul>

      <Field label="Add a key" hint="leave empty to generate one">
        <div className="row-actions">
          <input
            className="input code"
            spellCheck={false}
            placeholder="chat-…"
            value={custom}
            onChange={(e) => setCustom(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void add();
            }}
          />
          <Button icon={<Plus size={14} />} onClick={() => void add()}>
            Add key
          </Button>
        </div>
      </Field>

      {fresh && (
        <p className="fresh-key">
          Copy it now — it is shown in full only here: <code>{fresh}</code>
        </p>
      )}
    </section>
  );
}
