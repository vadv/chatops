// The chat's one settings sheet (§3): the agent it runs on, what it may do, where it lives on
// disk, and how to delete it. Everything else about a chat — its threads, containers, shells,
// schedule, files, secrets — is in the rail, because those are things the operator watches while
// talking, not things they configure.
//
// It is a route (`/c/:id/settings`) so a link and Back work, and it is the only page a chat has.

import { HardDrive, Settings2, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { deleteChat } from '../lib/actions';
import { copyText } from '../lib/clipboard';
import { api, messageOf } from '../lib/api';
import { navigate } from '../lib/router';
import { threadsOf, useStoreState } from '../lib/store';
import { toast } from '../lib/toasts';
import type { ChatDetail } from '../lib/types';
import { Button, EditorLauncher, Modal, PolicyPanel, policyOf } from './ui';

export function ChatSettings({ id }: { id: string }) {
  const state = useStoreState();
  const chat = state.chats.find((c) => c.id === id);
  const threads = threadsOf(state, id);
  const [detail, setDetail] = useState<ChatDetail | null>(null);
  const [description, setDescription] = useState('');
  const close = () => navigate('/');

  useEffect(() => {
    api
      .chat(id)
      .then(setDetail)
      .catch((err) => toast(messageOf(err), 'error'));
  }, [id]);

  // The addition is saved as it is typed, and only when it actually changed: a chat's own text
  // should not be rewritten by opening the sheet.
  useEffect(() => {
    if (detail === null || description === detail.description) return;
    const save = setTimeout(
      () =>
        api.patchChat(id, { description }).then(
          () => setDetail({ ...detail, description }),
          (err) => toast(messageOf(err), 'error'),
        ),
      500,
    );
    return () => clearTimeout(save);
  }, [description, detail, id]);

  useEffect(() => {
    if (detail) setDescription(detail.description ?? '');
  }, [detail]);

  if (!chat) return null;
  const report = (err: unknown) => toast(messageOf(err), 'error');

  return (
    <Modal
      open
      onClose={close}
      title={
        <>
          <Settings2 size={15} /> {chat.title || 'This chat'}
        </>
      }
      variant="wide"
    >
      <div className="settings-sheet">
        <section>
          <h2>Agent</h2>
          <label className="field">
            <span className="field-label">
              System prompt
              <span className="field-hint">From the library: the base every thread of this chat starts from.</span>
            </span>
            <select className="input" value={chat.prompt} onChange={(e) => api.patchChat(id, { prompt: e.target.value }).catch(report)}>
              {state.prompts.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.title}
                </option>
              ))}
            </select>
          </label>
          <div className="field">
            <div className="field-label-row">
              <span className="field-label">Addition to the prompt</span>
              <EditorLauncher value={description} onApply={setDescription} title="Addition to the prompt" path={chat.title} />
            </div>
            <span className="field-hint">Goes to the model right after the library prompt, in every thread. Empty — nothing is added.</span>
            <textarea
              aria-label="Addition to the prompt"
              className="input"
              rows={5}
              placeholder="What this chat is for, what to watch for, house rules…"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          </div>
        </section>

        <section>
          <h2>Mode and tools</h2>
          <PolicyPanel policy={policyOf(chat)} onChange={(next) => api.patchChat(id, next).catch(report)} />
        </section>

        <section>
          <h2>
            <HardDrive size={14} /> On disk
          </h2>
          <p className="panel-note">Relative to the service&apos;s data directory. Plain files: read them, grep them, put them in git.</p>
          <ul className="plain-list paths">
            <PathRow path={`chats/${id}/chat.md`} />
            <PathRow path={`chats/${id}/workspace/`} />
            <PathRow path={`chats/${id}/workspace/memory/`} />
            {threads.slice(0, 4).map((t) => (
              <PathRow key={t.id} path={`chats/${id}/threads/${t.id}/thread.md`} />
            ))}
            {threads.length > 4 && <li className="path-more">… and {threads.length - 4} more threads</li>}
          </ul>
        </section>

        <section className="danger">
          <h2>
            <Trash2 size={14} /> Danger zone
          </h2>
          <p className="panel-note">Deleting the chat takes its threads, workspace and containers with it. There is no undo.</p>
          <Button size="s" variant="danger" icon={<Trash2 size={14} />} onClick={() => void deleteChat(chat)}>
            Delete this chat
          </Button>
        </section>
      </div>
    </Modal>
  );
}

/** A path on the service's disk, one click from the clipboard. */
function PathRow({ path }: { path: string }) {
  return (
    <li>
      <button
        type="button"
        className="path-row"
        data-tip="Copy"
        onClick={() =>
          void copyText(path).then(
            () => toast('Path copied', 'ok'),
            () => toast('Could not copy', 'error'),
          )
        }
      >
        <code className="ellipsis">{path}</code>
      </button>
    </li>
  );
}
