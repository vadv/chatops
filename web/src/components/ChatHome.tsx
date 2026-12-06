// A chat's home, one section at a time: its threads, what the model may do, its
// workspace, containers, secrets and settings — each as wide as the page, in tabs.

import {
  Container,
  FolderOpen,
  HardDrive,
  KeyRound,
  MessageSquare,
  Pencil,
  Plus,
  Settings2,
  SlidersHorizontal,
  Trash2,
  type LucideIcon,
} from 'lucide-react';
import { copyText } from '../lib/clipboard';
import { useEffect, useMemo, useState } from 'react';
import { api, messageOf } from '../lib/api';
import { deleteChat, startThread } from '../lib/actions';
import { cx } from '../lib/cx';
import { navigate, useRoute } from '../lib/router';
import { threadsOf, useStoreState } from '../lib/store';
import { toast } from '../lib/toasts';
import type { ChatDetail, Prompt } from '../lib/types';
import { ContainersPanel } from './hands/ContainersPanel';
import { SecretsPanel } from './hands/SecretsPanel';
import { WorkspacePanel } from './hands/WorkspacePanel';
import { ThreadRow } from './Sidebar';
import { Button, EditorLauncher, Empty, Hamburger, InlineRename, Menu, PolicyControl, PolicyPanel, policyOf } from './ui';

type Tab = 'threads' | 'tools' | 'workspace' | 'containers' | 'secrets' | 'settings';

const HOME: Tab = 'threads';

const TABS: ReadonlyArray<readonly [Tab, string, LucideIcon]> = [
  ['threads', 'Threads', MessageSquare],
  ['tools', 'Tools', SlidersHorizontal],
  ['workspace', 'Files', FolderOpen],
  ['containers', 'Containers', Container],
  ['secrets', 'Secrets', KeyRound],
  ['settings', 'Settings', Settings2],
];

