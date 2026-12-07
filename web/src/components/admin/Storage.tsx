// What the service is keeping on disk beyond the work itself: the trash it puts things into,
// and the files the operator dragged into chats. Nothing here is removed until the operator
// asks; the buttons say what they will take.

import { useCallback, useEffect, useState } from 'react';
import { Trash2 } from 'lucide-react';
import { api, messageOf } from '../../lib/api';
import { confirm } from '../../lib/confirm';
import { humanSize } from '../../lib/format';
import { toast } from '../../lib/toasts';
import type { StorageReport } from '../../lib/types';
import { Button } from '../ui';

export function Storage() {
  const [report, setReport] = useState<StorageReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      setReport(await api.storage());
    } catch (err) {
      setError(messageOf(err));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  async function act(run: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await run();
      await load();
    } catch (err) {
      setError(messageOf(err));
    } finally {
      setBusy(false);
    }
  }

  const trash = report?.trash ?? { items: 0, bytes: 0 };
  return (
    <section className="panel narrow">
      <div className="panel-head">
        <h2>Storage</h2>
      </div>
      <p className="panel-note">
        Deleted chats and threads stay in the trash, and uploads stay with their chat, until you clear them here.
      </p>

      <div className="storage-row">
        <div>
          <div className="storage-name">Trash</div>
          <div className="storage-note">
            {trash.items} {trash.items === 1 ? 'entry' : 'entries'} · {humanSize(trash.bytes)}
          </div>
        </div>
        <Button
          size="s"
          variant="ghost"
          icon={<Trash2 size={13} />}
          disabled={busy || trash.items === 0}
          onClick={() =>
            void (async () => {
              if (
                !(await confirm(
                  `Empty the trash? ${trash.items} deleted ${trash.items === 1 ? 'entry' : 'entries'} (${humanSize(trash.bytes)}) go for good.`,
                  'Empty',
                ))
              )
                return;
              await act(async () => {
                const done = await api.emptyTrash();
                toast(`${done.removed} removed`, 'ok');
              });
            })()
          }
        >
          Empty
        </Button>
      </div>

      {report && report.chats.length > 0 && (
        <>
          <p className="storage-title">Uploads</p>
          {report.chats.map((chat) => (
            <div className="storage-row" key={chat.id}>
              <div>
                <div className="storage-name">{chat.title || 'Untitled chat'}</div>
                <div className="storage-note">
                  {chat.items} {chat.items === 1 ? 'file' : 'files'} · {humanSize(chat.bytes)}
                </div>
              </div>
              <Button
                size="s"
                variant="ghost"
                icon={<Trash2 size={13} />}
                disabled={busy}
                onClick={() =>
                  void (async () => {
                    if (
                      !(await confirm(
                        `Remove the ${chat.items} uploaded ${chat.items === 1 ? 'file' : 'files'} (${humanSize(chat.bytes)}) of “${chat.title || 'Untitled chat'}”? Messages that name one will say it is gone.`,
                        'Remove',
                      ))
                    )
                      return;
                    await act(async () => {
                      const done = await api.deleteChatAttachments(chat.id);
                      toast(`${done.removed} removed`, 'ok');
                    });
                  })()
                }
              >
                Remove
              </Button>
            </div>
          ))}
        </>
      )}

      {report && report.chats.length === 0 && <p className="storage-note">No uploads kept.</p>}
      {error && (
        <p className="panel-note" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}
