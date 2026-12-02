// The editor as a window of its own: the text in the middle, the file's name and path
// above, what it is below, and the one thing to do with it — save — on the right. What
// is not saved is asked about before the window closes.

import { Save } from 'lucide-react';
import type { ReactNode } from 'react';
import { confirm } from '../../lib/confirm';
import { LANGUAGE_NAME, type Language } from '../../lib/languageOf';
import { Button } from './Button';
import { Modal } from './Dialog';
import { CodeEditor, type Suggestion } from './CodeEditor';

export function EditorWindow({
  open,
  title,
  path,
  value,
  onChange,
  onSave,
  saveLabel = 'Save',
  onClose,
  language = 'plain',
  suggestions,
  /** Whether the text differs from what is saved; a clean window saves nothing. */
  dirty,
  saving = false,
  /** More to do from here: a test run, a download. */
  actions,
  readOnly = false,
  lineToFocus,
  placeholder,
  label,
}: {
  open: boolean;
  /** The file's name, or what the text is. */
  title: string;
  path?: string;
  value: string;
  onChange: (next: string) => void;
  /** Writes the text where it belongs: to disk, or into the field it came from. */
  onSave: () => void;
  saveLabel?: string;
  onClose: () => void;
  language?: Language;
  suggestions?: Suggestion[];
  dirty: boolean;
  saving?: boolean;
  actions?: ReactNode;
  readOnly?: boolean;
  lineToFocus?: number;
  placeholder?: string;
  label?: string;
}) {
  const lines = value.split('\n').length;

  async function close() {
    if (dirty && !(await confirm('Close without saving? What changed here is lost.', 'Close'))) return;
    onClose();
  }

  function save() {
    if (!dirty || saving || readOnly) return;
    onSave();
  }

  return (
    <Modal
      open={open}
      variant="editor"
      onClose={() => void close()}
      title={
        <>
          <span className="mono editor-title ellipsis">{title}</span>
          {path && <span className="editor-path mono ellipsis">{path}</span>}
          {dirty && <span className="badge dirty">unsaved</span>}
        </>
      }
      footer={
        <>
          <span className="editor-meta num">
            {LANGUAGE_NAME[language]} · {lines} {lines === 1 ? 'line' : 'lines'} · {value.length.toLocaleString()} chars
            {readOnly && ' · read-only'}
          </span>
          <span className="editor-actions">
            {actions}
            <Button variant="ghost" onClick={() => void close()}>
              {dirty ? 'Cancel' : 'Close'}
            </Button>
            {!readOnly && (
              <Button variant="primary" icon={<Save size={13} />} disabled={!dirty || saving} onClick={save}>
                {saveLabel} ⌘S
              </Button>
            )}
          </span>
        </>
      }
    >
      <CodeEditor
        fill
        value={value}
        onChange={onChange}
        onSave={save}
        language={language}
        suggestions={suggestions}
        readOnly={readOnly}
        lineToFocus={lineToFocus}
        placeholder={placeholder}
        label={label ?? title}
      />
    </Modal>
  );
}
