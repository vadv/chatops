// Asking the rail to show one thing about one chat (§5.3). The rail is where a chat's files,
// secrets, containers and schedule live now, so anything outside it that wants to show one of
// them asks here rather than opening a surface of its own.

import { useEffect, useState } from 'react';

/** What the rail can be asked to show. */
export type RailSection = 'containers' | 'jobs' | 'files' | 'secrets';

const requests = new EventTarget();

export type RailRequest = { chat: string; section?: RailSection };

/** Open the chat in the rail, unfold that section, and put it under the operator's eye. */
export function openRail(chat: string, section?: RailSection): void {
  requests.dispatchEvent(new CustomEvent<RailRequest>('open', { detail: { chat, section } }));
}

/** The rail's side: what it was last asked to show. */
export function useRailRequest() {
  const [asked, setAsked] = useState<RailRequest | null>(null);
  useEffect(() => {
    const onOpen = (e: Event) => setAsked((e as CustomEvent<RailRequest>).detail);
    requests.addEventListener('open', onOpen);
    return () => requests.removeEventListener('open', onOpen);
  }, []);
  return [asked, setAsked] as const;
}
