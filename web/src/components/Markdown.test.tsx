// Markdown as rendered on the page: a header on every code block, a caret while it
// streams, and what the renderer refuses (markup, images) still refused.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { Markdown } from './Markdown';

// A fence needs real newlines; written this way so the source stays on one line.
const NL = String.fromCharCode(10);

describe('Markdown', () => {
  it('puts a header with the language and a copy button on a code block', () => {
    const { container } = render(<Markdown text={'Before.\n\n```bash\necho hi\n```\n\nAfter.'} />);
    const block = container.querySelector('.codeblock')!;
    expect(block.querySelector('.codeblock-lang')).toHaveTextContent('bash');
    expect(block.querySelector('.codeblock-copy')).toHaveTextContent('Copy');
    expect(block.querySelector('code')).toHaveTextContent('echo hi');
    expect(block.querySelector('.hljs-built_in')).toHaveTextContent('echo');
    expect(screen.getByText('Before.')).toBeInTheDocument();
    expect(screen.getByText('After.')).toBeInTheDocument();
  });

  it('names a block without a language "text", and keeps its frame when rendered again', () => {
    const text = '```' + String.fromCharCode(10) + 'plain' + String.fromCharCode(10) + '```';
    const { container, rerender } = render(<Markdown text={text} />);
    expect(container.querySelectorAll('.codeblock')).toHaveLength(1);
    expect(container.querySelector('.codeblock-lang')).toHaveTextContent('text');
    rerender(<Markdown text={text} />);
    expect(container.querySelectorAll('.codeblock')).toHaveLength(1);
    expect(container.querySelector('.codeblock-copy')).toHaveTextContent('Copy');
  });

  it('marks the end of the text while it streams', () => {
    const { container, rerender } = render(<Markdown text="Still wri" caret />);
    expect(container.querySelector('.caret')).toBeInTheDocument();
    rerender(<Markdown text="Still writing." />);
    expect(container.querySelector('.caret')).not.toBeInTheDocument();
  });

  it('shows what the model wrote as markup as text, and images as links', () => {
    const { container } = render(<Markdown text={'<script>alert(1)</script>\n\n![x](https://e.com/a.png)'} />);
    expect(container.querySelector('script')).not.toBeInTheDocument();
    expect(container.querySelector('img')).not.toBeInTheDocument();
    expect(screen.getByText(/alert\(1\)/)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: /image/ })).toHaveAttribute('href', 'https://e.com/a.png');
  });

  it('copies the block on its Copy button', async () => {
    const write = vi.fn().mockResolvedValue(undefined);
    Object.assign(navigator, { clipboard: { writeText: write } });
    const { container } = render(<Markdown text={'```bash' + NL + 'echo hi' + NL + '```'} />);
    fireEvent.click(container.querySelector('.codeblock-copy')!);
    // Exactly what the block holds.
    expect(write).toHaveBeenCalledWith('echo hi');
    await waitFor(() => expect(container.querySelector('.codeblock-copy')).toHaveTextContent('Copied'));
  });

  it('says so when the clipboard is out of reach', async () => {
    Object.assign(navigator, { clipboard: { writeText: vi.fn().mockRejectedValue(new Error('denied')) } });
    const { container } = render(<Markdown text={'```' + NL + 'x' + NL + '```'} />);
    fireEvent.click(container.querySelector('.codeblock-copy')!);
    await waitFor(() => expect(container.querySelector('.codeblock-copy')).toHaveTextContent('Press ⌘C'));
  });

  it('hands a link to a local file to the caller instead of navigating away', () => {
    const opened: string[] = [];
    const { container } = render(
      <Markdown text="[отчёт](reports/file.md) и [external](https://example.com/x.md)" onLocalLink={(path) => opened.push(path)} />,
    );
    const [local, external] = container.querySelectorAll('a');
    // The click is taken, and the page does not follow the link.
    const click = new MouseEvent('click', { bubbles: true, cancelable: true });
    local.dispatchEvent(click);
    expect(click.defaultPrevented).toBe(true);
    expect(opened).toEqual(['reports/file.md']);
    // An external link is left alone: not the caller's, and still a plain link.
    expect(external).toHaveAttribute('href', 'https://example.com/x.md');
    expect(opened).toEqual(['reports/file.md']);
  });

  it('decodes a percent-encoded href once, so the link and the card resolve the same file', () => {
    const opened: string[] = [];
    const { container } = render(
      <Markdown text="[отчёт](%D0%BE%D1%82%D1%87%D1%91%D1%82.md) [report](my%20report.md)" onLocalLink={(path) => opened.push(path)} />,
    );
    const [cyrillic, report] = container.querySelectorAll('a');
    cyrillic.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
    report.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
    expect(opened).toEqual(['отчёт.md', 'my report.md']);
  });
});
