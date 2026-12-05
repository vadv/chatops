// A file the operator attached to a message, as the page shows it: a thumbnail in
// the bubble and the whole picture on a click, or its name when there is nothing
// to picture.

import { useEffect, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { toast } from '../../lib/toasts';
import { Modal } from '../ui';

const PICTURE = /\.(jpe?g|png|gif|webp)$/i;

/** The file's bytes as a URL the page can show, for as long as the component lives. */
function useObjectUrl(chat: string, path: string, show: boolean): string | null {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    if (!show) return;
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
  }, [chat, path, show]);
  return url;
}

export function Attachment({ chat, path }: { chat: string; path: string }) {
  const name = path.split('/').pop() ?? path;
  const picture = PICTURE.test(path);
  const url = useObjectUrl(chat, path, picture);
  const [open, setOpen] = useState(false);
  // Nothing to picture, and no reason to pull 30 MiB through the page to show a
  // name the operator already typed.
  if (!picture) {
    return (
      <span className="msg-file" data-tip={name}>
        {name}
      </span>
    );
  }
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
