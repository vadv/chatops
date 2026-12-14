// Server-sent events over fetch: it can send the Authorization header, which the
// native EventSource cannot. Reconnects with jittered backoff until closed.

import { key } from './api';

export interface StreamHandlers {
  onEvent: (event: unknown) => void;
  onOpen?: () => void;
  /** `terminal` when the service answered with a reason of its own: the same request would
   *  answer the same way, so retrying would only hide it. */
  onFail?: (message: string, terminal?: boolean) => void;
}

/** The service pings an idle stream every 15s. Three of those without a byte means the socket is
 *  gone and no one will ever say so: a connection black-holed by a proxy, or one a laptop slept
 *  through, just waits, and the screen keeps showing whatever it last learned. */
const SILENCE_LIMIT = 45_000;

/** The service answers a stream request with its headers at once. A connection that never
 *  does is a socket into nothing, and the silence watchdog only starts once headers land —
 *  without this the page waits on the connection forever and the thread stays blank. */
const HEADER_LIMIT = 15_000;

export function openStream(path: string, handlers: StreamHandlers): () => void {
  const lifecycle = { closed: false };
  let attempt = 0;
  let controller: AbortController | null = null;

  async function run() {
    while (!lifecycle.closed) {
      controller = new AbortController();
      // The watchdog aborts a quiet connection, which is the same shape as any other failure: the
      // loop below waits out the backoff and opens a fresh one.
      let quiet = false;
      let noHeaders = false;
      let silence: ReturnType<typeof setTimeout> | undefined;
      let headers: ReturnType<typeof setTimeout> | undefined;
      const beat = () => {
        clearTimeout(silence);
        silence = setTimeout(() => {
          quiet = true;
          controller?.abort();
        }, SILENCE_LIMIT);
      };
      try {
        const k = key.get();
        headers = setTimeout(() => {
          noHeaders = true;
          controller?.abort();
        }, HEADER_LIMIT);
        const res = await fetch(`/api${path}`, {
          headers: { Accept: 'text/event-stream', ...(k ? { Authorization: `Bearer ${k}` } : {}) },
          signal: controller.signal,
        });
        clearTimeout(headers);
        headers = undefined;
        if (res.status === 401) {
          window.dispatchEvent(new Event('chat:unauthorized'));
          return;
        }
        if (res.status === 404) {
          handlers.onFail?.('not-found');
          return;
        }
        if (!res.ok || !res.body) {
          // A thread that cannot be loaded answers 500 with a message naming the block. That is
          // not a blip: reopening it a thousand times says the same thing, and a spinner forever
          // reads as an empty thread rather than a broken one.
          const reason = await serviceError(res);
          if (reason) {
            handlers.onFail?.(reason, true);
            return;
          }
          throw new Error(`stream failed (${res.status})`);
        }
        attempt = 0;
        handlers.onOpen?.();
        beat();
        await pump(res.body, handlers.onEvent, beat);
        if (!lifecycle.closed) handlers.onFail?.('The server closed the stream');
      } catch (err) {
        if (lifecycle.closed) return;
        handlers.onFail?.(
          noHeaders ? 'The stream never answered' : quiet ? 'The stream went quiet' : err instanceof Error ? err.message : 'stream failed',
        );
      } finally {
        clearTimeout(silence);
        clearTimeout(headers);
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

/** The service's own error message, when it answered with one; `null` for a bare status. */
async function serviceError(res: Response): Promise<string | null> {
  try {
    const body = (await res.json()) as { error?: { message?: string } };
    return body.error?.message ?? null;
  } catch {
    return null;
  }
}

async function pump(body: ReadableStream<Uint8Array>, onEvent: (event: unknown) => void, beat: () => void) {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buf = '';
  for (;;) {
    const { value, done } = await reader.read();
    if (done) return;
    beat();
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
