import { useState } from 'react';
import { ChevronRight, Circle, CircleDot, Clock, Paperclip, Zap } from 'lucide-react';

import type { Queued } from '../../lib/types';
import { cx } from '../../lib/cx';
import { Collapsible, IconButton } from '../ui';

/**
 * What is waiting to be said, in the order it will be said.
 *
 * The shape is borrowed from ZCode's queue card (itself a fork of vercel/ai-elements),
 * because it solves the honest-display problem well: a panel of its own above the
 * composer rather than rows loose in the transcript, a count readable at a glance,
 * status carried by an icon and not by colour alone, and a height cap so twenty waiting
 * messages cannot push the conversation off screen.
 *
 * Two things are done differently. Its row actions are `opacity: 0` until you hover, so
 * a keyboard user can focus a button they cannot see; ours stay visible while focused.
 * And it keeps delivered items, struck through, in the same list — here a delivered
 * message becomes an ordinary transcript row instead, because the transcript is the
 * record and this panel is only the waiting room.
 */
export function QueueCard({
  queue,
  onCancel,
  onWithdraw,
}: {
  queue: Queued[];
  onCancel: (id: string) => void;
  /** Put the text back into the composer to be rewritten. */
  /** Take it out of the queue and back to the person typing. */
  onWithdraw: (item: Queued) => void;
}) {
  const [open, setOpen] = useState(true);
  if (queue.length === 0) return null;

  return (
    <section className="queue-card" aria-label={`${queue.length} queued`}>
      <button type="button" className="queue-head" onClick={() => setOpen(!open)} aria-expanded={open}>
        <ChevronRight size={12} className={cx('queue-caret', open && 'open')} />
        <span>
          {queue.length} {queue.length === 1 ? 'message' : 'messages'} queued
        </span>
      </button>

      <Collapsible open={open}>
        <ul className="queue-list">
          {queue.map((item, i) => {
            const cuts = item.when === 'interrupt';
            return (
              <li key={item.id} className="queue-item">
                <span className={cx('queue-mark', cuts ? 'cuts' : i === 0 && 'next')}>
                  {cuts ? <Zap size={11} /> : i === 0 ? <CircleDot size={11} /> : <Circle size={11} />}
                  <span className="sr-only">{cuts ? 'cuts in front' : i === 0 ? 'next' : 'waiting'}</span>
                </span>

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
                        <span className="queue-tag">
                          <Zap size={10} /> stops the current turn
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
                  <IconButton
                    label="Take it back"
                    size="s"
                    icon={<ChevronRight size={12} className="flip" />}
                    onClick={() => onWithdraw(item)}
                  />
                  <IconButton label="Drop it" size="s" danger icon={<span className="queue-x">×</span>} onClick={() => onCancel(item.id)} />
                </span>
              </li>
            );
          })}
        </ul>
      </Collapsible>
    </section>
  );
}
