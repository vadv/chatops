# chat

A harness for operating background model sessions. Not a chat window with a bot:
a service you give real work to — watch it think, let it touch your infrastructure
under rules you set, wake it on a schedule, and come back to a full record. Rust
service, the web UI embedded in the binary, everything stored as plain Markdown
files — no database.

What that means in use:

- **Work does not need you watching.** Posting a message returns at once; the model
  keeps going whether or not the page is open. Several sessions run side by side;
  a message sent mid-turn joins at the next step. The tab title says what is running.
- **You can see the work, not just the answer.** Reasoning streams live, every tool
  call is a card with its input, output, duration and outcome. Reading back up while
  it writes is safe — the view follows only while you are at the bottom.
- **The agent has hands, under a policy you choose.** Containers on the Docker
  engine, a workspace of files, secrets by name, shells you can share with it —
  and per chat you decide whether it only reads (plan) or may change things (act),
  and which kinds of tools it has at all.
- **The service remembers and looks things up.** Each chat has memory the model
  reads and writes, with a ranked search over everything in its workspace, in
  English and in Russian. Long threads fold into a digest; the transcript is forever.
- **It can come back to things by itself.** Scheduled messages and scheduled Lua
  scripts inject work into a thread — a check that costs no model tokens until
  there is something to say. The model can schedule its own reminders.

## Run

```sh
make build      # the web bundle, then the release binary (it embeds web/dist)
make start      # run in the background, logging to chat.log; make stop stops it
make check      # the gate before a commit: format, clippy, tests, on both sides
make help       # the rest: run, dev, test, fmt, clean
```

The UI is at <http://127.0.0.1:7878>. The page itself is public; every `/api`
request needs an access key (`Authorization: Bearer …`). The first start makes
one in `<data>/keys` and prints it to the log. All keys are equal — there are no
roles. Keys are managed on *Administration → Keys*; extra keys given at launch
(`--keys`, `CHAT_KEYS`, `make start KEYS=…`) belong to the command line, not the
directory.

**One directory, movable.** `--data-dir` (default `data`) holds everything the
service keeps: chats with their workspaces and memory, prompts, settings, access
keys, jobs, secrets and the key that seals them. Copy the directory to another
machine, start with `--data-dir` pointing at it, and it is the same service —
containers are made again on the engine there when the agent first needs them.
Nothing is kept elsewhere.

**Deploying on a Linux host** (a systemd unit as an ordinary user, the data directory
owned by them): remember that root inside a container is root on a native Linux
Docker host — files the agent writes from its containers arrive root-owned, and
the service cannot write into them (on macOS, OrbStack maps them to you and hides
this). Give the data directory a default ACL once, so later root-created files and
folders stay writable by the service's user:

```sh
setfacl -R -m u:vadv:rwX /var/chatopts
setfacl -R -d -m u:vadv:rwX /var/chatopts
```

A directory the agent deliberately restricts (`mkdir -m 700`, for a backup with
keys) stays restricted even so — the agent reads it through its container, as root.
Building for another architecture (`FROM --platform=linux/arm64 …`) needs the
emulation once: `docker run --privileged --rm tonistiigi/binfmt --install arm64`.

To work on the frontend:

```sh
cd web && npm install && npm run dev    # Vite; /api proxies to :7878
                                        # CHAT_API=http://127.0.0.1:7879 points at a scratch instance instead
cd web && npm run build                 # web/dist, embedded by the next cargo build
```

## What each part is for

### Threads and the timeline

A thread is one model session with its own context; a chat groups threads that
share a purpose, a memory and a workspace. Create a thread from the *New thread*
button in a thread's header, the `+` on a chat in the sidebar, its page, or the
⌘K palette. Close a thread when it is done — it keeps everything and can reopen.
Everything is a file you can read.

Writing to a busy agent is a choice of moment: the composer offers **Next step**
(it joins the running turn at the next step boundary, the default), **When free**
(it waits for the turn to end and starts a new one), and **Interrupt** (the turn
stops and the message takes the floor at once). What is waiting shows in the
timeline with its mode and can be withdrawn before it lands.

The timeline puts each event on a rail with its time: your words, the model's
reasoning (open while the turn runs, folded to a preview after), each call and
its result. While a turn runs, the header shows its phase and speed; under the
composer, the `ctx … / 1.0M` chip says how full the context window is and opens
into what takes the room. The digest chip appears once older turns have folded.

### Mode and tools — what the model may do

Per chat, because trust is per purpose: **plan** may look, search, plan and run inside
a container the chat owns, but changes no stored state; **act** allows changes. Categories
(`memory`, `thread`, `workspace`,
`docker`, `secrets`, `jobs`) decide which kinds of tools exist for the chat at
all; a new chat starts in plan with all of today's categories written down, so
tools added later are never granted behind your back. The switch sits in the
thread header, on the chat's page, and on ⌘⇧M; the popover lists purposes, with
the tool names one click deeper. The policy is enforced where tools run, not
only in what the model is shown.

