// The chat's one settings sheet (§3): the agent it runs on, what it may do, where it lives on
// disk, and how to delete it. The chat's own tools — files, secrets, schedule — open from here
// and from the thread's topbar; the rail stays the place the operator watches them while
// talking, not configures.
//
// It is a route (`/c/:id/settings`) so a link and Back work, and it is the only page a chat has.

import { HardDrive, Settings2, Trash2 } from 'lucide-react';
import { useEffect, useEffectEvent, useRef, useState } from 'react';
import { deleteChat } from '../lib/actions';
import { copyText } from '../lib/clipboard';
import { api, messageOf } from '../lib/api';
import { isLocalPath, navigate } from '../lib/router';
import { threadsOf, useStoreState } from '../lib/store';
import { toast } from '../lib/toasts';
import type { ChatDetail } from '../lib/types';
import { ChatActions } from './ChatActions';
import { Button, EditorLauncher, Modal, PolicyPanel, policyOf } from './ui';

export function ChatSettings({ id }: { id: string }) {
  const state = useStoreState();
  const chat = state.chats.find((c) => c.id === id);
  const threads = threadsOf(state, id);
  const [detail, setDetail] = useState<ChatDetail | null>(null);
  const [description, setDescription] = useState('');
  // The addition is saved as it is typed, and only when it actually changed: a chat's own text
  // should not be rewritten by opening the sheet. The draft and the last saved text live in
  // refs, because an answer that lands after the typing has moved on must never write the
  // draft back over it. Saves are serialized — one in flight at a time — and the newest draft
  // wins; a save that fails is reported once, and the next keystroke or a close tries again.
  const draft = useRef('');
  const saved = useRef<string | null>(null); // null until the chat has loaded
  const flight = useRef<Promise<unknown> | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const closing = useRef(false);
  const mounted = useRef(true);

  function send(): Promise<boolean> {
    const next = draft.current;
    if (saved.current === null || next === saved.current) return Promise.resolve(true);
    const sending = api
      .patchChat(id, { description: next })
      .then(
        () => {
          saved.current = next;
          // The draft moved on while this was in flight: the debounce gives it another pass.
          if (draft.current !== next) arm();
          return true;
        },
        (err: unknown) => {
          toast(messageOf(err), 'error');
          return false; // no retry of its own
        },
      )
      .finally(() => {
        flight.current = null;
      });
    flight.current = sending;
    return sending;
  }

  function arm() {
    if (!mounted.current) return;
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      timer.current = null;
      // A save still in flight is not double-booked: its answer lands, sees the draft has
      // moved on and arms the next pass. Two saves at once would let the older answer land last.
      if (flight.current === null) void send();
    }, 500);
  }

  function edit(value: string) {
    draft.current = value;
    setDescription(value);
    arm();
  }

  // What is still ahead of the server, sent: serialized behind a save in flight, and resolving
  // true once the server holds the latest draft — or there was nothing to send.
  function settle(): Promise<boolean> {
    if (timer.current !== null) {
      clearTimeout(timer.current);
      timer.current = null;
    }
    const attempt = (): Promise<boolean> => {
      // A save in flight may still move what the server holds — wait for it, then compare.
      if (flight.current !== null) return flight.current.then(attempt);
      if (saved.current === null || draft.current === saved.current) return Promise.resolve(true);
      return send();
    };
    return attempt();
  }

  // Closing returns to where the sheet was opened from, after what is still ahead of the server
  // is sent: a failed save keeps the sheet open with the draft intact. The router pushed the
  // settings entry with its origin in the entry's state: step back over it, so the origin
  // returns and the next Back leaves for good. A direct or legacy entry remembers no usable
  // origin — home replaces the entry, so Back does not meet the sheet again.
  function close() {
    if (closing.current) return;
    closing.current = true;
    void settle().then((ok) => {
      if (!ok) {
        closing.current = false;
        return;
      }
      // Back may have taken the sheet away while the save was in flight: the way out already
      // happened, and navigating again would leave the page the user moved to.
      if (!mounted.current) return;
      const from = (history.state as { from?: unknown } | null)?.from;
      if (isLocalPath(from)) history.back();
      else navigate('/', true); // replace: Back must not meet the sheet again
    });
  }

  useEffect(() => {
    let alive = true;
    api
      .chat(id)
      .then((loaded) => {
        if (!alive) return;
        setDetail(loaded);
        // The addition is read once, here: nothing later writes the draft back over typing.
        saved.current = loaded.description ?? '';
        draft.current = saved.current;
        setDescription(saved.current);
      })
      .catch((err) => {
        if (alive) toast(messageOf(err), 'error');
      });
    return () => {
      alive = false;
    };
  }, [id]);

  const flushOnUnmount = useEffectEvent(() => {
    void settle();
  });

  // The sheet can also go away without a closing click — browser Back, or a route change: what
  // is still ahead is sent then, through the same serialized routine a close uses.
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      flushOnUnmount();
    };
  }, [id]);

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
        <ChatActions chat={chat} />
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
              <span className="field-label">Chat description</span>
              {detail !== null && <EditorLauncher value={description} onApply={edit} title="Chat description" path={chat.title} />}
            </div>
            <span className="field-hint">Goes to the model right after the library prompt, in every thread. Empty — nothing is added.</span>
            <textarea
              aria-label="Chat description"
              className="input"
              rows={5}
              disabled={detail === null}
              placeholder="What this chat is for, what to watch for, house rules…"
              value={description}
              onChange={(e) => edit(e.target.value)}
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
