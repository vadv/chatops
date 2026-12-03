// The model server: where it is, its key, which model, how much context it really gives,
// and anything else the request body should carry. Test before saving.

import { Check, Eye, EyeOff, Plus, RefreshCw, Save, Trash2, TriangleAlert } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { cx } from '../../lib/cx';
import { store, useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import type { ProviderRow, Settings } from '../../lib/types';
import { Button, Field, IconButton, Spinner } from '../ui';

interface Probe {
  ok: boolean;
  mock: boolean;
  models: string[];
  latency: number | null;
  error: string | null;
}

/** A row of the form: `key` set means the user typed one; absent keeps the stored key. */
type Row = ProviderRow & { key_hint?: string | null };

/** One shared empty list: the form's pristine state is the same array the reseed compares to. */
const NO_ROWS: Row[] = [];

export function Model() {
  const state = useStoreState();
  const [draft, setDraft] = useState<Settings | null>(null);
  const [params, setParams] = useState('{}');
  const [probe, setProbe] = useState<Probe | null>(null);
  const [probing, setProbing] = useState(false);
  const [saving, setSaving] = useState(false);
  // What is about to happen to the model server's key: a new one typed, the stored one dropped.
  const [key, setKey] = useState('');
  const [dropKey, setDropKey] = useState(false);
  const [showKey, setShowKey] = useState(false);
  const [providers, setProviders] = useState<Row[]>(NO_ROWS);

  const applied = useRef<Settings | null>(null);
  const appliedRows = useRef<Row[]>(NO_ROWS);

  useEffect(() => {
    const s = state.settings;
    if (!s || applied.current === s) return;
    // A live update must never eat what the operator is typing: a pristine form —
    // one that still holds exactly what the last reseed put there — follows the
    // service, an edited one keeps the operator's work until they save.
    const clean = key === '' && !dropKey && (draft === null || draft === applied.current) && providers === appliedRows.current;
    if (!clean) return;
    const rows = (s.providers ?? []).map(({ name, url, model, key_hint, vision, context, max_tokens }) => ({
      name,
      url,
      model,
      key_hint,
      vision,
      context: context ?? undefined,
      max_tokens: max_tokens ?? undefined,
    }));
    applied.current = s;
    appliedRows.current = rows;
    setDraft(s);
    setParams(JSON.stringify(s.params, null, 2));
    setProviders(rows);
  }, [state.settings, key, dropKey, draft, providers]);

  async function test() {
    if (!draft) return;
    setProbing(true);
    try {
      // The typed key goes with the typed endpoint; without one the service decides.
      const r = await api.testEndpoint(draft.llm_url, key.trim() || undefined);
      setProbe({ ok: r.models.length > 0, mock: draft.llm_url.trim() === 'mock', models: r.models, latency: r.latency_ms, error: r.error });
    } catch (err) {
      setProbe({ ok: false, mock: false, models: [], latency: null, error: messageOf(err) });
    } finally {
      setProbing(false);
    }
  }

  async function save() {
    if (!draft) return;
    let parsed: unknown = {};
    try {
      parsed = params.trim() ? JSON.parse(params) : {};
    } catch {
      toast('Extra params must be valid JSON', 'error');
      return;
    }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
      toast('Extra params must be a JSON object', 'error');
      return;
    }
    const { llm_key_hint: _hint, providers: _saved, ...rest } = draft;
    const llm_key = key.trim() ? key.trim() : dropKey ? '' : undefined;
    setSaving(true);
    try {
      await api.saveSettings({
        ...rest,
        params: parsed as Record<string, unknown>,
        ...(llm_key === undefined ? {} : { llm_key }),
        providers: providers.map(({ key: rowKey, key_hint: _kh, ...r }) => (rowKey === undefined ? r : { ...r, key: rowKey })),
      });
      toast('Settings saved', 'ok');
      // The verdict comes right away: the probe and the badge follow the new key.
      setKey('');
      setDropKey(false);
      void test();
      await store.load();
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  // Switch to this row right away: the service moves the stored key itself.
  async function switchTo(name: string) {
    try {
      await api.saveSettings({ use_provider: name });
      toast(`Now talking to ${name}`, 'ok');
      await store.load();
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }

  // Whether the extra params take the temperature out of the request: the slider is moot then.
  const temperatureRemoved = (() => {
    try {
      return JSON.parse(params)?.temperature === null;
    } catch {
      return false;
    }
  })();

  if (!draft) return null;

  return (
    <>
      <section className="panel narrow">
        <div className="panel-head">
          <h2>Model server</h2>
          <div className="row-actions">
            <Button
              size="s"
              disabled={probing}
              icon={probing ? <Spinner size={12} /> : <RefreshCw size={13} />}
              onClick={() => void test()}
            >
              Test connection
            </Button>
            <Button
              size="s"
              variant="primary"
              disabled={saving}
              icon={saving ? <Spinner size={12} /> : <Save size={13} />}
              onClick={() => void save()}
            >
              Save
            </Button>
          </div>
        </div>

        {probe && (
          <div className={cx('probe', probe.ok ? 'ok' : 'fail', probe.mock && 'mock')} role="status">
            {probe.ok ? <Check size={14} /> : <TriangleAlert size={14} />}
            <div className="probe-text">
              {probe.ok ? (
                <>
                  <strong>{probe.mock ? 'Built-in mock provider' : 'Connected'}</strong>
                  <span className="muted">
                    {' '}
                    · {probe.models.length} {probe.models.length === 1 ? 'model' : 'models'}
                    {probe.mock ? '' : probe.latency !== null ? ` · ${probe.latency} ms` : ''}
                  </span>
                  {probe.error && <div className="probe-warn">{probe.error}</div>}
                </>
              ) : (
                <>
                  <strong>No answer</strong>
                  <div className="probe-warn">{probe.error ?? 'No models listed.'}</div>
                </>
              )}
            </div>
          </div>
        )}

        <Field label="LLM endpoint" hint="OpenAI-compatible base URL — Ollama, llama.cpp, LM Studio, mlx-lm, vLLM — or `mock`">
          <div className="row-actions">
            <input
              className="input code"
              spellCheck={false}
              value={draft.llm_url}
              placeholder="http://127.0.0.1:11434/v1"
              onChange={(e) => setDraft({ ...draft, llm_url: e.target.value })}
            />
            {draft.llm_url !== 'mock' && (
              <Button size="s" onClick={() => setDraft({ ...draft, llm_url: 'mock', model: 'mock:chat' })}>
                Use mock
              </Button>
            )}
          </div>
        </Field>

        <Field label="API key" hint="sent to the model server; kept in settings.md and never shown again">
          <div className="row-actions">
            <input
              className="input code"
              type={showKey ? 'text' : 'password'}
              aria-label="API key"
              autoComplete="new-password"
              spellCheck={false}
              value={key}
              placeholder={draft.llm_key_hint && !dropKey ? '••••••••••••' : 'no key'}
              onChange={(e) => {
                setKey(e.target.value);
                setDropKey(false);
              }}
            />
            {key && (
              <IconButton
                label={showKey ? 'Hide the key' : 'Show the key'}
                active={showKey}
                icon={showKey ? <EyeOff size={14} /> : <Eye size={14} />}
                onClick={() => setShowKey(!showKey)}
              />
            )}
            {draft.llm_key_hint &&
              !key &&
              (dropKey ? (
                <Button size="s" onClick={() => setDropKey(false)}>
                  Keep
                </Button>
              ) : (
                <Button size="s" onClick={() => setDropKey(true)}>
                  Remove
                </Button>
              ))}
          </div>
          <span className={cx('key-state', key ? 'replace' : dropKey ? 'remove' : draft.llm_key_hint && 'saved')} aria-live="polite">
            {key
              ? draft.llm_key_hint
                ? 'A new key replaces the saved one when you save.'
                : 'Saved with the settings.'
              : dropKey
                ? 'The stored key is removed when you save.'
                : draft.llm_key_hint
                  ? `Saved, ends with ${draft.llm_key_hint}`
                  : 'No key: the endpoint is open.'}
            {(key || dropKey) && (
              <button
                type="button"
                onClick={() => {
                  setKey('');
                  setDropKey(false);
                }}
              >
                Undo
              </button>
            )}
          </span>
        </Field>

        <Field label="Model">
          <input
            className="input code"
            list="known-models"
            spellCheck={false}
            value={draft.model}
            onChange={(e) => setDraft({ ...draft, model: e.target.value })}
          />
          <datalist id="known-models">
            {(probe?.models ?? state.models).map((m) => (
              <option key={m} value={m} />
            ))}
          </datalist>
          {(probe?.models ?? state.models).length > 0 && (
            <div className="chips">
              {(probe?.models ?? state.models).map((m) => (
                <button
                  key={m}
                  type="button"
                  className={cx('chip', 'mono', m === draft.model && 'active')}
                  onClick={() => setDraft({ ...draft, model: m })}
                >
                  {m}
                </button>
              ))}
            </div>
          )}
          {state.llmError && !probe && <p className="inline-error">{state.llmError}</p>}
        </Field>

        <div className="form-grid">
          <Field label="Context window" hint="tokens the server actually allocates — check its own config">
            <input
              className="input code num"
              type="number"
              min={2048}
              step={1024}
              value={draft.context}
              onChange={(e) => setDraft({ ...draft, context: Number(e.target.value) })}
            />
          </Field>
          <Field label="Max reply" hint="tokens per model call">
            <input
              className="input code num"
              type="number"
              min={64}
              step={256}
              value={draft.max_tokens}
              onChange={(e) => setDraft({ ...draft, max_tokens: Number(e.target.value) })}
            />
          </Field>
        </div>

        <label className="check-line">
          <input type="checkbox" checked={draft.vision} onChange={(e) => setDraft({ ...draft, vision: e.target.checked })} />
          <span>
            The model looks at images itself — <code>image_describe</code> goes to it instead of DeepSeek
          </span>
        </label>
        <Field
          label={temperatureRemoved ? 'Temperature' : `Temperature · ${draft.temperature.toFixed(2)}`}
          hint={temperatureRemoved ? 'not sent: removed in the extra params, so the model server’s own default applies' : undefined}
        >
          <input
            type="range"
            min={0}
            max={2}
            step={0.05}
            value={draft.temperature}
            disabled={temperatureRemoved}
            onChange={(e) => setDraft({ ...draft, temperature: Number(e.target.value) })}
          />
        </Field>

        <Field label="Extra params" hint="merged into the request body; a JSON `null` removes the field (e.g. `stream_options`)">
          <textarea className="input code" spellCheck={false} rows={5} value={params} onChange={(e) => setParams(e.target.value)} />
        </Field>
      </section>
      <section className="panel narrow">
        <div className="panel-head">
          <h2>
            Providers <span className="panel-count num">{providers.length}</span>
          </h2>
          <Button size="s" icon={<Plus size={13} />} onClick={() => setProviders([...providers, { name: '', url: '', model: '' }])}>
            Add provider
          </Button>
        </div>
        <p className="panel-note">
          Servers to switch between from the model chip in the sidebar. Keys live in settings.md only: a blank key keeps the stored one.
        </p>
        <div className="provider-rows">
          {providers.map((p, i) => {
            const active = p.url.trim().replace(/\/$/, '') === draft.llm_url && p.model.trim() === draft.model;
            const setRow = (patch: Partial<Row>) => setProviders(providers.map((r, j) => (j === i ? { ...r, ...patch } : r)));
            return (
              <div key={i} className={cx('provider-row', active && 'active')}>
                <div className="provider-row-main">
                  <input
                    className="input provider-name"
                    placeholder="name"
                    value={p.name}
                    onChange={(e) => setRow({ name: e.target.value })}
                  />
                  {active && <span className="badge">in use</span>}
                  <label className="check-line tight" data-tip="This model has eyes of its own: it looks at images itself">
                    <input type="checkbox" checked={p.vision ?? false} onChange={(e) => setRow({ vision: e.target.checked })} />
                    vision
                  </label>
                  {!active && p.name.trim() && (
                    <Button size="s" onClick={() => void switchTo(p.name.trim())}>
                      Use
                    </Button>
                  )}
                  <IconButton
                    size="s"
                    danger
                    label="Remove provider"
                    icon={<Trash2 size={13} />}
                    onClick={() => setProviders(providers.filter((_, j) => j !== i))}
                  />
                </div>
                <div className="provider-row-grid">
                  <input
                    className="input mono"
                    placeholder="https://api.example.com/v1"
                    value={p.url}
                    onChange={(e) => setRow({ url: e.target.value })}
                  />
                  <input className="input mono" placeholder="model" value={p.model} onChange={(e) => setRow({ model: e.target.value })} />
                  <input
                    className="input mono"
                    type="password"
                    autoComplete="new-password"
                    placeholder={p.key === undefined && p.key_hint ? `key ${p.key_hint}` : 'key (optional)'}
                    value={p.key ?? ''}
                    onChange={(e) => setRow({ key: e.target.value })}
                  />
                  {/* The window belongs to the server, so it travels with the preset: without
                      it a switch leaves the old number in place and the ctx chip lies. */}
                  <input
                    className="input mono"
                    type="number"
                    min={1024}
                    step={1024}
                    placeholder="context window"
                    data-tip="What this server really allocates. Applied when you switch to this provider; empty leaves the current number alone."
                    value={p.context ?? ''}
                    onChange={(e) => setRow({ context: e.target.value ? Number(e.target.value) : undefined })}
                  />
                  <input
                    className="input mono"
                    type="number"
                    min={1}
                    step={1024}
                    placeholder="reply cap"
                    data-tip="Upper bound for one reply on this server."
                    value={p.max_tokens ?? ''}
                    onChange={(e) => setRow({ max_tokens: e.target.value ? Number(e.target.value) : undefined })}
                  />
                </div>
              </div>
            );
          })}
        </div>
      </section>
    </>
  );
}