export function ChatHome({ id }: { id: string }) {
  const state = useStoreState();
  const chat = state.chats.find((c) => c.id === id);
  const threads = useMemo(() => threadsOf(state, id), [state, id]);
  const [detail, setDetail] = useState<ChatDetail | null>(null);
  const [description, setDescription] = useState('');
  const [editingTitle, setEditingTitle] = useState(false);

  // The section is in the address, so a link can open one and Back returns.
  const asked = useRoute().params.get('tab');
  const tab: Tab = TABS.find(([section]) => section === asked)?.[0] ?? HOME;
  // A section stays mounted once opened: an unsaved edit in the workspace survives a switch.
  const [opened, setOpened] = useState<ReadonlySet<Tab>>(() => new Set([tab]));
  useEffect(() => {
    setOpened((prev) => (prev.has(tab) ? prev : new Set(prev).add(tab)));
  }, [tab]);

  const report = (err: unknown) => toast(messageOf(err), 'error');

  // The chat record once per chat; the file list again whenever the memory changes.
  useEffect(() => {
    api.chat(id).then((d) => {
      setDetail(d);
      setDescription(d.description);
    }, report);
  }, [id]);

  // The chat's addition to the prompt is saved as it is typed, after a pause: having to
  // leave the field is a step nobody should have to know.
  useEffect(() => {
    if (detail === null || description === detail.description) return;
    const save = setTimeout(() => api.patchChat(id, { description }).then(() => setDetail({ ...detail, description }), report), 500);
    return () => clearTimeout(save);
  }, [description, detail, id]);

  if (state.ready && !chat) {
    return (
      <div className="center-page">
        <Empty
          icon={<MessageSquare size={20} />}
          title="This chat does not exist"
          action={<Button onClick={() => navigate('/')}>Back home</Button>}
        />
      </div>
    );
  }
  if (!chat) return null;

  const show = (section: Tab) => navigate(section === HOME ? `/c/${id}` : `/c/${id}?tab=${section}`);

  return (
    <div className="page">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <div className="crumbs">
            <button type="button" className="crumb" onClick={() => navigate('/')}>
              chats
            </button>
          </div>
          {editingTitle ? (
            <InlineRename
              initial={chat.title}
              label="Chat title"
              className="title-input"
              onSave={(title) => api.patchChat(id, { title }).catch(report)}
              onDone={() => setEditingTitle(false)}
            />
          ) : (
            <button type="button" className="page-title" data-tip="Rename" onClick={() => setEditingTitle(true)}>
              <span className="ellipsis">{chat.title || <em>untitled</em>}</span>
              <Pencil size={13} className="title-edit" />
            </button>
          )}
        </div>
        <div className="topbar-tools">
          {/* The one thing that says what the model may change. */}
          <PolicyControl policy={policyOf(chat)} onChange={(next) => api.patchChat(id, next).catch(report)} />
          <Menu label="Chat actions">
            <button type="button" className="menu-item" onClick={() => setEditingTitle(true)}>
              <Pencil size={14} /> Rename
            </button>
            <div className="menu-sep" />
            <button type="button" className="menu-item danger" onClick={() => void deleteChat(chat)}>
              <Trash2 size={14} /> Delete chat
            </button>
          </Menu>
        </div>
      </header>

      <nav className="tabbar" aria-label="Sections of this chat">
        <div className="tabbar-inner">
          {TABS.map(([section, label, Icon]) => (
            <button
              key={section}
              type="button"
              role="tab"
              aria-selected={tab === section}
              className={cx('tab', tab === section && 'active')}
              onClick={() => show(section)}
            >
              <Icon size={14} />
              {label}
              {section === 'threads' && <span className="tab-count num">{threads.length}</span>}
            </button>
          ))}
        </div>
      </nav>

      <div className="page-body tabbed">
        <section className="panel" role="tabpanel" hidden={tab !== 'threads'}>
          <div className="panel-head">
            <h2>
              Threads <span className="panel-count num">{threads.length}</span>
            </h2>
            <Button size="s" variant="primary" icon={<Plus size={14} />} onClick={() => void startThread(id)}>
              New thread
            </Button>
          </div>
          {threads.length ? (
            <div className="panel-list">
              {threads.map((t) => (
                <ThreadRow key={t.id} thread={t} active={false} seen={state.seen} />
              ))}
            </div>
          ) : (
            <Empty icon={<MessageSquare size={19} />} title="No threads yet">
              A thread is one model session with its own context. Start one and close the tab: it keeps working.
            </Empty>
          )}
        </section>

        {opened.has('tools') && (
          <section className="panel" role="tabpanel" hidden={tab !== 'tools'}>
            <div className="panel-head">
              <h2>Mode and tools</h2>
            </div>
            <PolicyPanel policy={policyOf(chat)} onChange={(next) => api.patchChat(id, next).catch(report)} />
          </section>
        )}

        {opened.has('workspace') && (
          <div role="tabpanel" hidden={tab !== 'workspace'}>
            <WorkspacePanel chat={id} />
          </div>
        )}

        {opened.has('containers') && (
          <div role="tabpanel" hidden={tab !== 'containers'}>
            <ContainersPanel chat={id} />
          </div>
        )}

        {opened.has('secrets') && (
          <div role="tabpanel" hidden={tab !== 'secrets'}>
            <SecretsPanel chat={id} />
          </div>
        )}

        {opened.has('settings') && (
          <div className="settings-grid" role="tabpanel" hidden={tab !== 'settings'}>
            <section className="panel">
              <div className="panel-head">
                <h2>General</h2>
              </div>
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
              <PromptPreview id={chat.prompt} />
              <div className="field">
                <div className="field-label-row">
                  <span className="field-label">Addition to the prompt</span>
                  <EditorLauncher value={description} onApply={setDescription} title="Addition to the prompt" path={chat.title} />
                </div>
                <span className="field-hint">
                  Goes to the model right after the library prompt, in every thread. Empty — nothing is added.
                </span>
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

            <section className="panel">
              <div className="panel-head">
                <h2>
                  <HardDrive size={14} /> On disk
                </h2>
              </div>
              <p className="panel-note">
                Relative to the service&apos;s data directory. Plain files: read them, grep them, put them in git.
              </p>
              <ul className="plain-list paths">
                <PathRow path={`chats/${id}/chat.md`} />
                <PathRow path={`chats/${id}/workspace/`} />
                <PathRow path={`chats/${id}/workspace/memory/`} />
                {threads.slice(0, 4).map((t) => (
                  <PathRow key={t.id} path={`chats/${id}/threads/${t.id}/thread.md`} />
                ))}
                {threads.length > 4 && <li className="path-more">… and {threads.length - 4} more threads</li>}
              </ul>
              <div className="row-actions">
                <Button size="s" icon={<FolderOpen size={14} />} onClick={() => void copyPaths(id)}>
                  Copy chat path
                </Button>
              </div>
            </section>
          </div>
        )}
      </div>
    </div>
  );
}

/** The library entry a chat starts from, as its text is — the service's own sections come after it. */
function PromptPreview({ id }: { id: string }) {
  const [prompt, setPrompt] = useState<Prompt | null>(null);

  useEffect(() => {
    setPrompt(null);
    api.prompt(id).then(setPrompt, (err) => toast(messageOf(err), 'error'));
  }, [id]);

  if (!prompt) return <p className="panel-note">Loading the prompt…</p>;
  return (
    <div className="prompt-preview">
      <div className="prompt-preview-head">
        <span className="ellipsis">
          {prompt.title}
          {prompt.description && <span className="prompt-preview-desc"> — {prompt.description}</span>}
        </span>
        <button type="button" className="text-btn" onClick={() => navigate('/admin/prompts')}>
          Edit in the library
        </button>
      </div>
      <pre className="prompt-preview-body">{prompt.body}</pre>
    </div>
  );
}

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

async function copyPaths(chat: string) {
  try {
    await copyText(`chats/${chat}/`);
    toast('Path copied', 'ok');
  } catch {
    toast('Could not copy', 'error');
  }
}
