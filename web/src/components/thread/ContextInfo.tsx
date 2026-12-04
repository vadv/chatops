// What the context holds, read under the composer next to the model: how full the window
// is, and — opened — which pieces of the next prompt take the room.

import { ChevronDown, Gauge } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { api } from '../../lib/api';
import { compact } from '../../lib/format';
import type { ContextReport } from '../../lib/types';
import { Menu } from '../ui';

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

export function ContextInfo({
  thread,
  running,
  stamp,
}: {
  thread: string;
  running: boolean;
  /** Changes with the transcript: the numbers are read again. */ stamp: number;
}) {
  const [report, setReport] = useState<ContextReport | null>(null);

  // Fresh once, and again whenever a turn ends. While a turn runs the numbers move with
  // every step, and re-reading them on each of those is noise — but the first reading is
  // taken whatever the turn is doing, so a page opened on a running thread does not sit
  // on "ctx …" until it finishes.
  const read = useRef('');
  useEffect(() => {
    if (running && read.current === thread) return;
    read.current = thread;
    // An information chip never nags: unreadable numbers are simply not shown.
    let gone = false;
    api.context(thread).then(
      (r) => !gone && setReport(r),
      () => !gone && setReport(null),
    );
    return () => {
      gone = true;
    };
  }, [thread, running, stamp]);

  const used = report?.estimated ?? 0;
  const window = report?.window ?? 0;
  const share = window > 0 ? used / window : 0;
  const biggest = Math.max(1, ...(report ? Object.values(report.parts) : [0]));

  return (
    <Menu
      label="What the context holds"
      align="left"
      drop="up"
      keepOpen
      panelClassName="ctx-pop"
      summary={
        <span className="composer-chip opens" data-tip="What the context holds">
          <Gauge size={12} />
          <span className="num">
            ctx {report ? compact(used) : '…'}
            {window > 0 && ` / ${compact(window)}`}
          </span>
          <ChevronDown size={11} className="chev" />
        </span>
      }
    >
      {report && (
        <>
          <div className="ctx-head">
            <span>Context</span>
            <span className="num">
              {(share * 100).toFixed(share < 0.1 ? 1 : 0)}% of {compact(window)}
            </span>
          </div>
          <div className="ctx-bar">
            <span style={{ width: `${Math.min(100, share * 100).toFixed(2)}%` }} />
          </div>
          <ul className="ctx-parts">
            {PIECES.map(([key, label, note]) => {
              const tokens = report.parts[key];
              return (
                <li key={key}>
                  <span className="ctx-part-label">{label}</span>
                  <span className="ctx-part-bar">
                    <span style={{ width: `${((tokens / biggest) * 100).toFixed(1)}%` }} />
                  </span>
                  <span className="ctx-part-value num">{tokens > 0 ? compact(tokens) : '—'}</span>
                  {note && tokens > 0 && <span className="ctx-part-note">{note}</span>}
                </li>
              );
            })}
          </ul>
          <p className="ctx-foot">
            An estimate of the next prompt; {compact(report.reply)} tokens are kept free for the reply
            {report.reported != null && `; the last one was ${compact(report.reported)} as the model server counted them`}. As the window
            fills up, older turns fold into the digest.
          </p>
        </>
      )}
    </Menu>
  );
}
