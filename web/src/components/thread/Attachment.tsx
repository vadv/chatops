// An image the operator attached to a message, as the page shows it: a thumbnail in
// the bubble, the whole image on a click.

import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { toast } from '../../lib/toasts';
import { Modal } from '../ui';

/** The file's bytes as a URL the page can show, for as long as the component lives. */
function useObjectUrl(chat: string, path: string): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let made: string | null = null;
    let alive = true;
    api.workspaceFileRaw(chat, path).then(
      (blob) => {
        if (!alive) return;
        made = URL.createObjectURL(blob);
        setUrl(made);
      },
      (err) => toast(messageOf(err), 'error'),
    );
    return () => {
      alive = false;
      if (made) URL.revokeObjectURL(made);
    };
  }, [chat, path]);
  return url;
}

export function AttachedImage({ chat, path }: { chat: string; path: string }) {
  const url = useObjectUrl(chat, path);
  const [open, setOpen] = useState(false);
  const name = path.split('/').pop() ?? path;
  if (!url) return null;
  return (
    <>
      <button type="button" className="attached" data-tip={name} aria-label={`Open ${name}`} onClick={() => setOpen(true)}>
        <img src={url} alt={name} />
      </button>
      {open && (
        <Modal open wide onClose={() => setOpen(false)} title={<span className="mono">{name}</span>}>
          <img className="attached-full" src={url} alt={name} />
        </Modal>
      )}
    </>
  );
}
