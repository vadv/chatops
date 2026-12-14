import { useMemo, useState } from 'react';
import { CalendarClock, Plus } from 'lucide-react';
import { jobsByNext, lastActiveThread, threadsOf, type State } from '../lib/store';
import type { ChatMeta, Job } from '../lib/types';
import { InjectionForm } from './injections/InjectionForm';
import { JobCard } from './injections/JobCard';
import { Button, Empty } from './ui';

/** This chat's injections across its own threads, added and edited here — never the global page. */
export function ChatSchedule({
  chat,
  state,
  currentThread,
  job: initialJob,
}: {
  chat: ChatMeta;
  state: State;
  currentThread?: string;
  job?: Job;
}) {
  const threads = useMemo(() => threadsOf(state, chat.id), [state, chat.id]);
  const jobs = useMemo(() => jobsByNext(state.jobs).filter((j) => j.chat === chat.id), [state.jobs, chat.id]);
  // null = closed; 'new' = a fresh injection; a Job = editing it.
  const [editing, setEditing] = useState<Job | 'new' | null>(initialJob ?? null);
  const [target, setTarget] = useState(initialJob?.thread ?? '');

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
