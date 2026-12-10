// Every injection across the service, as cards grouped by lifecycle: what is live, what is
// paused, and the one-shots that already ran. Editing happens in a modal, so the grid never
// moves out from under the operator.

import { ChevronDown, ChevronRight, Plus, Trash2 } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Hamburger, Button, Modal } from '../ui';
import { allThreads, jobsByNext, useStoreState } from '../../lib/store';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { toast } from '../../lib/toasts';
import type { Job } from '../../lib/types';
import { InjectionForm } from './InjectionForm';
import { EmptyJobs, JobCard } from './JobCard';

/** A one-shot that already ran: it has a last run and no next one. It will not fire again. */
const isSpent = (j: Job) => j.schedule.trim().startsWith('once') && !!j.last_run && !j.next_run;

function Group({ title, jobs, onEdit }: { title: string; jobs: Job[]; onEdit: (j: Job) => void }) {
  if (jobs.length === 0) return null;
  return (
    <section className="jobs-group">
      <h2 className="jobs-group-head">
        {title} <span className="panel-count num">{jobs.length}</span>
      </h2>
      <div className="jobs-grid">
        {jobs.map((job) => (
          <JobCard key={job.id} job={job} onEdit={onEdit} showThread />
        ))}
      </div>
    </section>
  );
}

export function JobsPage() {
  const state = useStoreState();
  const everyThread = state.threads;
  const chats = state.chats;
  const threads = useMemo(() => allThreads(everyThread), [everyThread]);
  // null = closed; 'new' = a fresh injection; a Job = editing it.
  const [editing, setEditing] = useState<Job | 'new' | null>(null);
  const [target, setTarget] = useState(() => threads[0]?.id ?? '');
  const [showSpent, setShowSpent] = useState(false);
  const [clearing, setClearing] = useState(false);

  const groups = useMemo(() => {
    const sorted = jobsByNext(state.jobs);
    const active: Job[] = [];
    const paused: Job[] = [];
    const spent: Job[] = [];
    for (const j of sorted) {
      if (isSpent(j)) spent.push(j);
      else if (j.enabled) active.push(j);
      else paused.push(j);
    }
    return { active, paused, spent };
  }, [state.jobs]);

  const groupsPicker = useMemo(() => {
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

  function openEdit(job: Job) {
    setTarget(job.thread);
    setEditing(job);
  }
  function close() {
    setEditing(null);
  }

  async function clearSpent() {
    if (
      !(await confirm(
        `Delete ${groups.spent.length} spent one-shot${groups.spent.length === 1 ? '' : 's'}? What they put into threads stays there.`,
        'Delete',
      ))
    )
      return;
    setClearing(true);
    try {
      await Promise.all(groups.spent.map((j) => api.deleteJob(j.id)));
      toast(`${groups.spent.length} spent injection${groups.spent.length === 1 ? '' : 's'} removed`, 'ok');
      setShowSpent(false);
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setClearing(false);
    }
  }

  const total = Object.keys(state.jobs).length;

  return (
    <div className="page">
      <header className="topbar">
        <Hamburger />
        <div className="topbar-heading">
          <span className="page-title">Injections</span>
        </div>
        <Button variant="primary" icon={<Plus size={14} />} onClick={() => setEditing('new')}>
          New injection
        </Button>
      </header>

      <div className="page-body jobs-page">
        {total === 0 ? (
          <section className="panel">
            <EmptyJobs wide onStart={() => setEditing('new')} />
          </section>
        ) : (
          <>
            <Group title="Active" jobs={groups.active} onEdit={openEdit} />
            <Group title="Paused" jobs={groups.paused} onEdit={openEdit} />
            {groups.spent.length > 0 && (
              <section className="jobs-group spent">
                <div className="jobs-group-head-row">
                  <button type="button" className="jobs-group-toggle" onClick={() => setShowSpent(!showSpent)} aria-expanded={showSpent}>
                    {showSpent ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                    Spent <span className="panel-count num">{groups.spent.length}</span>
                    <span className="jobs-group-note">one-shots that already ran</span>
                  </button>
                  <Button size="s" variant="ghost" icon={<Trash2 size={13} />} disabled={clearing} onClick={() => void clearSpent()}>
                    Clear
                  </Button>
                </div>
                {showSpent && (
                  <div className="jobs-grid">
                    {groups.spent.map((job) => (
                      <JobCard key={job.id} job={job} onEdit={openEdit} showThread />
                    ))}
                  </div>
                )}
              </section>
            )}
          </>
        )}
      </div>

      <Modal open={editing !== null} title={editing === 'new' ? 'New injection' : 'Edit injection'} onClose={close} wide>
        {editing !== null && (
          <InjectionForm
            thread={target}
            job={editing === 'new' ? null : editing}
            onDone={close}
            onCancel={close}
            threadPicker={
              <label className="field">
                <span className="field-label">Thread</span>
                <select className="input" value={target} onChange={(e) => setTarget(e.target.value)} autoFocus>
                  {groupsPicker.map((group) => (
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
        )}
      </Modal>
    </div>
  );
}
