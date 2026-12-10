// Markdown as the model wrote it, rendered safely: raw HTML is shown as text,
// links are forced to safe protocols and open in a new tab, and images are never
// fetched automatically (an ops log should not phone home).

import DOMPurify from 'dompurify';
import hljs from 'highlight.js/lib/common';
import { marked } from 'marked';

DOMPurify.addHook('afterSanitizeAttributes', (node) => {
  if ('target' in node) {
    node.setAttribute('target', '_blank');
    node.setAttribute('rel', 'noopener noreferrer');
  }
});

function escapeHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c] as string);
}

// `breaks`: a line break the writer typed is a line break on the page — the operator's
// messages are rendered with the model's, and Shift+Enter should hold.
marked.use({
  gfm: true,
  breaks: true,
  renderer: {
    code(token: { text: string; lang?: string }) {
      const language = (token.lang ?? '').split(/\s+/)[0].toLowerCase();
      const known = language && hljs.getLanguage(language) ? language : '';
      const body = known ? hljs.highlight(token.text, { language: known, ignoreIllegals: true }).value : escapeHtml(token.text);
      // A block comes with its frame — the language and a Copy button — as part of the
      // HTML, not as a change made to the page afterwards: React owns the DOM, and undoes
      // changes made behind its back when it renders the same text again.
      const label = escapeHtml(known || language || 'text');
      return (
        `<div class="codeblock"><div class="codeblock-head"><span class="codeblock-lang">${label}</span>` +
        `<button type="button" class="codeblock-copy">Copy</button></div>` +
        `<pre><code class="hljs${known ? ` language-${known}` : ''}">${body}</code></pre></div>`
      );
    },
    html(token: { text: string }) {
      return escapeHtml(token.text);
    },
    image(token: { href: string; text: string }) {
      const label = token.text || token.href;
      return `<a href="${escapeHtml(token.href)}">${escapeHtml(label)} (image)</a>`;
    },
  },
});

const FORBIDDEN = {
  // `button` is allowed: the only ones that reach the sanitizer are the Copy buttons the
  // code renderer makes — the model's own HTML is escaped before this, never parsed.
  FORBID_TAGS: ['img', 'style', 'form', 'input', 'select', 'textarea', 'iframe', 'object', 'embed', 'svg', 'math', 'link', 'meta', 'base'],
  FORBID_ATTR: ['style'],
};

/**
 * One block of code, highlighted, for a place that is not a message: a call's `script`, its
 * `code`. Same highlighter and the same escape as the message path, so the two cannot drift.
 */
export function codeHtml(text: string, language: string): string {
  const known = language && hljs.getLanguage(language) ? language : '';
  return known ? hljs.highlight(text, { language: known, ignoreIllegals: true }).value : escapeHtml(text);
}

const cache = new Map<string, string>();
const CACHE_LIMIT = 300;

export function renderMarkdown(text: string): string {
  const cached = cache.get(text);
  if (cached !== undefined) return cached;
  const raw = marked.parse(text, { async: false }) as string;
  const clean = DOMPurify.sanitize(raw, FORBIDDEN) as string;
  if (cache.size < CACHE_LIMIT) cache.set(text, clean);
  return clean;
}
