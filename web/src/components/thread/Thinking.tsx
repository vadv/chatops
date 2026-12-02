// The model's reasoning. Open while the turn runs — while it streams and after it is
// over, because a thought of half a second cannot be read as it comes; folded to a
// one-line preview once the turn is over. A click always wins over the default.

import { Brain, ChevronDown, ChevronRight } from 'lucide-react';
import { useState } from 'react';
import { cx } from '../../lib/cx';
import { duration, words } from '../../lib/format';
import { Collapsible } from '../ui';

export function Thinking({
  text,
  live,
  turnLive,
  ms,
  open,
}: {
  text: string;
  live: boolean;
  turnLive: boolean;
  ms?: number | null;
  open: boolean;
}) {
  const [manual, setManual] = useState<boolean | null>(null);
  const expanded = manual ?? (open && (live || turnLive));
  const preview =
    text
      .split('\n')
      .find((line) => line.trim())
      ?.trim() ?? '';
  const count = words(text);

  return (
    <section className={cx('thinking', live && 'live', expanded && 'open')}>
      <button
        type="button"
        className="thinking-head"
        onClick={() => setManual(!expanded)}
        aria-expanded={expanded}
        data-tip={expanded ? 'Fold' : 'Read the reasoning'}
      >
        <Brain size={13} />
        <span className="thinking-label">{live ? 'Thinking' : 'Thought'}</span>
        {!live && ms != null && <span className="thinking-meta">{duration(ms)}</span>}
        {count > 0 && <span className="thinking-meta">{count} words</span>}
        {!expanded && !live && preview && <span className="thinking-preview ellipsis">{preview}</span>}
        {expanded ? <ChevronDown size={13} className="chev" /> : <ChevronRight size={13} className="chev" />}
      </button>
      <Collapsible open={expanded}>
        <div className="thinking-body">
          {live && !text ? (
            <span className="dots" aria-hidden="true">
              <i />
              <i />
              <i />
            </span>
          ) : (
            text
          )}
        </div>
      </Collapsible>
    </section>
  );
}
