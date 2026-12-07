# Agent Guidelines

## Cache Safety (CRITICAL)

**Prefix cache is the single most important performance invariant.** Any change that rewrites
historical messages invalidates the entire downstream cache. This has already broken twice.

### Rules

1. **Never rewrite historical messages mid-turn.** Assistant calls and tool results of the
   *current* turn must stay byte-identical across tool steps. Substitutions (envelopes, stubs,
   projections) apply **only to previous turns**, never the active one.

2. **Volatile data goes at the end of the prompt.** Timestamps, dynamic IDs, and anything that
   changes between requests must appear *after* all stable content.

3. **Projections must be frozen.** Once a projection format is deployed, its output for old
   blocks must never change without an explicit version bump and cache reset.

4. **Elide/truncate only when necessary.** Budget-pressure rewrites (elide, drop, cap) are
   acceptable cache trade-offs, but they must not apply to artifact-projected blocks.

5. **Test prefix identity.** Any change to context assembly must include a test that builds
   messages for prefix K and prefix K+N and asserts the first K messages are identical.

### What broke before

- **Artifact args substitution mid-turn:** new manifest entries caused old assistant messages
  to get envelopes instead of raw args → cache miss from mid-history.
- **Artifact result stubs mid-turn:** new tool results caused old tool messages to get stubs
  instead of raw output → same problem.

**Fix:** apply artifact projections only when `!in_newest` (previous turns), never inside the
active turn.
