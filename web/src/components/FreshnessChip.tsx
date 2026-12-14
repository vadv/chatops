// The one place that admits the screen may be behind the service. Nothing renders while the event
// stream is connected: an always-on status light is one nobody reads, and this exists for the
// moment when reading it matters.

import { CloudOff, RefreshCw } from 'lucide-react';
import { useEffect, useState } from 'react';
import { messageOf } from '../lib/api';
import { duration, utcClock } from '../lib/format';
import { freshness } from '../lib/fresh';
import { store, useStoreState } from '../lib/store';
import { toast } from '../lib/toasts';

export function FreshnessChip() {
  const { stream } = useStoreState();
  const [now, setNow] = useState(() => Date.now());
  const fresh = freshness(stream, now);

  // Only the two warning states have a clock to keep, so only they cost a timer.
  useEffect(() => {
    if (fresh.kind === 'ok') return;
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [fresh.kind]);

  if (fresh.kind === 'ok' || !stream.readAt) return null;

  if (fresh.kind === 'reconnecting') {
    return (
      <span className="fresh reconnecting" role="status" title="The event stream dropped; the service is being reached again.">
        <RefreshCw size={12} className="fresh-spin" />
        reconnecting {duration(fresh.forMs)}
      </span>
    );
  }

  return (
    <span className="fresh lost" role="status" title="No connection to the service since then — what is on screen is older than it looks.">
      <CloudOff size={12} />
      data from {utcClock(fresh.dataAt)}
      <button type="button" onClick={() => void store.load().catch((err) => toast(`Reload failed: ${messageOf(err)}`, 'error'))}>
        Reload
      </button>
    </span>
  );
}
