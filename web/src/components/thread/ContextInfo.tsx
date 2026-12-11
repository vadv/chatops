// What the context holds, read under the composer: how full the window is — the ring on the
// one setup button — and, opened, which pieces of the next prompt take the room.

import { useEffect, useRef, useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { cx } from '../../lib/cx';
import { compact } from '../../lib/format';
import { toast } from '../../lib/toasts';
import type { ContextReport } from '../../lib/types';

type Piece = keyof ContextReport['parts'];

/** The pieces in the order the prompt is built: system first, the turn last. */
const PIECES: ReadonlyArray<readonly [Piece, string, string]> = [
  ['instructions', 'System prompt', "the chat's prompt, runtime notes and the memory index"],
  ['tools', 'Tool definitions', 'what the model is told about its tools'],
  ['digest', 'Digest', 'the summary of the turns folded out of the window'],
  ['user', 'Your messages', ''],
  ['assistant', 'Model replies', ''],
  ['reasoning', 'Reasoning', 'replayed only within the turn the model is still in'],
  ['calls', 'Tool calls', 'the arguments'],
  ['results', 'Tool results', 'as sent: large ones cut to head and tail'],
];

/** The share of the window the next prompt takes, 0..1; 0 while the numbers are unread. */
function shareOf(report: ContextReport | null): number {
  return report && report.window > 0 ? Math.min(1, report.estimated / report.window) : 0;
}

/**
 * The context numbers. Fresh once, and again whenever a turn ends. While a turn runs the
 * numbers move with every step, and re-reading them on each of those is noise — but the first
 * reading is taken whatever the turn is doing, so a page opened on a running thread does not
 * sit on an empty ring until it finishes.
 */
export function useContextReport(thread: string, running: boolean, stamp: number | undefined, provider?: string | null) {
  const [report, setReport] = useState<ContextReport | null>(null);
  const read = useRef('');
  useEffect(() => {
    // The window belongs to the provider this thread asks: switching it changes the denominator,
    // so a provider change re-reads the report just as a new block does.
    const key = `${thread}:${provider ?? ''}`;
    if (stamp === undefined || (running && read.current === key)) return;
    read.current = key;
    // An information control never nags: unreadable numbers are simply not shown.
    let gone = false;
    api.context(thread).then(
      (r) => !gone && setReport(r),
      () => !gone && setReport(null),
    );
    return () => {
      gone = true;
    };
  }, [thread, running, stamp, provider]);
  return report;
}

/** The ring alone: how full the window is — amber past 70%, red past 90%. */
export function ContextRing({ report }: { report: ContextReport | null }) {
  const share = shareOf(report);
  return (
    <svg
      className="ctx-ring"
      viewBox="0 0 20 20"
      width="14"
      height="14"
      aria-hidden="true"
      data-level={share > 0.9 ? 'full' : share > 0.7 ? 'high' : 'ok'}
    >
      <circle className="ctx-ring-track" cx="10" cy="10" r="7" fill="none" />
      <circle
        className="ctx-ring-fill"
        cx="10"
        cy="10"
        r="7"
        fill="none"
        pathLength="100"
        strokeDasharray={`${(share * 100).toFixed(2)} 100`}
        transform="rotate(-90 10 10)"
      />
    </svg>
  );
}

/** The numbers behind the ring: the share, the bar, and which pieces of the prompt take the room. */
export function ContextBreakdown({ report, thread }: { report: ContextReport | null; thread: string }) {
  const [folding, setFolding] = useState(false);
  const [folded, setFolded] = useState('');
  if (!report) return;
  // The same fold the engine runs when the window runs out. The numbers refresh on their own:
  // a fold appends a notice block, and the last block is what re-reads them.
  async function fold() {
    setFolding(true);
    try {
      const r = await api.fold(thread);
      setFolded(`Folded through #${r.folded_upto}; the digest is now ${compact(r.digest_tokens)} tokens.`);
    } catch (err) {
      toast(messageOf(err), 'error');
    } finally {
      setFolding(false);
    }
  }
  const share = shareOf(report);
  const biggest = Math.max(1, ...Object.values(report.parts));
  return (
    <>
      <div className="ctx-head">
        <span>Context</span>
        {/* The caveat the footer used to spend a sentence on: these numbers are an estimate, and
            the number in the head is the one place that belongs. */}
        <span className="num" data-tip="An estimate of the next prompt.">
          {(share * 100).toFixed(share < 0.1 ? 1 : 0)}% of {compact(report.window)}
        </span>
      </div>
      <div className="ctx-bar">
        <span style={{ width: `${(share * 100).toFixed(2)}%` }} />
      </div>
      <ul className="ctx-parts">
        {PIECES.map(([key, label, note]) => {
          const tokens = report.parts[key];
          return (
            <li key={key} data-tip={note && tokens > 0 ? note : undefined}>
              <span className="ctx-part-label">{label}</span>
              <span className="ctx-part-bar">
                <span style={{ width: `${((tokens / biggest) * 100).toFixed(1)}%` }} />
              </span>
              <span className="ctx-part-value num">{tokens > 0 ? compact(tokens) : '—'}</span>
            </li>
          );
        })}
      </ul>
      {/* One closing band, not two strips. A lone accent button under a list of numbers is an
          island, and the fine print below it was an orphan; together they are the panel's last
          line, action at the edge. The accent belongs to the state, not to the button: past the
          same four fifths the status line starts saying "fold it", this raises its hand too, and
          below that there is nothing here for the operator to do. */}
      <div className="ctx-fold">
        <span className="ctx-fold-note">
          {folded ||
            `${compact(report.reply)} kept free for the reply${
              report.reported != null ? ` · last counted ${compact(report.reported)}` : ''
            }`}
        </span>
        <button
          type="button"
          className={cx('btn btn-s', share > 0.8 && 'btn-primary')}
          disabled={folding || report.foldable === false}
          /* A fold needs one more whole turn than the verbatim tail keeps, so on a young thread
             the button had nothing to do and every press came back refused. It says so instead.
             `=== false` keeps an older service's payload (no such field) pressing as before. */
          data-tip={
            report.foldable === false
              ? `${report.whole_turns} whole ${report.whole_turns === 1 ? 'turn' : 'turns'} after the digest; the newest three stay verbatim, so a fold needs a fourth.`
              : 'Folds the older blocks into the digest. The newest three turns stay verbatim.'
          }
          onClick={() => void fold()}
        >
          {folding ? 'Compacting…' : 'Compact'}
        </button>
      </div>
    </>
  );
}
