# Agent Guidelines

## The wire log is append-only (CRITICAL)

> **A model message is written once, when its block completes, and is never written again.**
> The chat (transcript, UI) is editable. Neither is derived from the other after the fact.

This has been broken before by re-rendering the transcript on every call. It is the reason
`context::build()` only reads `Inner.wire` and never renders.

### Rules

1. **Never render a block in `build()`.** It concatenates: stable head, digest, wire
   entries after the digest pointer, volatile tail, clock. Nothing else.
2. **Every block gets its wire entry through `deliver::commit()`** at completion — user and
   system on append, a text-only assistant at seal, an assistant with tool calls together
   with its tool results in `run_tools`, an abandoned assistant through `finish_abandoned`.
3. **An entry is a function of its block and the manifest, nothing else.** No tail, no
   budget, no "newest turn". `crate::wire` has the renderers; they are pure.
4. **`wire_seq` is the Writer's atomic counter.** Transcript `seq` is correlation only.
5. **Pairing is fixed at write time.** A placeholder tool block is written before any notice,
   in cancel, failure, and bootstrap paths. `build()` never adds messages.
6. **Budget relief is compaction only.** It moves the digest pointer (`digest_upto`) forward. No elide, no drop, no
   squeeze of anything already sent.
7. **Masked at birth.** The entry is masked when written; `sweep()` is for the chat view.
8. **Three logged rewrites exist**, and each keeps the prefix it did not touch byte-identical:
   a version migration; a **mid-log hole** (a block with no entry while a later block has one —
   the file is rendered anew in block order, `w` is not restarted); and the **tail placeholder**
   written at load for an assistant whose calls are not all answered — found by shape, not by
   the last block's position, because a crash between two results leaves the assistant short of
   the tail — which is written *before* any notice appended after it. A legacy transcript with an
   unpaired assistant in the middle is **reported, not repaired**: when the log already answers
   its calls the load goes on and the file stays byte-identical, so the prefix the server holds
   warm survives; the load refuses only when the log does not answer them, and the refusal names
   the block on the thread's own page rather than leaving an empty one.

   Repairing a mid-log gap by inserting placeholders would mean renumbering every later `seq`,
   and `seq` is load-bearing three times over: it keys `artifacts.json` (`Manifest::items`),
   names the artifact files (`results/{seq:08}.log`), and is printed inside the prompt itself
   (`[r{seq} · tool · ok]`, `artifact_read("r{seq}")`). So it changes every later message and
   costs the prefix it was meant to save. Do not "simplify" that refusal into a rewrite.

### Tests that hold the rule

`context::tests::a_longer_log_keeps_the_shorter_logs_prefix` — the prefix of a shorter log is
byte-identical in a longer one. `wire::tests` — golden entries per kind, masking on every
field. `engine::turn::tests::the_wire_log_pairs_each_assistant_with_its_tools_and_is_append_only`.
`engine::turn::tests::a_crash_between_two_tool_results_is_repaired_on_load` — the gap found by
shape, with the results that did land left alone.

Any change to context assembly, `commit()`, `run_tools`, `stream_step`, or compaction must
keep these green and add a case when it adds a path.

### What broke before

- Rendering from the transcript on every call with `in_newest`/`level`/`elide`: every new
  block rewrote older messages. Prefix cache gone on every step.
- Volatile data (memory index size, thread title) in the stable head: every memory write
  re-read the whole prompt.
- Compaction sharing the thread's session id: every fold evicted the thread's cache slot.
