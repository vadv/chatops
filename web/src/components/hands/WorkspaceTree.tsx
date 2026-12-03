// The chat's workspace as a tree — folders open and close, files open where the caller
// wants them — with a search box above it. Used by the chat page and by the thread's
// documents drawer.

import { ChevronRight, FileCode2, FileText, Folder, FolderOpen, Link2, Plus, RefreshCw, Search, Upload, X } from 'lucide-react';
import { type ChangeEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { askText } from '../../lib/askText';
import { cx } from '../../lib/cx';
import { humanSize } from '../../lib/format';
import { toast } from '../../lib/toasts';
import type { SearchHit, SearchResults, WorkspaceEntry } from '../../lib/types';
import { Button, Spinner } from '../ui';

/** Every folder on the way to a path: `a/b/c` has `a` and `a/b`. */
function foldersOf(path: string): string[] {
  const parts = path.split('/');
  return parts.slice(0, -1).map((_, i) => parts.slice(0, i + 1).join('/'));
}

const LOOKS_LIKE_CODE = /Dockerfile|\.sh$|\.py$|\.ya?ml$|\.toml$|\.json$|\.rs$|\.ts$|\.js$/;

/** The listing as a real tree: each path once, a parent right before its children,
 *  folders before files, siblings by name — whatever order the walk answered in. */
export function orderTree(entries: WorkspaceEntry[]): WorkspaceEntry[] {
  const byPath = new Map<string, WorkspaceEntry>();
  for (const e of entries) if (!byPath.has(e.path)) byPath.set(e.path, e);
  return [...byPath.values()].sort((a, b) => {
    const as = a.path.split('/');
    const bs = b.path.split('/');
    const n = Math.min(as.length, bs.length);
    for (let i = 0; i < n; i++) {
      if (as[i] === bs[i]) continue;
      // A folder ahead of a file at the same level, then the names.
      const aDir = i < as.length - 1 || a.dir;
      const bDir = i < bs.length - 1 || b.dir;
      if (aDir !== bDir) return aDir ? -1 : 1;
      return as[i].localeCompare(bs[i], undefined, { sensitivity: 'base' });
    }
    // One path contains the other: the parent stands first.
    return as.length - bs.length;
  });
}

/** A snippet with the words that found it marked `**so**` by the API, emphasized here. */
function Emph({ text }: { text: string }) {
  return <>{text.split('**').map((part, i) => (i % 2 ? <mark key={i}>{part}</mark> : part))}</>;
}

/** The headings above a hit's own title, for its line. */
const crumbsOf = (hit: SearchHit) => {
  const inner = hit.headings.endsWith(hit.title) ? hit.headings.slice(0, -hit.title.length).replace(/\s*›\s*$/, '') : hit.headings;
  return inner && inner !== hit.title ? ` › ${inner}` : '';
};

export function WorkspaceTree({
  chat,
  /** Changes when the listing should be fetched again. */
  version,
  activePath,
  onOpen,
}: {
  chat: string;
  version: string;
  activePath?: string | null;
  /** Open a file, at a line when the search knows one. */
  onOpen: (path: string, line?: number) => void;
}) {
  const [entries, setEntries] = useState<WorkspaceEntry[] | null>(null);
  const [exists, setExists] = useState(true);
  const [collapsed, setCollapsed] = useState<Record<string, boolean>>({});
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<SearchResults | null>(null);
  const [searching, setSearching] = useState(false);
  const searchTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const words = query.trim();

  const report = useCallback((err: unknown) => toast(messageOf(err), 'error'), []);
  const refresh = useCallback(
    () =>
      api.workspace(chat).then((r) => {
        setEntries(r.entries);
        setExists(r.exists);
      }, report),
    [chat, report],
  );

  useEffect(() => void refresh(), [refresh, version]);

  // Ranked search as the operator types, with a pause so each keystroke does not ask.
  useEffect(() => {
    clearTimeout(searchTimer.current);
    if (!words) {
      setResults(null);
      return;
    }
    setResults(null);
    searchTimer.current = setTimeout(() => {
      setSearching(true);
      api
        .search(chat, { q: [words], limit: 12 })
        .then(setResults, report)
        .finally(() => setSearching(false));
    }, 300);
    return () => clearTimeout(searchTimer.current);
  }, [chat, words, version, report]);

  async function create(under: string) {
    const path = await askText({
      title: 'New file',
      label: 'Path, relative to the workspace',
      initial: under,
      verb: 'Create',
      validate: (v) => {
        const clean = v.trim();
        if (!clean) return null;
        if (clean.startsWith('/') || clean.split('/').some((part) => part === '..' || part === '.'))
          return 'A relative path inside the workspace: no leading /, no ..';
        return null;
      },
    });
    if (path) onOpen(path);
  }

  async function upload(e: ChangeEvent<HTMLInputElement>) {
    const files = Array.from(e.target.files ?? []);
    e.target.value = '';
    for (const file of files) {
      try {
        const r = await api.uploadWorkspaceFile(chat, file);
        toast(`Attached ${r.path}`, 'ok');
      } catch (err) {
        report(err);
      }
    }
    void refresh();
  }

  const visible = useMemo(
    () =>
      orderTree(entries ?? []).filter((entry) => {
        // A collapsed folder hides what is inside it, folders included.
        for (const folder of foldersOf(entry.path)) {
          if (collapsed[folder] && folder !== entry.path) return false;
        }
        return true;
      }),
    [entries, collapsed],
  );

  const failed = results?.modes[0].startsWith('failed') ?? false;

  return (
    <>
      <label className="ws-search">
        <Search size={14} />
        <input
          className="input"
          spellCheck={false}
          value={query}
          placeholder="Search the workspace — words, another language, kube*"
          aria-label="Search the workspace"
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Escape') setQuery('');
          }}
        />
        {searching && <Spinner size={12} />}
        {words && !searching && (
          <button type="button" data-tip="Clear the search" aria-label="Clear the search" onClick={() => setQuery('')}>
            <X size={13} />
          </button>
        )}
      </label>

      {words && results && (
        <div className="ws-results" aria-live="polite">
          <div className="ws-results-head num">
            {failed
              ? results.modes[0]
              : `${results.files} file${results.files === 1 ? '' : 's'}, ${results.passages} passage${results.passages === 1 ? '' : 's'}${
                  results.modes[0] === 'fuzzy' ? ' · fuzzy' : ''
                } · index ${results.index.files} files · ${results.took_ms} ms${results.index.rebuilt ? ' · rebuilt' : ''}`}
          </div>
          {results.hits.length === 0 ? (
            <p className="panel-note">Nothing matched. Try other words, or the other language.</p>
          ) : (
            <ul className="plain-list ws-hits">
              {results.hits.map((hit) => (
                <li key={hit.path}>
                  <button
                    type="button"
                    className={cx('ws-hit', activePath === hit.path && 'active')}
                    onClick={() => onOpen(hit.path, hit.first_line)}
                    data-tip={hit.matched.map((m) => `q${m.query} (${m.mode}): ${m.words.join(', ')}`).join(' · ')}
                  >
                    <span className="ws-hit-path mono ellipsis">
                      {hit.path}
                      {crumbsOf(hit) && <span className="ws-hit-crumbs">{crumbsOf(hit)}</span>}
                    </span>
                    <span className="ws-hit-lines num">
                      lines {hit.first_line}–{hit.last_line}
                      {hit.hits_in_file > 1 && ` · +${hit.hits_in_file - 1}`}
                    </span>
                    <span className="ws-hit-snippet">
                      <Emph text={hit.snippet.split('\n').slice(0, 3).join('\n')} />
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {words && !results && searching && <p className="panel-note">Searching…</p>}

      {!words && (
        <>
          <div className="row-actions ws-tools">
            <Button size="s" icon={<Plus size={14} />} onClick={() => void create('memory/new-note.md')}>
              New note
            </Button>
            <Button size="s" icon={<Plus size={14} />} onClick={() => void create('scripts/new-file.sh')}>
              New file
            </Button>
            <label className="btn btn-default btn-s btn-upload" data-tip="The file lands in attachments/, where the agent is told to look">
              <span className="btn-icon">
                <Upload size={14} />
              </span>
              Attach file
              <input type="file" multiple hidden onChange={(e) => void upload(e)} />
            </label>
            <button type="button" className="icon-btn icon-btn-m" data-tip="Refresh" aria-label="Refresh" onClick={() => void refresh()}>
              <RefreshCw size={14} />
            </button>
          </div>
          {!exists ? (
            <p className="panel-note">The folder does not exist yet; it is made when the agent first needs it.</p>
          ) : !entries ? (
            <p className="panel-note">Loading…</p>
          ) : entries.length === 0 ? (
            <p className="panel-note">Empty. The agent will fill it.</p>
          ) : (
            <ul className="plain-list ws-tree" role="tree">
              {visible.map((e) => {
                const depth = e.path.split('/').length - 1;
                const name = e.path.split('/').pop() ?? e.path;
                if (e.dir) {
                  const shut = !!collapsed[e.path];
                  return (
                    <li
                      key={e.path}
                      role="treeitem"
                      aria-expanded={!shut}
                      data-depth={depth}
                      style={{ paddingLeft: 12 + depth * 14, ['--depth' as string]: String(depth) }}
                    >
                      <button type="button" className="ws-row" onClick={() => setCollapsed({ ...collapsed, [e.path]: !shut })}>
                        <ChevronRight size={12} className={cx('chev', !shut && 'open')} />
                        {shut ? <Folder size={14} /> : <FolderOpen size={14} />}
                        <span className="file-path">{name}</span>
                        {e.path === 'memory' && <span className="badge">notes</span>}
                        {e.path === 'attachments' && <span className="badge">attached</span>}
                      </button>
                    </li>
                  );
                }
                return (
                  <li
                    key={e.path}
                    role="treeitem"
                    data-depth={depth}
                    style={{ paddingLeft: 12 + depth * 14, ['--depth' as string]: String(depth) }}
                  >
                    {e.link ? (
                      <span className="ws-row static" data-tip="A symbolic link: listed, never followed">
                        <Link2 size={14} />
                        <span className="file-path">{name}</span>
                      </span>
                    ) : (
                      <button
                        type="button"
                        className={cx('ws-row', activePath === e.path && 'active')}
                        onClick={() => onOpen(e.path)}
                        data-tip={`${e.path} · ${humanSize(e.size)}`}
                      >
                        {LOOKS_LIKE_CODE.test(e.path) ? <FileCode2 size={14} /> : <FileText size={14} />}
                        <span className={cx('file-path', e.path.startsWith('memory/') && 'memory')}>{name}</span>
                        <span className="file-size num">{humanSize(e.size)}</span>
                      </button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </>
  );
}

/** The editor for one file of the workspace: text in, text out, or a download. */
