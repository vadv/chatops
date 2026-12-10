// The rail's view of one chat: its threads, and everything the chat owns — containers, shells,
// schedule, files, secrets and the agent it runs on (ui-redesign §5.3). Every section says what
// its thing is doing, not only what it is called, and an empty one is a single grey line.
//
// Containers, shells and secrets are fetched for the chat that is open and nothing else: the
// rail must not turn two chats into six requests. They refresh on the store's version counter,
// which the service bumps when a `containers` or `secrets` event arrives — no polling.

import { Boxes, CalendarClock, ChevronRight, Copy, FolderOpen, KeyRound, Plus, ScrollText, TerminalSquare, UserRound } from 'lucide-react';
import { memo, Suspense, useEffect, useMemo, useState, type ReactNode } from 'react';
import { api } from '../../lib/api';
import { cx } from '../../lib/cx';
import { countdown } from '../../lib/format';
import { usePref } from '../../lib/prefs';
import { navigate } from '../../lib/router';
import { newShell, openDock, showLogs } from '../../lib/terminals';
import type { State } from '../../lib/store';
import type { ChatMeta, Container, Job, ShellInfo, ThreadMeta } from '../../lib/types';
import { IconButton, Menu, RelTime, useNow } from '../ui';
import { WorkspaceTree } from '../hands/WorkspaceTree';
import { FileWindow } from '../hands/FileWindow';
import { SecretValue } from './SecretValue';
import type { RailSection } from '../../lib/rail';
import { copySecret } from '../../lib/secrets';
import { ThreadRow } from '../Sidebar';

/** What one section of the rail is worth: open by default when it has something in it. */
function useSection(chat: string, id: string, initial: boolean): [boolean, () => void] {
  const [open, setOpen] = usePref(`chat.rail.${chat}.${id}`, initial);
  return [open, () => setOpen(!open)];
}

/** A list of things the chat owns. The count is the section's whole job when it is folded. */
function Section({
  chat,
  id,
  label,
  icon,
  count,
  initial = true,
  forced,
  action,
  children,
}: {
  chat: string;
  id: string;
  label: string;
  icon: ReactNode;
  count: number;
  initial?: boolean;
  /** Someone asked the rail to show this one: it unfolds, and the operator's own choice is
   *  left as it was so folding it again still sticks. */
  forced?: boolean;
  action?: ReactNode;
  children: ReactNode;
}) {
  const [open, toggle] = useSection(chat, id, initial);
  return (
    <div className="rail-block">
      <div className="rail-block-head">
        <button type="button" className="rail-block-toggle" onClick={toggle} aria-expanded={open || Boolean(forced)}>
          <ChevronRight size={12} className={cx('chev', open && 'open')} />
          {icon}
          <span className="rail-block-label">{label}</span>
          <span className="side-count num">{count}</span>
        </button>
        {action}
      </div>
      {(open || forced) && <div className="rail-block-body">{children}</div>}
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

/** The engine's own words are already short and in the right tongue: `Up 3 hours`. */
function containerState(c: Container): ReactNode {
  if (c.state !== 'running') return <span className="rail-detail">{c.status}</span>;
  return (
    <>
      {c.ports.length > 0 && <span className="num rail-detail">:{c.ports.join(' :')}</span>}
      <span className="rail-detail">{c.status}</span>
    </>
  );
}

function Jobs({ jobs }: { jobs: Job[] }) {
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
          onClick={() => navigate('/jobs')}
        />
      ))}
    </>
  );
}

function Containers({ chat, containers }: { chat: string; containers: Container[] }) {
  if (containers.length === 0) return <Nothing text="No containers." />;
  return (
    <>
      {containers.map((c) => (
        <Item
          key={c.id}
          mark={<Boxes size={12} />}
          tone={c.state === 'running' ? undefined : 'is-quiet'}
          name={c.name}
          tip={`${c.image} · ${c.status}`}
          state={containerState(c)}
          onClick={() => void openDock(chat, c.name)}
          actions={
            <>
              <IconButton
                size="s"
                className="rail-item-go"
                label={`Logs of ${c.name}`}
                icon={<ScrollText size={12} />}
                onClick={() => showLogs(chat, c.name)}
              />
              <IconButton
                size="s"
                className="rail-item-go"
                label={`Open a shell in ${c.name}`}
                icon={<TerminalSquare size={12} />}
                onClick={() => void openDock(chat, c.name)}
              />
            </>
          }
        />
      ))}
    </>
  );
}

