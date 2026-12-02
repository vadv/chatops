// A way from a text field into the editor window: the field's text opens there, in its
// language, and comes back when it is saved in the window.

import { SquarePen } from 'lucide-react';
import { lazy, Suspense, useState, type MouseEvent } from 'react';
import type { Language } from '../../lib/languageOf';
import { Modal } from './Dialog';
import { Button } from './Button';

const EditorWindow = lazy(() => import('./EditorWindow').then((m) => ({ default: m.EditorWindow })));

export function EditorLauncher({
  value,
  onApply,
  title,
  path,
  language = 'markdown',
  label = 'Open in editor',
}: {
  value: string;
  /** The text as saved in the window: it becomes the field's. */
  onApply: (text: string) => void;
  title: string;
  path?: string;
  language?: Language;
  label?: string;
}) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState('');

  function launch(e: MouseEvent) {
    // Inside a <label>, a click would also reach the field; this one is for the window.
    e.preventDefault();
    setDraft(value);
    setOpen(true);
  }

  return (
    <>
      <Button size="s" variant="ghost" icon={<SquarePen size={12} />} onClick={launch} className="field-launch" data-tip={label}>
        {label}
      </Button>
      {open && (
        <Suspense
          fallback={
            <Modal open title="Loading the editor…" onClose={() => setOpen(false)}>
              <p className="panel-note">A moment.</p>
            </Modal>
          }
        >
          <EditorWindow
            open
            title={title}
            path={path}
            language={language}
            value={draft}
            onChange={setDraft}
            dirty={draft !== value}
            onClose={() => setOpen(false)}
            onSave={() => {
              onApply(draft);
              setOpen(false);
            }}
            saveLabel="Apply"
          />
        </Suspense>
      )}
    </>
  );
}
