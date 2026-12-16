// The injections of one thread, in a window over the middle of the page: a list of them,
// or one being made or changed.

import { CalendarClock, Plus } from 'lucide-react';
import { useEffect, useState } from 'react';
import { jobsForThread, useStoreState } from '../../lib/store';
import type { Job } from '../../lib/types';
import { Modal } from '../ui';
import { InjectionForm } from './InjectionForm';
import { EmptyJobs, JobCard } from './JobCard';

/** Other parts of the page ask for the panel: its list, a new injection, or one existing job. */
const requests = new EventTarget();

/** Open the panel on this thread's list of injections, or on one of them. */
export function openInjections(job?: Job) {
  requests.dispatchEvent(new CustomEvent<Job | null>('open', { detail: job ?? null }));
}

/** Open the panel on a new injection, the message prefilled when there is one. */
export function openNewInjection(prompt = '') {
  requests.dispatchEvent(new CustomEvent('open', { detail: prompt }));
}

type Editing = { kind: 'list' } | { kind: 'new'; prompt: string } | { kind: 'edit'; job: Job };

export function Injections({ thread }: { thread: string }) {
  const state = useStoreState();
  const jobs = jobsForThread(state.jobs, thread);
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<Editing>({ kind: 'list' });

  useEffect(() => {
    const onOpen = (e: Event) => {
      const detail = (e as CustomEvent<Job | null | string>).detail;
      setOpen(true);
      setEditing(
        detail === null || detail === undefined
          ? { kind: 'list' }
          : typeof detail === 'string'
            ? { kind: 'new', prompt: detail }
            : { kind: 'edit', job: detail },
      );
    };
    requests.addEventListener('open', onOpen);
    return () => requests.removeEventListener('open', onOpen);
  }, []);

  // The form's own Esc would reach the window too; it handles its own.
  const title = editing.kind === 'edit' ? 'Edit injection' : editing.kind === 'new' ? 'New injection' : 'Scheduled injections';

  return (
    <Modal
      open={open}
      variant="large"
      onClose={() => {
        setOpen(false);
        setEditing({ kind: 'list' });
      }}
      title={
        <span className="injections-title">
          <CalendarClock size={15} /> {title}
          {editing.kind === 'list' && <span className="panel-count num">{jobs.length}</span>}
          {editing.kind !== 'list' && jobs.length > 0 && (
            <button
              type="button"
              className="btn btn-ghost btn-s"
              onClick={() => {
                setEditing({ kind: 'list' });
              }}
            >
              Back to the list
            </button>
          )}
        </span>
      }
    >
      {editing.kind === 'list' ? (
        jobs.length ? (
          <div className="injections-list">
            <p className="panel-note">
              A message — or a script — put into this thread on a schedule. The thread works on it in the background, like on any message.
            </p>
            <div className="injections-toolbar">
              <button type="button" className="btn btn-primary btn-m" onClick={() => setEditing({ kind: 'new', prompt: '' })}>
                <Plus size={14} /> New injection
              </button>
            </div>
            {jobs.map((job) => (
              <JobCard key={job.id} job={job} onEdit={(j) => setEditing({ kind: 'edit', job: j })} />
            ))}
          </div>
        ) : (
          <EmptyJobs onStart={() => setEditing({ kind: 'new', prompt: '' })} />
        )
      ) : (
        <InjectionForm
          thread={thread}
          job={editing.kind === 'edit' ? editing.job : null}
          defaultPrompt={editing.kind === 'new' ? editing.prompt : undefined}
          onCancel={() => setEditing({ kind: 'list' })}
          onDone={() => setEditing({ kind: 'list' })}
        />
      )}
    </Modal>
  );
}