/** The chat's own files, one level deep: a folder and what is loose in it. */
export const ChatRail = memo(function ChatRail({
  chat,
  state,
  threads,
  activeThread,
  forced,
}: {
  chat: ChatMeta;
  state: State;
  threads: ThreadMeta[];
  activeThread?: string;
  /** The section the rail was asked to show from outside. */
  forced?: RailSection;
}) {
  const version = state.containersVersion[chat.id] ?? 0;
  const secretsVersion = state.secretsVersion[chat.id] ?? 0;
  const memoryVersion = state.memoryVersion[chat.id] ?? 0;
  const [containers, setContainers] = useState<Container[] | null>(null);
  const [shells, setShells] = useState<ShellInfo[] | null>(null);
  const [secretNames, setSecretNames] = useState<string[]>([]);
  const [secret, setSecret] = useState<string | null>(null);
  const [fileCount, setFileCount] = useState<number | null>(null);
  const [file, setFile] = useState<{ path: string; line?: number } | null>(null);
  const jobs = useMemo(
    () =>
      Object.values(state.jobs)
        .filter((j) => j.chat === chat.id)
        .sort((a, b) => (a.next_run ?? '').localeCompare(b.next_run ?? '')),
    [state.jobs, chat.id],
  );

  // Everything the chat owns, loaded once the chat is open and again when the service says it
  // changed. A failure leaves the section at its last good value rather than emptying it.
  useEffect(() => {
    api
      .containers(chat.id)
      .then((r) => setContainers(r.containers))
      .catch(() => {});
  }, [chat.id, version]);
  useEffect(() => {
    api
      .shells(chat.id)
      .then((r) => setShells(r.shells))
      .catch(() => {});
  }, [chat.id]);
  useEffect(() => {
    api
      .secrets(chat.id)
      .then((r) => setSecretNames(r.secrets.map((x) => x.name)))
      .catch(() => {});
  }, [chat.id, secretsVersion]);
  const filesVersion = `${memoryVersion}:${threads.reduce((newest, t) => (t.updated > newest ? t.updated : newest), '')}`;
  useEffect(() => {
    api
      .workspace(chat.id)
      .then((r) => setFileCount(r.entries.length))
      .catch(() => {});
  }, [chat.id, filesVersion]);

  const open = threads.filter((t) => t.status !== 'closed');
  const closed = threads.filter((t) => t.status === 'closed');
  const live = containers?.filter((c) => c.state === 'running') ?? [];
  const running = live.length;
  const prompt = state.prompts.find((p) => p.id === chat.prompt);

  return (
    <div className="chat-rail">
      <Section chat={chat.id} id="threads" label="Threads" icon={null} count={open.length}>
        {open.length === 0 && <Nothing text="No threads yet." />}
        {open.map((t) => (
          <ThreadRow key={t.id} thread={t} active={t.id === activeThread} seen={state.seen} />
        ))}
        {closed.length > 0 && <ClosedThreads threads={closed} />}
      </Section>

      <Section chat={chat.id} id="containers" label="Containers" icon={<Boxes size={12} />} count={containers?.length ?? 0}>
        <div className="rail-block-note num">
          {running} / {containers?.length ?? 0} up
        </div>
        {containers === null ? <Nothing text="Loading…" /> : <Containers chat={chat.id} containers={containers} />}
      </Section>

      <Section chat={chat.id} id="shells" label="Shells" icon={<TerminalSquare size={12} />} count={shells?.length ?? 0} initial={false}>
        {shells === null || shells.length === 0 ? (
          <Nothing text="No shells." />
        ) : (
          shells.map((s) => (
            <Item
              key={s.id}
              mark={<TerminalSquare size={12} />}
              tone={s.exited ? 'is-quiet' : undefined}
              name={`${s.name} #${s.id.slice(0, 4)}`}
              state={s.exited ? <span>exited</span> : <RelTime ts={s.created} />}
              onClick={() => void openDock(chat.id, s.name)}
            />
          ))
        )}
        {/* A shell is a shell *in a container*, so this asks which one — the same menu the dock's
            + opens, for the reader who is looking here instead of down at the dock. */}
        <div className="rail-block-note">
          <Menu label="Add a shell" align="left" summary={<span className="rail-link">Add a shell…</span>}>
            {live.length === 0 ? (
              <div className="menu-note">The agent&apos;s container starts the first time it runs a command.</div>
            ) : (
              live.map((c) => (
                <button key={c.id} type="button" className="menu-item" onClick={() => void newShell(chat.id, c.name)}>
                  <TerminalSquare size={13} /> <span className="mono">{c.name}</span>
                  {c.role === 'workspace' && <span className="badge">agent</span>}
                </button>
              ))
            )}
          </Menu>
        </div>
      </Section>

      <Section chat={chat.id} id="jobs" label="Schedule" icon={<CalendarClock size={12} />} count={jobs.length}>
        <Jobs jobs={jobs} />
      </Section>

      <Section
        chat={chat.id}
        id="files"
        label="Files"
        icon={<FolderOpen size={12} />}
        count={fileCount ?? 0}
        initial={false}
        forced={forced === 'files'}
      >
        {/* The chat's own tree, and the window a file opens in: the rail points, this holds. */}
        <WorkspaceTree chat={chat.id} version={filesVersion} activePath={file?.path} onOpen={(path, line) => setFile({ path, line })} />
        {file && (
          <Suspense fallback={null}>
            <FileWindow chat={chat.id} path={file.path} line={file.line} onClose={() => setFile(null)} onSaved={() => setFile(null)} />
          </Suspense>
        )}
      </Section>

      <Section
        chat={chat.id}
        id="secrets"
        label="Secrets"
        icon={<KeyRound size={12} />}
        count={secretNames.length}
        initial={false}
        forced={forced === 'secrets'}
      >
        {secretNames.length === 0 && <Nothing text="No secrets." />}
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

      <div className="rail-item is-agent">
        <button
          type="button"
          className="rail-item-link"
          onClick={() => navigate(`/c/${chat.id}?tab=settings`)}
          data-tip="The agent this chat runs on"
        >
          <span className="rail-item-mark" aria-hidden="true">
            <UserRound size={12} />
          </span>
          <span className="rail-name ellipsis">{prompt?.title ?? 'no agent'}</span>
          <span className="rail-state">
            <Plus size={11} className="rail-agent-add" aria-hidden="true" />
          </span>
        </button>
      </div>
    </div>
  );
});

/** Closed threads are history: one line that says how many, and opens them. */
const ClosedThreads = memo(function ClosedThreads({ threads }: { threads: ThreadMeta[] }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" className="rail-more" onClick={() => setOpen(!open)}>
        {open ? '—' : '+'} {threads.length} closed
      </button>
      {open && threads.map((t) => <ThreadRow key={t.id} thread={t} active={false} seen={{}} />)}
    </>
  );
});
