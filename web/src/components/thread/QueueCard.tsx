import { useState } from 'react';
import { ChevronDown, Clock, CornerUpLeft, Paperclip, Trash2, Zap } from 'lucide-react';
import type { Queued } from '../../lib/types';
import { cx } from '../../lib/cx';
import { Collapsible, IconButton } from '../ui';

/**
 * What is waiting to be said, in the order it will be said.
 *
 * It borrows two things from the rest of this app rather than inventing a widget. State
 * is a bar inset into the left edge, the way a tool card says running / ok / fail — no
 * extra column, no layout shift. And the rows are the operator's own words, so they wear
 * the operator's own blue, faintly, the way a sent message does; a queued one is the same
 * object not yet lit.
 *
 * The panel has no frame of its own. It sits on the composer's own gradient, so the two
 * read as one device: what is waiting, and what you are typing.
 *
 * The shape of the list — a count, a fold, a height cap, actions that appear when you get
 * near them — is borrowed from ZCode's queue panel (a fork of vercel/ai-elements). Its
 * hover-only actions are `opacity: 0`, which leaves a keyboard user able to focus a button
 * they cannot see; ours stay visible while focused.
 */
export function QueueCard({
  queue,
  onCancel,
  onWithdraw,
}: {
  queue: Queued[];
  onCancel: (id: string) => void;
  /** Take it out of the queue and back to the person typing. */
  onWithdraw: (item: Queued) => void;
}) {
  const [open, setOpen] = useState(true);
  if (queue.length === 0) return null;
  // One message does not need a heading explaining that there is one message.
  const many = queue.length > 1;

  return (
    <section className="queue-card" aria-label={`${queue.length} queued`}>
      {many && (
        <button type="button" className="queue-head" onClick={() => setOpen(!open)} aria-expanded={open}>
          <ChevronDown size={12} className={cx('queue-caret', !open && 'closed')} />
          <span>
            {queue.length} {queue.length === 1 ? 'message' : 'messages'} queued
          </span>
        </button>
      )}

      <Collapsible open={open}>
        <ul className="queue-list">
          {queue.map((item, i) => {
            const cuts = item.when === 'interrupt';
            return (
              <li key={item.id} className={cx('queue-item', cuts ? 'cuts' : i === 0 ? 'next' : 'later')}>
                <span className="sr-only">{cuts ? 'cuts in front' : i === 0 ? 'next' : 'waiting'}</span>

                <div className="queue-body">
                  <span className="queue-text">{item.text || <em>no text</em>}</span>
                  {(item.job || cuts) && (
                    <span className="queue-note">
                      {item.job && (
                        <span className="queue-tag">
                          <Clock size={10} /> {item.job.name}
                        </span>
                      )}
                      {cuts && (
                        <span className="queue-tag cut">
                          <Zap size={10} /> stops the running turn
                        </span>
                      )}
                    </span>
                  )}
                  {item.attachments && item.attachments.length > 0 && (
                    <span className="queue-files">
                      {item.attachments.map((path) => (
                        <span key={path} className="queue-file">
                          <Paperclip size={10} />
                          {path.split('/').pop()}
                        </span>
                      ))}
                    </span>
                  )}
                </div>

                <span className="queue-actions">
                  <IconButton label="Take it back" size="s" icon={<CornerUpLeft size={13} />} onClick={() => onWithdraw(item)} />
                  <IconButton label="Drop it" size="s" danger icon={<Trash2 size={13} />} onClick={() => onCancel(item.id)} />
                </span>
              </li>
            );
          })}
        </ul>
      </Collapsible>
    </section>
  );
}
