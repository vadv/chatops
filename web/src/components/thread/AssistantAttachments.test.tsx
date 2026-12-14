// Assistant file sharing: cards under a finished answer, bytes only on an explicit
// action, and nothing that points outside the workspace ever becomes a card.

import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AssistantBlock } from '../../lib/types';
import { AssistantStep } from './AssistantStep';
import { AssistantAttachments } from './AssistantAttachments';

const CHAT = 'c1';

/** The workspace as the stubbed API sees it: a path answered with its body, or with a status.
 *  `search` is what the workspace search answers with — the paths it found, in its order;
 *  without it, a search is answered as absent. `listed` is what the workspace listing
 *  answers with — the file paths it has; without it, the listing is empty. */
function mockFetch(files: Record<string, number | string>, search?: string[], listed?: string[]) {
  const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
    const url = new URL(String(input), 'http://localhost');
    if (url.pathname.endsWith('/search')) {
      if (search === undefined) return new Response('not found', { status: 404 });
      const hits = search.map((path) => ({ path }));
      return new Response(JSON.stringify({ hits, files: hits.length, passages: 0, modes: [], took_ms: 0 }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    }
    if (url.pathname.endsWith('/workspace')) {
      const entries = (listed ?? []).map((path) => ({ path, dir: false, link: false, size: 0 }));
      return new Response(JSON.stringify({ entries, exists: true }), { status: 200, headers: { 'Content-Type': 'application/json' } });
    }
    const path = url.searchParams.get('path') ?? '';
    const answer = files[path];
    if (typeof answer === 'number') return new Response('', { status: answer });
    if (answer === undefined) return new Response('not found', { status: 404 });
    return new Response(answer, { status: 200, headers: { 'Content-Type': 'text/markdown' } });
  });
  vi.stubGlobal('fetch', fetchMock);
  return fetchMock;
}

/** What the stubbed API saw, in order: the workspace paths asked for, and each search's query. */
function askedFor(fetchMock: ReturnType<typeof mockFetch>) {
  const urls = fetchMock.mock.calls.map(([input]) => new URL(String(input), 'http://localhost'));
  return {
    files: urls.filter((url) => url.pathname.endsWith('/file/raw')).map((url) => url.searchParams.get('path')),
    searches: urls.filter((url) => url.pathname.endsWith('/search')).map((url) => url.searchParams.get('q')),
  };
}

/** Stands in for the browser's download: remembers the name the anchor carried. */
function spyDownload() {
  let downloaded = '';
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    downloaded = this.download;
  });
  return () => downloaded;
}

