// Every injection across the service: what is due, where it points, how it went.

import { CalendarClock, Plus, X } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Hamburger } from '../ui';
import { allThreads, jobsByNext, useStoreState } from '../../lib/store';
import type { Job } from '../../lib/types';
import { InjectionForm } from './InjectionForm';
import { EmptyJobs, JobCard } from './JobCard';

export function JobsPage() {
  const state = useStoreState();
  const allJobs = state.jobs;
  const everyThread = state.threads;
  const chats = state.chats;
  const jobs = useMemo(() => jobsByNext(allJobs), [allJobs]);
  const threads = useMemo(() => allThreads(everyThread), [everyThread]);
  const [creating, setCreating] = useState(false);
  // The injection being edited; null for a new one.
  const [editing, setEditing] = useState<Job | null>(null);
  const [target, setTarget] = useState(() => threads[0]?.id ?? '');

  function close() {
    setCreating(false);
    setEditing(null);
  }

  // Group the threads by their chat, so the picker reads like the sidebar.
  const groups = useMemo(() => {
    const byChat = new Map<string, typeof threads>();
    for (const thread of threads) {
      const list = byChat.get(thread.chat) ?? [];
      list.push(thread);
      byChat.set(thread.chat, list);
    }
    return [...byChat.entries()].map(([chat, list]) => ({
      title: chats.find((c) => c.id === chat)?.title ?? 'chat',
      threads: list,
    }));
  }, [threads, chats]);

  return (
    <div className="page">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <span className="page-title">Injections</span>
        </div>
        <button
          type="button"
          className={`btn btn-${creating ? 'ghost' : 'primary'} btn-m`}
          onClick={() => {
            if (creating) close();
            else {
              setEditing(null);
              setCreating(true);
            }
          }}
        >
          {creating ? <X size={14} /> : <Plus size={14} />} {creating ? 'Never mind' : 'New injection'}
        </button>
      </header>

      <div className="page-body jobs-page">
        {creating && (
          <section className="panel">
            <div className="panel-head">
              <h2>{editing ? 'Edit injection' : 'New injection'}</h2>
            </div>
            <InjectionForm
              thread={target}
              job={editing}
              onDone={close}
              onCancel={close}
              threadPicker={
                <label className="field">
                  <span className="field-label">Thread</span>
                  <select className="input" value={target} onChange={(e) => setTarget(e.target.value)} autoFocus>
                    {groups.map((group) => (
                      <optgroup key={group.title} label={group.title}>
                        {group.threads.map((t) => (
                          <option key={t.id} value={t.id}>
                            {t.title || 'untitled'}
                          </option>
                        ))}
                      </optgroup>
                    ))}
                  </select>
                </label>
              }
            />
          </section>
        )}

        {jobs.length ? (
          <section className="panel">
            <div className="panel-head">
              <h2>
                <CalendarClock size={14} /> All injections <span className="panel-count num">{jobs.length}</span>
              </h2>
            </div>
            <div className="jobs-list">
              {jobs.map((job) => (
                <JobCard
                  key={job.id}
                  job={job}
                  showThread
                  onEdit={() => {
                    setTarget(job.thread);
                    setEditing(job);
                    setCreating(true);
                  }}
                />
              ))}
            </div>
          </section>
        ) : (
          !creating && (
            <section className="panel">
              <EmptyJobs wide onStart={() => setCreating(true)} />
            </section>
          )
        )}
      </div>
    </div>
  );
}
