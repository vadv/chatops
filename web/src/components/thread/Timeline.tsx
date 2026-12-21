// The timeline itself: every block that earns a row, the row a folded turn stands in for, the
// line that says the turn is still working, and the retry a failed turn leaves behind. Moved out
// of ThreadView.tsx unchanged, except that the names the view owns arrive as props.

import { RotateCcw } from 'lucide-react';
import { type ReactElement } from 'react';
import { Markdown } from '../Markdown';
import { openInjections } from '../injections/Injections';
import { type AssistantBlock, type Block, type Job } from '../../lib/types';
import { Button } from '../ui';
import { Attachment } from './Attachment';
import { MessageHead } from './MessageHead';
import { Divider, jobOf, type Layout, Notice, Row, stepsOf, TurnSummary } from './TimelineRows';

export type TimelineProps = {
  id: string;
  layout: Layout[];
  folds: Array<{ fold?: number; into?: number[] }>;
  noticeRuns: Array<{ first: number; count: number; last: number }>;
  /** Draws one assistant step as a row, folded or not — the view's own stepRow. */
  step: (block: AssistantBlock, key: number) => ReactElement;
  jobs: Record<string, Job>;
  chatId: string;
  running: boolean;
  streaming: boolean;
  last?: Block;
  phase?: string | null;
  retryable: boolean;
  older: number;
  hasMore: boolean;
  onMore: () => void;
  onRetry: () => void;
};

export function Timeline({
  id,
  layout,
  folds,
  noticeRuns,
  step,
  jobs,
  chatId,
  running,
  streaming,
  last,
  phase,
  retryable,
  older,
  hasMore,
  onMore,
  onRetry,
}: TimelineProps) {
  // A manual fold keeps the turn idle, so the working row keys on the phase too, not just on
  // `running`; otherwise folding would be invisible outside the Context popover.
  const compacting = phase === 'compacting';
  return (
    <ol className="timeline">
      {(older > 0 || hasMore) && (
        <li className="tl-more">
          <button type="button" className="btn btn-default btn-s" onClick={() => onMore()}>
            Load older messages{older > 0 ? ` (${older} more)` : ''}
          </button>
        </li>
      )}

      {layout.flatMap(({ block: b, time, what }, i): ReactElement[] => {
        const rows: ReactElement[] = [];
        // The steps a finished turn folded (§8.7): one row stands in for the first of
        // them, and the rest — with their dividers — are not drawn at all.
        const fold = folds[i]?.fold;
        if (fold !== undefined && i !== fold) return rows;
        // The divider belongs to the first row of the turn, folded or not: a retry hours
        // later would otherwise lose the `4 h of nothing` above it.
        if (what) rows.push(<Divider key={`gap-${b.seq}`} what={what} />);
        if (fold !== undefined) {
          rows.push(<TurnSummary key={`steps-${b.seq}`} steps={stepsOf(folds, layout, i)} time={time} step={step} />);
          return rows;
        }
        // A `tool` block is shown inside the card of the call it answers, never on
        // its own line — so it is the one kind that adds no row.
        if (b.kind === 'user' && b.job) {
          // A message that came from an injection, not from a person: the job's own
          // bar, and its name opens the job (§8.2).
          rows.push(
            <Row key={b.seq} seq={b.seq} ts={b.ts} kind="injection" mark="injection" time={time}>
              <div className="injection">
                <div className="injection-head">
                  <span aria-hidden="true">◷</span>
                  <span className="injection-what">{b.job_kind === 'script' ? 'script' : 'injection'}</span>
                  <button type="button" onClick={() => openInjections(jobOf(jobs, b.job))}>
                    {b.job_name}
                  </button>
                </div>
                <div className="injection-text">{b.text}</div>
              </div>
            </Row>,
          );
        } else if (b.kind === 'user') {
          rows.push(
            <Row key={b.seq} seq={b.seq} ts={b.ts} kind="user" mark="user" time={time}>
              <MessageHead who="You" text={b.text} />
              <div className="user-msg">
                <Markdown text={b.text} />
                {b.attachments && b.attachments.length > 0 && (
                  <div className="msg-attachments">
                    {b.attachments.map((path) => (
                      <Attachment key={path} chat={chatId} path={path} />
                    ))}
                  </div>
                )}
              </div>
            </Row>,
          );
        } else if (b.kind === 'system') {
          // The same failure twice is one notice with a count (§8.8). A notice that is
          // not a failure is never folded: it has no run to be folded into, and dropping
          // it would take the news with it.
          const runs = b.code === 'error' ? noticeRuns : [];
          const found = runs.find((r) => r.first === i);
          if (runs.length > 0 && !found) return rows;
          const run = found ?? { first: i, count: 1, last: i };
          const end = layout[run.last];
          rows.push(
            <Notice
              key={b.seq}
              block={b}
              run={run}
              span={[layout[run.first].block.ts, end.block.ts]}
              time={layout[run.first].time}
              id={id}
            />,
          );
        } else if (b.kind === 'assistant') {
          rows.push(step(b, time ? 0 : 1));
        }
        return rows;
      })}

      {(running || compacting) && !streaming && (
        <Row seq={last?.seq ?? 0} ts={last?.ts ?? ''} kind="work" mark="work" time={true} live>
          <div className="working">
            <span className="shimmer">{WORKING[phase ?? ''] ?? 'Working…'}</span>
          </div>
        </Row>
      )}

      {retryable && (
        <li className="tl-retry">
          <Button icon={<RotateCcw size={14} />} onClick={() => onRetry()}>
            Try again
          </Button>
        </li>
      )}
    </ol>
  );
}

const WORKING: Record<string, string> = {
  generating: 'Waiting for the model…',
  tools: 'Running tools…',
  compacting: 'Folding older blocks into the digest…',
};
