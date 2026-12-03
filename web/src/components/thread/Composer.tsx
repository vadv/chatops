// Message input. Enter sends, Shift+Enter breaks the line, Esc stops the running turn.
// Drafts survive navigation: one per thread, for as long as the tab lives.

import { ArrowUp, CalendarClock, ChevronDown, Check, Cpu, Paperclip, Server, Sparkles, Square, StepForward, X, Zap } from 'lucide-react';
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { api, messageOf } from '../../lib/api';
import type { Delivery } from '../../lib/types';
import { cx } from '../../lib/cx';
import { useStoreState } from '../../lib/store';
import { toast } from '../../lib/toasts';
import { IconButton, Menu, Spinner } from '../ui';
import { ContextInfo } from './ContextInfo';
import { openNewInjection } from '../injections/Injections';

const drafts = new Map<string, string>();

/** What a message to a busy agent can ask for. */
const DELIVERY: ReadonlyArray<readonly [Delivery, string, string]> = [
  ['queue', 'Queue', 'It joins the conversation at the next step, after the ones ahead of it.'],
  ['interrupt', 'Interrupt', 'The running turn stops and this message is the next thing said.'],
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

/** An image on its way with the message: already in the chat's attachments/, waiting to be sent. */
interface Pending {
  path: string;
  name: string;
  url: string;
}

const IMAGE = /^image\/(jpeg|png|gif|webp)$/i;

// Enter sends on a keyboard; a touch screen has the send button, Enter makes a new line.
const COARSE = typeof matchMedia === 'function' && matchMedia('(pointer: coarse)').matches;

/** Point the thread at a server. The chip changes at once and goes back if the service says
 * no: a chip showing a choice the service refused is the same lie as a stale one. */
function pick(
  name: string | null,
  onChange: (name: string | null) => Promise<void> | void,
  previous: string | null,
  setChoice: (name: string | null) => void,
) {
  setChoice(name);
  void Promise.resolve(onChange(name)).catch(() => setChoice(previous));
}

export function Composer({
  thread,
  running,
  disabled,
  chat,
  promptId,
  model,
  provider,
  contextStamp,
  onPromptChange,
  onModelChange,
  onProviderChange,
  canSchedule,
  onSent,
}: {
  thread: string;
  running: boolean;
  disabled: boolean;
  /** The chat of the thread: images go into its attachments/ before the message. */
  chat?: string;
  /** The chat's system prompt and the service's model: shown here, and switched here too. */
  promptId?: string;
  model?: string;
  /** Changes with the transcript: the context readout reads its numbers again. */
  contextStamp?: number;
  onPromptChange?: (id: string) => void;
  onModelChange?: (model: string) => void;
  /** The named server this thread asks, or nothing to follow the service. */
  provider?: string | null;
  onProviderChange?: (name: string | null) => void;
  /** When true and something is typed, offer to put it on a schedule instead of sending it. */
  canSchedule?: boolean;
  onSent?: () => void;
}) {
  const state = useStoreState();
  const [text, setText] = useState(() => drafts.get(thread) ?? '');
  const [attached, setAttached] = useState<Pending[]>([]);
  const [uploading, setUploading] = useState(0);
  // How to deliver while the agent is busy; the default is the next step, as always.
  const [delivery, setDelivery] = useState<Delivery>('queue');
  useEffect(() => setDelivery('queue'), [thread]);
  const ref = useRef<HTMLTextAreaElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  // Images stay for the thread, like a draft, until they are sent or removed.
  useEffect(() => setAttached([]), [thread]);

  // Which server this thread asks. Seeded from the thread's own record, so a reload shows
  // what is really set rather than the service default.
  const [providerChoice, setProviderChoice] = useState<string | null>(provider ?? null);
  useEffect(() => setProviderChoice(provider ?? null), [thread, provider]);

  const providers = state.settings?.providers ?? [];
  const chosen = providers.find((p) => p.name === providerChoice);
  // The chip has to name the model that will actually answer: a thread pointed at its own
  // server is not using the service's model, and showing that one would be a lie.
  const shownModel = chosen?.model?.trim() ? chosen.model : model;
  const prompts = state.prompts;
  const models = state.models;
  const prompt = prompts.find((p) => p.id === promptId);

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

  /** Images into the chat's attachments/; they ride with the next message. */
  async function attach(files: ArrayLike<File>) {
    if (!chat) return;
    const images = Array.from(files).filter((f) => IMAGE.test(f.type) || /\.(jpe?g|png|gif|webp)$/i.test(f.name));
    if (images.length === 0) {
      toast('Images only: jpeg, png, gif, webp', 'info');
      return;
    }
    for (const file of images) {
      setUploading((n) => n + 1);
      try {
        const r = await api.uploadWorkspaceFile(chat, file);
        setAttached((all) => [...all, { path: r.path, name: file.name, url: URL.createObjectURL(file) }]);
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
      if (gone) URL.revokeObjectURL(gone.url);
      return all.filter((a) => a.path !== path);
    });
  }

  async function send() {
    const message = text.trim();
    const paths = attached.map((a) => a.path);
    if (!message && paths.length === 0) return;
    setText('');
    drafts.delete(thread);
    setAttached([]);
    try {
      await api.postMessage(thread, message, paths, delivery);
      onSent?.();
    } catch (err) {
      setText(message);
      drafts.set(thread, message);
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
          value={text}
          disabled={disabled}
          spellCheck
          placeholder={
            disabled ? 'This thread is closed.' : running ? 'Queue a message — it enters the conversation at the next step' : 'Message'
          }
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
          <div className="composer-attachments" aria-label="Images to send">
            {attached.map((a) => (
              <span key={a.path} className="pending">
                <img src={a.url} alt={a.name} data-tip={a.name} />
                <button type="button" className="pending-x" aria-label={`Remove ${a.name}`} onClick={() => detach(a.path)}>
                  <X size={11} />
                </button>
              </span>
            ))}
            {uploading > 0 && <Spinner size={14} />}
            <span className="pending-note">The agent looks at them with {state.settings?.vision ? state.settings.model : 'DeepSeek'}</span>
          </div>
        )}
        <input
          ref={fileInput}
          type="file"
          accept="image/jpeg,image/png,image/gif,image/webp"
          multiple
          hidden
          onChange={(e) => {
            if (e.target.files) void attach(e.target.files);
            e.target.value = '';
          }}
        />
        <div className="composer-bar">
          <div className="composer-left">
            {chat && (
              <IconButton
                size="s"
                label="Attach images — or paste, or drop them here"
                icon={<Paperclip size={14} />}
                onClick={() => fileInput.current?.click()}
              />
            )}
            {promptId && onPromptChange && (
              <Menu
                label="System prompt of this chat"
                align="left"
                drop="up"
                panelClassName="opt-pop"
                summary={
                  <span className="composer-chip opens">
                    <Sparkles size={12} />
                    <span className="ellipsis">{prompt?.title ?? promptId}</span>
                    <ChevronDown size={11} className="chev" />
                  </span>
                }
              >
                <div className="menu-note">System prompt of this chat, from the next turn on.</div>
                {prompts.map((p) => (
                  <button
                    key={p.id}
                    type="button"
                    className={cx('menu-item', p.id === promptId && 'current')}
                    onClick={() => onPromptChange(p.id)}
                  >
                    <span className="opt-mark">{p.id === promptId && <Check size={12} />}</span>
                    <span className="opt-text">
                      <span className="opt-title">{p.title}</span>
                      {p.description && <span className="opt-desc">{p.description}</span>}
                    </span>
                  </button>
                ))}
              </Menu>
            )}
            {providers.length > 0 && onProviderChange && (
              <Menu
                label="Server"
                align="left"
                drop="up"
                panelClassName="opt-pop"
                summary={
                  <span
                    className="composer-chip opens"
                    data-tip={chosen ? `This thread asks ${chosen.name}` : 'Which server answers this thread'}
                  >
                    <Server size={12} />
                    <span className="ellipsis">{chosen ? chosen.name : 'service'}</span>
                    <ChevronDown size={11} className="chev" />
                  </span>
                }
              >
                <div className="menu-note">Which server answers this thread. Nothing else changes.</div>
                <button
                  type="button"
                  className={cx('menu-item', !chosen && 'current')}
                  onClick={() => pick(null, onProviderChange, providerChoice, setProviderChoice)}
                >
                  <span className="opt-mark">{!chosen && <Check size={12} />}</span>
                  <span className="opt-text">
                    <span className="opt-title">Follow the service</span>
                  </span>
                </button>
                {providers.map((p) => (
                  <button
                    key={p.name}
                    type="button"
                    className={cx('menu-item', p.name === providerChoice && 'current')}
                    onClick={() => pick(p.name, onProviderChange, providerChoice, setProviderChoice)}
                  >
                    <span className="opt-mark">{p.name === providerChoice && <Check size={12} />}</span>
                    <span className="opt-text">
                      <span className="opt-title">{p.name}</span>
                      <span className="opt-sub mono">
                        {p.model || 'the service model'}
                        {p.key_hint ? ` · key ${p.key_hint}` : ' · no key'}
                      </span>
                    </span>
                  </button>
                ))}
              </Menu>
            )}

            {model && onModelChange && models.length > 0 && (
              <Menu
                label="Model"
                align="left"
                drop="up"
                panelClassName="opt-pop"
                summary={
                  <span className="composer-chip opens">
                    <Cpu size={12} />
                    <span className="ellipsis">{shownModel}</span>
                    <ChevronDown size={11} className="chev" />
                  </span>
                }
              >
                <div className="menu-note">The service&apos;s model: every chat, from the next turn on.</div>
                {models.map((m) => (
                  <button key={m} type="button" className={cx('menu-item', m === model && 'current')} onClick={() => onModelChange(m)}>
                    <span className="opt-mark">{m === model && <Check size={12} />}</span>
                    <span className="opt-text">
                      <span className="opt-title mono">{m}</span>
                    </span>
                  </button>
                ))}
              </Menu>
            )}
            {model && !(onModelChange && models.length > 0) && (
              <span className="composer-chip" data-tip="Model">
                <Cpu size={12} />
                <span className="ellipsis">{shownModel}</span>
              </span>
            )}
          </div>
          <div className="composer-right">
            {contextStamp !== undefined && <ContextInfo thread={thread} running={running} stamp={contextStamp} />}
            {canSchedule && text.trim() && (
              <IconButton
                size="s"
                label="Schedule this message instead of sending it now"
                icon={<CalendarClock size={14} />}
                onClick={() => openNewInjection(text)}
              />
            )}
            <span className="composer-hints">
              <kbd>↵</kbd> send
              <kbd>⇧↵</kbd> line
              {running && (
                <>
                  <kbd>esc</kbd> stop
                </>
              )}
            </span>
            {running && (text.trim() || attached.length > 0) && (
              <Menu
                label="When to deliver it"
                align="right"
                drop="up"
                panelClassName="opt-pop"
                summary={
                  <span className="composer-chip opens" data-tip="The agent is busy: when this message enters">
                    {DELIVERY_ICON[delivery]}
                    <span>{DELIVERY.find(([id]) => id === delivery)?.[1]}</span>
                    <ChevronDown size={11} className="chev" />
                  </span>
                }
              >
                <div className="menu-note">The agent is busy. This message enters:</div>
                {DELIVERY.map(([id, title, desc]) => (
                  <button key={id} type="button" className={cx('menu-item', delivery === id && 'current')} onClick={() => setDelivery(id)}>
                    <span className="opt-mark">{delivery === id && <Check size={12} />}</span>
                    <span className="opt-text">
                      <span className="opt-title">{title}</span>
                      <span className="opt-desc">{desc}</span>
                    </span>
                  </button>
                ))}
              </Menu>
            )}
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
                disabled={disabled || uploading > 0 || (!text.trim() && attached.length === 0)}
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
