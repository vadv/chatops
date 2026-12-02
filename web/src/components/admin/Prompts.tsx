// The system prompt library. Each prompt is a Markdown file; the service appends its
// own runtime section after the text written here.

import { Copy, Plus, Save, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { askText } from '../../lib/askText';
import { words } from '../../lib/format';
import { confirm } from '../../lib/confirm';
import { useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import type { Prompt } from '../../lib/types';
import { Button, EditorLauncher, Empty, Field, IconButton, Spinner } from '../ui';

/** The server's own rule (store.rs valid_prompt_id): the id is the file's name. */
function validPromptId(value: string): string | null {
  const id = value.trim();
  if (!id) return null;
  if (id.length > 64) return 'At most 64 characters.';
  return /^[a-z0-9][a-z0-9_-]*$/.test(id) ? null : 'a-z, 0-9, - and _ only; it starts with a letter or a digit.';
}

export function Prompts() {
  const state = useStoreState();
  const [draft, setDraft] = useState<Prompt | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const report = (err: unknown) => toast(messageOf(err), 'error');

  async function open(id: string) {
    try {
      setDraft(await api.prompt(id));
      setSelected(id);
    } catch (err) {
      report(err);
    }
  }

  // The first prompt opens once the list is there — and only once: a list that changes
  // later (a prompt added, saved) must not pull the page off the one being edited.
  const opened = useRef(false);
  useEffect(() => {
    if (opened.current || !state.prompts.length) return;
    opened.current = true;
    void open(state.prompts[0].id);
  }, [state.prompts]);

  async function save() {
    if (!draft) return;
    setBusy(true);
    try {
      setDraft(await api.updatePrompt(draft.id, { title: draft.title, description: draft.description, body: draft.body }));
      toast('Prompt saved', 'ok');
    } catch (err) {
      report(err);
    } finally {
      setBusy(false);
    }
  }

  async function create() {
    const id = await askText({
      title: 'New prompt',
      label: 'Its id in the library',
      initial: 'my-prompt',
      verb: 'Create',
      validate: validPromptId,
    });
    if (!id) return;
    try {
      const created = await api.createPrompt({ id, title: id, body: '' });
      await open(created.id);
    } catch (err) {
      report(err);
    }
  }

  async function duplicate() {
    if (!draft) return;
    const id = await askText({
      title: 'Duplicate the prompt',
      label: 'Id for the copy',
      initial: `${draft.id}-copy`,
      verb: 'Duplicate',
      validate: validPromptId,
    });
    if (!id) return;
    try {
      const created = await api.createPrompt({
        id,
        title: `${draft.title} (copy)`,
        description: draft.description,
        body: draft.body,
      });
      await open(created.id);
      toast('Prompt duplicated', 'ok');
    } catch (err) {
      report(err);
    }
  }

  async function remove() {
    if (!draft) return;
    const gone = draft;
    if (!(await confirm(`Delete the prompt “${gone.title}”? Chats that use it fall back to a bare system prompt.`, 'Delete'))) return;
    try {
      await api.deletePrompt(gone.id);
      setDraft(null);
      setSelected(null);
      const next = state.prompts.find((p) => p.id !== gone.id);
      if (next) void open(next.id);
    } catch (err) {
      report(err);
    }
  }

  const inUse = draft ? state.chats.filter((c) => c.prompt === draft.id).length : 0;
  const body = draft?.body ?? '';

  return (
    <div className="admin-split">
      <aside className="admin-side">
        <Button size="s" className="wide" icon={<Plus size={14} />} onClick={() => void create()}>
          New prompt
        </Button>
        <ul className="plain-list">
          {state.prompts.map((p) => (
            <li key={p.id}>
              <button type="button" className={`pick${p.id === selected ? ' active' : ''}`} onClick={() => void open(p.id)}>
                <span className="pick-title ellipsis">{p.title || p.id}</span>
                <span className="pick-sub mono ellipsis">{p.id}</span>
              </button>
            </li>
          ))}
        </ul>
      </aside>

      {draft ? (
        <section className="panel">
          <div className="panel-head">
            <span className="badge">{draft.id}</span>
            <div className="row-actions">
              <IconButton label="Duplicate" icon={<Copy size={15} />} onClick={() => void duplicate()} />
              <IconButton label="Delete" danger icon={<Trash2 size={15} />} onClick={() => void remove()} />
              <Button
                size="s"
                variant="primary"
                disabled={busy}
                icon={busy ? <Spinner size={12} /> : <Save size={14} />}
                onClick={() => void save()}
              >
                Save
              </Button>
            </div>
          </div>

          <div className="form-grid">
            <Field label="Title">
              <input className="input" value={draft.title} onChange={(e) => setDraft({ ...draft, title: e.target.value })} />
            </Field>
            <Field label="Description">
              <input className="input" value={draft.description} onChange={(e) => setDraft({ ...draft, description: e.target.value })} />
            </Field>
          </div>

          <Field
            as="div"
            label={
              <span className="field-label-row">
                System prompt
                <EditorLauncher
                  value={body}
                  onApply={(text) => setDraft({ ...draft, body: text })}
                  title={draft.title || draft.id}
                  path={`prompts/${draft.id}.md`}
                />
              </span>
            }
            hint={`${body.length.toLocaleString()} chars · ${words(body).toLocaleString()} words · prompts/${draft.id}.md`}
          >
            <textarea
              className="input code tall"
              aria-label="System prompt"
              spellCheck={false}
              value={body}
              onChange={(e) => setDraft({ ...draft, body: e.target.value })}
            />
          </Field>

          <div className="panel-foot">
            <span className="chip static">
              used by <strong className="num">&nbsp;{inUse}</strong>&nbsp;{inUse === 1 ? 'chat' : 'chats'}
            </span>
            <span className="panel-note">
              The service appends its own runtime section after this text: the current time, how the digest and the memory folder work, and
              which tools exist.
            </span>
          </div>
        </section>
      ) : (
        <Empty icon={<Plus size={19} />} title="No prompt selected" />
      )}
    </div>
  );
}
