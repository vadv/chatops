// Markdown as the model wrote it, rendered safely (see lib/markdown). Code blocks come
// with their frame from the renderer; a caret marks text still streaming.

import { memo, type MouseEvent, useEffect, useMemo, useRef } from 'react';
import { copyText } from '../lib/clipboard';
import { renderMarkdown } from '../lib/markdown';
import { decodeLinkHref, localFilePath } from '../lib/localFiles';

export const Markdown = memo(function Markdown({
  text,
  caret = false,
  onLocalLink,
}: {
  text: string;
  caret?: boolean;
  /** A relative link to a workspace file: the caller decides what opens, because the
   *  page must not navigate away or fetch it without the operator's key. */
  onLocalLink?: (path: string) => void;
}) {
  const html = useMemo(() => renderMarkdown(text), [text]);
  const ref = useRef<HTMLDivElement>(null);

  // One listener for every Copy button and every link: the HTML is the renderer's, not React's.
  const onClick = async (e: MouseEvent<HTMLDivElement>) => {
    // A link to a local file is the caller's to take: navigating there would leave the
    // page, and fetching it here would carry no key.
    if (onLocalLink) {
      const anchor = (e.target as HTMLElement).closest<HTMLAnchorElement>('a');
      const path = anchor ? localFilePath(decodeLinkHref(anchor.getAttribute('href') ?? '')) : null;
      if (anchor && path) {
        e.preventDefault();
        onLocalLink(path);
        return;
      }
    }
    const button = (e.target as HTMLElement).closest<HTMLButtonElement>('.codeblock-copy');
    if (!button) return;
    const code = button.closest('.codeblock')?.querySelector('pre code');
    try {
      await copyText(code?.textContent ?? '');
      button.textContent = 'Copied';
    } catch {
      button.textContent = 'Press ⌘C';
    }
    setTimeout(() => (button.textContent = 'Copy'), 1200);
  };

  // The caret is the one thing added to the tree by hand; it moves with the text, and
  // the effect runs again whenever that happens.
  useEffect(() => {
    const root = ref.current;
    if (!root || !caret) return;
    const last = root.lastElementChild;
    const inline = last && /^(P|H[1-6]|LI|TD|TH)$/.test(last.tagName);
    const cursor = document.createElement('span');
    cursor.className = 'caret';
    cursor.setAttribute('aria-hidden', 'true');
    (inline ? last : root)?.appendChild(cursor);
    return () => cursor.remove();
  }, [html, caret]);

  return <div ref={ref} className="md" onClick={onClick} dangerouslySetInnerHTML={{ __html: html }} />;
});
