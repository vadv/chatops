// Auto-open thoughts show the end of the text. A manual opening always shows all of it.

import { Brain, ChevronDown, ChevronRight } from 'lucide-react';
import { useLayoutEffect, useRef, useState } from 'react';
import { cx } from '../../lib/cx';
import { duration, words } from '../../lib/format';
import { Collapsible } from '../ui';

export function Thinking({
  text,
  live,
  paused = false,
  onPin,
  ms,
  open,
}: {
  text: string;
  live: boolean;
  paused?: boolean;
  onPin?: (full: boolean) => void;
  ms?: number | null;
  open: boolean;
}) {
  const [manual, setManual] = useState<boolean | null>(null);
  const expanded = manual ?? open;
  const tail = expanded && !manual;
  // Replacing even one text node clears the browser's selection. Hold its size and contents together.
  const [held, setHeld] = useState<{ text: string; live: boolean } | null>(null);
  if (paused && expanded && !held) setHeld({ text, live });
  if ((!paused || !expanded) && held) setHeld(null);
  const body = held?.text ?? text;
  const count = words(body);
  const viewport = useRef<HTMLDivElement>(null);
  const [clipped, setClipped] = useState(false);

  function choose(full: boolean) {
    if (full || manual) onPin?.(full);
    setManual(full);
  }

  // Measure rendered lines, including wraps and changes in the available width.
  useLayoutEffect(() => {
    const el = viewport.current;
    if (!el || !tail || paused) return;
    const follow = () => {
      el.scrollTop = el.scrollHeight;
      setClipped(el.scrollHeight > el.clientHeight + 1);
    };
    follow();
    const observer = new ResizeObserver(follow);
    observer.observe(el);
    observer.observe(el.firstElementChild!);
    return () => observer.disconnect();
  }, [tail, paused]);

  return (
    <section className={cx('thinking', live && 'live', expanded && 'open')}>
      <button
        type="button"
        className="thinking-head"
        onClick={() => choose(!expanded)}
        aria-expanded={expanded}
        data-tip={expanded ? 'Fold' : 'Read the reasoning'}
      >
        <Brain size={13} />
        <span className="thinking-label">{live ? 'Thinking' : 'Thought'}</span>
        {!live && ms != null && <span className="thinking-meta">{duration(ms)}</span>}
        {(live || expanded) && count > 0 && <span className="thinking-meta">{count} words</span>}
        {expanded ? <ChevronDown size={13} className="chev" /> : <ChevronRight size={13} className="chev" />}
      </button>
      <Collapsible open={expanded}>
        {tail && clipped && (
          <button type="button" className="thinking-more" onClick={() => choose(true)}>
            Show full reasoning
          </button>
        )}
        <div className="thinking-body">
          <div ref={viewport} className={cx(tail && 'thinking-tail', (held?.live ?? live) && 'current')}>
            <div>
              {live && !body ? (
                <span className="dots" aria-hidden="true">
                  <i />
                  <i />
                  <i />
                </span>
              ) : (
                body
              )}
            </div>
          </div>
        </div>
      </Collapsible>
    </section>
  );
}
