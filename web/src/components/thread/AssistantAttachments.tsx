// Files an assistant mentions in a finished answer — inline-code paths and relative
// links or images to documents and pictures — as compact cards under the answer.
// The cards never fetch: bytes arrive only when the operator opens or downloads one,
// through the authenticated workspace API, and a path that is not under the
// workspace (an external URL, an absolute path, a walk up, an unsafe scheme) is
// never a card at all.

import { Download, Eye, FileText, Image as ImageIcon } from 'lucide-react';
import { marked } from 'marked';
import { useEffect, useImperativeHandle, useMemo, useState, type Ref } from 'react';
import { api, ApiError, messageOf } from '../../lib/api';
import { decodeLinkHref, fileBaseName, isDocument, isPicture, localFilePath } from '../../lib/localFiles';
import { toast } from '../../lib/toasts';
import { Markdown } from '../Markdown';
import { Modal, Spinner } from '../ui';
import './AssistantAttachments.css';

/** What the step around the cards can ask them to do: open a preview by path. */
export type AssistantAttachmentsHandle = {
  /** Open the preview of a workspace file — a link in the answer took the click. */
  open: (path: string) => void;
};

/**
 * The files an answer mentions, in the order it mentions them: inline-code paths,
 * relative link and image hrefs — in paragraphs, lists, tables and quotes alike.
 * A fenced code block is never entered, so a path written as an example stays
 * prose; a mention is taken once, whatever its shape.
 */
// Every mention carries the extension of the file it serves in its own text, so
// an answer without one of them needs no lexing at all.
const MENTIONED = /\.(md|markdown|jpe?g|png|gif|webp)\b/i;

function fileMentions(text: string): string[] {
  if (!MENTIONED.test(text)) return [];
  const found: string[] = [];
  const seen = new Set<string>();
  const add = (mention: string) => {
    const path = localFilePath(mention);
    if (path && !seen.has(path)) {
      seen.add(path);
      found.push(path);
    }
  };
  // walkTokens reaches into list items and table cells, which the token tree keeps
  // beside `tokens`; an href is decoded once, an inline-code path is the literal.
  marked.walkTokens(marked.lexer(text), (token) => {
    if (token.type === 'codespan') add(token.text);
    if (token.type === 'link' || token.type === 'image') add(decodeLinkHref(token.href));
  });
  return found;
}

/**
 * The file's bytes. A note written with `memory_write` is relative to `memory/`:
 * when the path is not at the workspace root, the same file is one folder down,
 * so an absent markdown file is asked for once more under `memory/`. A path
 * already under `memory/` is asked for once, never under `memory/memory/`.
 * When neither has it, the file the answer meant may still be named by a search
 * for it and by the workspace listing: the answer may have written the path
 * shortened. A picture is not a note, so it skips `memory/` — but the listing
 * can still name it, since the search never indexes one. What neither names
 * stays an error.
 */
async function fetchFile(chat: string, path: string): Promise<Blob> {
  try {
    return await api.workspaceFileRaw(chat, path);
  } catch (err) {
    if (err instanceof ApiError && (err.status === 400 || err.status === 404) && !path.startsWith('memory/')) {
      if (isDocument(path)) return fetchAbsentDocument(chat, path);
      if (isPicture(path)) {
        const resolved = await resolveMentionedPath(chat, path);
        if (resolved) return api.workspaceFileRaw(chat, resolved);
      }
    }
    throw err;
  }
}

/**
 * A document the workspace root does not have: asked for once more under `memory/`,
 * and when that too is absent, resolved by a search and the workspace listing —
 * the answer may have written the path shortened. What neither finds stays an
 * error: the absence stands.
 */
async function fetchAbsentDocument(chat: string, path: string): Promise<Blob> {
  try {
    return await api.workspaceFileRaw(chat, `memory/${path}`);
  } catch (memoryErr) {
    if (memoryErr instanceof ApiError && (memoryErr.status === 400 || memoryErr.status === 404)) {
      const resolved = await resolveMentionedPath(chat, path);
      if (resolved) return api.workspaceFileRaw(chat, resolved);
    }
    throw memoryErr;
  }
}

/** Workspace internals a mention never resolves through. */
const OPAQUE_SEGMENT = /(?:^|\/)(?:\.git|node_modules|\.venv|__pycache__|target)(?:\/|$)/;

/**
 * The bounded lookups a mentioned path may take when neither the workspace root nor
 * `memory/` has it: one search for the file's name, and the workspace listing —
 * the search indexes text, so a file it cannot read is in the listing alone. A hit
 * is the mentioned file under the workspace root when it ends in the path the answer
 * wrote — a hit under `memory/` ends in the same suffix. A path the answer wrote
 * with a folder takes that suffix alone: a file of the same name in another folder
 * is not it. A bare name takes its one namesake. One candidate, or none — then the
 * absence stands, not a guess. More than one names them all in the error: the
 * choice belongs to the operator, in Files.
 */
async function resolveMentionedPath(chat: string, path: string): Promise<string | null> {
  const base = fileBaseName(path);
  const candidates = new Set<string>();
  const consider = (raw: string) => {
    const hitPath = localFilePath(raw);
    if (hitPath === null || OPAQUE_SEGMENT.test(hitPath) || fileBaseName(hitPath) !== base) return;
    if (!path.includes('/') || hitPath === path || hitPath.endsWith(`/${path}`)) candidates.add(hitPath);
  };
  // Each lookup can fail on its own; one that does leaves its candidates none.
  const [search, listing] = await Promise.all([
    api.search(chat, { q: [base], limit: 30 }).catch(() => null),
    api.workspace(chat).catch(() => null),
  ]);
  for (const hit of search?.hits ?? []) consider(hit.path);
  for (const entry of listing?.entries ?? []) if (!entry.dir) consider(entry.path);
  if (candidates.size > 1) {
    throw new ApiError(
      400,
      'multiple_files',
      `Several files match "${path}": ${[...candidates].join(', ')} — open the right one from Files.`,
    );
  }
  const [candidate] = candidates;
  return candidate ?? null;
}

