// Secrets for the operator: names and descriptions, and — on request — the values.
// Create, change, look, remove; or have the service make one. Two scopes share the
// panel: a chat's own, and the service's shared ones (Administration → Secrets) — the
// keys of the providers it calls for the agent, which every chat meets as its own.

import { Copy, Eye, EyeOff, KeyRound, Pencil, Plus, RefreshCw, Trash2, Wand2, X } from 'lucide-react';
import { copyText } from '../../lib/clipboard';
import { useEffect, useState, type FormEvent } from 'react';
import { navigate } from '../../lib/router';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { cx } from '../../lib/cx';
import { relTime } from '../../lib/format';
import { useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import type { SecretKind, SecretMeta, SecretsStatus } from '../../lib/types';
import { Button, IconButton, Spinner, useNow } from '../ui';

const KINDS: Array<[SecretKind, string]> = [
  ['password', 'password'],
  ['token', 'token'],
  ['hex', 'hex'],
  ['ssh-ed25519', 'ssh key'],
];

interface Form {
  /** An existing secret being changed, by name; null for a new one. */
  name: string | null;
  /** The name being typed for a new one. */
  nameField: string;
  description: string;
  value: string;
  kind: SecretKind;
}

const newForm = (): Form => ({ name: null, nameField: '', description: '', value: '', kind: 'password' });

export function SecretsPanel({
  chat,
  compact,
  scope = 'chat',
}: {
  chat?: string;
  compact?: boolean;
  /** `shared`: the service's own secrets instead of the chat's. */
  scope?: 'chat' | 'shared';
}) {
  const state = useStoreState();
  const now = useNow(60_000, true);
  const version = (state.secretsVersion[chat ?? ''] ?? 0) + state.sharedSecretsVersion;
  const shared = scope === 'shared';
  // The same operations, in the scope asked for.
  const ops = shared
    ? {
        list: () => api.sharedSecrets(),
        create: (body: { name: string; description?: string; value: string }) => api.createSharedSecret(body),
        update: (name: string, body: { description?: string; value?: string }) => api.updateSharedSecret(name, body),
        reveal: (name: string) => api.revealSharedSecret(name),
        remove: (name: string) => api.deleteSharedSecret(name),
        generate: (body: { name: string; kind: SecretKind; description?: string }) => api.generateSharedSecret(body),
      }
    : {
        list: () => api.secrets(chat ?? ''),
        create: (body: { name: string; description?: string; value: string }) => api.createSecret(chat ?? '', body),
        update: (name: string, body: { description?: string; value?: string }) => api.updateSecret(chat ?? '', name, body),
        reveal: (name: string) => api.revealSecret(chat ?? '', name),
        remove: (name: string) => api.deleteSecret(chat ?? '', name),
        generate: (body: { name: string; kind: SecretKind; description?: string }) => api.generateSecret(chat ?? '', body),
      };
  const [list, setList] = useState<SecretMeta[] | null>(null);
  /** The service's shared secrets, as a chat's panel lists them beside the chat's own. */
  const [also, setAlso] = useState<SecretMeta[]>([]);
  const [key, setKey] = useState<SecretsStatus | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  const [busy, setBusy] = useState(false);
  const [shown, setShown] = useState<Record<string, string | null>>({});
  const [peeked, setPeeked] = useState<Record<string, boolean>>({});

  const report = (err: unknown) => toast(messageOf(err), 'error');

  useEffect(() => {
    const timer = setTimeout(
      () => {
        ops.list().then((r) => {
          setList(r.secrets);
          setKey(r.key);
          if (!shared) setAlso((r as { shared?: SecretMeta[] | null }).shared ?? []);
        }, report);
      },
      version ? 200 : 0,
    );
    return () => clearTimeout(timer);
    // `ops` follows `chat` and `scope`; `version` is what brings the refresh.
    // oxlint-disable-next-line react-hooks/exhaustive-deps
  }, [chat, scope, version]);

  async function peek(secret: SecretMeta) {
    if (peeked[secret.name]) {
      setPeeked({ ...peeked, [secret.name]: false });
      return;
    }
    try {
      const r = await ops.reveal(secret.name);
      setShown({ ...shown, [secret.name]: r.value ?? r.value_base64 });
      setPeeked({ ...peeked, [secret.name]: true });
    } catch (err) {
      report(err);
    }
  }

  async function peekShared(secret: SecretMeta) {
    if (peeked[secret.name]) {
      setPeeked({ ...peeked, [secret.name]: false });
      return;
    }
    try {
      const r = await api.revealSharedSecret(secret.name);
      setShown({ ...shown, [secret.name]: r.value ?? r.value_base64 });
      setPeeked({ ...peeked, [secret.name]: true });
    } catch (err) {
      report(err);
    }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (!form) return;
    const name = (form.name ?? form.nameField).trim();
    setBusy(true);
    try {
      if (form.name) {
        await ops.update(form.name, form.value ? { description: form.description, value: form.value } : { description: form.description });
        toast(`Saved ${form.name}`, 'ok');
      } else if (!form.value) {
        // No value typed: the service makes one of the chosen kind.
        const r = await ops.generate({ name, kind: form.kind, description: form.description });
        toast(`Made a ${r.kind} named “${name}”${r.public ? ' — public key copied' : ''}`, 'ok');
        if (r.public) void copyText(r.public).catch(() => {});
      } else {
        await ops.create({ name, description: form.description, value: form.value });
        toast(`Saved ${name}`, 'ok');
      }
      setForm(null);
    } catch (err) {
      report(err);
    } finally {
      setBusy(false);
    }
  }

  async function remove(name: string) {
    const what = shared
      ? `Delete the shared secret “${name}”? Every chat loses it; containers that hold it keep their copy until restarted.`
      : `Delete secret “${name}”? Containers that hold it keep their copy until restarted.`;
    if (!(await confirm(what, 'Delete'))) return;
    try {
      await ops.remove(name);
    } catch (err) {
      report(err);
    }
  }

  const off = key && !key.ok;
  const secrets = list ?? [];
  const title = shared ? 'Shared secrets' : 'Secrets';

  return (
    <section className={cx('panel secrets', compact && 'compact')}>
      <div className="panel-head">
        <h2>
          <KeyRound size={14} /> {title}{' '}
          <span className="panel-count num" data-tip={shared ? 'Secrets of the service, shared by every chat' : 'Secrets of this chat'}>
            {list ? secrets.length : '…'}
          </span>
        </h2>
        <div className="row-actions">
          <IconButton
            label="Refresh"
            icon={<RefreshCw size={14} />}
            onClick={() => void ops.list().then((r) => setList(r.secrets), report)}
          />
          <Button size="s" variant="primary" icon={<Plus size={14} />} disabled={!!off} onClick={() => setForm(newForm())}>
            New secret
          </Button>
        </div>
      </div>
      {off && (
        <div className="notice warn" role="status">
          <strong>Secrets are off in this service</strong>
          <p>{key?.error}</p>
          <p className="muted">The agent&apos;s containers then get no secrets, and its secret tools answer with this message.</p>
        </div>
      )}
      {key?.ok && (
        <p className="panel-note secrets-key">
          Encrypted at rest with age; the public half is <code className="mono">{key.public}</code>
          <IconButton
            size="s"
            label="Copy public key"
            icon={<Copy size={12} />}
            onClick={() =>
              void copyText(key.public ?? '').then(
                () => toast('Public key copied', 'ok'),
                () => toast('Could not copy', 'error'),
              )
            }
          />
        </p>
      )}
      {shared && (
        <p className="panel-note">
          The service&apos;s own: the keys of the providers it calls for the agent — <code className="mono">DEEPSEEK_API_KEY</code> for the
          web and for eyes. Every chat meets them as its own; a chat cannot replace one.
        </p>
      )}
      {list && secrets.length === 0 && !off && (
        <p className="panel-note">
          {shared
            ? 'Empty. Add the provider keys here; without DEEPSEEK_API_KEY the web tools answer that they are not set up.'
            : 'Empty. The agent adds what it needs with secret_put and secret_generate; you can add one here.'}
        </p>
      )}
      {secrets.length > 0 && (
        <ul className="plain-list secret-list">
          {secrets.map((s) => (
            <li key={s.name} className="secret">
              <div className="secret-row">
                <span className="secret-name mono">{s.name}</span>
                <span className="secret-desc ellipsis" data-tip={s.description}>
                  {s.description || <em>no description</em>}
                </span>
                <span className="secret-when num" data-tip={s.updated}>
                  {relTime(s.updated, now)}
                </span>
                <span className="secret-actions">
                  <IconButton
                    size="s"
                    label={peeked[s.name] ? 'Hide' : 'Show the value'}
                    active={peeked[s.name]}
                    icon={peeked[s.name] ? <EyeOff size={13} /> : <Eye size={13} />}
                    onClick={() => void peek(s)}
                  />
                  <IconButton
                    size="s"
                    label="Edit"
                    icon={<Pencil size={13} />}
                    onClick={() => setForm({ ...newForm(), name: s.name, nameField: s.name, description: s.description })}
                  />
                  <IconButton size="s" danger label="Delete" icon={<Trash2 size={13} />} onClick={() => void remove(s.name)} />
                </span>
              </div>
              {peeked[s.name] && <pre className="secret-value mono">{shown[s.name] ?? '…'}</pre>}
            </li>
          ))}
        </ul>
      )}

      {!shared && also.length > 0 && (
        <>
          <h3 className="secrets-sub">
            Shared with every chat
            <button type="button" className="text-btn" onClick={() => navigate('/admin/secrets')}>
              Change in Administration
            </button>
          </h3>
          <ul className="plain-list secret-list">
            {also.map((s) => (
              <li key={s.name} className="secret shared">
                <div className="secret-row">
                  <span className="secret-name mono">{s.name}</span>
                  <span className="secret-desc ellipsis" data-tip={s.description}>
                    {s.description || <em>no description</em>}
                  </span>
                  <span className="secret-when num" data-tip={s.updated}>
                    {relTime(s.updated, now)}
                  </span>
                  <span className="secret-actions">
                    <IconButton
                      size="s"
                      label={peeked[s.name] ? 'Hide' : 'Show the value'}
                      active={peeked[s.name]}
                      icon={peeked[s.name] ? <EyeOff size={13} /> : <Eye size={13} />}
                      onClick={() => void peekShared(s)}
                    />
                  </span>
                </div>
                {peeked[s.name] && <pre className="secret-value mono">{shown[s.name] ?? '…'}</pre>}
              </li>
            ))}
          </ul>
        </>
      )}

      {form && (
        <form className="secret-form" onSubmit={submit}>
          <h3 className="mono">{form.name ? `Change ${form.name}` : 'New secret'}</h3>
          <div className="secret-grid">
            <label className="field">
              <span className="field-label">Name</span>
              <input
                className="input code"
                autoFocus
                disabled={!!form.name}
                value={form.nameField}
                placeholder="pg_password"
                onChange={(e) => setForm({ ...form, nameField: e.target.value })}
              />
            </label>
            <label className="field">
              <span className="field-label">What it is for</span>
              <input
                className="input"
                value={form.description}
                placeholder="postgres admin password"
                onChange={(e) => setForm({ ...form, description: e.target.value })}
              />
            </label>
          </div>
          <label className="field">
            <span className="field-label">{form.name ? 'New value — empty keeps the old one' : 'Value'}</span>
            <textarea className="input code" rows={3} value={form.value} onChange={(e) => setForm({ ...form, value: e.target.value })} />
          </label>
          {!form.name && (
            <div className="field">
              <span className="field-label">…or have the service make one</span>
              <div className="secret-kinds">
                {KINDS.map(([kind, label]) => (
                  <button
                    key={kind}
                    type="button"
                    className={cx('chip', 'mono', form.value === '' && form.kind === kind && 'active')}
                    onClick={() => setForm({ ...form, kind, value: '' })}
                  >
                    <Wand2 size={11} /> {label}
                  </button>
                ))}
              </div>
            </div>
          )}
          <div className="inj-actions">
            <Button size="s" variant="ghost" icon={<X size={13} />} onClick={() => setForm(null)}>
              Cancel
            </Button>
            <Button
              size="s"
              type="submit"
              variant="primary"
              disabled={busy || (!form.name && !form.nameField.trim())}
              icon={busy ? <Spinner size={12} /> : undefined}
            >
              {form.name ? 'Save' : form.value ? 'Save secret' : 'Generate'}
            </Button>
          </div>
        </form>
      )}
    </section>
  );
}
