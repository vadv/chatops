// The rolling summary of the turns that no longer fit in the context window, read from the
// service when the operator opens it. Moved out of ThreadView.tsx unchanged.

import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { Markdown } from '../Markdown';
import { Modal, Spinner } from '../ui';

export function DigestDialog({ open, id, onClose }: { open: boolean; id: string; onClose: () => void }) {
  const [text, setText] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setText(null);
    api.digest(id).then(
      (d) => setText(d.text),
      (err) => setText(`Could not load the digest: ${messageOf(err)}`),
    );
  }, [open, id]);

  return (
    <Modal open={open} title="Thread digest" onClose={onClose} wide>
      <p className="digest-note">
        A rolling summary of the turns that no longer fit in the context window. The model sees it in their place; the full transcript stays
        on disk.
      </p>
      <div className="digest-text">{text === null ? <Spinner /> : text.trim() ? <Markdown text={text} /> : 'The digest is empty.'}</div>
    </Modal>
  );
}
