// One tool call: what was asked, what came back, how long it took. The result block
// is rendered here rather than on its own, so a call and its outcome read as one thing.

import { Ban, Check, ChevronDown, Copy, Database, FolderOpen, History, Terminal, Wrench, X, type LucideIcon } from 'lucide-react';
import { copyText } from '../../lib/clipboard';

// The icons here are module-level components looked up by name; the linter reads that
// lookup as a component made during render.
// oxlint-disable react/static-components
import { Fragment, memo, useEffect, useRef, useState, type ReactNode } from 'react';
import { cx } from '../../lib/cx';
import { codeHtml } from '../../lib/markdown';
import { codeLang, exitOf, oneLine, subject as subjectOf, withoutExit } from '../../lib/tools';
import { plural, stopwatch } from '../../lib/format';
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

/**
 * The one line of the collapsed card. `lib/tools` reads the tool's own arguments; what is left
 * when there is no readable argument is the raw text, and that is the case §17.6 exists for —
 * a card that shows `{"` is showing the model's plumbing instead of the call.
 */
function subject(part: ToolPart): string {
  const fromSchema = subjectOf(part.name, part.input);
  if (fromSchema) return oneLine(fromSchema);
  // No readable argument. The raw text is not it: `{"queries": …}` is the model's plumbing, and
  // §17.6 measures exactly that. A call with nothing to say shows its name and nothing more.
  return '';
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

/** How much of a block the card shows before it asks for the rest (§8.5). */
const LINES = 12;

/**
 * A block of lines: a header naming what it is and how long it is, twelve of them, and the rest
 * behind a link. A script is highlighted in its own language; anything else is text with links,
 * because the operator pastes a URL out of a call's output at least as often as they read it.
 */
function Fold({ title, meta, lines, lang = '', tone }: { title: string; meta: string; lines: string[]; lang?: string; tone?: string }) {
  const [all, setAll] = useState(false);
  const shown = all ? lines : lines.slice(0, LINES);
  const rest = lines.length - shown.length;
  const html = lang ? { dangerouslySetInnerHTML: { __html: codeHtml(shown.join('\n'), lang) } } : {};
  return (
    <div className="fold">
      <div className="fold-head">
        <span className="fold-title">{lang ? lang : title}</span>
        <span className="fold-meta">{meta}</span>
      </div>
      <pre className={cx('fold-pre', tone, lang && 'code')} {...html}>
        {lang
          ? undefined
          : shown.map((line, i) => (
              <Fragment key={i}>
                {withLinks(line)}
                {'\n'}
              </Fragment>
            ))}
      </pre>
      {rest > 0 && (
        <button type="button" className="fold-more" onClick={() => setAll(true)}>
          {rest} more
        </button>
      )}
    </div>
  );
}

/**
 * The arguments, read through the tool's own schema (§8.5): a script is a block of code, the rest
 * is a table of `key  value`. The JSON is still there, behind «as it is» — it is what the model
 * sent, and someone debugging a call needs the difference between what it sent and what we read.
 */
function Args({ name, input, raw }: { name: string; input: Record<string, unknown> | null; raw: string }) {
  const [asIs, setAsIs] = useState(false);
  const lang = codeLang(name);
  const code = lang && input ? (input[lang === 'lua' ? 'code' : 'script'] ?? input.command) : undefined;
  const script = typeof code === 'string' ? code : '';
  if (asIs) {
    return (
      <div className="fold">
        <div className="fold-head">
          <span className="fold-title">input</span>
          <button type="button" className="fold-more" onClick={() => setAsIs(false)}>
            read it per tool
          </button>
        </div>
        <pre className="fold-pre">{highlightJson(raw)}</pre>
      </div>
    );
  }
  if (!input) return <pre className="fold-pre">{raw || '(empty)'}</pre>;

  const skip = new Set(['_artifact', '_bytes', '_path']);
  const fields = Object.entries(input).filter(([key]) => !key.startsWith('_') && !skip.has(key));
  const table = fields.filter(([key]) => !(lang && key === (lang === 'lua' ? 'code' : 'script')));
  return (
    <>
      {script && <Fold title="input" meta={plural(script.split('\n').length, 'line')} lines={script.split('\n')} lang={lang} />}
      {/* The table and the switch below it are one block, not two rows of the card's 12px grid:
          «as it was sent» describes these rows, and a grid gap between them left it alone in a
          band of empty card. */}
      {(table.length > 0 || script) && (
        <div className="args-block">
          {table.length > 0 && (
            <table className="args">
              <tbody>
                {table.map(([key, value]) => (
                  <tr key={key}>
                    <th>{key}</th>
                    <td>{value === null || typeof value === 'object' ? JSON.stringify(value) : String(value)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <button type="button" className="fold-more" onClick={() => setAsIs(true)}>
            as it was sent
          </button>
        </div>
      )}
    </>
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
  // before the call runs, so it also carries the moment the call started. A call with no block at
  // all was left behind by a process that died on it, and an incomplete block with no turn in
  // play is the same. Neither is waiting; both used to spin forever.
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
  const argsObj = part.input && typeof part.input === 'object' ? (part.input as Record<string, unknown>) : null;
  const pretty = argsObj ? JSON.stringify(argsObj, null, 2) : null;
  const input = calling || !pretty ? part.args : pretty;
  const state = live ? (calling ? 'streaming' : 'running') : interrupted ? 'interrupted' : failed ? 'fail' : 'ok';
  const elapsed = live && result ? now - Date.parse(result.ts) : 0;
  // A command that exited nonzero is the one outcome the operator scans for, and the call itself
  // always succeeded — the service returns its output either way. So the code is read out of it.
  const exit = result?.complete && result.ok !== false ? exitOf(part.name, result.output) : null;
  const output = result?.complete ? withoutExit(result.output) : (result?.output ?? '');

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
              {exit === null && <Check size={12} />}
              {exit !== null && exit !== 0 && <X size={12} />}
              {exit !== null && <span className={exit === 0 ? undefined : 'bad'}>exit {exit}</span>}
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
            <Args name={part.name} input={argsObj} raw={input} />
          )}
          {shell && (
            <div className="tool-actions">
              <IconButton
                size="s"
                label={`Paste into a shell in ${shell.name}`}
                icon={<Terminal size={13} />}
                onClick={() => void openDock(shell.chat, shell.name, shell.text)}
              />
              <IconButton size="s" label="Copy the command" icon={<Copy size={13} />} onClick={() => void copy(shell.text)} />
              <IconButton size="s" label="Copy the output" icon={<Copy size={13} />} onClick={() => void copy(output)} />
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
              <Fold
                title="stdout"
                meta={result.complete ? plural(output.split('\n').filter(Boolean).length, 'line') : 'so far'}
                lines={output ? output.split('\n') : ['(empty)']}
                tone={failed ? 'error' : undefined}
              />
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
