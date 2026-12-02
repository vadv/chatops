// What a thread with nothing in it yet says: what it is, and a few ways to begin.
// A suggestion only fills the composer, so it can be edited before it is sent.

import { MessageSquare } from 'lucide-react';

const STARTERS: ReadonlyArray<readonly [string, string]> = [
  ['Take stock', 'Look through the memory of this chat and tell me what is already known and what looks stale.'],
  ['Diagnose', 'At 14:10 the API p95 latency jumped from 120 ms to 2.1 s. Help me work out where to look first.'],
  ['Write it down', 'Draft a short runbook for rotating the TLS certificate on the edge proxies and save it to memory.'],
];

export function EmptyThread({ onPick }: { onPick: (text: string) => void }) {
  return (
    <div className="thread-start">
      <div className="thread-start-glyph">
        <MessageSquare size={20} />
      </div>
      <h1>Start a thread</h1>
      <p>One model session with its own context. It keeps working after you leave this page; close it when you are done with it.</p>
      <div className="starters">
        {STARTERS.map(([title, text]) => (
          <button type="button" key={title} className="starter" onClick={() => onPick(text)}>
            <span className="starter-title">{title}</span>
            <span className="starter-text">{text}</span>
          </button>
        ))}
      </div>
    </div>
  );
}
