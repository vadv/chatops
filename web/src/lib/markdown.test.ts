// Markdown as the model and the operator write it: highlighted when the language is
// known, escaped when it is not, and never a way to put markup or a fetch on the page.

import { describe, expect, it } from 'vitest';
import { renderMarkdown } from './markdown';

describe('renderMarkdown', () => {
  it('highlights a code block whose language it knows, and names the language', () => {
    const html = renderMarkdown('```bash\necho "hi"\n```');
    expect(html).toContain('<pre><code class="hljs language-bash">');
    expect(html).toContain('hljs-string');
    expect(html).toContain('<span class="hljs-string">"hi"</span>');
  });

  it('shows an unknown language as text, escaped, without colouring', () => {
    const html = renderMarkdown('```klingon\n<script>alert(1)</script>\n```');
    expect(html).toContain('class="hljs"');
    expect(html).not.toContain('language-');
    expect(html).toContain('&lt;script&gt;');
    expect(html).not.toContain('<script');
  });

  it('takes the first word of the language line and lowercases it', () => {
    const html = renderMarkdown('```Python title=x\npass\n```');
    expect(html).toContain('language-python');
  });

  it('shows raw HTML as text', () => {
    const html = renderMarkdown('<img src=x onerror=alert(1)>\n\n<b>bold?</b>');
    expect(html).not.toContain('<img');
    expect(html).not.toContain('<b>');
    expect(html).toContain('&lt;b&gt;');
  });

  it('turns an image into a link that is never fetched', () => {
    const html = renderMarkdown('![alt](https://example.com/a.png)');
    expect(html).not.toContain('<img');
    expect(html).toContain('href="https://example.com/a.png"');
    expect(html).toContain('(image)');
  });

  it('opens links away from the page, without a way back in', () => {
    const html = renderMarkdown('[x](https://example.com)');
    expect(html).toMatch(/<a href="https:\/\/example\.com" target="_blank" rel="noopener noreferrer">/);
  });

  it('keeps a line break the writer typed', () => {
    expect(renderMarkdown('first\nsecond')).toContain('first<br>second');
  });

  it('gives the same string for the same text', () => {
    expect(renderMarkdown('same')).toBe(renderMarkdown('same'));
  });

  it('renders a table, a list and inline code', () => {
    const html = renderMarkdown('| a | b |\n|---|---|\n| 1 | 2 |\n\n- one `x`\n- two');
    expect(html).toContain('<table>');
    expect(html).toContain('<li>one <code>x</code></li>');
  });
});
