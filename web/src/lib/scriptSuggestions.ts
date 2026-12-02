// What the script editor offers as the script is written: the service's tools by name,
// and what the sandbox gives a script.

import type { ToolCategory } from './types';
import type { Suggestion } from '../components/ui/CodeEditor';

const SANDBOX: Suggestion[] = [
  {
    label: 'inject',
    detail: 'function',
    info: 'inject{ chat = "…", thread = "…", text = "…" } puts a message into a thread — the job’s own unless it names another — the way an injection goes. Answers "queued", "skipped: …", "not injected: …" or "no thread `…`". At most ten a run.',
  },
  {
    label: 'state',
    detail: 'table',
    kind: 'variable',
    info: 'The script’s memory between runs, kept only after a run that finished — a failed run keeps nothing, and sees the same memory next time. 64 KiB at most.',
  },
  {
    label: 'http.request',
    detail: 'function',
    info: 'http.request{ url, method, headers, body, timeout } answers { status, headers, text }. A status is not an error; no answer in time is. 4 MiB at most.',
  },
  {
    label: 'http.json',
    detail: 'function',
    info: 'http.json{ url, method, headers, body, timeout } sends a table as JSON and answers with the body as a table; raises on a non-2xx with the status and the body.',
  },
  { label: 'json.decode', detail: 'function', info: 'JSON text as tables. null comes as json.null.' },
  { label: 'json.encode', detail: 'function', info: 'A table as JSON text: (value) on one line, (value, true) indented.' },
  { label: 'json.null', detail: 'value', kind: 'variable', info: 'What a JSON null decodes to; encodes back as null.' },
  { label: 'json.array', detail: 'function', info: 'An empty table that encodes as [], not {}.' },
  { label: 'math.round', detail: 'function', info: 'math.round(2.5) is 3.' },
  { label: 'math.sign', detail: 'function', info: '-1, 0 or 1.' },
  { label: 'time.now', detail: 'function', info: 'Seconds since the epoch, as a whole number.' },
  {
    label: 'pcall',
    detail: 'function',
    info: 'A failed tool call or request raises. Catch it with pcall(function) or pcall(http.json, { … }) and decide what to do.',
  },
  { label: 'print', detail: 'function', info: 'Goes to the output — the job’s record, and its card.' },
  {
    label: 'return',
    detail: 'keyword',
    kind: 'keyword',
    info: 'A string comes back as it is, anything else as JSON. Nothing injected still counts as a run.',
  },
];

/** Every tool there is, by the name a script calls, each with what the model is told. */
export function scriptSuggestions(catalog: ToolCategory[]): Suggestion[] {
  const tools = catalog.flatMap((category) =>
    category.tools.map((tool) => ({
      label: `tools.${tool.name}`,
      detail: category.id,
      kind: 'function' as const,
      info: tool.description,
    })),
  );
  return [...tools, ...SANDBOX];
}
