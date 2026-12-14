// One chat's own tools — files, secrets, schedule — within a click of the conversation:
// a quiet group in the thread's topbar and, first among the settings sheet's content, in
// the chat's settings. Each button opens that one panel in a modal of its own, scoped to
// the chat and its threads; the service's global views stay where they are. Nothing is
// fetched until a button is pressed, and no button reaches past the chat it names.

import { useMemo, useState, type ReactNode } from 'react';
import { CalendarClock, FolderOpen, KeyRound, Plus } from 'lucide-react';
import { jobsByNext, lastActiveThread, threadsOf, useStoreState, type State } from '../lib/store';
import type { ChatMeta, Job } from '../lib/types';
import { FileWindow } from './hands/FileWindow';
import { SecretsPanel } from './hands/SecretsPanel';
import { WorkspaceTree } from './hands/WorkspaceTree';
import { InjectionForm } from './injections/InjectionForm';
import { JobCard } from './injections/JobCard';
import { Button, Empty, Modal } from './ui';

type Tool = 'files' | 'secrets' | 'schedule';

const TOOLS: { tool: Tool; label: string; icon: ReactNode; tip: string }[] = [
  { tool: 'files', label: 'Files', icon: <FolderOpen size={13} />, tip: 'This chat’s files' },
  { tool: 'secrets', label: 'Secrets', icon: <KeyRound size={13} />, tip: 'This chat’s secrets' },
  { tool: 'schedule', label: 'Schedule', icon: <CalendarClock size={13} />, tip: 'This chat’s schedule' },
];

export function ChatActions({ chat, currentThread }: { chat: ChatMeta; currentThread?: string | null }) {
  const state = useStoreState();
  const [tool, setTool] = useState<Tool | null>(null);
  const scheduled = useMemo(() => Object.values(state.jobs).filter((j) => j.chat === chat.id).length, [state.jobs, chat.id]);
  const label = TOOLS.find((t) => t.tool === tool)?.label;

  return (
    <>
      <div className="chat-actions" role="group" aria-label={`Tools for ${chat.title || 'this chat'}`}>
        {TOOLS.map(({ tool: t, label: l, icon, tip }) => (
          <button
            key={t}
            type="button"
            className="chat-action"
            data-tip={tip}
            aria-label={`${l} — ${chat.title || 'this chat'}`}
            onClick={() => setTool(t)}
          >
            {icon}
            <span className="chat-action-label">{l}</span>
            {t === 'schedule' && scheduled > 0 && <span className="chat-action-count num">{scheduled}</span>}
          </button>
        ))}
      </div>

      <Modal open={tool !== null} title={label ? `${label} · ${chat.title || 'chat'}` : undefined} onClose={() => setTool(null)} wide>
        {tool === 'files' && <ChatFiles chat={chat.id} version={String(state.memoryVersion[chat.id] ?? 0)} />}
        {tool === 'secrets' && <SecretsPanel chat={chat.id} compact />}
        {tool === 'schedule' && <ChatSchedule chat={chat} state={state} currentThread={currentThread} />}
      </Modal>
    </>
  );
}

/** The chat's tree and the window a file opens in — the rail's pattern, in the modal. */
function ChatFiles({ chat, version }: { chat: string; version: string }) {
  const [file, setFile] = useState<{ path: string; line?: number } | null>(null);
  return (
    <>
      <WorkspaceTree chat={chat} version={version} activePath={file?.path} onOpen={(path, line) => setFile({ path, line })} />
      {file && <FileWindow chat={chat} path={file.path} line={file.line} onClose={() => setFile(null)} onSaved={() => setFile(null)} />}
    </>
  );
}

/** This chat's injections across its own threads, added and edited here — never the global page. */
function ChatSchedule({ chat, state, currentThread }: { chat: ChatMeta; state: State; currentThread?: string | null }) {
  const threads = useMemo(() => threadsOf(state, chat.id), [state, chat.id]);
  const jobs = useMemo(() => jobsByNext(state.jobs).filter((j) => j.chat === chat.id), [state.jobs, chat.id]);
  // null = closed; 'new' = a fresh injection; a Job = editing it.
  const [editing, setEditing] = useState<Job | 'new' | null>(null);
  const [target, setTarget] = useState('');

  function openNew() {
    // The thread in view when it is this chat's; otherwise the chat's most recent open one.
    setTarget(
      currentThread && threads.some((t) => t.id === currentThread)
        ? currentThread
        : (lastActiveThread(state, chat.id) ?? threads[0]?.id ?? ''),
    );
    setEditing('new');
  }

  function openEdit(job: Job) {
    setTarget(job.thread);
    setEditing(job);
  }

  if (threads.length === 0) {
    return (
      <Empty icon={<CalendarClock size={18} />} title="No thread to schedule">
        This chat has no threads yet — an injection needs one to wake.
      </Empty>
    );
  }

  return (
    <div className="chat-schedule">
      {editing === null ? (
        <>
          <div className="chat-schedule-head">
            <span className="panel-note">
              {jobs.length === 0
                ? 'Nothing scheduled for this chat yet.'
                : `${jobs.length} scheduled ${jobs.length === 1 ? 'injection' : 'injections'} for this chat.`}
            </span>
            <Button size="s" variant="primary" icon={<Plus size={13} />} onClick={openNew}>
              New injection
            </Button>
          </div>
          {jobs.length > 0 && (
            <div className="jobs-grid">
              {jobs.map((job) => (
                <JobCard key={job.id} job={job} onEdit={openEdit} showThread />
              ))}
            </div>
          )}
        </>
      ) : (
        <InjectionForm
          thread={target}
          job={editing === 'new' ? null : editing}
          onDone={() => setEditing(null)}
          onCancel={() => setEditing(null)}
          threadPicker={
            <label className="field">
              <span className="field-label">Thread</span>
              <select className="input" value={target} onChange={(e) => setTarget(e.target.value)} autoFocus>
                {threads.map((t) => (
                  <option key={t.id} value={t.id}>
                    {t.title || 'untitled'}
                  </option>
                ))}
              </select>
            </label>
          }
        />
      )}
    </div>
  );
}