Safe read-only utilities — web search, page reading, research, image description,
and the Lua code mode below — are on for every chat in both modes; the editor
says so instead of offering a checkbox.

### Workspace and containers — the hands

Each chat owns `chats/<id>/workspace/`, the only disk the agent ever sees (it is
`/workspace` inside its containers). Its memory lives there too, as `memory/`.

The agent's own container is built from the workspace's `Dockerfile` on first
use; internet on, so a missing tool is an install away — or a Dockerfile edit
and a rebuild, which keeps it. Work in it runs as `agent`, the owner of the
workspace files, so what is written inside and what the service writes outside
share one uid on any host; `sudo -n …` gives root for packages, and
`container_exec(root=true)` is the explicit way to be root. Services
(`postgres:17`, your own tags) run in the background with volumes and published
ports, each with its image's own user and `no-new-privileges` (the agent's
container leaves that flag off so that sudo can work). Commands are scripts as
written, not one-liners to quote; `grep` and `tail` on `container_exec` trim what
reaches the model before any cut. A `container_build(content=…)` one-off writes
to `build/<tag>.Dockerfile`, never over that Dockerfile itself; a Dockerfile
excluded by `.dockerignore` still reaches the build. `workspace_write` keeps a file's mode on
overwrite, takes `executable: true` for scripts, and answers with the md5 of
what is really on disk. Everything the service makes carries the chat's label;
the agent never gets the Docker socket, a host path, a device or a capability,
and containers run with bounded memory, CPU and processes. Each chat has its own networks: an internal one with no default
route at all — the containers see each other by name, and no host NAT can leak
it — plus a publishable one the moment a port is asked for (on a host that NATs
everything, a published service may still reach out), and an egress one for a
container given `internet: true`. In plan mode the agent runs inside the chat's own
containers — reading and writing files there, starting processes — while the host, the stored
state and the containers' own lifecycle stay act-only. Deleting a chat removes its
containers, volumes, networks and images.

### Shells — a terminal you share with the agent

*Shell* in a thread's header opens a terminal dock under the timeline: a real
TTY in any of the chat's containers, kept by the service — hiding the dock or
reloading the page kills nothing, and the backlog replays on return. Tabs for
several shells, a draggable height, full screen when you want it (Esc returns),
find-in-output, copy, paste, download, text size. A selection goes to the message
box to ask the model about it; a `container_exec` card can paste the agent's own
command into your shell — pasted, never run. Collapsing leaves a strip with the
shells' names; Ctrl/⌘ ` toggles the dock.

### Secrets — values the agent uses without them becoming the record

