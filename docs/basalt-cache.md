# Where the tokens of a chat step go

A step of a chat re-reads most of its prompt because the engine that serves it re-reads most of the prompt.
Measured on the live service and on the engine itself, 2026-12-08, with the numbers and the doc lines that
carry them. Nothing here is a claim about the chat: the chat's own share is the smallest part, and the
diagnostics added by `2407220` are what shows it.

## What the chat sends is a growing prefix

`journalctl -u chatops | grep "prompt prefix"` — one line per model call, fingerprints of the sections and
the number of leading messages shared with the same thread's previous request:

```
msgs=21 shared_with_last= 0  first_change=-    tokens=62808  head=da319b digest=ed7caf tools=c6f194
msgs=23 shared_with_last=19  first_change=19:  tokens=62897  head=da319b digest=ed7caf tools=c6f194
msgs=25 shared_with_last=21  first_change=21:  tokens=62941  head=da319b digest=ed7caf tools=c6f194
```

`tools`, `head` and `digest` never move. Every request shares all of the previous request's messages except
the last two — the volatile block and the clock (`src/context.rs`, where the tail is built on purpose). Two
percent of the prompt is rewritten; the rest is the same bytes. The `first_change` role is what to read when
a fingerprint does move: it names the section that changed.

## The engine's reuse figure, on a live chat

| thread | provider | input | cached | prompt_read |
| --- | --- | --- | --- | --- |
| `01M93MM4` | `qwen38` (self-hosted basalt) | 60 557 | 8 987 | 15 826 ms for 5 393 cached |
| `01M98F9Z` | `glm-5.4` (paid router) | 495 669 | 494 976 | 99.9 % hit |

The paid side re-reads nothing at half a million tokens. The self-hosted one keeps a constant figure that is
the size of the tools plus the system prompt, and reads the rest.

## The rule the engine showed, on the engine

One growing conversation, nothing else on the box, five steps. `cached` never leaves the size of the first
cold prompt, whatever the growth per step is:

```
+19 000 tokens per step (more than prompt-cache-every = 16384)
  step0 prompt=  13753  cached=     0
  step1 prompt=  78314  cached= 13740    re-prefilled  64574
  step2 prompt= 142875  cached= 13740    re-prefilled 129135
  step3 prompt= 207436  cached= 13740    re-prefilled 193696

+6 650 tokens per step
  step1 prompt=  37544  cached= 13740
  step3 prompt=  85126  cached= 13740
```

The same figure came back for `x-session-conversations: 1`, for `stream: true` and `false`, for
`max_tokens=8` and `2048`, with 45 tools in the request, with `tool_calls` and tool results in the history,
with `reasoning_content` in the history, and with 2 s or 20 s between steps. A conversation cache is not the
answer either while the slot is free: `conversation-cache-mib` defaults to `0` (off)
(`docs/configuration/index.md:194`), and `GET /metrics` reported `conversation_cache_mib = 0` with an empty
`conversation` block and no `conversation cache:` line anywhere in the journal.

What the settings that exist promise:

- `docs/configuration/index.md:186` — `prompt-cache`, default `6`: how many checkpoints a conversation keeps.
  `0` "reads every prompt from the start".
- `docs/configuration/index.md:188` — `prompt-cache-every`, default `16384`: "also checkpoint every N freshly
  read tokens".
- `docs/running.md:25` — "Each slot keeps three checkpoints (end of the system prompt, last two turns), so
  requests that share a long system prompt read it once". A constant `cached` at the size of the system
  prompt and the tools is that sentence, and nothing more.
- `docs/running.md:17` — "When the pool runs short, idle conversations move to the conversation cache
  first". A chat loses the slot between steps and has nowhere to go: the tier is off.

## What this is worth, and what it is not worth

One step of a chat is `input_tokens` tokens read. A conversation that reaches `digest_upto` = 505 at 60 557
input tokens re-reads all of it on every step, because that is what this engine does. The digest pointer
(`89dcc59`) is what keeps the folded part out of the prompt: on `01M98F9Z` a fold that died halfway left
`digest_w` at 172 while the digest covered blocks to 289, so every request carried 187 kB of summarised
history on top of the window. That half was ours. The rest is the engine's.

## The fresh thread: a provider whose hit rate is not ours

`01M9CFM7`, a new thread on `glm-5.4`, three steps, four seconds apart at the end:

```
04:05:27  input= 8741  cached=    0   0.0%   the cold step
04:05:40  input= 8768  cached= 8576  97.8%   gap 13 s
04:05:44  input= 9018  cached=    0   0.0%   gap 4 s
```

The application's own trace of those steps says the prefix did not change:

```
shared_with_last=3  first_change=3: system -> assistant   cached=8576
shared_with_last=5  first_change=5: system -> assistant   cached=0
```

`tools`, `head` and `digest` are the same fingerprints in both, and the messages that differ are the ones
appended. Same provider, same session, 97.8 % then 0 % in four seconds: the hit rate is the provider's to
decide, and a thread that shows it falling is not evidence about the service.

Over every thread of the service, one step's reuse against the pause before it (a step with `cached = 0` is
excluded, because the cold step is free of information):

| pause | `glm-5.4` | `kimi-3.1` | `qwen38` |
| --- | --- | --- | --- |
| under 5 s | 99 % of 233 | 100 % of 43 | 84 % of 19 |
| 5-30 s | 85 % of 796 | 99 % of 284 | 81 % of 139 |
| 30-120 s | 85 % of 319 | 86 % of 96 | 61 % of 66 |

The local engine is the one that misses often, but `glm` and `kimi` miss on a two-second pause too. That is
a provider's cache, not this service's prefix.

The same holds for the size of the fall. Across 246 falling steps of `01M98F9Z`, the part that was not
reused is far bigger than what the prompt grew: median growth 1 549 tokens against 503 756 to 618 702
rewritten, and in 119 of 119 of the largest of them the growth is smaller than the rewritten part. A
service that resent a changed history would show the growth equal to the rewrite. It does not.

## Two things to know before reading the engine again

- The engine's API key is 49 bytes: 48 characters and a newline (`/qwen3.8-flash-next/secrets/api-key`).
  Reading it and sending it verbatim gives `401 missing or wrong API key` on every authenticated endpoint —
  the key itself is fine, the newline is not. `/health` needs no key, which is how that goes unnoticed.
- `qwen38-basalt` was the unit behind `http://192.168.0.10:8080/v1` while the measurements above were taken;
  at 03:58 the same port belongs to a `qwen4-35b-a3b` engine (`ss -ltnp | grep :8080`, `GET /health`). The
  provider `qwen38` in the service still points at `192.168.0.10:8080` with model
  `qwen3.8-flash-next-nvfp4`, so chat turns now land on a pack that is not the one they were configured for.
  Check `/health` before believing any measurement of that endpoint.