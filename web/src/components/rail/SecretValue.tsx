// One secret's value, in a window of its own (ui-redesign §3): the rail lists the names, and
// this is where a name becomes a value — written, or read once and gone.
//
// The value is never held in the rail. It is fetched when the dialog opens and dropped when it
// closes, so a chat with secrets does not keep them in the DOM behind the thread.

import { Eye, EyeOff } from 'lucide-react';
import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { toast } from '../../lib/toasts';
import { Button, IconButton, Modal } from '../ui';

export function SecretValue({ chat, name, onClose }: { chat: string; name: string; onClose: () => void }) {
  const fresh = name === '';
  const [draft, setDraft] = useState('');
  const [value, setValue] = useState('');
  const [description, setDescription] = useState('');
  const [shown, setShown] = useState(false);
  const report = (err: unknown) => toast(messageOf(err), 'error');

  useEffect(() => {
    if (fresh) return;
    api
      .revealSecret(chat, name)
      .then((r) => {
        setValue(r.value ?? '');
        setDescription(r.description ?? '');
      })
      .catch(report);
  }, [chat, name, fresh]);

  const save = () =>
    void (
      fresh ? api.createSecret(chat, { name: draft.trim(), description, value }) : api.updateSecret(chat, name, { description, value })
    ).then(onClose, report);

  return (
    <Modal
      open
      onClose={onClose}
      title={fresh ? 'New secret' : name}
      variant="wide"
      footer={
        <>
          <Button size="s" onClick={onClose}>
            Close
          </Button>
          <Button size="s" variant="primary" onClick={save} disabled={fresh && !draft.trim()}>
            Save
          </Button>
        </>
      }
    >
      <div className="secret-dialog">
        {fresh && (
          <label className="field">
            <span className="field-label">
              Name
              <span className="field-hint">The name the chat&apos;s containers and the agent see.</span>
            </span>
            <input className="input mono" aria-label="Secret name" value={draft} onChange={(e) => setDraft(e.target.value)} />
          </label>
        )}
        <label className="field">
          <span className="field-label">What it is for</span>
          <input className="input" aria-label="Description" value={description} onChange={(e) => setDescription(e.target.value)} />
        </label>
        <label className="field">
          <span className="field-label">Value</span>
          <span className="field-row">
            <input
              className="input mono"
              type={shown ? 'text' : 'password'}
              aria-label="Value"
              value={value}
              onChange={(e) => setValue(e.target.value)}
            />
            <IconButton
              size="s"
              label={shown ? 'Hide the value' : 'Show the value'}
              icon={shown ? <EyeOff size={14} /> : <Eye size={14} />}
              onClick={() => setShown(!shown)}
            />
          </span>
        </label>
      </div>
    </Modal>
  );
}
