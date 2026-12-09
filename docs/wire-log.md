# Wire log: implementation spec, 4th edition — final

Проект `/Users/vadv/Projects/chat`. Base: `tool-artifacts` @ `46e8384`.  
Supersedes v1–v3. This edition is the implementation contract; no further spec review.

## 0. The rule

> **Every wire entry takes its number from the Writer's atomic counter at the instant it is written, and is never written again.**

`wire_seq: AtomicU64` lives on `Writer` (single owner; loaded from the file's last `w` at open, else 0). `Writer::wire(seq, &Msg)` does `fetch_add(1)` and appends. Strictly increasing, append-only by construction. Transcript `seq` is correlation only.

Two logged whole-file renders: a version migration (§6.2), and a mid-log hole — a block with no entry while a later block has one (§6.3.1). Each keeps the prefix it did not touch byte-identical; none reorders an existing line in steady state.

---

## 1. Storage

`chats/<chat>/threads/<thread>/wire.jsonl`:

```json
{"w":1,"seq":435,"v":1,"msg":{…}}
```

`w` = wire seq (primary key). `seq` = transcript block seq (correlation; every wire line maps to exactly one transcript block, including placeholder blocks which get their own transcript seq). `v` = `WIRE_VERSION` = 1. `msg` = `Msg::to_json()`, byte-exact.

`Writer` holds two files. `sync()` flushes and fsyncs transcript first, wire second. Recovery:

| On disk | Repair |
|---|---|
| transcript has block, wire lacks line | `wire::ensure` appends |
| transcript lacks block, wire has line | truncate wire tail to last line whose `seq` exists; warn |
| last wire line partial | drop it; the Writer that produced it is poisoned |

`Inner { wire: Vec<WireEntry>, poisoned: bool }`. `wire` is appended only after `sync()` returned `Ok`.

---

## 2. The completion path

### 2.1 One helper

```rust
// src/engine/turn/deliver.rs
pub(crate) async fn commit(
    app: &App,
    h: &ThreadHandle,
    new_blocks: &[Block],                 // transcript blocks to write now (tool_result / simple)
    wire: &[(u64, Option<Msg>)],          // (transcript seq, msg) — the block may be new or already on disk
) -> Result<(), AppError>
```

- Locks `h.writer`. For each `new_blocks[i]`: `simple` or `tool_result` by kind. For each `wire[i]` with `Some(msg)`: `w.wire(seq, msg)`. `sync()`. Push `new_blocks` to `Inner.blocks`, every `(seq, msg)` to `Inner.wire` as `WireEntry { w, seq, msg }` (the `w` is returned by `Writer::wire`). Emit events. Any error → `Inner.poisoned = true` (§6.4) and return `Err`.
- `stop_outcome` becomes `stop_outcome(app, h)`.
- Masker: `app.masker(&h.chat_id)` inside the callers, passed to `wire::*`.

### 2.2 Assistant sealed — `stream_step`

Finalise `complete/stop/ms/usage` **before** `seal` (today they are set after `sync`, `stream.rs:352-366`). Then:

- **No tool calls**: `let msg = wire::assistant(&block, masker, &manifest)`; `st.seal(end_attrs)`; `commit(app, h, &[], &[(block.seq, msg)])`. Done at seal.
- **With tool calls**: `st.seal(end_attrs)`; `w.sync()`. No wire entry. The entry is produced by whoever finishes this assistant: `run_tools` (2.3) or the abandon path (2.4).

### 2.3 Tool results — `run_tools`

After all tools finished:

```rust
// 1. per result: artifact files + inner.artifacts.items.insert(tool_seq, item)        (as today)
// 2. assistant_msg = wire::assistant(&assistant_block, masker, &manifest)            // envelope available now
// 3. tool_msgs[i]   = wire::tool(&tool_block_i, masker, &manifest)
// 4. commit(app, h, &[tool blocks…], &[(assistant.seq, assistant_msg), (tool_0.seq, Some(tool_msgs[0])), …])
// 5. manifest.save()
```

Wire order: `assistant(w=n) → tool(n+1) → tool(n+2)`. One `commit`, one `sync`.

### 2.4 Any exit after seal with calls, before `run_tools`

Three cases, one helper: `finish_abandoned(app, h)`. It finds the last assistant in `Inner.blocks` with `stop == tool_calls` and no tool block after it, and runs exactly 2.3 with placeholder tool blocks (`output: "the tool did not run: <reason>"`, `ok: false`, `attrs.code = "abandoned"`) for every call. Then the caller proceeds with its own notice.

| Case | Where | Caller does before its own outcome |
|---|---|---|
| Cancel | `turn_steps` L182-184 → `stop_outcome` | `finish_abandoned` then the stopped/cut notice |
| **Failed** | `turn_steps` L186 `Stop::Failed` | `finish_abandoned` then `Outcome::Failed` — the error notice is emitted on the bus, not written through the writer if poisoned |
| Crash | bootstrap (§6.5) | transcript-only equivalent, before `ThreadHandle` exists |

### 2.5 Compaction

Writes digest, advances `digest_upto` and, in the same step, the `digest_w` mirror (§4). Its notice goes through `commit` with a wire entry.

---

## 3. Rendering — `src/wire.rs`

```rust
pub const WIRE_VERSION: u32 = 1;
pub struct WireCtx<'a> { pub thread_id: &'a str, pub artifacts: &'a Manifest }
pub fn user(block: &Block, masker: &Masker) -> Msg;
pub fn assistant(block: &Block, masker: &Masker, ctx: &WireCtx) -> Option<Msg>;
pub fn tool(block: &Block, masker: &Masker, ctx: &WireCtx) -> Msg;
```

- Masking parity: clone the block, `masker.block(&mut clone)`, read `text()/thinking()/tool_calls()` from the clone. `tool` masks `output` with `masker.text()`. Masked from birth. The raw-once path (`calls.rs:17-19`) is removed.
- Assistant `failed() && tool_calls().is_empty()` → `None`. Args: envelope via manifest when the item exists, else `clean_args`.
- Tool: `render_result` via manifest, else legacy `project`.
- `match item.pver { 1 => … }` — any other value is a compile-time exhaustive error, not a silent fallback. `render_*` changes bump `PROJECTION_VERSION` and `WIRE_VERSION` together.
- Golden v1: exact `to_json()` per kind.

---

## 4. `build()` — the reader

```rust
pub struct Ctx<'a> { pub system: String, pub wire: &'a [WireEntry], pub digest_upto: u64, pub digest: String, pub volatile: String, pub now: String, pub budget_tokens: usize }
pub struct Built { pub messages: Vec<Msg>, pub tokens: usize, pub over_budget: bool, pub tally: Tally, pub window_from: u64 }
```

- **The window is `digest_upto`**, the transcript seq of the last folded block; 0 when nothing is folded. `build` turns it into a `w` — the greatest `w` among the entries at or below it — and reads from `partition_point(|e| e.w <= that)`, inclusive, no off-by-one. Cutting by `seq` instead is wrong the moment a `seq` is out of order: `w` is append order and sorted by construction, while `seq` is correlation only, and one legacy repair left an entry carrying a tail `seq` in the middle of the file. Slicing on that `seq` put the window before the entry that answers a tool call and resent a whole turn.
- **`ThreadMeta::digest_w` is a mirror, not the window**: the `w` of the entry at that same boundary, kept for the pages. While it was the window, a fold that died halfway (model unreachable, empty digest) left it behind and every later step sent what the digest already covered — on the live service, half of every prompt until the next restart.
- **Persisted**: `digest_upto` is the pointer in `ThreadMeta`; the mirror sits beside it as `digest_w: u64` with `#[serde(default)]`, written by the same `persist()`. Both are recomputed on load and on a version migration that rewrites `w` values, from the log as it then stands.

```rust
pub fn build(ctx: &Ctx) -> Built {
    // digest_upto is a transcript seq; the file is ordered by w, and a repaired log can hold a
    // tail seq in the middle of it. Cut on w.
    let folded_w = ctx.wire.iter().filter(|e| e.seq <= ctx.digest_upto).map(|e| e.w).max().unwrap_or(0);
    let from = ctx.wire.partition_point(|e| e.w <= folded_w);
    let mut m = vec![Msg::System(ctx.system.clone()), Msg::System(format!("## Thread digest\n\n{}", ctx.digest))];
    m.extend(ctx.wire[from..].iter().map(|e| e.msg.clone()));
    m.push(Msg::System(ctx.volatile.clone()));
    m.push(Msg::System(format!("[service] Now: {} (UTC).", ctx.now)));
    let tally = tally_of(&m);
    let tokens = m.iter().map(msg_tokens).sum::<usize>() + 8 * m.len();
    Built { tokens, over_budget: tokens > ctx.budget_tokens, tally, messages: m, window_from: ctx.wire.get(from).map_or(0, |e| e.seq) }
}
```

No `level`, `elide`, `drop`, `in_newest`, `last_assistant`, `rank`, `uncovered`. `build()` never adds or reorders.

### Budget → compaction

```rust
let mut keep = 3usize;
loop {
    let built = build_fresh().await;                               // re-reads digest_upto, digest, volatile
    if !built.over_budget { return Ok(built); }
    if keep == 0 { break; }                                         // keep=0 was tried last iteration
    let Some(to) = fold_target(&h.blocks(), h.meta().digest_upto, keep) else { keep -= 1; continue; };
    let before = h.meta().digest_upto;
    if to <= before { keep -= 1; continue; }
    compact(app, h, model, provider, before + 1, to).await?;       // own session id; moves the pointer and the mirror together
    if h.meta().digest_upto == before { keep -= 1; }                // no progress → widen
}
tracing::warn!(thread = %h.id, "context over budget with nothing left to fold");
Ok(build_fresh().await)
```

`fold_target(blocks, digest_upto, keep) -> Option<u64>`: `starts` = user block seqs with `seq > digest_upto`. `None` if `starts.len() <= keep`. `Some(seq_of_block_before(starts[len - keep]))` for `keep ≥ 1`. **`keep = 0`: `Some(seq_of_block_before(starts.last()))`** — fold up to the newest user block; the newest turn is never split. The loop reaches `keep = 0` because the `if keep == 0 { break }` sits **after** the build and the fold at `keep=0` runs before the next iteration.

A boundary is refused when the block just below it is an assistant with tool calls: folding there would leave the results it asked for outside the digest and inside the window, so `build` would emit a tool result no assistant call precedes — a prompt the provider rejects. `keep = 0` folds up to a user block and can never split a pair.

---

## 5. Head / tail

Stable head: library prompt, mode, runtime notes, tool sections. Tail: `[digest]`, `[ids/titles/note/memory index]`, `[Now]`.

---

## 6. Migration and recovery

### 6.1 `wire::ensure` — suffix repair

After the bootstrap repair (6.5) and `artifacts::ensure` (6.6), before `Writer::open`. Read lines, drop a partial trailing one, index by `seq`. For each transcript block with no line, in block order: render against the current manifest and masker, `fetch_add`, append, fsync. Idempotent (mtime test).

### 6.2 Version migration

If any line has `v != WIRE_VERSION`: render every transcript block **in block order** into a temp file, fsync, atomic rename, log once. Recompute and persist the `digest_w` mirror. Then 6.1.

### 6.3 Legacy unpaired assistant — reported when the log answers it, refused when it does not

A pre-PR transcript may hold `assistant(calls) → user/notice` with no tool blocks. Whether that is a state `wire::ensure` tolerates depends entirely on the log. `find_unpaired` reads the transcript, so the transcript alone says nothing about what the model was sent: `log_answers` looks up the assistant's entry and checks that every call it asked for has a tool result among the entries right after it.

- **The log answers them** — the common case, because `load_thread`'s tail repair wrote the placeholder next to the assistant before the crash took the transcript's copy. Nothing is emitted for the lost results, nothing is written, and the entries the model was sent stay byte-identical, so the prefix the server holds warm survives the load. Reported at `error` level and the load goes on: refusing here would lock the operator out of a thread that still works.
- **The log does not answer them** — emitting the transcript as it is would be a prompt the provider rejects, so the load fails with a diagnostic naming the block seq and the call ids, and nothing is written.

A repair that reorders the log to close the gap is exactly what must not happen: it would move every entry after it and burn the warm prefix from that point. The state that is *not* tolerated in a log that already has entries after it is a mid-log hole: §6.3.1.

A tail assistant sealed with open calls and no result is repaired by `load_thread` whatever its `stop_reason` says: the seal is the fact, the reason field is a hint.

### 6.3.1 Mid-log hole — a whole-file render, not an append

`wire::ensure` compares blocks against the entries present. If some block has no entry while a **later** block does, appending the missing entry now would put a message after entries the model has already been sent, which breaks assistant/tool pairing. The file is rendered anew instead, in block order, with fresh `w`s; the `digest_w` mirror is recomputed. The prefix before the hole is unchanged by construction, because the render reproduces it from the same blocks and manifest.

### 6.4 Poison, fail-closed, serialised

- `Writer.poisoned: bool`. Every `Writer` method checks it first and returns `Err`. A sync failure sets it.
- `Inner.poisoned` set under `h.lock()` by the failing `commit`. `build_context` checks it under the same lock and returns `Err`.
- The failing turn's error path emits on the bus only; no notice through the writer.
- **Eviction is deferred to the end of the turn that failed.** The handle stays in `App::threads` and refuses every operation (`poisoned`). When that turn's cleanup finishes (`run_turn` → status idle → persist), it removes the handle from the map. The next access loads fresh. One handle at a time, one gate, one Writer — the old one is gone before the new one is created. Test 16 includes a concurrent `post_message` during cleanup: it must queue, not start a turn on the poisoned handle.

### 6.5 Bootstrap repair — before `ThreadHandle` exists

In `load_thread`, after parse and **before** `Writer::open` (today the order is open → repair; it becomes repair → `artifacts::ensure` → `wire::ensure` → open). The repair works on the `blocks` vec and a temporary transcript-only writer:

1. Today's branch: last block `!complete` → seal it, write the interrupted notice. Unchanged.
2. **New branch** (`wire::trailing_gap`): the last block that is *not a tool result* is an assistant with calls still unanswered, whatever `stop_reason` and whatever comes after it → append a placeholder tool block (`output: "the service stopped before the tool ran"`, `ok: false`, `attrs.code = "interrupted"`) for **each call the log does not already answer** — a crash inside the commit that writes a step's results leaves the earlier ones on disk — then the interrupted notice. Sync. Found by shape, not by position: the unanswered assistant is no longer the last block when the crash lands between two results, and a gap left there turns into a mid-log hole once the next message is written over it.
3. Both branches: `blocks` is now consistent. `artifacts::ensure` sees the placeholders and writes their manifest items.

### 6.6 `artifacts::ensure` — masking parity

Takes the masker. Manifest items and artifact files are built from **masked** args/output, exactly as `run_tools` does. Existing items are not skipped blindly: if `item.pver != PROJECTION_VERSION` or a stored `preview` contains a secret the current masker knows, the item is rebuilt from the masked transcript block (this is the manifest migration that precedes any wire migration). While `item.pver == PROJECTION_VERSION` and the previews are already clean, only the **presence** of the two files is asked (`metadata().is_file()`) — not their content: a full read-and-compare on every `load_thread` re-reads the whole thread's history on every message. What that gives up: an artifact file edited by hand or by a stray `workspace_write` keeps the stale projection until `PROJECTION_VERSION` changes or its entry disappears. Test 7 covers a secret in `args` preview, not only in a tool result.

---

## 7. Deleted (against `46e8384`)

`src/context.rs`: `KEEP_RECENT_TOOL_RESULTS`, `Built.level`, `Built.uncovered`, the `assemble()` turn-selection loop, `render()`, `block_tokens`, `group_tokens`, `resolve_open`; the elide/level/shed/reasoning-replay tests. The prefix-identity tests are kept and ported to `build()`.

`src/engine/turn/mod.rs`: `MAX_COMPACT_ROUNDS = 4` → the §4 loop; `uncovered`-driven folding; `level` consumers.

`src/engine/stream.rs:280-282`, `turn/mod.rs:340-342`: `level`/`uncovered` consumers.

`src/engine/turn/calls.rs`: L17-19 comment; `sweep()` stays.

`web/src/lib/types.ts`: `ContextReport` loses `from`, `uncovered`, `level`; gains `window_from`.

---

## 8. Tests

| # | Test | Where |
|---|------|-------|
| 1 | Prefix identity on `build()`: K < N, byte-identical prefix, manifest filled in real time. | `context.rs` |
| 2 | Wire order after 3 parallel calls: `assistant(n) tool(n+1..n+3)`; transcript: assistant end first. | `wire.rs` |
| 3 | Envelope with real timing: 20 KB args; no item at seal; envelope after `run_tools`. | `wire.rs` |
| 4 | Failed assistant: `stop=error`, no calls → no line. **`stop=error` with calls → `finish_abandoned` writes assistant + placeholders on the resident handle, before `Outcome::Failed`.** | `turn/tests.rs` |
| 5 | Cancel after seal: `finish_abandoned` → `assistant → placeholder… → notice`, wire seqs monotonic. | `turn/tests.rs` |
| 6 | **Bootstrap**: transcript ends with complete assistant with calls, no tools, no notice → `load_thread` writes placeholders + notice, then `artifacts::ensure`, then `wire::ensure` is a no-op on second load. | `turn/tests.rs` |
| 6b | **Crash between two results**: assistant `c1`+`c2`, only `c1`'s result on disk → reload leaves exactly one placeholder, on `c2`, and `find_unpaired` is empty. | `turn/tests.rs` |
| 7 | Masked at birth: secret in tool result **and in args**; `sweep()`, later secret add, and `artifacts::ensure` after a crash leave entries masked. | `turn/tests.rs` |
| 8 | Chat edits leave wire alone. | `turn/tests.rs` |
| 9 | Restart: `ensure()` identical, writes nothing. | `threads.rs` |
| 10 | Crash matrix per §1 table; fault injection at each sync boundary. | `threads.rs`, `transcript.rs` |
| 11 | Compaction cut: entries after digest byte-identical; the window follows `digest_upto` even when the `digest_w` mirror lags, and is cut on `w`, not on a mis-numbered `seq`; `partition_point` inclusive. | `context.rs`, `turn/tests.rs` |
| 12 | Budget loop: 1.2× budget, 6 turns → one compaction. One huge newest turn → `keep` reaches 0, folds up to newest user, newest turn intact. **Asserts `keep=0` was exercised.** | `turn/tests.rs` |
| 13 | Tail crosses budget → `over_budget`. | `context.rs` |
| 14 | Version migration: whole file, atomic rename, the `digest_w` mirror recomputed, one warn. | `threads.rs` |
| 15 | pver dispatch: exhaustive `match`, compile-time. | `wire.rs` |
| 16 | **Poison, concurrent**: sync error → `Inner.poisoned`; a `post_message` during the same turn's cleanup queues and does not start; after cleanup the handle is evicted; next access reloads through `ensure()`. | `turn/tests.rs` |
| 17 | **Legacy mid-log**: transcript `assistant(calls) → user` with no tools. Log answers the calls → loads, writes nothing, entries byte-identical. Log does not → `load_thread` errors naming the block seq and writes nothing. | `turn/tests.rs`, `wire.rs` |

---

## 9. Commits

1. `wire.rs`: renderers, `WireCtx`, pver `match`, golden (3, 15).
2. `Writer`: second file, `wire_seq`, poison, ordered sync. Tests (10 partial).
3. `commit()` helper; `Inner.wire`/`poisoned`; `ThreadMeta.digest_w`; `wire::ensure` (6.1/6.2/6.3); bootstrap repair (6.5); `artifacts::ensure` masking (6.6). Tests (6, 7, 9, 10, 14, 17).
4. Completion paths: `append_block`, `stream_step` two branches, `run_tools`, `finish_abandoned` for cancel **and failed**, `stop_outcome(app, h)`. Tests (2, 4, 5, 8).
5. `build()` reader; delete `render`/`assemble`/levels; compaction loop with `keep=0`; deferred eviction (6.4); `context_report`/web type. Tests (1, 11, 12, 13, 16).
6. Docs: `docs/wire-log.md`, `AGENTS.md`, comments.

Each commit: `cargo test --bin chat`, `cargo clippy -- -D warnings` clean. Then one code review by kimi-3.1; fix; **deploy only on the operator's explicit approval.**

---

## 10. What changed from v3

| Topic | v3 | v4 |
|---|---|---|
| `commit` contract | `entries[i] ↔ blocks[i]` | `new_blocks: &[Block]` + `wire: &[(seq, Option<Msg>)]` — a wire entry may reference a block already on disk |
| Bootstrap repair | "same placeholder commit" before the handle exists | transcript-only branch in `load_thread`, before `Writer::open`; placeholders get their own seq; then `artifacts::ensure`, `wire::ensure`, open |
| Exit with calls | cancel + crash only | cancel, **failed**, crash — one `finish_abandoned`; `Stop::Failed` calls it before returning |
| `digest_w` | "first after" comment vs "last folded" derivation; not persisted **the window is `digest_upto`**; `digest_w` is the last folded `w` as a **persisted mirror**, recomputed on load and migration |
| `keep=0` | unreachable; `starts[len]` out of bounds | reachable (break sits after the fold); `keep=0` → `starts.last()` |
| Manifest recovery | raw args/output could re-enter `preview` | `artifacts::ensure` masks; stale `pver` or secret-bearing `preview` → rebuild |
| Poison eviction | immediate, unsynchronised | handle stays, refuses; evicted at the end of the failing turn's cleanup; concurrent post queues |
| Legacy mid-log | "append placeholder to tail + re-render" | reported, not repaired: the log is left byte-identical and the warm prefix survives; the load refuses only when the log does not answer the calls |
| `wire_seq` owner | `Inner` and `Writer` both named | `Writer` only |
