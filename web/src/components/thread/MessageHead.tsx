// The head of a message: who wrote it, and the button that copies it. One head for both
// sides of the thread, so a user line and a model step open the same way.

import { Check, Copy } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { copyText } from '../../lib/clipboard';
import { toast } from '../../lib/toasts';
import { IconButton } from '../ui';

interface Props {
  who: 'You' | 'Assistant';
  text: string;
  /** The message is still streaming: no copy button until it is complete. */
  live?: boolean;
}

export function MessageHead({ who, text, live = false }: Props) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<number | undefined>(undefined);

  // The timer belongs to this head: unmounting mid-feedback must not touch state after.
  useEffect(() => () => window.clearTimeout(timer.current), []);

  const copy = () => {
    void copyText(text).then(
      () => {
        setCopied(true);
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => setCopied(false), 1500);
      },
      () => toast('Could not copy', 'error'),
    );
  };

  return (
    <div className="message-head">
      <span className={who === 'You' ? 'tl-who' : 'step-author'}>{who}</span>
      {text.trim() && !live && (
        <IconButton
          size="s"
          label="Copy message"
          icon={copied ? <Check size={13} /> : <Copy size={13} />}
          className="message-copy"
          onClick={copy}
        />
      )}
    </div>
  );
}
