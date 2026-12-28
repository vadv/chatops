// Message input. Enter sends, Shift+Enter breaks the line, Esc stops the running turn.
// Drafts survive navigation: one per thread, for as long as the tab lives.

import { ArrowUp, CalendarClock, Expand, Paperclip, Shrink, Square, StepForward, X, Zap } from 'lucide-react';
import { useEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent, type ReactNode } from 'react';
import { api, messageOf } from '../../lib/api';
import type { Delivery } from '../../lib/types';
import { useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import { IconButton, Spinner } from '../ui';
import { useContextReport } from './ContextInfo';
import { modelState, StatusLine } from './StatusLine';
import { openNewInjection } from '../injections/Injections';

const drafts = new Map<string, string>();

const restoredDraft = new EventTarget();

function onRestore(notify: () => void) {
  restoredDraft.addEventListener('restore', notify);
  return () => restoredDraft.removeEventListener('restore', notify);
}

/** The stream can return 404 before the failed POST puts its text back. */
export function UnsentDraft({ thread }: { thread: string }) {
  const text = useSyncExternalStore(onRestore, () => drafts.get(thread));
  return text ? <textarea className="input" aria-label="Unsent draft" rows={5} value={text} readOnly /> : null;
}

/** What a message to a busy agent can ask for. */
const DELIVERY: ReadonlyArray<readonly [Delivery, string, string]> = [
  ['queue', 'Queue', 'At the next step, after the ones ahead of it'],
  ['interrupt', 'Interrupt', 'Stops the running turn'],
];

const DELIVERY_ICON: Record<Delivery, ReactNode> = {
  queue: <StepForward size={12} />,
  interrupt: <Zap size={12} />,
};

/** Lets other parts of the page (the empty-thread suggestions) put text in the composer. */
export const composerFill = new EventTarget();

/** What a fill carries: the text, plus files already sitting in the workspace. */
type Fill = { text: string; attachments: string[] };

export function putInComposer(thread: string, text: string, attachments: string[] = []) {
  composerFill.dispatchEvent(new CustomEvent<Fill>('fill', { detail: { text, attachments } }));
  drafts.set(thread, text);
}

/** A file on its way with the message: already in the chat's attachments/, waiting to be sent. */
interface Pending {
  path: string;
  name: string;
  /** A picture of it, only when it has one: a preview costs a blob per file. */
  url?: string;
}

const IMAGE = /^image\/(jpeg|png|gif|webp)$/i;

// What the server lets one body be. Duplicated on purpose: saying it before the
// upload beats making the operator watch 30 MiB crawl and then fail.
const MAX_FILE = 32 << 20;

// Enter sends on a keyboard; a touch screen has the send button, Enter makes a new line.
const COARSE = typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches;

export function Composer({
  thread,
  running,
  disabled,
  chat,
  promptId,
  provider,
  contextStamp,
  onProviderChange,
  canSchedule,
  onSent,
}: {
  thread: string;
  running: boolean;
  disabled: boolean;
  /** The chat of the thread: images go into its attachments/ before the message. */
  chat?: string;
  /** The chat's system prompt, by id. The status line names it and the chat's settings change it. */
  promptId?: string;
  /** Changes with the transcript: the context readout reads its numbers again. */
  contextStamp?: number;
  /** The named server this thread asks. Empty means nothing has been chosen yet. */
  provider?: string | null;
  onProviderChange?: (name: string) => Promise<void> | void;
  /** When true and something is typed, offer to put it on a schedule instead of sending it. */
  canSchedule?: boolean;
  onSent?: () => void;
}) {
  const state = useStoreState();
  const [text, setText] = useState(() => drafts.get(thread) ?? '');
  const [attached, setAttached] = useState<Pending[]>([]);
  const [uploading, setUploading] = useState(0);

  // The one-row box hides more than a couple of lines; the toggle appears when there is
  // something to hide, and the box grows while it stands.
  const [expanded, setExpanded] = useState(false);
  const multiline = text.split('\n').length >= 3 || text.length > 250;
  // A draft that shrank below the line no longer needs the tall box.
  useEffect(() => {
    if (!multiline) setExpanded(false);
  }, [multiline]);
  // How to deliver while the agent is busy; the default is the next step, as always.
  const [delivery, setDelivery] = useState<Delivery>('queue');
  useEffect(() => setDelivery('queue'), [thread]);
  const ref = useRef<HTMLTextAreaElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  // Images stay for the thread, like a draft, until they are sent or removed.
  useEffect(() => setAttached([]), [thread]);

  // Which server this thread asks: its own, and the only one. Seeded from the thread's record,
  // so a reload shows what is really set. An empty name means nobody chose yet — the thread
  // then refuses to run and says so; nothing here picks a server on its behalf. A change is
  // optimistic on the chip, but nothing else moves until the service confirms it: a second pick
  // cannot race the first, the send stays shut, and the context window re-reads for the
  // confirmed name. A refusal puts the chip back and keeps the draft.
  const [providerChoice, setProviderChoice] = useState<string | null>(provider || null);
  const [providerPending, setProviderPending] = useState(false);
  const [providerSettled, setProviderSettled] = useState<string | null>(provider || null);
  // While a turn runs it is locked to the server it started with, so a pick made mid-turn is for
  // the next one; remember that to say so on the chip.
  const [providerForNextTurn, setProviderForNextTurn] = useState(false);
  // The thread the chips were seeded for: the record alone cannot tell a new thread from the
  // service's answer to a pick, and only the first starts clean.
  const seeded = useRef(thread);
  useEffect(() => {
    const fresh = seeded.current !== thread;
    seeded.current = thread;
    setProviderChoice(provider || null);
    setProviderSettled(provider || null);
    setProviderPending(false);
    // The service answers a pick by making it the thread's record, and that answer lands here
    // while the running turn is still on the server it started with — the pick still belongs
    // to the next turn, so the mark stands until the turn ends. A new thread seeds from its
    // own record and starts clean.
    if (fresh) setProviderForNextTurn(false);
  }, [thread, provider]);

  // A pick made mid-turn is spent once the turn ends; the next turn simply starts on it.
  useEffect(() => {
    if (!running) setProviderForNextTurn(false);
  }, [running]);

  const providers = state.providers?.providers ?? [];
  const chosen = providers.find((p) => p.name === providerChoice);
  const report = useContextReport(thread, running, contextStamp, providerSettled);
  // The config's preselected server: the value the new-thread form starts with. It answers no
  // thread; it is named here only so the image hint has something to say when this thread's own
  // server has gone and the real one is unknown.
  const fallback = providers.find((p) => p.name === state.providers?.default);
  // Which model would look at an attached image: this thread's own server if it has eyes of
  // its own, otherwise the service's fallback. Saying "DeepSeek" when the server itself has
  // eyes would send the operator looking at the wrong bill.
  const eyes = chosen ?? fallback;
  const names = providers.map((p) => p.name);
  const model = modelState(providerChoice, names);
  const canSend = model.kind === 'ok' && !providerPending;

  useEffect(() => {
    ref.current?.focus();
  }, [thread]);

  useEffect(() => {
    const onFill = (e: Event) => {
      const { text: fill, attachments } = (e as CustomEvent<Fill>).detail;

      setText(fill);
      drafts.set(thread, fill);

      ref.current?.focus();
      // A message taken back out of the queue carries images that are already in the
      // workspace. Fetching them back is the difference between "take it back" and
      // "take the text back and quietly lose the files".
      if (chat) {
        for (const path of attachments) {
          api.workspaceFileRaw(chat, path).then(
            (blob) =>
              setAttached((all) =>
                all.some((a) => a.path === path)
                  ? all
                  : [
                      ...all,
                      {
                        path,
                        name: path.split('/').pop() ?? path,
                        url: URL.createObjectURL(blob),
                      },
                    ],
              ),
            (err) => toast(messageOf(err), 'error'),
          );
        }
      }
    };
    composerFill.addEventListener('fill', onFill);
    return () => composerFill.removeEventListener('fill', onFill);
  }, [thread, chat]);

  function change(value: string) {
    setText(value);
    drafts.set(thread, value);
  }

  /** Files into the chat's attachments/; they ride with the next message. */
  async function attach(files: ArrayLike<File>) {
    if (!chat) return;
    for (const file of Array.from(files)) {
      if (file.size > MAX_FILE) {
        toast(`${file.name}: an attachment carries at most 32 MiB`, 'error');
        continue;
      }
      setUploading((n) => n + 1);
      try {
        const r = await api.uploadWorkspaceFile(chat, file);
        // A thumbnail only where one exists: `type` is often empty for a file
        // picked from disk, so the name gets the second look.
        const picture = IMAGE.test(file.type) || /\.(jpe?g|png|gif|webp)$/i.test(file.name);
        setAttached((all) => [...all, { path: r.path, name: file.name, url: picture ? URL.createObjectURL(file) : undefined }]);
      } catch (err) {
        toast(messageOf(err), 'error');
      } finally {
        setUploading((n) => n - 1);
      }
    }
  }

  function detach(path: string) {
    setAttached((all) => {
      const gone = all.find((a) => a.path === path);
      if (gone?.url) URL.revokeObjectURL(gone.url);
      return all.filter((a) => a.path !== path);
    });
  }

  /** Point the thread at a server. The chip moves at once, but the choice only settles when the
   * service confirms it: while one is on the way a second pick is ignored, the send stays shut,
   * and a refusal puts the chip back and says why. The draft is never touched. */
  function chooseProvider(name: string) {
    if (providerPending || !onProviderChange) return;
    const previous = providerChoice;
    setProviderChoice(name);
    setProviderPending(true);
    void (async () => {
      try {
        await onProviderChange(name);
        setProviderSettled(name);
        if (running) setProviderForNextTurn(true);
      } catch {
        // The action has already reported the failure; this only puts the chip back.
        setProviderChoice(previous);
      } finally {
        setProviderPending(false);
      }
    })();
  }

  async function send() {
    // Enter reaches here straight from the keyboard: it honours every gate the Send button has.
    if (!canSend || disabled || uploading > 0) return;

    const message = text.trim();
    const paths = attached.map((a) => a.path);
    if (!message && paths.length === 0) return;
    // What the box held before the post cleared it, and the pictures it carried: a failed
    // post puts both back, exactly.
    const unsent = text;
    const sent = attached;
    setText('');
    drafts.delete(thread);
    setAttached([]);
    setExpanded(false);
    try {
      await api.postMessage(thread, message, paths, delivery);
      // The post owns the pictures now; nothing here points at them again.
      for (const a of sent) if (a.url) URL.revokeObjectURL(a.url);
      onSent?.();
    } catch (err) {
      // A newer draft may have been typed while the post was in flight: the unsent text goes
      // back first, then whatever arrived after it, so neither is lost.
      const newer = drafts.get(thread) ?? '';
      const restored = newer ? `${unsent}\n${newer}` : unsent;
      setText(restored);
      drafts.set(thread, restored);
      restoredDraft.dispatchEvent(new Event('restore'));
      // The attachments come back through the functional update: new ones may have landed
      // while the post was in flight, and no path appears twice.
      setAttached((all) => [...all, ...sent.filter((a) => !all.some((b) => b.path === a.path))]);
      toast(messageOf(err), 'error');
    }
  }

  function keydown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (e.key === 'Enter' && !e.shiftKey && !COARSE && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void send();
    } else if (e.key === 'Escape' && running) {
      e.preventDefault();
      api.stop(thread).catch((err) => toast(messageOf(err), 'error'));
    }
  }

  return (
    <div className="composer">
      <div className="composer-box">
        <textarea
          ref={ref}
          rows={1}

          style={expanded && multiline ? { minHeight: '35dvh' } : undefined}
          value={text}
          disabled={disabled}
          spellCheck
          placeholder={disabled ? 'This thread is closed.' : running ? 'Queue a message' : 'Message'}
          onChange={(e) => change(e.target.value)}
          onKeyDown={keydown}
          onPaste={(e) => {
            if (e.clipboardData.files.length > 0) {
              e.preventDefault();
              void attach(e.clipboardData.files);
            }
          }}
          onDrop={(e) => {
            if (e.dataTransfer.files.length > 0) {
              e.preventDefault();
              void attach(e.dataTransfer.files);
            }
          }}
        />
        {(attached.length > 0 || uploading > 0) && (
          <div className="composer-attachments" aria-label="Files to send">
            {attached.map((a) => (
              <span key={a.path} className="pending">
                {a.url ? (
                  <img src={a.url} alt={a.name} data-tip={a.name} />
                ) : (
                  <span className="pending-file" data-tip={a.name}>
                    {a.name}
                  </span>
                )}
                <button type="button" className="pending-x" aria-label={`Remove ${a.name}`} onClick={() => detach(a.path)}>
                  <X size={11} />
                </button>
              </span>
            ))}
            {uploading > 0 && <Spinner size={14} />}
            {attached.some((a) => a.url) && (
              <span className="pending-note">The agent looks at the pictures with {eyes?.images ? eyes.model : 'DeepSeek'}</span>
            )}
          </div>
        )}
        <input
          ref={fileInput}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            if (e.target.files) void attach(e.target.files);
            e.target.value = '';
          }}
        />
        <div className="composer-toolbar">
          <div className="composer-bar">
            {chat && (
              <IconButton
                size="s"
                label="Attach images — or paste, or drop them here"
                icon={<Paperclip size={14} />}
                onClick={() => fileInput.current?.click()}
              />
            )}
            {canSchedule && text.trim() && (
              <IconButton
                size="s"
                label="Schedule this message instead of sending it now"
                icon={<CalendarClock size={14} />}
                onClick={() => openNewInjection(text)}
              />
            )}
            {multiline && (
              <IconButton
                size="s"
                label={expanded ? 'Collapse message' : 'Expand message'}
                icon={expanded ? <Shrink size={14} /> : <Expand size={14} />}
                onClick={() => {
                  setExpanded((v) => !v);
                  // The toggle is the operator's: the caret stays in the box it toggled.
                  ref.current?.focus();
                }}
              />
            )}
          </div>
          <StatusLine
            model={model}
            providers={providers}
            choice={providerChoice}
            onPick={chooseProvider}
            report={report}
            thread={thread}
            agent={promptId}
            chat={chat}
            running={running}
            nextTurn={providerForNextTurn}
            delivery={{ value: delivery, set: setDelivery, options: DELIVERY, icons: DELIVERY_ICON }}
          />
          <div className="composer-send">
            {running && (
              <button
                type="button"
                className="send stop"
                data-tip="Stop (Esc)"
                aria-label="Stop"
                onClick={() => api.stop(thread).catch((err) => toast(messageOf(err), 'error'))}
              >
                <Square size={13} fill="currentColor" />
              </button>
            )}
            {(!running || text.trim() || attached.length > 0) && (
              <button
                type="button"
                className="send"
                data-tip={running ? `Send — ${DELIVERY.find(([id]) => id === delivery)?.[1]}` : 'Send (Enter)'}
                aria-label="Send"
                disabled={!canSend || disabled || uploading > 0 || (!text.trim() && attached.length === 0)}
                onClick={() => void send()}
              >
                <ArrowUp size={17} strokeWidth={2.4} />
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
