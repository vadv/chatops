// What one line of a collapsed call card says (ui-redesign §8.5). A tool's arguments are a
// schema, and the schema knows which field is the subject; reading `args` instead would put raw
// JSON in front of the operator, which §17.6 forbids.

/** A line of the timeline holds so much; more is an ellipsis, never a wrap. */
const LINE = 88;

const str = (v: unknown): string => (typeof v === 'string' ? v.trim() : '');
const each =
  (fn: (x: unknown) => string) =>
  (v: unknown): string[] =>
    Array.isArray(v) ? v.map(fn) : [];
const nums = each((x) => String(x));

/** Close a streamed JSON prefix for display only. Keep partial values, never partial
 * keys or escape sequences. The server supplies the authoritative input at part_end. */
export function previewInput(raw: string): Record<string, unknown> {
  const close: string[] = [];
  let quoted: 'key' | 'value' | null = null;
  let afterColon = false;
  let end = 0;
  for (let i = 0; i < raw.length; i++) {
    const c = raw[i];
    if (quoted) {
      const key = quoted === 'key';
      if (c === '\\') {
        i += raw[i + 1] === 'u' ? 5 : 1;
        if (i >= raw.length) break;
      } else if (c === '"') {
        quoted = null;
      }
      if (key) continue;
    } else if (c === '"') {
      quoted = close.at(-1) === '}' && !afterColon ? 'key' : 'value';
      if (quoted === 'key') continue;
    } else if (c === '{' || c === '[') {
      close.push(c === '{' ? '}' : ']');
      afterColon = false;
    } else if (c === '}' || c === ']') {
      close.pop();
    } else {
      if (c === ':' || c === ',') afterColon = c === ':';
      continue;
    }
    end = i + 1;
  }
  try {
    const input = JSON.parse(raw.slice(0, end) + (quoted === 'value' ? '"' : '') + close.toReversed().join(''));
    return input && typeof input === 'object' && !Array.isArray(input) ? input : {};
  } catch {
    return {};
  }
}

/** The first line worth reading of a script: no shebang, no blank, no comment-only header. */
function firstLine(text: string): string {
  for (const line of text.split('\n')) {
    const t = line.trim();
    if (!t || t.startsWith('#!')) continue;
    return t;
  }
  return '';
}

/** The formulations of a search, whether they came as a list or as the text of one. */
function queriesOf(v: unknown): string[] {
  if (Array.isArray(v)) return v.map((x) => str(x)).filter(Boolean);
  const text = str(v);
  if (!text) return [];
  if (text.startsWith('[')) {
    try {
      const parsed: unknown = JSON.parse(text);
      if (Array.isArray(parsed)) return parsed.map((x) => str(x)).filter(Boolean);
    } catch {
      // Not the JSON it looks like: one formulation, however malformed.
    }
  }
  return [text];
}

/**
 * What the call is about, in the words the tool's own arguments give. Each branch is one tool
 * family; the order matters only because `container_exec` and `container_run` share a name for
 * their container.
 */
export function subject(name: string, input: unknown): string {
  const a = input && typeof input === 'object' ? (input as Record<string, unknown>) : {};

  switch (name) {
    case 'container_exec': {
      const script = firstLine(str(a.script) || str(a.command));
      return [str(a.name), script && `$ ${script}`].filter(Boolean).join(' ');
    }
    case 'container_run': {
      const bits = [str(a.image), str(a.name) && `→ ${str(a.name)}`].filter(Boolean);
      const ports = nums(a.ports);
      if (ports.length > 0) bits.push(ports.join(','));
      return bits.join(' ');
    }
    case 'container_build':
      return str(a.tag);
    case 'lua':
      return firstLine(str(a.code));
    case 'workspace_write':
    case 'memory_write':
      return str(a.path);
    case 'container_write':
      return [str(a.name), str(a.path)].filter(Boolean).join(' ');
    case 'container_read':
    case 'container_logs':
      return str(a.name);
    case 'workspace_read':
    case 'memory_read':
      return str(a.path);
    case 'workspace_search':
      // Up to five formulations; the first two say what was looked for. `queries` arrives either
      // as an array or as the JSON text of one — models send the string more often than the list.
      return queriesOf(a.queries).slice(0, 2).join(' · ');
    case 'workspace_grep':
      return [str(a.query), str(a.path)].filter(Boolean).join(' · ');
    case 'web_search':
      return str(a.query);
    case 'web_read':
    case 'web_research':
      return str(a.url) || str(a.question);
    case 'remind':
      return [str(a.after) || str(a.at), str(a.text)].filter(Boolean).join(': ');
    case 'schedule':
      return [str(a.name), str(a.schedule)].filter(Boolean).join(' · ');
    case 'wait_for_user':
      return str(a.question);
    default:
      break;
  }

  // Nothing in the table knows this tool. `path`, `name` and `query` are the fields almost every
  // tool carries, and one of them is nearly always the subject.
  for (const key of ['path', 'name', 'query', 'url', 'command']) {
    const value = str(a[key]);
    if (value) return value;
  }
  return pairs(a);
}

/**
 * The fallback, and never JSON: `key=value`, the shortest list of arguments that says what was
 * asked. Booleans and numbers are values; a nested object is named by its key alone, because
 * printing it would be the JSON this function exists to avoid.
 */
function pairs(a: Record<string, unknown>): string {
  const out: string[] = [];
  for (const [key, value] of Object.entries(a)) {
    if (key.startsWith('_') || value === null || value === undefined) continue;
    if (typeof value === 'object') out.push(key);
    else out.push(`${key}=${String(value)}`);
  }
  return out.join(' · ');
}

/**
 * The exit code of a shell call, if the call was one. The service writes `exit code N · T s` as
 * the first line of the output and then the output; without reading it a command that failed
 * looks exactly like one that worked, because the call itself succeeded.
 */
export function exitOf(name: string, output: string): number | null {
  if (name !== 'container_exec' || !output.startsWith('exit code ')) return null;
  const found = /^exit code (\d+)/.exec(output);
  return found ? Number(found[1]) : null;
}

/** The service's own first line, gone now that the header carries the code. */
export function withoutExit(output: string): string {
  return output.startsWith('exit code ') ? output.replace(/^exit code [^\n]*\n?/, '') : output;
}

/** Which language a call's `script` or `code` is in, for the highlighter and for its header. */
export function codeLang(name: string): string {
  if (name === 'lua') return 'lua';
  if (/^container_(exec|run|build)$/.test(name)) return 'bash';
  return '';
}

/** The line as it is shown: cut to the width of the card, with an ellipsis rather than a wrap. */
export function oneLine(text: string, width = LINE): string {
  const flat = text.replaceAll(/\s+/g, ' ').trim();
  return flat.length > width ? `${flat.slice(0, width - 1)}…` : flat;
}
