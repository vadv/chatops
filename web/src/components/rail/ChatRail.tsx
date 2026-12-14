// The column's resources view: one chat's things — containers, shells, schedule, files, secrets
// and the agent it runs on (ui-redesign §5.3) — drawn in place of the conversation list, with
// the chat's name above and the way back to conversations beside it. This view mounts only
// when the operator asks for it, so navigating the chat list never spends a request on a
// chat's resources; everything is fetched on demand and refreshed on the store's version
// counters, which the service bumps when a `containers` or `secrets` event arrives.

import { Boxes, CalendarClock, ChevronRight, Copy, FolderOpen, KeyRound, ArrowLeft, Package, Settings, UserRound } from 'lucide-react';
import { memo, Suspense, useEffect, useRef, useState, type ReactNode } from 'react';
import { api, messageOf } from '../../lib/api';
import { cx } from '../../lib/cx';
import { countdown } from '../../lib/format';
import { usePref } from '../../lib/prefs';
import { navigate } from '../../lib/router';
import { toast } from '../../lib/toasts';
import { refreshShells, useDock } from '../../lib/terminals';
import { jobsByNext, lastActiveThread, type State } from '../../lib/store';
import type { ChatMeta, Container, Job, ShellInfo } from '../../lib/types';
import { IconButton, Modal, useNow } from '../ui';
import { ContainerList } from './ContainerList';
import { ChatSchedule } from '../ChatSchedule';
import { SecretsPanel } from '../hands/SecretsPanel';
import { WorkspaceTree } from '../hands/WorkspaceTree';
import { FileWindow } from '../hands/FileWindow';
import { SecretValue } from './SecretValue';
import type { RailRequest, RailSection } from '../../lib/rail';
import { copySecret } from '../../lib/secrets';

function Section({
  chat,
  id,
  label,
  icon,
  count,
  initial = true,
  request,
  action,
  children,
}: {
  chat: string;
  id: RailSection;
  label: string;
  icon: ReactNode;
  /** Omitted when the section's own content counts (the file tree fetches its own listing). */
  count?: number;
  initial?: boolean;
  request?: RailRequest;
  action?: ReactNode;
  children: ReactNode;
}) {
  const [open, setOpen] = usePref(`chat.rail.${chat}.${id}`, initial);
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (request?.section !== id) return;
    setOpen(true);
    button.current?.focus({ preventScroll: true });
    button.current?.scrollIntoView?.({ block: 'nearest' });
  }, [request, id, setOpen]);
  return (
    <div className="rail-block">
      <div className="rail-block-head">
        <button ref={button} type="button" className="rail-block-toggle" onClick={() => setOpen(!open)} aria-expanded={open}>
          <ChevronRight size={12} className={cx('chev', open && 'open')} />
          {icon}
          <span className="rail-block-label">{label}</span>
          {count !== undefined && <span className="side-count num">{count}</span>}
        </button>
        {action}
      </div>
      {open && <div className="rail-block-body">{children}</div>}
    </div>
  );
}

/** A row of the block: a mark, a name, and what it is doing on the right. */
function Item({
  mark,
  name,
  detail,
  state,
  onClick,
  tip,
  tone,
  actions,
}: {
  mark: ReactNode;
  name: string;
  detail?: ReactNode;
  state?: ReactNode;
  onClick?: () => void;
  tip?: string;
  tone?: string;
  actions?: ReactNode;
}) {
  return (
    <div className={cx('rail-item', tone)}>
      <button type="button" className="rail-item-link" onClick={onClick} data-tip={tip ?? name}>
        <span className="rail-item-mark" aria-hidden="true">
          {mark}
        </span>
        <span className="rail-name ellipsis">{name}</span>
        {detail && <span className="rail-detail ellipsis">{detail}</span>}
        {state && <span className="rail-state">{state}</span>}
      </button>
      {actions}
    </div>
  );
}

/** An empty section says so in one line, on the same left edge as the rows it would hold. */
const Nothing = ({ text }: { text: string }) => <div className="rail-empty">{text}</div>;

