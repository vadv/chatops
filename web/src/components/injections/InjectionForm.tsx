// A new injection, or an edited one: what runs on the schedule — a message for the
// thread, or a Lua script — a name, the schedule, and what to do when the thread is busy.

import { CalendarClock, FlaskConical, Hourglass, SquarePen, Timer } from 'lucide-react';
import { lazy, Suspense, useMemo, useState, type FormEvent, type ReactNode } from 'react';
import { api, messageOf } from '../../lib/api';
import { scriptSuggestions } from '../../lib/scriptSuggestions';
import { useStoreState } from '../../lib/store';
import type { DryRun, Job, JobTarget } from '../../lib/types';
import { toast } from '../../lib/toasts';
import { Button, Field, Modal, Segmented, Spinner } from '../ui';
import { ScheduleField } from './ScheduleField';

// The editor is a weight the page need not carry until a script is written.
const EditorWindow = lazy(() => import('../ui/EditorWindow').then((m) => ({ default: m.EditorWindow })));

const IF_BUSY = [
  ['skip', 'Skip this run'],
  ['queue', 'Queue it'],
] as const;

const KINDS = [
  ['message', 'Message'],
  ['script', 'Script'],
] as const;

const TARGETS = [
  ['thread', 'Existing thread'],
  ['new_thread', 'New thread per injection'],
] as const;

const SCRIPT_HERE = `-- Watch something; each inject opens a new thread when target = new_thread
-- inject{ title = "PagerDuty · incident", text = "..." }
local answer = http.json{ url = "https://api.example.com/v1/things" }
local previous = state.last
state.last = answer.count
if previous ~= nil and answer.count ~= previous then
  inject{ title = "Things changed", text = "Things changed: " .. previous .. " → " .. answer.count }
end`;