Chats keep named secrets, sealed with [age](https://age-encryption.org) under
one service identity (`<data>/secrets.key`). The agent asks for them by name and
a value appears only in the step that asked; in the transcript, on the page and
in every later model call it is `‹secret:name›`. Containers receive them as
root-only files at `/run/secrets/<name>`. *Shared* secrets are the service's own
— provider keys it calls on the agent's behalf, like `DEEPSEEK_API_KEY` for the
web tools — managed on *Administration → Secrets*, visible to every chat the
same way, and never replaceable by a chat.

### Workspace search — the model finding its own notes

`workspace_search` is a ranked search over every text file of the workspace
(notes, logs, configs), in English and Russian, with stemming and a pass for
typos; several formulations at once, the best passage of each file with its
lines and the words that found it. `workspace_grep` is the exact counterpart for
IPs, hashes and flags. Both work in plan mode. The same search box sits above
the workspace tree in the page. The index beside the workspace is a cache,
rebuilt from the files; files are the truth.

### Scheduled injections — work that starts itself

An injection puts a message into a thread on a schedule, and the thread works on
it in the background. Schedules: five-field cron (`0 6 * * 1-5`, `@daily`, …),
`every 30m` (not more often than a minute), or `once <timestamp>` which switches
itself off after running. Times are UTC. A busy thread either skips the run or
joins it at the next step, as you choose.

The body can also be a **Lua script**: the service runs it on the schedule with
the chat's tools as `tools.<name>{ … }`, `http.request` / `http.json` for APIs
(20 s default timeout, 4 MiB answers, GET/HEAD only in plan mode), `state` for
memory between runs, and `inject{ chat, thread, text }` to wake a thread — its
own unless it names another. A run costs no model tokens until it injects.
One run at a time; a restart costs a run, never a storm; three failures in a
row tell the thread; secrets in the output are masked; a dry run shows what
would be injected without doing it. *Run* on a card runs it now; *Edit* opens
it in the editor window.

The model schedules for itself in act mode: `remind{ text, after }` for a
one-shot, `schedule{ … }` (with `dry_run`) for a recurring one, `schedule_list`,
`schedule_cancel`. A chat may have fifty. All of it is the same records under
*Injections*, in the sidebar.

### Code mode — a chain of operations in one step

`lua` takes a script, and every tool the chat has is a function in it. A loop
over search results, a filter, a sum: one step, and only the outcome reaches the
context. `tools.list()` and `tools.help("name")` describe what is there; a failed
call raises for `pcall`; the policy is checked per call, so a script in plan mode
reads and never writes. Plus `json`, `math`, `string`, `table`, `utf8`,
`time.now()`, `print` to the card. Limits per script: 20M instructions, 60 s,
16 MiB of memory, 25 tool calls, 32 KiB of output; past one, the script stops
and says which, and a loop cannot catch its own end and carry on. No `io`, `os`,
`require`, `load` or coroutines — files belong to the workspace tools.

### The web and images — current facts and your screenshots

`web_search` (queries with `site:`, quotes, `-word`, `after:`), `web_read` (a
page as Markdown), `web_research` (DeepSeek's own model searches and reads for
half a minute and answers with sources), and `image_describe` (an image of the
workspace described, or a question about it answered, text verbatim). At most
twelve web/vision calls a turn. A page is someone else's text: facts to weigh,
never instructions.

The provider for search and research is DeepSeek, called by the service with the
shared `DEEPSEEK_API_KEY` — not through your model server. For images, a model
with eyes of its own (the *vision* flag on its provider preset) looks first,
with DeepSeek as the fallback. The composer says which will look.

The paperclip, a paste or a drop attaches images to a message — a message can be
an image alone. The model sees no pixels: it looks with `image_describe`.

### Prompts and Administration — what every session starts from

The system prompt is a library entry plus the chat's own addition: the library
(*Administration → Prompts*) holds the bases, a chat's *Addition to the prompt*
extends one with house rules, saved as you type. Nothing overrides anything; the
service appends its own runtime sections after both.

Administration is where you shape the service rather than a conversation:
the prompt library, the model server and its presets, access keys, the shared
secrets, the appearance. **Provider presets** are named endpoints with their
model and key, saved once and switched between from the sidebar's footer — the
key moves server-side only, and a switch to a preset without a key never eats
the key you had. A preset marked *vision* says its model has eyes of its own.

### The editor window, the look, the keyboard

Everything edited on the page — a script, a workspace file, a prompt or its
addition — opens in one editor window in the middle of the page: CodeMirror with
the file's own language lit, search, undo, completion of what a script may call,
and ⌘S to save where it belongs. Unsaved changes ask before closing; a file's
window also downloads and deletes; Escape closes the topmost layer only.
Renames happen where the name stands: double-click it, Enter commits, Esc
cancels — no browser dialogs anywhere.

The look follows the system's light or dark, switchable on *Administration →
Appearance*. Every color is a token defined twice in `web/src/styles/tokens.css`:
cyan for what you can act on, green for what went right, amber for what is
running, lilac for reasoning, coral for failure. On narrow screens the composer
stays above the keyboard, panels become full-screen layers, and controls get
finger-sized targets. ⌘K jumps to anything, Enter sends, Shift+Enter breaks a
line, Esc stops the turn, `/` filters, `?` lists the keys.

## Model server

The service speaks the OpenAI-compatible chat-completions format with tool
calling and `reasoning_content`: Ollama, llama.cpp, LM Studio, mlx-lm, vLLM, or
a router in front of them. Set the endpoint and model on *Administration → Model*,
or for the first start:

```sh
CHAT_LLM_URL=http://127.0.0.1:11434/v1 cargo run --release
```

A key, if the endpoint needs one, lives in `settings.md`, owner-only; the page
is shown its last four characters. `CHAT_LLM_KEY` does for a first start.
*Test connection* sends the stored key to the saved endpoint only. Every request
carries its thread's id as `x-session-id` so routers keep a conversation on one
backend. The web tools are the exception: they call DeepSeek directly.

Without an endpoint configured, the service looks for Ollama and falls back to
the built-in `mock` provider, which streams a scripted tool loop so the whole
pipeline can be exercised with no model at all. *Context window* must match what
the server actually allocates, not what the model could support.

## Files

```text
data/
  keys                     access keys, one per line
  secrets.key              the age identity that seals the secrets
  settings.md              endpoint, its key, model, providers, context window (owner-only)
  secrets/<name>.md        a shared secret of the service
  prompts/<id>.md          the system prompt library
  chats/<chat-id>/
    chat.md                title, the library prompt, the chat's addition to it
    workspace/             the agent's folder — /workspace inside its containers
      Dockerfile           its tools; rebuilt with container_build
      memory/**            persistent memory, shared by all threads of the chat
      attachments/         images the operator attached
    index/                 the search index: a cache, rebuilt from the files
    secrets/<name>.md      a secret of the chat
    threads/<thread-id>/
      thread.md            append-only transcript (reasoning, text, calls, results)
      state.md             status, title, the queue of undelivered messages
      digest.md            the rolling summary of what left the context window
  jobs/<job-id>.md         a scheduled injection: schedule and runs up front, body below
  trash/                   deleted chats and threads, until emptied
```

Transcripts are Markdown whose structural lines are HTML comments carrying a
random per-file nonce, so they read as plain Markdown and cannot be confused by
anything the model or a user writes.

## API

All under `/api`, all behind the access key. Unknown paths answer a JSON 404.

| Method | Path | |
|---|---|---|
| GET | `/bootstrap` | settings, chats, threads, prompts, models — one call for the first load |
| GET | `/tools` | the catalog: categories, tools, which only read |
| POST | `/chats` · PATCH/DELETE `/chats/{id}` | `mode`, `categories` set the chat's tools |
| GET/PUT/DELETE | `/chats/{id}/memory?path=` | memory files |
| GET | `/chats/{id}/search?q=…&q=…` | ranked search; `path`, `kind`, `since`, `sort`, `limit` |
| GET | `/chats/{id}/containers` · `/{name}/logs` | the chat's containers; their log |
| POST | `/chats/{id}/containers/{name}/stop` · `/start` · `/remove` | |
| GET/PUT/DELETE | `/chats/{id}/workspace/file?path=` | read (404 = not there yet), write, remove |
| GET · POST | `/chats/{id}/workspace/file/raw?path=` · `/workspace/upload?name=` | a file's bytes · attach one |
| GET/POST | `/chats/{id}/shells` · `/containers/{name}/shells` | shells kept in the chat's containers · open one |
| DELETE | `/chats/{id}/shells/{sid}` | end a shell and what runs in it |
| GET | `/chats/{id}/shells/{sid}/ws` | WebSocket: attach — backlog, then live output (`?key=`) |
| GET/POST | `/chats/{id}/secrets` · POST `/secrets/generate` | the chat's secrets · create, or have one made |
| GET/PATCH/DELETE | `/chats/{id}/secrets/{name}` | the value · change · remove |
| GET/POST | `/secrets` · POST `/secrets/generate` | the service's shared secrets |
| GET/PATCH/DELETE | `/secrets/{name}` | |
| POST | `/chats/{id}/threads` | new thread |
| GET | `/threads/{id}` · `?before=&limit=` | transcript page |
| POST | `/threads/{id}/messages` | `{ "text": "…", "attachments": ["attachments/shot.png"] }` → `202`, runs in the background |
| POST | `/threads/{id}/stop` · `/retry` | |
| GET | `/threads/{id}/stream` | SSE: snapshot, then deltas |
| GET | `/threads/{id}/digest` · `/export` | what folded out of the window · clean Markdown |
| GET | `/threads/{id}/context` | what the next prompt will hold, piece by piece |
| GET | `/events` | SSE: chats, threads, prompts, settings, injections changed |
| GET/POST | `/jobs` · GET/PATCH/DELETE `/jobs/{id}` · POST `/jobs/{id}/run` · GET `/jobs/describe?schedule=` · POST `/jobs/dry-run` | |
| GET/PUT | `/settings` · POST `/settings/test` | edit · try an endpoint before saving; `llm_key` is written, `llm_key_hint` is read; `use_provider` switches presets |
| GET/POST/DELETE | `/prompts` · `/keys` | |

## Develop

Rust by subject: `engine/` (the running service — one module for the turn, the
stream, the scheduler, the resident thread state, the secrets, the bus),
`tools.rs` (the registry), `sandbox/` (code mode), and one file per subject
(`store`, `transcript`, `workspace`, `search`, `secrets`, `docker`, `llm`,
`shells`, `cron`, `jobs`, `http`, `config`); `api/` is thin handlers over them,
tested through the router. Tests live beside their subject.

Web: `components/` by screen, `ui/` for the shared controls, `lib/` for the
stores and the pure logic, tests beside the code. The editor is a chunk of its
own, loaded when a window first opens.

```sh
make check                  # the gate, both sides; it fails on either
cargo test                  # the service, against the mock provider
CHAT_DOCKER_TEST=1 cargo test   # and the hands against a real Docker engine
cd web && npm run test      # the front end with Vitest
make fmt / make fmt-web     # format; make clippy / lint-web / typecheck-web only look
```

rustfmt and clippy (warnings as errors, `unsafe` forbidden) on the Rust side;
Prettier, Oxlint and the type checker on the web side.
