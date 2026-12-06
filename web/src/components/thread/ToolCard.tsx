// One tool call: what was asked, what came back, how long it took. The result block
// is rendered here rather than on its own, so a call and its outcome read as one thing.

import { Ban, Check, ChevronDown, Copy, Database, FolderOpen, History, Terminal, Wrench, X, type LucideIcon } from 'lucide-react';
import { copyText } from '../../lib/clipboard';

// The icons here are module-level components looked up by name; the linter reads that
// lookup as a component made during render.
// oxlint-disable react/static-components
import { memo, useEffect, useRef, useState, type ReactNode } from 'react';
import { cx } from '../../lib/cx';
import { stopwatch } from '../../lib/format';
import { toast } from '../../lib/toasts';
import { openDock } from '../../lib/terminals';
import type { ToolBlock, ToolPart } from '../../lib/types';
import { Collapsible, IconButton, Spinner, useNow } from '../ui';

const FAMILIES: Array<[RegExp, LucideIcon]> = [
  [/^memory_/, Database],
  [/^thread_/, History],
  [/^workspace_/, FolderOpen],
  [/^container_/, Terminal],
];

const toolIcon = (name: string) => FAMILIES.find(([pattern]) => pattern.test(name))?.[1] ?? Wrench;

/** The one argument that says what the call is about. */
function subject(part: ToolPart): string {
  const input = part.input;
  if (part.name === 'wait_for_user' && input && typeof input === 'object') {
    const value = (input as Record<string, unknown>).question;
    if (typeof value === 'string' && value) return value;
  }
  if (input && typeof input === 'object') {
    for (const key of ['path', 'query', 'thread_id', 'command', 'cmd', 'file']) {
      const value = (input as Record<string, unknown>)[key];
      if (typeof value === 'string' && value) return value;
    }
  }
  const text = part.args.replace(/\s+/g, ' ').trim();
  return text.length > 64 ? `${text.slice(0, 64)}…` : text;
}

const JSON_TOKEN = /("(?:[^"\\]|\\.)*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b/g;