beforeEach(() => {
  localStorage.setItem('chat.key', 'k');
  URL.createObjectURL = vi.fn(() => 'blob:one');
  URL.revokeObjectURL = vi.fn();
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe('AssistantAttachments', () => {
  it('collects what the answer mentions — inline code, a link, an image — once each, and fetches nothing to draw them', () => {
    const fetchMock = mockFetch({});
    const text = [
      'Сохранил документ: `pagerduty/investigations/2026-12-12-cworkqueueelement-wal.md` (4.2 KB).',
      '',
      '[report](reports/file.md) ![plot](graphs/plot.png) и снова [report](reports/file.md)',
      '![screen](<./screenshots/2026-12-12 wal.png>)',
      '',
      '```md',
      'fenced/example-not-a-file.md',
      '```',
    ].join('\n');
    render(<AssistantAttachments chat={CHAT} text={text} />);
    expect(screen.getAllByRole('button', { name: /^Open / })).toHaveLength(4);
    expect(screen.getByText('2026-12-12-cworkqueueelement-wal.md')).toBeInTheDocument();
    expect(screen.getByText('pagerduty/investigations/2026-12-12-cworkqueueelement-wal.md')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Download graphs/plot.png' })).toBeInTheDocument();
    // A screenshot the writer prefixed with `./` is the file under the workspace root.
    expect(screen.getByRole('button', { name: 'Open screenshots/2026-12-12 wal.png' })).toBeInTheDocument();
    // A mention twice is one card; a path inside a fence is an example, not a file.
    expect(screen.getAllByRole('button', { name: 'Open reports/file.md' })).toHaveLength(1);
    expect(screen.queryByRole('button', { name: 'Open fenced/example-not-a-file.md' })).not.toBeInTheDocument();
    // Many answers must not pull their files in to be drawn.
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('collects mentions in bulleted, numbered and table rows, not only paragraphs', () => {
    const fetchMock = mockFetch({});
    const text = [
      'Отчёты:',
      '',
      '- [su-42](reports/su-42.md)',
      '- `pagerduty/runbook.md`',
      '',
      '1. [weekly](reports/weekly.md)',
      '2. plain text',
      '',
      '| File | Kind |',
      '| --- | --- |',
      '| [plot](graphs/plot.png) | график |',
      '| `notes/setup.md` | заметка |',
    ].join('\n');
    render(<AssistantAttachments chat={CHAT} text={text} />);
    expect(screen.getAllByRole('button', { name: /^Open / })).toHaveLength(5);
    expect(screen.getByRole('button', { name: 'Open reports/su-42.md' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Open pagerduty/runbook.md' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Open reports/weekly.md' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Open graphs/plot.png' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Open notes/setup.md' })).toBeInTheDocument();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('takes a path with spaces and unicode as the workspace sees it, and downloads the original bytes', async () => {
    vi.useFakeTimers();
    const fetchMock = mockFetch({ 'отчёты/мой отчёт.md': '# Отчёт' });
    const downloaded = spyDownload();
    render(<AssistantAttachments chat={CHAT} text={'`отчёты/мой отчёт.md`'} />);
    fireEvent.click(screen.getByRole('button', { name: 'Download отчёты/мой отчёт.md' }));
    await vi.advanceTimersByTimeAsync(0);
    const asked = new URL(String(fetchMock.mock.calls[0][0]), 'http://localhost').searchParams.get('path');
    expect(asked).toBe('отчёты/мой отчёт.md');
    expect(downloaded()).toBe('мой отчёт.md');
    // The URL behind the download is released once the download has it.
    await vi.advanceTimersByTimeAsync(1000);
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:one');
  });

  it('takes a percent-encoded href as the file name it escapes, and keeps a malformed one as written', () => {
    const fetchMock = mockFetch({});
    const text = [
      '[отчёт](%D0%BE%D1%82%D1%87%D1%91%D1%82%D1%8B/%D0%BC%D0%BE%D0%B9%20%D0%BE%D1%82%D1%87%D1%91%D1%82.md)',
      '[report](my%20report.md)',
      '[percent](100%.md)',
    ].join(' ');
    render(<AssistantAttachments chat={CHAT} text={text} />);
    expect(screen.getByRole('button', { name: 'Open отчёты/мой отчёт.md' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Open my report.md' })).toBeInTheDocument();
    // A malformed escape is the writer's literal: it stays as written, and the
    // checks below still decide whether it can be served.
    expect(screen.getByRole('button', { name: 'Open 100%.md' })).toBeInTheDocument();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('leaves anything that is not a local file as prose', () => {
    const fetchMock = mockFetch({});
    const text = [
      '[внешний](https://example.com/report.md)',
      '[абсолютный](/etc/passwd.md)',
      '[наверх](../secret.md)',
      '[скрипт](javascript:alert(1))',
      '[протокол](//evil.example/plot.png)',
      '[без](reports/file)',
      '[windows](C:\\reports\\file.md)',
      '[якорь](reports/file.md#top)',
    ].join(' ');
    const { container } = render(<AssistantAttachments chat={CHAT} text={text} />);
    expect(container).toBeEmptyDOMElement();
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it('opens a document in a preview that renders it, and downloads the bytes it already has', async () => {
    const fetchMock = mockFetch({ 'reports/file.md': '# Заголовок\n\nТело отчёта.' });
    const downloaded = spyDownload();
    const made: Blob[] = [];
    URL.createObjectURL = vi.fn((blob: Blob) => {
      made.push(blob);
      return 'blob:one';
    });
    render(<AssistantAttachments chat={CHAT} text="[report](reports/file.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open reports/file.md' }));
    expect(await screen.findByRole('dialog')).toBeInTheDocument();
    expect(await screen.findByRole('heading', { name: 'Заголовок', level: 1 })).toBeInTheDocument();
    expect(screen.getByText('Тело отчёта.')).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    // The preview downloads the same file, under its own name — the bytes already
    fireEvent.click(screen.getByRole('button', { name: 'Download file.md' }));
    await waitFor(() => expect(downloaded()).toBe('file.md'));
    // on screen, not a second read of a file that may have changed.
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(await made[0]?.text()).toBe('# Заголовок\n\nТело отчёта.');
  });

  it('takes a link inside the previewed document to the file it names', async () => {
    const fetchMock = mockFetch({
      'reports/file.md': 'See [the plot](graphs/plot.png).',
      'graphs/plot.png': 'bytes of a picture',
    });
    render(<AssistantAttachments chat={CHAT} text="[report](reports/file.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open reports/file.md' }));
    fireEvent.click(await screen.findByRole('link', { name: 'the plot' }));
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
    const asked = fetchMock.mock.calls.map(([input]) => new URL(String(input), 'http://localhost').searchParams.get('path'));
    expect(asked[1]).toBe('graphs/plot.png');
    // The page stayed: the picture arrived in the same preview.
    await screen.findByRole('img', { name: 'plot.png' });
  });

  it('previews a picture from its bytes and releases the object URL when it closes', async () => {
    const fetchMock = vi.fn(
      async () => new Response(new Uint8Array([137, 80, 78, 71]), { status: 200, headers: { 'Content-Type': 'image/png' } }),
    );
    vi.stubGlobal('fetch', fetchMock);
    render(<AssistantAttachments chat={CHAT} text="![plot](graphs/plot.png)" />);
    // The card draws without pulling the picture.
    expect(fetchMock).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Open graphs/plot.png' }));
    const img = await screen.findByRole('img', { name: 'plot.png' });
    await waitFor(() => expect(img).toHaveAttribute('src', 'blob:one'));
    expect(fetchMock).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:one');
  });

  it.each([400, 404])('asks memory/ for a note the workspace root does not have (%i)', async (absent) => {
    const fetchMock = mockFetch({ 'notes/setup.md': absent, 'memory/notes/setup.md': '# Setup\n\nКак ставить.' });
    render(<AssistantAttachments chat={CHAT} text={'[`notes/setup.md`](notes/setup.md)'} />);
    fireEvent.click(screen.getByRole('button', { name: 'Open notes/setup.md' }));
    expect(await screen.findByRole('heading', { name: 'Setup', level: 1 })).toBeInTheDocument();
    const asked = fetchMock.mock.calls.map(([input]) => new URL(String(input), 'http://localhost').searchParams.get('path'));
    expect(asked).toEqual(['notes/setup.md', 'memory/notes/setup.md']);
  });

  it('does not ask memory/ for a path already under memory/', async () => {
    const fetchMock = mockFetch({ 'memory/notes/setup.md': 404 });
    render(<AssistantAttachments chat={CHAT} text={'[`memory/notes/setup.md`](memory/notes/setup.md)'} />);
    // A mention twice is one card, whatever its shape.
    expect(screen.getAllByRole('button', { name: 'Open memory/notes/setup.md' })).toHaveLength(1);
    fireEvent.click(screen.getByRole('button', { name: 'Open memory/notes/setup.md' }));
    expect(await screen.findByRole('alert')).toBeInTheDocument();
    const asked = fetchMock.mock.calls.map(([input]) => new URL(String(input), 'http://localhost').searchParams.get('path'));
    expect(asked).toEqual(['memory/notes/setup.md']);
  });

  it('shows the failure and retries it without closing, and does not ask memory/ for a picture', async () => {
    let online = false;
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const path = new URL(String(input), 'http://localhost').searchParams.get('path') ?? '';
      if (path === 'graphs/plot.png') return new Response('', { status: 404 });
      return online ? new Response('# Теперь работает', { status: 200 }) : new Response('', { status: 500 });
    });
    vi.stubGlobal('fetch', fetchMock);
    const { rerender } = render(<AssistantAttachments chat={CHAT} text="[report](reports/file.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open reports/file.md' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('download failed: 500');
    // Retry, with the file there this time.
    online = true;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByRole('heading', { name: 'Теперь работает', level: 1 })).toBeInTheDocument();
    // A picture that is absent stays an error: memory/ is for notes.
    rerender(<AssistantAttachments chat={CHAT} text="[report](reports/file.md) ![plot](graphs/plot.png)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open graphs/plot.png' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('download failed: 404');
    expect(fetchMock.mock.calls.filter(([input]) => String(input).includes('memory%2F'))).toHaveLength(0);
  });

  it('opens a file the answer wrote by a shortened path, once one search finds the path the file has', async () => {
    const full = 'temp/pg_doorman/documentation/ru/src/tutorials/patroni-assisted-fallback.md';
    const fetchMock = mockFetch(
      {
        'tutorials/patroni-assisted-fallback.md': 400,
        'memory/tutorials/patroni-assisted-fallback.md': 400,
        [full]: '# Patroni\n\nАварийное переключение.',
      },
      [full],
    );
    render(<AssistantAttachments chat={CHAT} text="[patroni](tutorials/patroni-assisted-fallback.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open tutorials/patroni-assisted-fallback.md' }));
    expect(await screen.findByRole('heading', { name: 'Patroni', level: 1 })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Download patroni-assisted-fallback.md' })).toBeInTheDocument();
    const asked = askedFor(fetchMock);
    expect(asked.searches).toEqual(['patroni-assisted-fallback.md']);
    // The bytes came from the path the file has, not from a `memory/` guess of it.
    expect(asked.files).toEqual(['tutorials/patroni-assisted-fallback.md', 'memory/tutorials/patroni-assisted-fallback.md', full]);
  });

  it('names every file when the lookups leave more than one for a shortened path', async () => {
    const fetchMock = mockFetch({ 'tutorials/foo.md': 400, 'memory/tutorials/foo.md': 400 }, [
      'team/tutorials/foo.md',
      'archive/tutorials/foo.md',
    ]);
    render(<AssistantAttachments chat={CHAT} text="[report](tutorials/foo.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open tutorials/foo.md' }));
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'Several files match "tutorials/foo.md": team/tutorials/foo.md, archive/tutorials/foo.md — open the right one from Files.',
    );
    // The lookups ran and named them; no file was opened on a guess.
    const asked = askedFor(fetchMock);
    expect(asked.searches).toEqual(['foo.md']);
    expect(asked.files).toEqual(['tutorials/foo.md', 'memory/tutorials/foo.md']);
  });

  it('does not take a file of the same name from another folder when the answer wrote a folder', async () => {
    const fetchMock = mockFetch({ 'notes/setup.md': 400, 'memory/notes/setup.md': 400 }, ['archive/setup.md']);
    render(<AssistantAttachments chat={CHAT} text="[setup](notes/setup.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open notes/setup.md' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('download failed: 400');
    // The answer wrote the suffix `notes/setup.md`; `archive/setup.md` is another file.
    expect(askedFor(fetchMock).files).toEqual(['notes/setup.md', 'memory/notes/setup.md']);
  });

  it('opens the one file the listing names when the search leaves it out', async () => {
    const fetchMock = mockFetch(
      { 'docs/plan.md': 400, 'memory/docs/plan.md': 400, 'team/docs/plan.md': '# Plan\n\nГотово.' },
      [],
      ['team/docs/plan.md'],
    );
    render(<AssistantAttachments chat={CHAT} text="[plan](docs/plan.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open docs/plan.md' }));
    expect(await screen.findByRole('heading', { name: 'Plan', level: 1 })).toBeInTheDocument();
    expect(askedFor(fetchMock).files).toEqual(['docs/plan.md', 'memory/docs/plan.md', 'team/docs/plan.md']);
  });

  it('does not take a namesake from an opaque folder', async () => {
    const fetchMock = mockFetch({ 'setup.md': 400, 'memory/setup.md': 400 }, [], ['node_modules/setup.md', '.venv/setup.md']);
    render(<AssistantAttachments chat={CHAT} text="[setup](setup.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open setup.md' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('download failed: 400');
    // Opaque internals are no candidate: the absence stands.
    expect(askedFor(fetchMock).files).toEqual(['setup.md', 'memory/setup.md']);
  });

  it('opens a picture the listing names, since the search never indexes one', async () => {
    const fetchMock = mockFetch(
      { 'graphs/plot.png': 404, 'memory/graphs/plot.png': 404, 'shots/graphs/plot.png': '' },
      [],
      ['shots/graphs/plot.png'],
    );
    render(<AssistantAttachments chat={CHAT} text="![plot](graphs/plot.png)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open graphs/plot.png' }));
    const img = await screen.findByRole('img', { name: 'plot.png' });
    await waitFor(() => expect(img).toHaveAttribute('src', 'blob:one'));
    // memory/ is for notes: the picture went straight to the lookups.
    expect(askedFor(fetchMock).files).toEqual(['graphs/plot.png', 'shots/graphs/plot.png']);
  });

  it('opens the one file a bare name finds, under the folder the workspace has it in', async () => {
    const fetchMock = mockFetch({ 'setup.md': 400, 'memory/setup.md': 400, 'reports/setup.md': '# Setup\n\nКак ставить.' }, [
      'reports/setup.md',
    ]);
    render(<AssistantAttachments chat={CHAT} text="[setup](setup.md)" />);
    fireEvent.click(screen.getByRole('button', { name: 'Open setup.md' }));
    expect(await screen.findByRole('heading', { name: 'Setup', level: 1 })).toBeInTheDocument();
    expect(askedFor(fetchMock).files).toEqual(['setup.md', 'memory/setup.md', 'reports/setup.md']);
  });
});

describe('AssistantStep', () => {
  const answer = (complete: boolean): AssistantBlock => ({
    seq: 7,
    kind: 'assistant',
    ts: '2026-12-12T10:00:00Z',
    complete,
    parts: [
      { t: 'thinking', text: 'Проверяю `thoughts/internal.md`, не для оператора.' },
      { t: 'text', text: 'Готово: `notes/done.md` — [отчёт](reports/file.md).' },
    ],
  });

  it('puts the cards under the finished answer only, and takes a local link instead of navigating', async () => {
    const fetchMock = mockFetch({ 'reports/file.md': '# Отчёт\n\nТело.' });
    const { rerender } = render(
      <AssistantStep block={answer(false)} results={new Map()} showThinking={false} liveOutput={{}} chat={CHAT} />,
    );
    expect(screen.queryByRole('button', { name: 'Open notes/done.md' })).not.toBeInTheDocument();
    // A link in the streaming text must not leave the page either — there is just
    // nothing to open until the answer is finished.
    fireEvent.click(screen.getByRole('link', { name: 'отчёт' }));
    expect(fetchMock).not.toHaveBeenCalled();
    rerender(<AssistantStep block={answer(true)} results={new Map()} showThinking={false} liveOutput={{}} chat={CHAT} />);
    expect(screen.getByRole('button', { name: 'Open notes/done.md' })).toBeInTheDocument();
    // What the model thought about is not a file the operator is offered.
    expect(screen.queryByRole('button', { name: 'Open thoughts/internal.md' })).not.toBeInTheDocument();
    // The link in the finished answer opens the preview instead of navigating away.
    fireEvent.click(screen.getByRole('link', { name: 'отчёт' }));
    expect(await screen.findByRole('heading', { name: 'Отчёт', level: 1 })).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
