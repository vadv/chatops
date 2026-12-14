// Which mentions in an answer the page may treat as a local workspace file: an
// inline-code path or a relative link to a document or a picture. Everything else —
// an external URL, an absolute path, a walk up, an unsafe scheme — is not local, and
// must never become a request the page makes with the operator's key behind it.

const DOCUMENT = /\.(md|markdown)$/i;
const PICTURE = /\.(jpe?g|png|gif|webp)$/i;

/** A document the page can preview as rendered markdown. */
export function isDocument(path: string): boolean {
  return DOCUMENT.test(path);
}

/** A picture the page can preview from its bytes. */
export function isPicture(path: string): boolean {
  return PICTURE.test(path);
}

/** The file's name as the operator knows it: the last segment of the path. */
export function fileBaseName(path: string): string {
  return path.split('/').pop() ?? path;
}

/**
 * A link's href as the writer's file name: percent escapes (`%20`, unicode) are
 * decoded once, because that is what the file is called on disk. A malformed
 * escape is kept as written — the writer's literal, not a path to guess at — and
 * the checks below still decide whether it can be served.
 */
export function decodeLinkHref(href: string): string {
  try {
    return decodeURIComponent(href);
  } catch {
    return href;
  }
}

/**
 * The path a mention points at, when it is one the workspace can serve: relative,
 * without a walk up, without a scheme of any kind, and a document or a picture.
 * `null` for anything else, so a caller cannot turn a stray link into a request or
 * a navigation by accident.
 */
export function localFilePath(mention: string): string | null {
  const path = mention.trim();
  if (!path) return null;
  // Control characters and backslashes: no workspace path needs them, and both hide
  // the shape of what follows — a newline splits a log line, `\` mimics a separator.
  // The control characters are exactly what this check rejects; the rule guards against
  // accidental use, so the directive sits on the line directly above the expression it exempts.
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f\\]/.test(path)) return null;
  // A scheme of any kind (http:, javascript:, data:, mailto: …) or a
  // protocol-relative `//host`: never a file under the workspace.
  if (/^[a-z][a-z0-9+.-]*:/i.test(path) || path.startsWith('//')) return null;
  // Absolute, or a segment that walks up: never under the workspace root.
  if (path.startsWith('/')) return null;
  if (path.split('/').some((segment) => segment === '..')) return null;
  // An anchor or a query is not a file; a name carrying one is not worth the guess.
  if (path.includes('#') || path.includes('?')) return null;
  // `./x.md` is the file `x.md`; the prefix is the writer's, not the path's.
  let clean = path;
  while (clean.startsWith('./')) clean = clean.slice(2);
  if (!clean || (!isDocument(clean) && !isPicture(clean))) return null;
  return clean;
}
