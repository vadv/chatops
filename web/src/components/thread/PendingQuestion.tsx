import { useState } from 'react';
import { api, messageOf } from '../../lib/api';
import { toast } from '../../lib/toasts';
import type { PendingQuestion } from '../../lib/types';
import { Button } from '../ui';

/** The in-app half of an actionable notification, including Safari's no-action-buttons path. */
export function PendingQuestionCard({ thread, pending }: { thread: string; pending: PendingQuestion }) {
  const [busy, setBusy] = useState(false);
  async function answer(choice: string) {
    setBusy(true);
    try {
      await api.answerQuestion(thread, pending.id, choice);
      // The thread event removes the card everywhere; no local "resolved" fiction is needed.
    } catch (err) {
      toast(messageOf(err), 'error');
      setBusy(false);
    }
  }
  return (
    <section className="question-card" aria-label="Agent needs an answer">
      <div className="question-kicker">Agent needs an answer</div>
      <div className="question-text">{pending.question}</div>
      {pending.choices.length > 0 && (
        <div className="question-actions">
          {pending.choices.map((choice) => (
            <Button key={choice.id} size="s" disabled={busy} onClick={() => void answer(choice.id)}>
              {choice.title}
            </Button>
          ))}
        </div>
      )}
    </section>
  );
}
