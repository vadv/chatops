// The chat's workspace on its home page: the tree of everything the agent owns, with
// the editor for one file under it.

import { FolderOpen } from 'lucide-react';
import { lazy, Suspense, useMemo, useState } from 'react';
import { threadsOf, useStoreState } from '../../lib/store';
import { WorkspaceTree } from './WorkspaceTree';

const FileWindow = lazy(() => import('./FileWindow').then((m) => ({ default: m.FileWindow })));

export function WorkspacePanel({ chat }: { chat: string }) {
  const state = useStoreState();
  const memoryVersion = state.memoryVersion[chat] ?? 0;
  // A finished turn may have changed files: the newest thread stamp moves with it.
  const lastTurn = useMemo(
    () => threadsOf(state, chat).reduce((newest, t) => (t.updated > newest ? t.updated : newest), ''),
    [state, chat],
  );
  const [file, setFile] = useState<{ path: string; line?: number } | null>(null);
  const version = `${memoryVersion}:${lastTurn}`;

  return (
    <section className="panel">
      <div className="panel-head">
        <h2>
          <FolderOpen size={14} /> Workspace
        </h2>
      </div>
      <p className="panel-note">
        The agent&apos;s folder, <code>/workspace</code> in its containers. <code>memory/</code> — notes every thread shares;
        <code>attachments/</code> — what you attach.
      </p>
      <WorkspaceTree chat={chat} version={version} activePath={file?.path} onOpen={(path, line) => setFile({ path, line })} />
      {file && (
        <Suspense fallback={null}>
          <FileWindow chat={chat} path={file.path} line={file.line} onClose={() => setFile(null)} />
        </Suspense>
      )}
    </section>
  );
}
