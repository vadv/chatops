// The chat's documents, secrets and containers at hand while talking to it: a panel
// that slides in from the right of the thread.

import { FolderOpen, X } from 'lucide-react';
import { lazy, Suspense, useEffect, useMemo, useState } from 'react';
import { cx } from '../../lib/cx';
import { threadsOf, useStoreState } from '../../lib/store';
import { IconButton } from '../ui';
import { ContainersPanel } from './ContainersPanel';
import { SecretsPanel } from './SecretsPanel';
import { WorkspaceTree } from './WorkspaceTree';

// The editor is a weight the page need not carry until a file is opened.
const FileWindow = lazy(() => import('./FileWindow').then((m) => ({ default: m.FileWindow })));

export type Section = 'files' | 'secrets' | 'containers';

/** Other parts of the page ask for the panel. */
const requests = new EventTarget();

/** Open the panel on one of its sections. */
export function openDocuments(section: Section = 'files') {
  requests.dispatchEvent(new CustomEvent('open', { detail: section }));
}

/** Open it, or close it when it is open: what a button in the header does. */
export function toggleDocuments() {
  requests.dispatchEvent(new Event('toggle'));
}

const TABS: Array<[Section, string]> = [
  ['files', 'Files'],
  ['secrets', 'Secrets'],
  ['containers', 'Containers'],
];

export function Documents({ chat }: { chat: string }) {
  const state = useStoreState();
  const [open, setOpen] = useState(false);
  const [section, setSection] = useState<Section>('files');
  const [file, setFile] = useState<{ path: string; line?: number } | null>(null);

  // Files change when notes change and when a turn ends; either moves the stamp.
  const memoryVersion = state.memoryVersion[chat] ?? 0;
  const lastTurn = useMemo(
    () => threadsOf(state, chat).reduce((newest, t) => (t.updated > newest ? t.updated : newest), ''),
    [state, chat],
  );
  const version = `${memoryVersion}:${lastTurn}`;

  useEffect(() => {
    const onOpen = (e: Event) => {
      setSection((e as CustomEvent<Section>).detail);
      setFile(null);
      setOpen(true);
    };
    const onToggle = () => {
      setFile(null);
      setOpen((was) => !was);
    };
    requests.addEventListener('open', onOpen);
    requests.addEventListener('toggle', onToggle);
    return () => {
      requests.removeEventListener('open', onOpen);
      requests.removeEventListener('toggle', onToggle);
    };
  }, []);

  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      // A window of the sheet's own — the editor, a confirmation — takes Escape first:
      // its dialog closes itself, and the sheet stays where it was.
      if (document.querySelector('dialog[open]')) return;
      setFile(null);
      setOpen(false);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open]);

  if (!open) return null;

  return (
    <aside className={cx('sheet', 'sheet-wide')} aria-label="Files, secrets and containers of this chat">
      <header className="sheet-head">
        <div className="sheet-heading">
          <h2>
            <FolderOpen size={15} /> This chat
          </h2>
          <div className="segmented" role="tablist">
            {TABS.map(([id, label]) => (
              <button
                key={id}
                type="button"
                role="tab"
                aria-selected={section === id}
                className={cx(section === id && 'active')}
                onClick={() => setSection(id)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        <IconButton
          label="Close"
          icon={<X size={15} />}
          onClick={() => {
            setFile(null);
            setOpen(false);
          }}
        />
      </header>

      <div className="sheet-body">
        {section === 'files' && (
          <>
            <WorkspaceTree chat={chat} version={version} activePath={file?.path} onOpen={(path, line) => setFile({ path, line })} />
            {file && (
              <Suspense fallback={null}>
                <FileWindow chat={chat} path={file.path} line={file.line} onClose={() => setFile(null)} />
              </Suspense>
            )}
          </>
        )}
        {section === 'secrets' && <SecretsPanel chat={chat} compact />}
        {section === 'containers' && <ContainersPanel chat={chat} bare />}
      </div>
    </aside>
  );
}