/** Keys, strings, numbers and literals in their own colors. Plain React nodes, no HTML. */
function highlightJson(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  let key = 0;
  JSON_TOKEN.lastIndex = 0;
  for (let m = JSON_TOKEN.exec(text); m; m = JSON_TOKEN.exec(text)) {
    if (m.index > last) out.push(text.slice(last, m.index));
    if (m[1]) {
      out.push(
        <span key={key++} className={m[2] ? 'j-key' : 'j-str'}>
          {m[1]}
        </span>,
      );
      if (m[2]) out.push(<span key={key++}>{m[2]}</span>);
    } else if (m[3])
      out.push(
        <span key={key++} className="j-num">
          {m[3]}
        </span>,
      );
    else
      out.push(
        <span key={key++} className="j-lit">
          {m[0]}
        </span>,
      );
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

async function copy(text: string) {
  try {
    await copyText(text);
    toast('Copied', 'ok');
  } catch {
    toast('The browser would not let the page copy', 'error');
  }
}

const URL_IN_TEXT = /https?:\/\/[^\s<>"'`）)\]]+/g;

/** Plain text with its addresses as links: a search result, a page, a source. */
function withLinks(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  for (const m of text.matchAll(URL_IN_TEXT)) {
    const at = m.index ?? 0;
    if (at > last) out.push(text.slice(last, at));
    out.push(
      <a key={at} href={m[0]} target="_blank" rel="noopener noreferrer">
        {m[0]}
      </a>,
    );
    last = at + m[0].length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

function Section({ title, text, children, tone }: { title: string; text: string; children: ReactNode; tone?: string }) {
  return (
    <div>
      <div className="tool-title">
        <span>{title}</span>
        {text && <IconButton size="s" label={`Copy ${title}`} icon={<Copy size={12} />} onClick={() => void copy(text)} />}
      </div>
      <pre className={cx('tool-pre', tone)}>{typeof children === 'string' ? withLinks(children) : children}</pre>
    </div>
  );
}

/** The box a running tool fills; it follows the output as it comes. */
const LiveOutput = memo(function LiveOutput({ text }: { text: string }) {
  const box = useRef<HTMLPreElement>(null);
  useEffect(() => {
    const el = box.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [text]);
  return (
    <pre className="tool-pre live" ref={box}>
      {text}
    </pre>
  );
});

export function ToolCard({
  part,
  streaming,
  result,
  liveText,
  chat,
  turnRunning = false,
  waiting = false,
}: {
  part: ToolPart;
  streaming: boolean;
  result?: ToolBlock;
  liveText?: string;
  chat?: string;
  /** Whether the turn that made this call is still in play. */
  turnRunning?: boolean;
  /** A `wait_for_user` whose question is still on the table. */
  waiting?: boolean;
}) {
  // A running call has a result block that is not complete yet: the engine opens that block
  // before the call runs, so it also carries the moment the call started. A call with no
  // block at all was left behind by a process that died on it — the transcript kept the
  // call and lost its result — and a block left incomplete with no turn in play is the same.
  // Neither is waiting, and both used to spin forever: the elapsed time of a call with no
  // result is always zero, so the stopwatch did not even move.
  const calling = streaming && turnRunning;
  const working = !!result && !result.complete && turnRunning;
  const live = calling || working;
  const running = live && !calling;
  const interrupted = !live && (!result || !result.complete);
  const [open, setOpen] = useState(false);
  const shown = live && liveText ? liveText : undefined;
  const talking = shown !== undefined;
  // A tool that has been running for a moment and says something opens itself: the
  // waiting should not be blind. (It opens again only if the user has not closed it.)
  useEffect(() => {
    if (!talking) return;
    const timer = setTimeout(() => setOpen(true), 1200);
    return () => clearTimeout(timer);
  }, [talking]);
  const failed = result?.complete === true && result.ok === false;
  const announced = useRef(false);
  const now = useNow(100, live);

  // A failed call opens itself once, so the error is not hidden behind a summary.
  useEffect(() => {
    if (failed && !announced.current) {
      announced.current = true;
      setOpen(true);
    }
  }, [failed]);

  const Icon = toolIcon(part.name);
  // A command the agent ran in a container can be taken to a shell of that container.
  const target =
    part.name === 'container_exec' && part.input && typeof part.input === 'object'
      ? shellTarget(part.input as Record<string, unknown>)
      : null;
  const shell = target && chat ? { chat, ...target } : null;
  const asked =
    part.name === 'wait_for_user' && part.input && typeof part.input === 'object'
      ? (part.input as { question?: string; choices?: { id: string; title: string }[] })
      : null;
  const pretty = part.input && typeof part.input === 'object' ? JSON.stringify(part.input, null, 2) : null;
  const input = calling || !pretty ? part.args : pretty;
  const state = live ? (calling ? 'streaming' : 'running') : interrupted ? 'interrupted' : failed ? 'fail' : 'ok';
  const elapsed = live && result ? now - Date.parse(result.ts) : 0;

  return (
    <section className={cx('tool', state)} aria-busy={live}>
      <button type="button" className="tool-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span className="tool-icon">
          <Icon size={13} />
        </span>
        <span className="tool-name">{part.name || 'calling…'}</span>
        <span className={cx('tool-hint', 'ellipsis', shown && 'live-hint')}>
          {shown ? shown.trimEnd().split('\n').pop() || subject(part) : subject(part)}
        </span>
        <span className="tool-state">
          {calling ? (
            <>
              <Spinner size={11} />
              <span>calling</span>
            </>
          ) : running ? (
            <>
              <Spinner size={11} />
              <span>{stopwatch(elapsed)}</span>
            </>
          ) : interrupted ? (
            <>
              <Ban size={12} />
              <span>interrupted</span>
            </>
          ) : failed ? (
            <>
              <X size={12} />
              <span>error · {result?.ms ?? 0} ms</span>
            </>
          ) : (
            <>
              <Check size={12} />
              <span>{result?.ms ?? 0} ms</span>
            </>
          )}
        </span>
        <ChevronDown size={13} className={cx('chev', open && 'open')} />
      </button>
      <Collapsible open={open}>
        <div className="tool-body" onClick={(e) => e.stopPropagation()}>
          {asked ? (
            <div className="question-record">
              <div className="question-kicker">Agent needs an answer</div>
              <div className="question-text">{asked.question}</div>
              {(asked.choices ?? []).length > 0 && (
                <ul className="question-choices">
                  {(asked.choices ?? []).map((choice) => (
                    <li key={choice.id}>{choice.title}</li>
                  ))}
                </ul>
              )}
            </div>
          ) : (
            <Section title="input" text={input}>
              {pretty && !streaming ? highlightJson(input) : input || '(empty)'}
            </Section>
          )}
          {shell && (
            <div className="tool-actions">
              <button type="button" className="btn btn-ghost btn-s" onClick={() => void openDock(shell.chat, shell.name, shell.text)}>
                <Terminal size={13} /> Paste into a shell in <span className="mono">{shell.name}</span>
              </button>
            </div>
          )}
          {shown && (
            <div>
              <div className="tool-title">
                <span>output · so far</span>
              </div>
              <LiveOutput text={shown} />
            </div>
          )}
          {result &&
            result.complete &&
            (asked && !failed ? (
              <div className="tool-title">
                <span>{waiting ? 'waiting for your answer' : 'question recorded'}</span>
              </div>
            ) : (
              <Section title="output" text={result.output} tone={failed ? 'error' : undefined}>
                {result.output || '(empty)'}
              </Section>
            ))}
        </div>
      </Collapsible>
    </section>
  );
}

/** Where a `container_exec` call ran and what it ran, for taking it to a shell. */
function shellTarget(input: Record<string, unknown>): { name: string; text: string } | null {
  const str = (v: unknown) => (typeof v === 'string' ? v : '');
  const text = str(input.script) || str(input.command) || str(input.path);
  if (!text) return null;
  return { name: str(input.name) || 'workspace', text };
}