function Jobs({ jobs, onEdit }: { jobs: Job[]; onEdit: (job: Job) => void }) {
  // Ticking: a countdown that only moved on a store event said `in 5m` for five minutes.
  const now = useNow(15_000, jobs.length > 0);
  if (jobs.length === 0) return <Nothing text="Nothing scheduled." />;
  return (
    <>
      {jobs.map((j) => (
        <Item
          key={j.id}
          mark={<CalendarClock size={12} />}
          tone={j.failures > 0 ? 'is-failed' : !j.enabled ? 'is-quiet' : undefined}
          name={j.name}
          tip={`${j.schedule_text} · ${j.prompt.slice(0, 80)}`}
          state={
            j.failures > 0 ? (
              <span className="num">{j.failures} failed</span>
            ) : !j.enabled ? (
              <span>paused</span>
            ) : j.next_run ? (
              <span className="num">{countdown(j.next_run, now)}</span>
            ) : (
              <span>—</span>
            )
          }
          onClick={() => onEdit(j)}
        />
      ))}
    </>
  );
}

/** The chat's resources, in the column's place of the conversation list. */
export const ChatRail = memo(function ChatRail({
  chat,
  state,
  currentThread,
  request,
  onBack,
}: {
  chat: ChatMeta;
  state: State;
  currentThread?: string;
  /** The section the rail was asked to show from outside. */
  request?: RailRequest;
  /** Back to the conversations: the list the resources view stood in for. */
  onBack: () => void;
}) {
  const version = state.containersVersion[chat.id] ?? 0;
  const secretsVersion = state.secretsVersion[chat.id] ?? 0;
  const [containers, setContainers] = useState<Container[] | null>(null);
  const dock = useDock();
  const mine = dock.chat === chat.id;
  const [sessions, setSessions] = useState<ShellInfo[]>([]);
  const [error, setError] = useState('');
  const [secretsError, setSecretsError] = useState('');
  const [panel, setPanel] = useState<'secrets' | 'schedule' | Job | null>(null);
  const [secretNames, setSecretNames] = useState<string[]>([]);
  const [secret, setSecret] = useState<string | null>(null);
  const [file, setFile] = useState<{ path: string; line?: number } | null>(null);
  // The tree refreshes when the chat's memory does; the listing itself is the tree's own fetch.
  const filesVersion = String(state.memoryVersion[chat.id] ?? 0);
  const jobs = jobsByNext(state.jobs).filter((j) => j.chat === chat.id);
  const thread = currentThread && state.threads[currentThread]?.chat === chat.id ? currentThread : lastActiveThread(state, chat.id);
  const prompt = state.prompts.find((p) => p.id === chat.prompt);

  useEffect(() => {
    let current = true;
    void api.containers(chat.id).then(
      (r) => {
        if (current) {
          setContainers(r.containers);
          setError('');
        }
      },
      (err) => {
        if (current) setError(messageOf(err));
      },
    );
    return () => {
      current = false;
    };
  }, [chat.id, version]);

  useEffect(() => {
    if (mine) {
      void refreshShells(chat.id);
      return;
    }
    let current = true;
    void api.shells(chat.id).then(
      (r) => {
        if (current) setSessions(r.shells);
      },
      (err) => {
        if (current) toast(messageOf(err), 'error');
      },
    );
    return () => {
      current = false;
    };
  }, [chat.id, mine, version]);

  useEffect(() => {
    let current = true;
    void api.secrets(chat.id).then(
      (r) => {
        if (current) {
          setSecretNames(r.secrets.map((x) => x.name));
          setSecretsError('');
        }
      },
      (err) => {
        if (current) setSecretsError(messageOf(err));
      },
    );
    return () => {
      current = false;
    };
  }, [chat.id, secretsVersion]);

  const settings = () => navigate(`/c/${chat.id}/settings`);
  return (
    <>
      <header className="resources-head">
        <div className="resources-nav">
          <button type="button" className="resources-back" onClick={onBack}>
            <ArrowLeft size={16} aria-hidden="true" /> All chats
          </button>
          <IconButton label="Chat settings" icon={<Settings size={17} />} onClick={settings} />
        </div>
        <div className="resources-identity">
          <Package size={20} aria-hidden="true" />
          <div>
            <h2 className="resources-title ellipsis" title={chat.title}>
              {chat.title || 'Untitled'}
            </h2>
            <span>Chat resources</span>
          </div>
        </div>
      </header>
      <div className="chat-rail">
        <Section chat={chat.id} id="files" label="Files" icon={<FolderOpen size={15} />} initial={false} request={request}>
          {/* The chat's own tree, and the window a file opens in: the rail points, this holds.
            The tree fetches its own listing — the view does not count files ahead of it. */}
          <WorkspaceTree chat={chat.id} version={filesVersion} activePath={file?.path} onOpen={(path, line) => setFile({ path, line })} />
          {file && (
            <Suspense fallback={null}>
              <FileWindow chat={chat.id} path={file.path} line={file.line} onClose={() => setFile(null)} onSaved={() => setFile(null)} />
            </Suspense>
          )}
        </Section>

        <Section chat={chat.id} id="containers" label="Containers" icon={<Boxes size={15} />} count={containers?.length} request={request}>
          {error && (
            <p className="rail-error" role="alert">
              {error}
            </p>
          )}
          {containers === null ? (
            !error && <Nothing text="Loading…" />
          ) : (
            <ContainerList
              chat={chat.id}
              containers={containers}
              shells={mine ? dock.shells : sessions}
              thread={thread}
              currentThread={currentThread}
            />
          )}
        </Section>

        <Section
          chat={chat.id}
          id="jobs"
          label="Schedule"
          icon={<CalendarClock size={15} />}
          count={jobs.length}
          request={request}
          action={
            <button type="button" className="rail-manage" aria-label="Manage schedule" onClick={() => setPanel('schedule')}>
              Manage
            </button>
          }
        >
          <Jobs jobs={jobs} onEdit={setPanel} />
        </Section>

        <Section
          chat={chat.id}
          id="secrets"
          label="Secrets"
          icon={<KeyRound size={15} />}
          count={secretNames.length}
          initial={false}
          request={request}
          action={
            <button type="button" className="rail-manage" aria-label="Manage secrets" onClick={() => setPanel('secrets')}>
              Manage
            </button>
          }
        >
          {secretsError ? (
            <p className="rail-error" role="alert">
              {secretsError}
            </p>
          ) : (
            secretNames.length === 0 && <Nothing text="No secrets." />
          )}
          {secretNames.map((name) => (
            <Item
              key={name}
              mark={<KeyRound size={12} />}
              name={name}
              onClick={() => setSecret(name)}
              actions={
                <IconButton
                  size="s"
                  className="rail-item-go"
                  label={`Copy ${name}`}
                  icon={<Copy size={12} />}
                  onClick={() => void copySecret(chat.id, name)}
                />
              }
            />
          ))}
          <div className="rail-block-note">
            <button type="button" className="rail-link" onClick={() => setSecret('')}>
              Add a secret…
            </button>
          </div>
        </Section>
        {secret !== null && <SecretValue chat={chat.id} name={secret} onClose={() => setSecret(null)} />}
        {panel && (
          <Modal
            open
            wide
            title={`${panel === 'secrets' ? 'Secrets' : 'Schedule'} · ${chat.title || 'Untitled'}`}
            onClose={() => setPanel(null)}
          >
            {panel === 'secrets' ? (
              <SecretsPanel chat={chat.id} compact />
            ) : (
              <ChatSchedule chat={chat} state={state} currentThread={currentThread} job={panel === 'schedule' ? undefined : panel} />
            )}
          </Modal>
        )}

        <div className="rail-item is-agent">
          <button type="button" className="rail-item-link" onClick={settings} data-tip="The agent this chat runs on">
            <span className="rail-item-mark" aria-hidden="true">
              <UserRound size={12} />
            </span>
            <span className="rail-name ellipsis">{prompt?.title ?? 'no agent'}</span>
            <span className="rail-state">
              <ChevronRight size={14} aria-hidden="true" />
            </span>
          </button>
        </div>
      </div>
    </>
  );
});
