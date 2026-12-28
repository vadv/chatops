// Model providers: the servers that answer, and which one a new thread starts on.
//
// A key goes in and never comes out. The form never pretends to hold one: it shows the hint the
// service offers, and an edit that leaves the field empty keeps what is saved.

import { ChevronDown, ChevronUp, Copy, Plus, RefreshCw, Save, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { cx } from '../../lib/cx';
import { providerHealth } from '../../lib/signals';
import { store, useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import type { Provider, ProviderConfig, ProviderRow } from '../../lib/types';
import { Button, Field, IconButton, Spinner } from '../ui';

/** One card of the form. `key` is what the operator typed, `dropKey` is them saying "remove the
 *  saved one", and `keyHint` is what is saved — which the form may show and cannot read. */
interface Card {
  /** Only to keep a row's DOM identity while rows are removed from the middle. */
  id: string;
  name: string;
  base_url: string;
  model: string;
  context_window: number;
  max_output_tokens: number;
  temperature: number;
  /** The extra request fields, kept as the text the operator edits: no invented schema. */
  extra_body: string;
  images: boolean;
  volatile_tail: boolean;
  mock: boolean;
  key: string;
  dropKey: boolean;
  /** Set only on a fresh clone: the name of the row it was copied from. */
  inheritFrom?: string;
  /** The name this row was last saved under: a key belongs to the row, and only its name says which. */
  previousName?: string;
  keyHint: string | null;
  /** The last test of this row: models to pick from, or the server's own reason. */
  models: string[] | null;
  error: string | null;
  testing: boolean;
}

const uid = () => Math.random().toString(36).slice(2, 9);

const toCard = (p: Provider): Card => ({
  id: uid(),
  name: p.name,
  base_url: p.base_url,
  model: p.model,
  context_window: p.context_window,
  max_output_tokens: p.max_output_tokens,
  temperature: p.temperature,
  extra_body: JSON.stringify(p.extra_body ?? {}),
  images: p.images,
  volatile_tail: p.volatile_tail ?? true,
  mock: p.mock,
  key: '',
  dropKey: false,
  keyHint: p.key_hint,
  previousName: p.name || undefined,
  models: null,
  error: null,
  testing: false,
});

const blank = (): Card => ({
  id: uid(),
  name: '',
  base_url: 'https://',
  model: '',
  context_window: 8192,
  max_output_tokens: 2048,
  temperature: 1,
  extra_body: '{}',
  images: false,
  volatile_tail: true,
  mock: false,
  key: '',
  dropKey: false,
  keyHint: null,
  models: null,
  error: null,
  testing: false,
});

/** A name the list does not already use: a clone that arrived a duplicate would only be refused
 *  when it was saved, which is the worst moment to learn it. */
export function copyName(name: string, taken: string[]): string {
  const base = (name.trim() || 'provider').replace(/ copy( \d+)?$/, '');
  const held = new Set(taken.map((n) => n.trim()));
  for (let i = 1; i <= taken.length + 1; i++) {
    const candidate = i === 1 ? `${base} copy` : `${base} copy ${i}`;
    if (!held.has(candidate)) return candidate;
  }
  return `${base} copy ${taken.length + 1}`;
}

/** A copy of a row, with a name of its own. The key follows the source's current state, not
 *  the last saved one: a typed key is carried over, a pending removal stays a removal, and an
 *  unsaved clone keeps inheriting from the same stored row its source inherited from. Only a
 *  saved row names itself, by the name it was saved under — a fresh row's unsaved name says
 *  nothing to the service and must not become an inheritance claim. */
export const cloneCard = (c: Card, taken: string[]): Card => {
  const typed = c.key.trim();
  const inheritFrom = c.dropKey || typed ? undefined : (c.inheritFrom ?? c.previousName);
  return {
    ...c,
    id: uid(),
    name: copyName(c.name, taken),
    key: typed,
    dropKey: c.dropKey && !typed,
    keyHint: null,
    inheritFrom,
    previousName: undefined,
    models: null,
    error: null,
    testing: false,
  };
};

/** The extra request fields, or the reason the card cannot be sent. */
function bodyOf(text: string): { value: Record<string, unknown>; error: string | null } {
  try {
    const parsed = JSON.parse(text.trim() || '{}') as unknown;
    if (parsed === null || typeof parsed !== 'object' || Array.isArray(parsed)) {
      return { value: {}, error: 'must be a JSON object, like {"top_k": 20}' };
    }
    return { value: parsed as Record<string, unknown>, error: null };
  } catch {
    return { value: {}, error: 'is not valid JSON' };
  }
}

/** A card as the service wants it. A card that names no key sends none, which is how a stored
 *  one survives an edit; `key: ''` is the single case that means remove it. */
export function toRow(c: Card): ProviderRow {
  const row: ProviderRow = {
    name: c.name.trim(),
    base_url: c.base_url.trim(),
    model: c.model.trim(),
    context_window: c.context_window,
    max_output_tokens: c.max_output_tokens,
    temperature: c.temperature,
    extra_body: bodyOf(c.extra_body).value,
    images: c.images,
    volatile_tail: c.volatile_tail,
    mock: c.mock,
  };
  if (c.key.trim()) row.key = c.key.trim();
  else if (c.dropKey) row.key = '';
  // A pending key operation settles the key; the identity fields are only consulted without one.
  else if (c.inheritFrom) row.inherit_from = c.inheritFrom;
  else if (c.previousName) row.previous_name = c.previousName;
  return row;
}

/** The stored row whose key a card would inherit, or none. The service refuses a key moved to
 *  another host, so the hint may only promise one while name and URL both still match. */
export function inheritedKeyFrom(
  c: Pick<Card, 'keyHint' | 'key' | 'inheritFrom' | 'base_url'>,
  saved: ProviderConfig | null,
): Provider | undefined {
  if (c.keyHint || c.key.trim() || !c.inheritFrom || !saved) return undefined;
  return saved.providers.find((p) => p.name === c.inheritFrom && p.base_url === c.base_url.trim().replace(/\/+$/, '') && p.key_hint);
}

/** What a save would send. Test results are left out on purpose: asking a server a question is
 *  not an edit, and it must not make the form claim to hold unsaved work. */
const signature = (cards: Card[], def: string | null) =>
  JSON.stringify([
    def,
    cards.map((c) => [
      c.name.trim(),
      c.base_url.trim(),
      c.model.trim(),
      c.context_window,
      c.max_output_tokens,
      c.temperature,
      JSON.stringify(bodyOf(c.extra_body).value),
      c.images,
      c.volatile_tail,
      c.mock,
      c.key.trim(),
      c.dropKey,
      c.inheritFrom ?? null,
      c.previousName ?? null,
    ]),
  ]);

export function Model() {
  const state = useStoreState();
  // The form and what the service agreed to, both as the same shape, so "unsaved" is one
  // comparison and a test result can never make it true.
  const [form, setForm] = useState<{ cards: Card[]; default: string | null }>({
    cards: [],
    default: null,
  });
  // A pristine form has a signature too, so the first load counts as untouched and follows
  // the service instead of being refused as an edit in progress.
  const [applied, setApplied] = useState(() => signature([], null));
  const [saving, setSaving] = useState(false);
  // §9.3: a provider is a row until it is opened. Editing all of them at once put four fields per
  // server on one screen and made the list of servers unreadable.
  const [opened, setOpened] = useState<string[]>([]);

  const cards = form.cards;
  const defaultName = form.default;
  const dirty = signature(cards, defaultName) !== applied;

  const saved = state.providers;
  useEffect(() => {
    if (!saved) return;
    const next = { cards: saved.providers.map(toCard), default: saved.default };
    const sig = signature(next.cards, next.default);
    if (sig === applied) return;
    setApplied(sig);
    // Only an untouched form follows the service. Someone mid-edit is never trampled by an
    // event that arrived while they were typing.
    setForm((f) => (signature(f.cards, f.default) === applied ? next : f));
  }, [saved, applied]);

  const patch = (id: string, changes: Partial<Card>) =>
    setForm((f) => ({ ...f, cards: f.cards.map((c) => (c.id === id ? { ...c, ...changes } : c)) }));

  /** A copy lands under its original rather than at the end of the list: the two belong together. */
  const clone = (id: string) =>
    setForm((f) => {
      const at = f.cards.findIndex((x) => x.id === id);
      if (at < 0) return f;
      const next = [...f.cards];
      next.splice(
        at + 1,
        0,
        cloneCard(
          f.cards[at],
          f.cards.map((x) => x.name),
        ),
      );
      return { ...f, cards: next };
    });

  async function test(c: Card) {
    const body = bodyOf(c.extra_body);
    if (body.error) {
      toast(`The extra fields of ${c.name || 'this provider'} ${body.error}`, 'error');
      return;
    }
    patch(c.id, { testing: true, error: null, models: null });
    try {
      const r = await api.testProvider(toRow(c));
      patch(c.id, { testing: false, models: r.models, error: r.error });
    } catch (err) {
      patch(c.id, { testing: false, error: messageOf(err) });
    }
  }

  async function save() {
    // A row without a name is refused by the service, which can only name a row that has one.
    // Say which row it is and put the caret in it, rather than pointing at a word on screen.
    const unnamed = cards.findIndex((c) => !c.name.trim());
    if (unnamed >= 0) {
      const field = document.querySelectorAll<HTMLInputElement>('.provider-name')[unnamed];
      field?.scrollIntoView({ block: 'center' });
      field?.focus();
      toast(`Provider ${unnamed + 1} has no name.`, 'error');
      return;
    }
    for (const c of cards) {
      const body = bodyOf(c.extra_body);
      if (body.error) {
        toast(`The extra fields of ${c.name || 'a provider'} ${body.error}`, 'error');
        return;
      }
    }
    setSaving(true);
    try {
      const r = await api.saveProviders({
        default: defaultName && cards.some((c) => c.name.trim() === defaultName) ? defaultName : null,
        providers: cards.map(toRow),
      });
      // The service's answer is the form now: it is the only place a key still exists, so what
      // comes back is the truth about what each row holds.
      const next = { cards: r.providers.map(toCard), default: r.default };
      setForm(next);
      setApplied(signature(next.cards, next.default));
      await store.load();
      toast('Providers saved', 'ok');
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function remove(c: Card) {
    const name = c.name.trim();
    const isDefault = name !== '' && name === defaultName;
    const question = isDefault
      ? `Remove ${name}? It is the default, so new threads would have no server.`
      : `Remove ${name || 'this provider'}? Threads naming it stop until you choose another.`;
    if (!(await confirm(question, 'Remove'))) return;
    setForm((f) => ({
      cards: f.cards.filter((x) => x.id !== c.id),
      default: isDefault ? null : f.default,
    }));
  }

  return (
    <section className="panel">
      <div className="panel-head">
        <h2>Model providers</h2>
        <span className="panel-count">{cards.length}</span>
      </div>
      <p className="panel-note">
        One server, one model. A thread picks its own above the composer; the default answers threads that pick none. Stored encrypted
        beside the threads. A key is never shown again: leave the field empty to keep it, type to replace it, clear it to remove it.
      </p>

      {cards.length === 0 && <p className="inline-error">No providers yet — a thread has nothing to ask without one.</p>}

      <ul className="plain-list provider-rows">
        {cards.map((c) => {
          const isDefault = c.name.trim() !== '' && c.name.trim() === defaultName;
          const open = opened.includes(c.id);
          const health = providerHealth(Object.values(state.threads), c.name.trim());
          // A fresh clone needs no key typed: it inherits its source row's, by name and while
          // the URL still matches — the service refuses a key moved to another host, so the
          // hint must not promise one either. Say so, or the operator pastes the same key in.
          const keyFrom = inheritedKeyFrom(c, saved);
          return (
            <li key={c.id} className={cx('provider-row', isDefault && 'active', open && 'open')}>
              <div className="provider-sum">
                <button
                  type="button"
                  className="provider-sum-btn"
                  aria-expanded={open}
                  onClick={() => setOpened((o) => (o.includes(c.id) ? o.filter((x) => x !== c.id) : [...o, c.id]))}
                >
                  <span className="provider-star">{isDefault ? '★' : '·'}</span>
                  <span className="provider-sum-name ellipsis">{c.name || 'unnamed'}</span>
                  <span className="provider-sum-cell mono ellipsis">{c.base_url || '—'}</span>
                  <span className="provider-sum-cell provider-sum-model ellipsis">{c.model || '—'}</span>
                  <span className="provider-sum-cell num">{c.context_window ? `${Math.round(c.context_window / 1000)}k` : '—'}</span>
                  <span className="provider-sum-cell mono">{c.keyHint ? `…${c.keyHint.slice(-4)}` : c.key ? 'typed' : '—'}</span>
                  <span
                    className={cx('provider-sum-health', health?.kind ?? 'unknown')}
                    data-tip={health?.code ?? health?.kind ?? 'never asked'}
                  />
                  {open ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
                </button>
              </div>
              {open && (
                <>
                  <div className="provider-row-main">
                    <input
                      className="input provider-name"
                      value={c.name}
                      placeholder="name"
                      aria-label="Provider name"
                      spellCheck={false}
                      onChange={(e) => patch(c.id, { name: e.target.value })}
                    />
                    {isDefault && <span className="badge">default</span>}
                    {c.mock && <span className="badge">mock</span>}
                    {!isDefault && c.name.trim() !== '' && (
                      <Button size="s" variant="ghost" onClick={() => setForm((f) => ({ ...f, default: c.name.trim() }))}>
                        Make default
                      </Button>
                    )}
                    <IconButton label="Copy this provider" size="s" icon={<Copy size={13} />} onClick={() => clone(c.id)} />
                    <IconButton
                      label="Test this provider"
                      size="s"
                      icon={c.testing ? <Spinner size={13} /> : <RefreshCw size={13} />}
                      disabled={c.testing}
                      onClick={() => void test(c)}
                    />
                    <IconButton label="Remove this provider" size="s" danger icon={<Trash2 size={13} />} onClick={() => void remove(c)} />
                  </div>

                  <div className="provider-row-grid">
                    <Field label="Base URL" hint={c.mock ? 'the built-in mock reaches no server' : 'OpenAI-compatible, ending in /v1'}>
                      <input
                        className="input code"
                        value={c.base_url}
                        disabled={c.mock}
                        spellCheck={false}
                        placeholder="https://host/v1"
                        onChange={(e) => patch(c.id, { base_url: e.target.value })}
                      />
                    </Field>
                    <Field label="Model" hint={c.models && c.models.length > 0 ? `${c.models.length} offered` : undefined}>
                      <input
                        className="input code"
                        value={c.model}
                        spellCheck={false}
                        placeholder="glm-5.3"
                        onChange={(e) => patch(c.id, { model: e.target.value })}
                      />
                    </Field>
                  </div>

                  <div className="provider-row-grid thirds">
                    <Field label="Context window">
                      <input
                        className="input num"
                        type="number"
                        min={2048}
                        step={1024}
                        value={c.context_window}
                        onChange={(e) => patch(c.id, { context_window: Number(e.target.value) })}
                      />
                    </Field>
                    <Field label="Max reply tokens">
                      <input
                        className="input num"
                        type="number"
                        min={64}
                        step={256}
                        value={c.max_output_tokens}
                        onChange={(e) => patch(c.id, { max_output_tokens: Number(e.target.value) })}
                      />
                    </Field>
                    <Field label="Temperature" hint="0…2">
                      <input
                        className="input num"
                        type="number"
                        min={0}
                        max={2}
                        step={0.05}
                        value={c.temperature}
                        onChange={(e) => patch(c.id, { temperature: Number(e.target.value) })}
                      />
                    </Field>
                  </div>

                  <Field label="Extra request fields" hint='a JSON object, like {"top_p": 0.95}'>
                    <input
                      className="input code"
                      value={c.extra_body}
                      spellCheck={false}
                      onChange={(e) => patch(c.id, { extra_body: e.target.value })}
                    />
                  </Field>

                  <div className="provider-row-flags">
                    <label className="check-line tight">
                      <input type="checkbox" checked={c.images} onChange={(e) => patch(c.id, { images: e.target.checked })} />
                      This model looks at images itself
                    </label>
                    <label
                      className="check-line tight"
                      data-tip="Off for basalt: the tail and clock fold into a head frozen for the turn, so the conversation stays cached."
                    >
                      <input type="checkbox" checked={c.volatile_tail} onChange={(e) => patch(c.id, { volatile_tail: e.target.checked })} />
                      Volatile tail (prefix-cache servers)
                    </label>
                    <label className="check-line tight" data-tip="No server, no key, no network.">
                      <input type="checkbox" checked={c.mock} onChange={(e) => patch(c.id, { mock: e.target.checked })} />
                      Built-in mock model
                    </label>
                  </div>

                  <Field
                    label="API key"
                    as="div"
                    hint={c.keyHint ? `saved · ${c.keyHint}` : keyFrom ? `same key as ${keyFrom.name} — copied from it` : 'none saved'}
                  >
                    <div className="row-actions">
                      <input
                        className="input code"
                        type="password"
                        autoComplete="off"
                        spellCheck={false}
                        placeholder={c.key ? '' : c.keyHint ? 'unchanged' : 'sk-…'}
                        value={c.key}
                        onChange={(e) => patch(c.id, { key: e.target.value, dropKey: false })}
                      />
                      {c.dropKey ? (
                        <span className="badge dirty">will be removed</span>
                      ) : (
                        (c.keyHint || c.key || keyFrom) && (
                          <Button size="s" variant="ghost" onClick={() => patch(c.id, { key: '', dropKey: true })}>
                            Remove key
                          </Button>
                        )
                      )}
                    </div>
                  </Field>

                  {(c.error || c.models) && (
                    <div className="provider-test">
                      {c.error && <p className="inline-error">{c.error}</p>}
                      {c.models && c.models.length === 0 && <p className="panel-note">The server named no models.</p>}
                      {c.models && c.models.length > 0 && (
                        <>
                          <p className="panel-note">
                            {c.models.length} model{c.models.length === 1 ? '' : 's'} on this server.
                          </p>
                          <div className="chips">
                            {c.models.map((m) => (
                              <button
                                key={m}
                                type="button"
                                className={cx('chip', m === c.model && 'active')}
                                onClick={() => patch(c.id, { model: m })}
                              >
                                {m}
                              </button>
                            ))}
                          </div>
                        </>
                      )}
                    </div>
                  )}
                </>
              )}
            </li>
          );
        })}
      </ul>

      <div className="panel-foot">
        <Button variant="ghost" icon={<Plus size={14} />} onClick={() => setForm((f) => ({ ...f, cards: [...f.cards, blank()] }))}>
          Add provider
        </Button>
        <span className="panel-note">{dirty ? 'unsaved changes' : 'saved'}</span>
        <Button icon={saving ? <Spinner size={13} /> : <Save size={14} />} disabled={!dirty || saving} onClick={() => void save()}>
          Save
        </Button>
      </div>
    </section>
  );
}
