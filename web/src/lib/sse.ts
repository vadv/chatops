// Server-sent events over fetch: it can send the Authorization header, which the
// native EventSource cannot. Reconnects with jittered backoff until closed.

import { key } from './api';

export interface StreamHandlers {
  onEvent: (event: unknown) => void;
  onOpen?: () => void;
  onFail?: (message: string) => void;
}

export function openStream(path: string, handlers: StreamHandlers): () => void {
  const lifecycle = { closed: false };
  let attempt = 0;
  let controller: AbortController | null = null;

  async function run() {
    while (!lifecycle.closed) {
      controller = new AbortController();
      try {
        const k = key.get();
        const res = await fetch(`/api${path}`, {
          headers: { Accept: 'text/event-stream', ...(k ? { Authorization: `Bearer ${k}` } : {}) },
          signal: controller.signal,
        });
        if (res.status === 401) {
          window.dispatchEvent(new Event('chat:unauthorized'));
          return;
        }
        if (res.status === 404) {
          handlers.onFail?.('not-found');
          return;
        }
        if (!res.ok || !res.body) throw new Error(`stream failed (${res.status})`);
        attempt = 0;
        handlers.onOpen?.();
        await pump(res.body, handlers.onEvent);
        if (!closed) handlers.onFail?.('The server closed the stream');
      } catch (err) {
        if (lifecycle.closed || controller.signal.aborted) return;
        handlers.onFail?.(err instanceof Error ? err.message : 'stream failed');
      }
      if (lifecycle.closed) return;
      await sleep(Math.min(15_000, 400 * 2 ** attempt++) * (0.6 + Math.random() * 0.8));
    }
  }

  run();
  return () => {
    lifecycle.closed = true;
    controller?.abort();
  };
}

async function pump(body: ReadableStream<Uint8Array>, onEvent: (event: unknown) => void) {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buf = '';
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return;
    // Normalize line endings; a lone trailing \r waits for the next chunk.
    buf = (buf + decoder.decode(value, { stream: true })).replace(/\r\n/g, '\n');
    for (let cut = buf.indexOf('\n\n'); cut >= 0; cut = buf.indexOf('\n\n')) {
      const frame = buf.slice(0, cut);
      buf = buf.slice(cut + 2);
      const data = frame
        .split('\n')
        .filter((line) => line.startsWith('data:'))
        .map((line) => line.slice(5).replace(/^ /, ''))
        .join('\n');
      if (!data) continue; // keep-alive comments
      try {
        onEvent(JSON.parse(data));
      } catch {
        /* a malformed frame is skipped, the stream goes on */
      }
    }
  }
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