export function InjectionForm({
  thread,
  job,
  defaultPrompt,
  threadPicker,
  onDone,
  onCancel,
}: {
  thread: string;
  /** The injection being edited; null for a new one. */
  job?: Job | null;
  defaultPrompt?: string;
  threadPicker?: ReactNode;
  onDone: () => void;
  onCancel?: () => void;
}) {
  const [kind, setKind] = useState<Job['kind']>(job?.kind ?? 'message');
  const [target, setTarget] = useState<JobTarget>(job?.target ?? 'thread');
  const [body, setBody] = useState(job?.prompt ?? defaultPrompt ?? '');
  const [name, setName] = useState(job?.name ?? '');
  const [schedule, setSchedule] = useState(job?.schedule ?? '0 6 * * *');
  const [ifBusy, setIfBusy] = useState<Job['if_busy']>(job?.if_busy ?? (job?.kind === 'script' ? 'queue' : 'skip'));
  const [busy, setBusy] = useState(false);
  const [test, setTest] = useState<DryRun | null>(null);
  // The script's window: open over the form, with a text of its own until it is saved.
  const [editor, setEditor] = useState<{ open: boolean; draft: string }>({ open: false, draft: '' });
  const catalog = useStoreState().tools;
  const suggestions = useMemo(() => scriptSuggestions(catalog), [catalog]);

  async function save() {
    setBusy(true);
    try {
      const patch = {
        thread,
        target,
        kind,
        prompt: body.trim(),
        name: name.trim() || undefined,
        schedule: schedule.trim(),
        if_busy: ifBusy,
      };
      if (job) await api.updateJob(job.id, patch);
      else await api.createJob(patch);
      toast(job ? 'Injection saved' : 'Injection scheduled', 'ok');
      onDone();
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  /** A script tried as it would run: nothing injected, nothing kept. */
  async function tryScript() {
    setBusy(true);
    try {
      setTest(await api.dryRunJob({ thread, prompt: body.trim() }));
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setBusy(false);
    }
  }

  function submit(e: FormEvent) {
    e.preventDefault();
    void save();
  }

  const script = kind === 'script';
  const form = (
    <form className="inj-form" onSubmit={submit}>
      {threadPicker}
      <div className="field">
        <span className="field-label">Where the run lands</span>
        <Segmented label="Target" value={target} options={TARGETS} onChange={setTarget} />
        <span className="field-hint">
          {target === 'new_thread'
            ? 'Each inject gets an isolated conversation in the same chat. The thread above is where the job lives, not where new conversations go.'
            : 'Deliver to the selected thread.'}
        </span>
      </div>
      <div className="field">
        <span className="field-label">What the schedule runs</span>
        <Segmented
          label="Kind"
          value={kind}
          options={KINDS}
          onChange={(next) => {
            setKind(next);
            // A script's message waits for the thread; a message's run may be dropped.
            if (!job) setIfBusy(next === 'script' ? 'queue' : 'skip');
          }}
        />
        <span className="field-hint">
          {script
            ? 'A Lua script the service runs with the chat’s tools, http, a memory of its own — and inject{ text } to wake a thread. Costs no tokens until it injects.'
            : 'A message put into the thread, as if you had typed it.'}
        </span>
      </div>
      {script ? (
        <Field
          as="div"
          label="Script"
          hint="Lua 5.4: tools.<name>{ … } for the chat’s tools, http.request / http.json for APIs, state to remember between runs, inject{ title, thread, text } — a fresh thread per injection when the job opens one, else this thread unless named."
        >
          <div className="script-box">
            <span className="script-preview-tag">Preview · read-only</span>
            <pre className="script-preview mono">{body.trim() ? body : <span className="script-empty">{SCRIPT_HERE}</span>}</pre>
            <div className="script-actions">
              <Button
                size="s"
                variant="default"
                icon={busy ? <Spinner size={12} /> : <SquarePen size={13} />}
                disabled={busy}
                onClick={() => setEditor({ open: true, draft: body })}
              >
                {body.trim() ? 'Open editor' : 'Write in editor'}
              </Button>
              <Button size="s" icon={<FlaskConical size={13} />} disabled={busy || !body.trim()} onClick={() => void tryScript()}>
                Test run
              </Button>
            </div>
          </div>
        </Field>
      ) : (
        <Field label="Message to inject" hint="as if you had typed it">
          <textarea
            className="input"
            rows={4}
            autoFocus={!job && !threadPicker}
            value={body}
            placeholder="Check certificate expiry on the edge proxies and write what you find to memory"
            onChange={(e) => setBody(e.target.value)}
          />
        </Field>
      )}
      {test && (
        <div className={`inj-test ${test.ok ? 'ok' : 'bad'}`}>
          <div className="inj-test-head">{test.ok ? 'Test run — it ran to the end' : `Test run — it stopped: ${test.error ?? ''}`}</div>
          <pre>{test.output || '(no output)'}</pre>
          {test.calls && <pre className="inj-test-calls">{test.calls}</pre>}
          <div className="inj-test-note">Nothing was injected and nothing was scheduled.</div>
        </div>
      )}
      <Field label="Name" hint={script ? 'optional; the script’s first comment otherwise' : 'optional; the start of the message otherwise'}>
        <input
          className="input"
          value={name}
          maxLength={60}
          placeholder={script ? 'Watch the things' : 'Nightly certificate check'}
          onChange={(e) => setName(e.target.value)}
        />
      </Field>

      <ScheduleField value={schedule} onChange={setSchedule} />

      <div className="field">
        <span className="field-label">If the thread is busy at that moment</span>
        <Segmented label="If busy" value={ifBusy} options={IF_BUSY} onChange={setIfBusy} />
        <span className="field-hint with-icon">
          {ifBusy === 'skip' ? <Timer size={12} /> : <Hourglass size={12} />}
          {ifBusy === 'skip'
            ? script
              ? 'A thread still working on something else is left alone; the script’s message is not injected.'
              : 'A thread still working on something else is left alone; the run counts as skipped.'
            : 'The message waits and joins the conversation at the next step of the running turn.'}
          {target === 'new_thread' && ' With a new thread per injection, this applies only to a message that names an existing thread.'}
        </span>
      </div>

      <div className="inj-actions">
        {onCancel && (
          <Button variant="ghost" onClick={onCancel}>
            Cancel
          </Button>
        )}
        <Button
          type="submit"
          variant="primary"
          disabled={busy || !body.trim() || !schedule.trim()}
          icon={busy ? <Spinner size={12} /> : <CalendarClock size={14} />}
        >
          {job ? 'Save' : 'Schedule'}
        </Button>
      </div>
    </form>
  );

  // The script's window, over the form: its text becomes the form's when it is saved.
  const loading = (
    <Modal open title="Loading the editor…" onClose={() => setEditor({ open: false, draft: '' })}>
      <p className="panel-note">A moment.</p>
    </Modal>
  );
  const editorWindow = editor.open ? (
    <Suspense fallback={loading}>
      <EditorWindow
        open
        title={name.trim() || (job?.name ?? 'Script')}
        path={job ? `${job.kind} · ${job.schedule}` : undefined}
        language="lua"
        value={editor.draft}
        onChange={(draft) => setEditor({ open: true, draft })}
        dirty={editor.draft !== body}
        suggestions={suggestions}
        placeholder={SCRIPT_HERE}
        onClose={() => setEditor({ open: false, draft: '' })}
        onSave={() => {
          setBody(editor.draft);
          setTest(null);
          setEditor({ open: false, draft: '' });
        }}
        saveLabel="Use script"
      />
    </Suspense>
  ) : null;
  return (
    <>
      {form}
      {editorWindow}
    </>
  );
}