/** The bytes to the operator's downloads, under the file's own name. */
function saveBlob(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  // The download has the bytes when click() returns; the URL outlives the moment
  // so no browser is left holding a half-started transfer.
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/** A mention's download: the file's bytes, read when the operator asks for them. */
async function downloadFile(chat: string, path: string): Promise<void> {
  try {
    saveBlob(await fetchFile(chat, path), fileBaseName(path));
  } catch (err) {
    toast(messageOf(err), 'error');
  }
}

type Preview = { status: 'loading' } | { status: 'error'; message: string } | { status: 'ready'; blob: Blob; text?: string; url?: string };

/** One file, opened: the document rendered, the picture from its bytes, both with
 *  a download of their own. Loading and failure are visible, and a failure can be
 *  retried without closing the preview. */
// A link inside the previewed document is taken the same way: it switches this
// preview to the file it names, instead of navigating the page away from it.
function FilePreview({
  chat,
  path,
  onClose,
  onLocalLink,
}: {
  chat: string;
  path: string;
  onClose: () => void;
  onLocalLink: (path: string) => void;
}) {
  const picture = isPicture(path);
  const [attempt, setAttempt] = useState(0);
  const [state, setState] = useState<Preview>({ status: 'loading' });

  useEffect(() => {
    let alive = true;
    let made: string | null = null;
    setState({ status: 'loading' });
    fetchFile(chat, path).then(
      async (blob) => {
        if (picture) {
          if (!alive) return;
          made = URL.createObjectURL(blob);
          setState({ status: 'ready', blob, url: made });
        } else {
          const text = await blob.text();
          if (!alive) return;
          setState({ status: 'ready', blob, text });
        }
      },
      (err: unknown) => {
        if (alive) setState({ status: 'error', message: messageOf(err) });
      },
    );
    return () => {
      alive = false;
      if (made) URL.revokeObjectURL(made);
    };
  }, [chat, path, picture, attempt]);

  return (
    <Modal
      open
      wide
      onClose={onClose}
      title={<span className="mono">{path}</span>}
      footer={
        <button
          type="button"
          className="assistant-file-btn"
          aria-label={`Download ${fileBaseName(path)}`}
          onClick={() => {
            // The preview's download is the bytes already on screen, not a second
            // read of a file that may have changed since they arrived.
            if (state.status === 'ready') saveBlob(state.blob, fileBaseName(path));
          }}
        >
          <Download size={12} aria-hidden="true" />
          Download
        </button>
      }
    >
      <div className="assistant-file-preview">
        {state.status === 'loading' && (
          <p className="assistant-file-status" role="status">
            <Spinner />
            Loading {fileBaseName(path)}…
          </p>
        )}
        {state.status === 'error' && (
          <p className="assistant-file-status assistant-file-error" role="alert">
            {state.message}
            <button type="button" className="assistant-file-btn" onClick={() => setAttempt(attempt + 1)}>
              Retry
            </button>
          </p>
        )}
        {state.status === 'ready' && state.url && <img className="assistant-file-preview-img" src={state.url} alt={fileBaseName(path)} />}
        {state.status === 'ready' && state.text !== undefined && (
          <div className="assistant-file-preview-md">
            <Markdown text={state.text} onLocalLink={onLocalLink} />
          </div>
        )}
      </div>
    </Modal>
  );
}

export function AssistantAttachments({ chat, text, ref }: { chat?: string; text: string; ref?: Ref<AssistantAttachmentsHandle> }) {
  const files = useMemo(() => fileMentions(text), [text]);
  const [preview, setPreview] = useState<string | null>(null);

  useImperativeHandle(ref, () => ({
    open: (path: string) => {
      const clean = localFilePath(path);
      if (clean) setPreview(clean);
    },
  }));

  // No chat, nothing to fetch for; no mention, nothing to draw.
  if (!chat || files.length === 0) return null;

  return (
    <>
      <div className="assistant-files" aria-label={`Files mentioned in this answer (${files.length})`}>
        {files.map((path) => (
          <div className="assistant-file" key={path}>
            <span className="assistant-file-icon" aria-hidden="true">
              {isPicture(path) ? <ImageIcon size={14} /> : <FileText size={14} />}
            </span>
            <span className="assistant-file-info">
              <span className="assistant-file-name">{fileBaseName(path)}</span>
              <span className="assistant-file-path" title={path}>
                {path}
              </span>
            </span>
            <span className="assistant-file-actions">
              <button type="button" className="assistant-file-btn" aria-label={`Open ${path}`} onClick={() => setPreview(path)}>
                <Eye size={12} aria-hidden="true" />
                Open
              </button>
              <button
                type="button"
                className="assistant-file-btn"
                aria-label={`Download ${path}`}
                onClick={() => void downloadFile(chat, path)}
              >
                <Download size={12} aria-hidden="true" />
                Download
              </button>
            </span>
          </div>
        ))}
      </div>
      {preview && <FilePreview chat={chat} path={preview} onClose={() => setPreview(null)} onLocalLink={(next) => setPreview(next)} />}
    </>
  );
}
