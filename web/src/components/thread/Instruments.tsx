// Two instruments for the thread header: what the running turn is doing and how
// fast, and — once anything was folded — the chip that opens the digest. The numbers
// change ten times a second; the slots that hold them keep their size (see thread.css).

import { Layers } from 'lucide-react';
import { stopwatch } from '../../lib/format';
import { phaseLabel } from '../../lib/phases';
import { useNow } from '../ui';

export function StatusInstrument({
  running,
  closed,
  waiting,
  phase,
  since,
  rate,
}: {
  running: boolean;
  closed: boolean;
  waiting: boolean;
  phase?: string | null;
  since: number | null;
  rate: number;
}) {
  // A manual fold runs while the turn is idle, so `phase` — not `running` — is what makes it
  // visible; the pill has to appear on `compacting` even with no turn in flight.
  const compacting = phase === 'compacting';
  const now = useNow(100, running || compacting);

  if (running) {
    return (
      <span className="status running" role="status" data-tip="The turn goes on whether or not this page is open">
        <span className="pulse" />
        <span className="status-phase">{phaseLabel(phase)}</span>
        {since !== null && <span className="status-time num">{stopwatch(now - since)}</span>}
        <span className="status-rate num">~{rate} tok/s</span>
      </span>
    );
  }
  if (compacting) {
    return (
      <span className="status" role="status" data-tip="Folding older blocks into the digest; the turn waits for it">
        <span className="pulse" />
        <span className="status-phase">{phaseLabel(phase)}</span>
      </span>
    );
  }
  if (closed) return <span className="status closed">closed</span>;
  if (waiting) {
    return (
      <span className="status waiting" role="status">
        waiting for you
      </span>
    );
  }
  return null;
}

/** Shown once anything has been folded: opens the digest. */
export function DigestChip({ upto, onOpen }: { upto: number; onOpen: () => void }) {
  return (
    <button
      type="button"
      className="digest-chip"
      onClick={onOpen}
      data-tip={`Blocks 1–${upto} were folded into a summary the model still remembers`}
    >
      <Layers size={11} /> digest #1–#{upto}
    </button>
  );
}
