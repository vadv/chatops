// A file of the chat's workspace in the editor window: its language lit, ⌘S to save it
// where it lives, a download, a delete. Not a text file — said so, with the download.

import { Download, Trash2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { ApiError, api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { languageOf } from '../../lib/languageOf';
import { toast } from '../../lib/toasts';
import { Button, Modal } from '../ui';
import { EditorWindow } from '../ui/EditorWindow';

export function FileWindow({
  chat,
  path,
  line,
  onClose,
  onSaved,
}: {
  chat: string;
  path: string;
  /** The line to put the cursor on, from 1; the start of the file when absent. */
  line?: number;
  onClose: () => void;
  onSaved?: (path: string) => void;
}) {
  const [text, setText] = useState<string | null>(null);
  // What is on disk: the text is dirty when it differs.
  const [disk, setDisk] = useState('');
  const [binary, setBinary] = useState(false);
  const [fresh, setFresh] = useState(false);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    setText(null);
    setBinary(false);
    setFresh(false);
    api.readWorkspaceFile(chat, path).then(
      (r) => {
        if (r.binary) setBinary(true);
        else {
          setText(r.content ?? '');
          setDisk(r.content ?? '');
        }
      },
      (err) => {
        // Not there — even through a folder that does not exist yet: a new file
        // starts empty. Anything else is a real error.
        if (err instanceof ApiError && err.status === 404) {
          setFresh(true);
          setText('');
          setDisk('');
        } else {
          toast(messageOf(err), 'error');
          onClose();
        }
      },
    );
    // The window is made for one file: opened on another, it is made anew.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [chat, path]);

  async function save() {
    if (text === null) return;
    setSaving(true);
    try {
      await api.writeWorkspaceFile(chat, path, text);
      setDisk(text);
      setFresh(false);
      onSaved?.(path);
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setSaving(false);
    }
  }

  async function download() {
    try {
      const blob = await api.workspaceFileRaw(chat, path);
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = path.split('/').pop() ?? path;
      a.click();
      URL.revokeObjectURL(url);
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }

  async function remove() {
    if (!(await confirm(`Delete ${path}?`, 'Delete'))) return;
    try {
      await api.deleteWorkspaceFile(chat, path);
      onSaved?.(path);
      onClose();
    } catch (err) {
      toast(messageOf(err), 'error');
    }
  }

  if (binary) {
    return (
      <Modal
        open
        title={<span className="mono">{path}</span>}
        onClose={onClose}
        footer={
          <Button icon={<Download size={13} />} onClick={() => void download()}>
            Download
          </Button>
        }
      >
        <p className="panel-note">Not a text file: download it to have a look.</p>
      </Modal>
    );
  }

  // Loading: a window of the same shape, so nothing jumps when the text is in.
  const loading = text === null;
  return (
    <EditorWindow
      open
      title={path.split('/').pop() ?? path}
      path={fresh ? `${path} · new` : path}
      language={languageOf(path)}
      value={text ?? ''}
      onChange={setText}
      dirty={text !== null && text !== disk}
      saving={saving}
      onSave={() => void save()}
      onClose={onClose}
      lineToFocus={line ?? 1}
      readOnly={loading}
      actions={
        <>
          {!fresh && (
            <Button size="s" variant="ghost" icon={<Download size={12} />} onClick={() => void download()}>
              Download
            </Button>
          )}
          {!fresh && (
            <Button size="s" variant="ghost" icon={<Trash2 size={12} />} onClick={() => void remove()}>
              Delete
            </Button>
          )}
        </>
      }
    />
  );
}
