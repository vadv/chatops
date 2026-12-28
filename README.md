# ChatOps

**A background AI agent for operations work.**

Give it a task from your desktop or phone. Close the tab — it keeps working. Open the same live thread from your phone.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/hero-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/readme/hero-light.png">
  <img src="assets/readme/hero-light.png" alt="ChatOps desktop and phone interfaces showing the same live thread: the agent is running tools, streaming reasoning and command output." width="100%">
</picture>

*The same live thread on desktop and phone. The agent keeps working when the page is closed.*

ChatOps is a self-hosted AI agent harness for operational work. A harness is the layer between a language model and real work: it gives the model tools, storage, permissions, schedules and a place to report what it did. ChatOps provides that layer as one Rust service with a web interface built in and a single data directory on disk. There is no database.

> **A background agent, not only a chat box.** You can still send a message and get an answer, but that is not the main point. The service can run ongoing work while you are away: on a schedule, check an HTTP API for alerts, decide whether anything changed, and wake the model only when there is something to handle. While nothing happens, the check costs no model tokens.

You connect it to an OpenAI-compatible model server. Each **chat** gives the model:

- a **workspace** of files and long-term memory;
- optional Docker containers and shared terminals;
- named secrets that are masked in the record;
- a set of tools, allowed by a per-chat policy;
- scheduled scripts and injections that can poll HTTP APIs on a timer and wake a thread only when needed;
- web search, page reading, research, image understanding and a Lua code mode.

You work with it through **threads**. A thread is one model session with its own context. A turn runs on the server, not in the browser: you can send a message, close the page, and come back to the result.

## Contents

- [Main ideas](#main-ideas)
- [Quick start](#quick-start)
- [Using the interface](#using-the-interface)
- [Appearance and layout](#appearance-and-layout)
- [Tools reference](#tools-reference)
- [Schedules and Lua scripts](#schedules-and-lua-scripts)
- [Data on disk](#data-on-disk)
- [Model providers](#model-providers)
- [HTTP API](#http-api)
- [Development](#development)

## Main ideas

### Chats and threads

A **chat** groups related work. It owns the workspace, memory, secrets, containers, settings and tool policy that its threads share. A **thread** is one conversation with the model and its own context. Several threads can run at the same time; a chat usually has one active thread and a few older or closed ones.

Create a chat from the Home composer or the sidebar's **New chat** button. Create another thread inside a chat with the `+` button on its sidebar row or with **New thread in this chat** in the command palette.

Close a thread when you are done with it. It is hidden under **closed** in the sidebar but keeps all its data and can be reopened.

### Work keeps going without the browser

Posting a message returns immediately. The turn runs as a background task in the service. The browser receives updates over a live stream, but closing the tab does not stop the work. Reopening the thread loads the saved state and joins the live stream again.

While a turn runs, a new message has two delivery choices:

- **Queue** (default): join the running turn at the next step boundary, in arrival order.
- **Interrupt**: cut the current turn short and let this message take over immediately.

Waiting messages appear above the composer. You can drop one, or take it back into the composer and edit it.

### Background agent work: watch, decide, wake the model

ChatOps is not only request and response. The service itself can run work continuously in the background.

A **scheduled script** is Lua running inside the service, not a model turn. It can call an HTTP API, use the chat's tools, keep a small `state` between runs, and decide what to do. It wakes the model only when it calls `inject{ text = "..." }`.


<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/background-agent-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/readme/background-agent-light.png">
  <img src="assets/readme/background-agent-light.png" alt="Diagram: a scheduled Lua script checks a monitoring API every five minutes. With no new alert it sleeps and spends zero model tokens. With a new alert it injects a message, waking a model turn with tools, memory and notifications." width="100%">
</picture>

*A scheduled script does the cheap check. The model is woken only when there is something to handle.*

For example, watch a monitoring API for active alerts every five minutes:

1. In a chat, create a **Script** injection and give it a schedule such as `every 5m`.
2. The script checks the alerts endpoint. If there is nothing new, it updates `state` and returns. No model tokens are spent.
3. When a new alert appears, the script calls `inject{ text = "..." }` with the alert facts. That puts a message into the thread and starts a model turn.
4. The model now does normal agent work with the chat's tools: it can inspect logs, read files, search memory, write a diagnosis, read web pages, notify you, or take action if the chat is in **Act** mode.

The same pattern works for a ticket queue, deploy status, certificate expiry, a health endpoint, or any API you can poll. The script is the cheap check; the model is called only when judgement is needed. The script inherits the chat's tool policy: in Plan mode HTTP is limited to GET and HEAD, while Act also allows methods that change things. If the API needs a token, read it inside the script with `tools.secret_read` and keep it in a chat secret; secret values are masked in the record.

Example (simplified):

```lua
-- Runs every 5 minutes without calling the model.
local alerts = http.json{
  url = "https://monitoring.example/api/alerts?active=true",
}

local top = alerts[1]
if not top or top.id == state.last_alert then
  return "no new alert"
end
state.last_alert = top.id

inject{
  text = "New alert " .. top.id .. ": " .. top.title ..
    ". Investigate it, write what matters to memory, and notify me if it is serious.",
}
return "alert forwarded: " .. top.id
```

Other parts of the background mode:

- **You do not need the page open.** Turns run on the server and keep going after you close the browser.
- **Browser notifications** can tell you when a turn finishes, fails, needs an answer, or when the agent calls `notify`.
- **The agent can schedule its own follow-up** with `remind` or `schedule` in Act mode.
- **Costs stay small when nothing happens.** A script that finds nothing new costs no model tokens; failures are recorded, and after three failures in a row the job notifies its legacy owner thread or opens a fresh one when it targets new threads.
- **Each incident can get its own thread.** A job set to *New thread per injection* opens a fresh, isolated conversation per alert in the same chat instead of growing one long thread, and never writes to the job's own thread; `inject{ title = "..." }` names it, or it takes the message's first line. After three days without activity such a thread — files and all — moves to the trash, which is only ever emptied by hand.


### Plan and Act

Every chat has a tool policy made of two parts:

- **Mode**: `plan` allows only read-only tools; `act` also allows tools that change state.
- **Categories**: `memory`, `thread`, `workspace`, `docker`, `secrets`, and `jobs`.

A new chat starts in `plan` mode with all categories enabled. Change the mode or categories from the **Plan/Act chip** in the header, from the chat's settings, or with the command palette.

The policy is enforced by the service at the moment a tool runs, not only in what the model is told. A read-only tool follows the category list alone; a tool that changes things also requires `act`. Some safe tools are always on for every chat and cannot be disabled: web search/read/research, image description, Lua code mode, asking the operator a question, notifications, and reading saved tool artifacts.

### Files are the source of truth

All persistent state lives in one data directory. Chats, threads, transcripts, digests, prompts, jobs and memory are Markdown documents. Workspace files are ordinary files. Model providers, secrets and push subscriptions are encrypted files in the same directory.

The model transcript is append-only. The service also keeps the exact messages sent to the model in a wire log, written once when a block completes and never rebuilt from the view. When the context window fills up, the oldest whole turns are folded into a rolling summary called the **digest**. The full transcript stays on disk and remains exportable. Nothing already sent to the model is rewritten or squeezed; only the digest pointer moves forward.

### Visible work

A turn shows what the model is doing, not just the final answer:

- Assistant messages stay visible, including messages between tool calls.
- Provider reasoning is shown as `Thinking` / `Thought` blocks.
- Every tool call is a card with its arguments, live output, duration and result.
- Large tool outputs are saved as artifacts instead of being cut out of the record.

Technical-only steps from a finished turn are grouped under an **Activity** row. Click it to see every step exactly as it ran. A step that contains an assistant message is never hidden.


<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/thread-running-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/readme/thread-running-light.png">
  <img src="assets/readme/thread-running-light.png" alt="A live ChatOps thread: reasoning tails, a running container_exec card with streamed output, and the composer with model, context and cache status." width="100%">
</picture>

*Live reasoning tails, a running tool card with streamed output, and the composer status line — all in the same thread.*

### Isolation and safety

The agent sees the workspace of its chat, mounted at `/workspace` inside a container. It does not get the Docker socket or arbitrary host bind mounts. Containers run with bounded memory, CPU and process limits; a container can request `NET_ADMIN` and specific device nodes such as `/dev/net/tun` for VPN work.

Containers of one chat share a private Docker network and reach each other by name. Published ports bind to `127.0.0.1`. The default `workspace` container is built from the workspace's `Dockerfile` on first use and runs as the `agent` user, whose uid matches the workspace owner on the host. The agent can run commands as root inside its own container with `container_exec(root=true)` or `sudo`.

Chat secrets are sealed with [age](https://age-encryption.org) under the data directory's `secrets.key`. A secret is revealed only to the call that asks for it; in the transcript and later prompts it appears as `‹secret:name›`. Containers receive secrets as root-only files under `/run/secrets/<name>`, or as environment variables only when a tool puts them there explicitly.

Access keys are all equal: every valid key grants full access, including Administration. There are no user roles. The HTML page is public; `/api` calls need an access key, apart from the one-time push-answer route used by notification actions.

## Quick start

### Requirements

- Rust (edition 2024; CI uses Rust 1.99) and `make` to build the service.
- Node.js 24 and npm to build the web interface. `make build` builds it automatically and embeds it into the binary.
- Docker Engine for container tools and shared terminals. Everything else works without Docker.
- A running OpenAI-compatible chat-completions endpoint for real work. For a no-network demo, the built-in mock provider needs no endpoint.

### Build and run

```sh
make build      # build the web bundle, then the release binary with it embedded
make start      # build, then start in the background (PID in data/.chat.pid, log in chat.log)
make stop       # stop the process started by make start
make run        # build, then run in the foreground
make restart    # stop and start again (an active turn is cut short)
make help       # list all targets and variables
```

Defaults: data directory `./data`, address `127.0.0.1:7878`. Open <http://127.0.0.1:7878>.

On the first start the service creates an access key in `<data>/keys` and prints it to the console/log. Enter it on the login screen. Later keys can be added or revoked under **Administration → Keys**.

Useful options (each has a matching `CHAT_*` environment variable):

| Option | Environment | Default | Meaning |
|---|---|---|---|
| `--data-dir` | `CHAT_DATA_DIR` | `data` | Everything the service keeps |
| `--listen` | `CHAT_LISTEN` | `127.0.0.1:7878` | Listen address |
| `--keys` | `CHAT_KEYS` | empty | Comma-separated extra access keys; not stored in the data directory |
| `--docker-host` | `CHAT_DOCKER_HOST` or `DOCKER_HOST` | `unix:///var/run/docker.sock` | Docker Engine address |
| `--secrets-key` | `CHAT_SECRETS_KEY` | `<data>/secrets.key` | age identity for the encrypted files |

The data directory is movable. Copy it to another machine, start the service with `--data-dir` pointing at the copy and you have the same service. Containers are created again by Docker when a chat first needs them.

### Connect a model

1. Open **Administration → Models**.
2. Click **Add provider** and fill in a name, the base URL (OpenAI-compatible, ending in `/v1`), the model name, context window and max reply tokens. Set an API key if your server needs one.
3. Optional fields: temperature, extra request-body fields as JSON, and **vision** if this model accepts images itself.
4. Save, then use **Test this provider** if you want to check the endpoint before sending real work. Mark one provider as the **default** for new threads.
5. For a no-network demo, enable **Built-in mock model** on a provider instead.

A thread always asks exactly one provider. Pick it above the composer; changing it during a turn applies to the next turn. The service keeps API keys server-side and only shows their last four characters.

### Shared tools and web keys

Under **Administration → Secrets**, add the service-wide secrets used by tools:

- `DEEPSEEK_API_KEY` — required for `web_search` (when Brave is not configured), `web_read`, `web_research`, and `image_describe` fallback.
- `BRAVE_API_KEY` — optional; when present, `web_search` uses Brave instead of DeepSeek.

Without `DEEPSEEK_API_KEY`, web tools return a clear "not set up" message. Attached images use a thread's vision-capable provider if one is configured, otherwise DeepSeek.

### Deploying on a Linux host

Run the binary as an ordinary user with a systemd unit and point `--data-dir` at a directory owned by that user. Root inside a container is root on the host. Files the agent creates from a container may arrive root-owned, and the service will not be able to write them. Give the data directory an ACL once:

```sh
setfacl -R -m u:vadv:rwX /var/chatopts
setfacl -R -d -m u:vadv:rwX /var/chatopts
```

Adjust the user and path. A directory the agent deliberately restricts (`chmod 700`) stays restricted to the service; the agent reads it through its container as root.

### Front-end development

```sh
cd web && npm install
npm run dev                  # Vite on :5173; /api proxies to :7878
CHAT_API=http://127.0.0.1:7879 npm run dev   # proxy to another instance
npm run build                # web/dist
```

## Using the interface

### Sign in and navigation

The first screen asks for an access key unless one is already saved in this browser. After that you land on **Home** (`/`).

On wide screens the interface has two columns:

- a resizable **sidebar** on the left (drag its edge, double-click the edge to hide it);
- the **main area** for Home, a thread, a chat's settings, the global Schedule page or Administration.

The sidebar brand returns to Home. **New chat** creates a chat and an empty thread. The search field filters chats and threads as you type (`/` focuses it). Use arrow keys to choose a result and Enter to open it, or press `Ctrl/⌘ K` to open the command palette for any action.

The sidebar lists:

- **Needs you** — threads waiting for an answer or with a recent failure;
- **Running** — threads with an active turn, with a stop button;
- **pinned** threads;
- **chats**, each expandable to show its threads. A chat row has a new-thread `+` button, a resources button (package icon) and a menu for Open chat, Settings, Rename and Delete. Thread rows have a menu for Pin, Rename, Stop, Close/Reopen and Delete.

The three newest open threads of a chat are shown. Older open threads and closed threads sit behind **Show N older** and **Show N closed**. A pin is a bookmark on this device; it does not prevent automatic moves to the trash.

At the bottom of the sidebar are the default model and its health, the next scheduled run countdown, a freshness warning when the event stream is stale, the Administration button, and the keyboard-shortcuts button.

### Home

Home is the starting screen for new work and a quick view of the service.

- The top composer takes a **New task**, with a Plan/Act and tool-category switch and a system-prompt selector. Enter or the send button creates a new chat and thread, sends the message and opens the thread.
- **Recent** lists recent threads.
- **Soon** lists the next scheduled injections.
- **Models** lists providers and their health; clicking one opens Administration → Models.
- **Containers** can be loaded on demand with **Show** to see running containers across chats.
- On narrower screens, **Needs you**, **Running** / **Resume** are repeated below the composer.

### Chat resources

Open a chat's resources from the package icon on its sidebar row, by clicking the chat name in a thread header, or from the command palette (for example **Files of this chat**). The left column switches from the chat list to the chat's resources. Use **← All chats** to go back; the previously open chats and threads are still there.

The resources column has a small header with the chat's title, a settings gear, and these sections:

- **Files** — the chat's workspace tree. Search the workspace with ranked full-text search, create a new note or file, upload a file into `attachments/`, refresh, and click a file to open it in the editor. The editor supports syntax highlighting, search, undo/redo and `Ctrl/⌘ S` to save. Workspace files can be downloaded or deleted from the editor window. Unsaved changes ask before closing.
- **Containers** — the chat's containers. Click a running container's row (or **Terminal**) to open a shell, and use its menu to start/stop it or view its logs. Terminals are grouped by container.
- **Schedule** — scheduled injections for this chat. **Manage** opens the chat's schedule dialog.
- **Secrets** — the chat's named secrets. Click one to view or edit its value and description in a dialog, or use **Add a secret…** to create one. **Manage** opens the chat's secret editor. Values are never shown in transcripts.
- The agent row at the bottom opens the chat's settings.

### Chat settings

Open chat settings by clicking a chat row in the sidebar, the gear in resources, the **agent** chip above the composer, or **Settings** in the chat row's menu.

The settings sheet contains:

- **Agent** — the system prompt from the prompt library and the **Chat description** (extra house rules added to the system prompt in every thread).
- **Mode and tools** — the same Plan/Act and category editor as the header chip, with one-click expansion to see the tool names in each category and an **always on** list.
- **Data** — counts of threads, containers and secrets; choose a conversation to export and download it as Markdown.
- **Danger zone** — **Delete this chat** removes its threads, workspace, containers and memory. Deleted items go to the data directory's `trash/` and remain there until the trash is emptied under Administration → Storage.

When settings are opened from a thread, the thread stays mounted behind the sheet, so its scroll position and live stream are kept.

### A thread

A thread screen has a header, a timeline, a composer and optionally a terminal dock.

**Header.** The chat name on the left opens chat resources. The thread title can be clicked or double-clicked to rename it. The digest chip (`digest #1–#N`) appears after old turns have been folded and opens the summary. The status instrument shows what a running turn is doing, its timer and approximate speed. The Plan/Act chip opens the policy editor. The **Thread actions** menu contains Close/Reopen, Live reasoning, Copy link, Export Markdown and Delete thread.

**Timeline.** The timeline shows your messages, assistant messages, reasoning blocks, tool cards, injected messages and system notices in time order.

- **Messages** are always visible and have a copy button. Files mentioned by the assistant appear as cards below the answer with Open and Download actions.
- Technical-only steps from a finished turn are grouped into an **Activity** row with the number of steps, calls and duration. Click it to open those steps. Steps containing an assistant message stay visible and are never grouped away.
- The thin **minimap** at the right edge appears in long threads (eight or more turns); each mark is a turn colored by its outcome and clicking it jumps there.
- The view follows new output only while you are at the bottom. If you scroll up to read, a **Latest** / **N new messages** button appears; click it to return and resume following.
- **Load older messages** at the top of a long thread loads the previous page. Scrolling to the top also triggers it.
- When a turn is running, the header and timeline show the current phase such as waiting for the model or running tools. A failed connection shows a banner with a **Try again** button.

**Reasoning.** Provider reasoning appears as collapsible `Thinking` / `Thought` blocks.

- The **Live reasoning** setting controls how many of the most recent non-empty reasoning parts of the current turn open automatically: `Off`, `1`, `2`, `3` (default), `5` or `All`. Change it in **Thread actions** or from the command palette. The choice is saved in this browser.
- The current reasoning block shows its last 12 lines and follows the tail while it streams. Previous open blocks show their last 6 lines. Wrapped lines count as rendered lines. Use **Show full reasoning** to read all of a long block.
- Click a `Thinking`/`Thought` header to expand or fold it yourself. A manual choice is kept for that block.
- A new reasoning part replaces the oldest one in the window. Tool calls, results, assistant messages and empty placeholders do not move the window.
- When a turn finishes normally, automatically opened reasoning folds away. Assistant messages stay. After a Stop or an error, the last reasoning tails stay open for diagnosis.
- If you scroll up or select text, automatic updates pause so the view does not move under you. Returning to the bottom or clicking **Latest** resumes following.

**Tool cards.** A card appears as soon as the model starts writing a call.

- While arguments are streaming the card says `generating`; when the call is complete but not started it says `ready`; a running call shows a stopwatch and live output. Finished calls show success, an exit code, `error` or `interrupted`.
- Tool arguments are rendered in a readable way: scripts and commands as code, other arguments as a table, with **as it was sent** to see the raw JSON. The command or script stays visible above streaming output.
- Click a card to expand or fold it. Failed calls and long or slow calls open automatically; a manual choice is kept. Large outputs show the first 12 lines with **N more** to expand all.
- For container commands, a card offers **Paste into a shell in <container>** (pastes the command without running it), **Copy the command** and **Copy the output**.
- Consecutive calls made in parallel are grouped under **N calls**. Open the group to see each card. A group opens automatically while a call is running or a call failed; your click overrides.
- Tool output too large for the transcript is saved as an artifact. The card shows the preview; the model can read the rest with `artifact_read` or `artifact_grep`.

**Composer.** Type in the box and press Enter to send (Shift+Enter adds a line). On touch devices Enter adds a line; use the send button.

- **Attach files or images** with the paperclip, paste from the clipboard, or drag and drop. Each attachment can be at most 32 MiB. Images get previews; the agent inspects them with `image_describe`.
- The calendar button on a non-empty draft turns the text into a scheduled injection instead of sending it now.
- The expand button appears for multiline drafts.
- The status line above the buttons shows:
  - **Provider** — the model server for this thread; click to choose another one, with a health dot and `next turn` when a change will apply after the running turn;
  - **ctx used / window** — the estimated size of the next prompt; click to open the breakdown and a **Compact** button that folds older turns into the digest;
  - **cache %** — prompt cache reuse over the thread; click to open the per-call cache ledger;
  - **agent ...** — the chat's system prompt; click to open chat settings;
  - when a turn is running, the delivery selector **Queue** / **Interrupt**.
- If a message needs your answer (`wait_for_user`), a card appears above the composer with the question and optional answer buttons. Answering resumes the thread.

**Terminal dock.** Open a terminal from **Resources → Containers** (Terminal or **New terminal**), from the command palette with **Show the terminals**, or with `Ctrl/⌘ \``.

- Shells run inside the chat's containers and are kept by the service. Closing the dock, reloading or leaving the page does not kill them; the backlog replays on return.
- Tabs switch between shells and container logs. A `+` opens another shell in an existing container.
- The toolbar offers collapse, full screen (Esc leaves it when focus is outside the terminal), find in output, paste, copy selection, send selection to the chat, clear, download the screen, and text size.
- Drag the top edge to resize the dock. On a phone the dock is full screen when open.

### Schedule

Scheduled scripts are how a background watcher works: poll an API cheaply inside the service, and inject a message that wakes the model only when there is something to handle.


The global **Schedule** page lists injections across chats in **Active**, **Paused** and **Spent** groups. Open it from the sidebar footer countdown when a job exists, the narrow-screen **Schedule** tab, or `/jobs`.

An injection is either a message sent into a thread on a schedule, or a Lua script the service runs on a schedule with the chat's tools. Use **New injection** to create one. Each has:

- **Name** and either a message or a Lua script.
- **Schedule**: cron (`0 6 * * *`), a short form like `every 30m`, or `once <RFC 3339 time>`. Times are UTC. Runs cannot be more often than once a minute.
- **If the thread is busy**: **Skip this run** or **Queue it**; scripts default to queue.
- **Where the run lands**: **Existing thread** preserves the selected target; **New thread per injection** creates an isolated, automatically titled conversation in the same chat for every inject.
- Script runs support **Dry run**, which runs the script now and reports what it would have injected without scheduling anything.

A card shows the next run, last status, run count and last output. From a card you can edit, pause or resume, run now, or delete it. A dead or closed target thread makes a message injection fail instead of waking anything.

A chat can have at most 50 injections. Up to 10 `inject` calls are allowed in one script run; output and state carried between runs are bounded. After three failed runs in a row the injection notifies its legacy owner thread or opens a fresh one in `new_thread` mode. One run at a time; a restart does not replay missed runs.

A message injected into a thread appears in its timeline with an **injection** tag and the job's name; clicking the name opens the job.

### Thread retention

The server checks for inactive threads at startup and once an hour. Threads created by an injection move to the trash after **72 hours** in every mode. For other threads the threshold is **168 hours**. Set `--ordinary-thread-retention` or `CHAT_ORDINARY_THREAD_RETENTION`:

- `report` (default): log how many ordinary threads would move, without moving them.
- `apply`: move eligible ordinary threads, including existing history on the first pass.
- `off`: skip ordinary threads. This does not restore earlier moves.

Age is measured from the last update, not creation. Messages, renaming, closing and reopening reset the clock. Reading, searching and pinning do not. Closed and empty threads follow the same rules. The sweep skips threads in use (including a connected thread page), queued work, unanswered questions and owners of any injection, even a disabled one. If the job list is incomplete, nothing moves.

Moved threads disappear from search, navigation and the thread API. Their chat, workspace and shared uploads stay in place. Moving files does not free disk space. **Administration → Storage → Empty** permanently removes everything in the trash, including automatically moved threads. There is no automatic purge or in-app restore.

Before enabling `apply`, check the report and back up the data directory. To restore manually, stop the service, identify the thread and original chat from `state.md`, verify the IDs against `thread.md` and check that the original chat still exists and the thread ID is unused. Restore its directory to `chats/<chat>/threads/<thread>/` and any matching artifact directory to `chats/<chat>/artifacts/<thread>/` without overwriting existing files. Set `updated` in the restored `state.md` to the current UTC time (RFC 3339) **before restarting**, or the next sweep may move it straight back.

### Administration

Open **Administration** from the gear at the bottom of the sidebar, or `/admin/...`.

**Service** settings live on the server:

- **Models** — add, edit, copy, remove and test model providers; choose the default; mark vision models and the built-in mock.
- **Prompts** — the system prompt library. Duplicate, edit or delete entries. Chats pick one from the library and add their own description.
- **Keys** — access keys. Every key has full access. Keys from the command line or `CHAT_KEYS` are listed but cannot be revoked in the UI.
- **Secrets** — shared service secrets such as `DEEPSEEK_API_KEY` and `BRAVE_API_KEY`. Copy the service public key here if you need to seal a value elsewhere.
- **Storage** — view and clear the trash and attachments kept per chat.

**This device** settings apply only in the current browser:

- **Notifications** — enable Web Push notifications on this browser (when supported and permitted), and choose which events are sent to all subscribed browsers: Turn finished, Turn failed, Answer needed, Agent message.
- **Appearance** — theme and palette.

### Keyboard

| Key | Action |
|---|---|
| `Ctrl/⌘ K` | Open the command palette: jump to a chat or thread, or run an action |
| `Enter` | Send a message (desktop) or start a new task from Home |
| `Shift Enter` | New line in the composer |
| `Esc` | Stop the running turn (while the composer is focused); close a dialog or menu |
| `/` | Focus the sidebar search |
| `Ctrl/⌘ B` | Show or hide the sidebar |
| `Ctrl/⌘ \`` | Show or hide the terminal dock |
| `Ctrl/⌘ S` | Save in the editor window |
| `Ctrl/⌘ Shift M` | Switch the chat between Plan and Act |
| `?` | Show the keyboard sheet |

Renaming happens in place: double-click a thread or chat name, or use Rename from its menu. Enter saves, Esc cancels.

### Narrow screens

Below 1100 px the sidebar becomes a drawer opened by the hamburger button. Below 700 px the header wraps and the composer stays at the bottom above the keyboard. Non-thread pages get a four-tab bottom bar: **Now**, **Chats**, **Schedule**, **More**. Panels and dialogs become sheets or full-screen layers, the resources view opens inside the sidebar drawer, and controls grow to finger-sized targets.


<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/mobile-pair-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/readme/mobile-pair-light.png">
  <img src="assets/readme/mobile-pair-light.png" alt="Two phone screens: starting a task from the Home composer, and reading the answer in the same chat thread." width="100%">
</picture>

*Start a task from your phone and read the answer later from the same chat.*

## Appearance and layout

The visual system lives in `web/src/styles/tokens.css`. Components use tokens for color, size, radius and motion instead of raw values. Automated tests check contrast for every palette and scheme.

- **Scheme**: System, Light or Dark. System follows the operating system and changes live.
- **Palette**: Graphite (neutral greys with an indigo accent), Warm (warm greys with a coral accent) or Slate (cool greys with a blue accent). Each palette exists in both schemes.
- **Meaning of color**:
  - the palette accent marks actions and selected items;
  - green marks a successful result or a live shell;
  - amber marks running work, warnings and things that need attention;
  - lilac marks model reasoning;
  - red marks failures and destructive actions;
  - blue marks the operator's own words.
- **Surface style**: flat fills, thin hairline borders, soft shadows only for floating layers, no decorative gradients or badges. Surfaces use a small ramp of greys; text uses a small ramp of foreground tones.
- **Type**: Geist for the interface and prose, Geist Mono for code and data. A seven-step type scale keeps sizes consistent. Body text targets WCAG AAA contrast; secondary text targets AA.
- **Layout**: a default 292 px sidebar resizable between 200 and 520 px; a single main column; a 40–44 px header; timeline time gutter and event rail; overlays and the editor window centered over the page; the terminal dock at the bottom of a thread.
- **Motion**: short transitions (120–340 ms) for menus, collapsibles and drawers. With `prefers-reduced-motion`, animations and transitions collapse to an instant change.
- **Touch and narrow screens**: controls enlarge on coarse pointers, focus and hover-only actions stay visible on touch, and the layout works down to 320 px wide.

Theme and palette are saved per browser, like sidebar width, **Live reasoning**, and other UI preferences. Server settings such as prompts, models, access keys and shared secrets follow the data directory instead.

## Tools reference

The service has 40 built-in tools in nine categories. These are tools the model can call; the harness checks its policy, runs the call, records the result and returns the text to the model. You do not invoke them from a menu, though the interface gives you direct controls for the same resources (files, containers, schedules, secrets). The model only receives the tools allowed by its chat's policy, and the service checks the policy again when a call runs. Tool calls have a default timeout of 300 seconds unless noted.

**Mode** in the table means: **Always** = on for every chat in both modes regardless of categories; **Plan + Act** = read-only, available in plan when its category is enabled; **Act only** = changes things, available only in act mode when its category is enabled.

### `memory` — persistent notes shared by all threads of a chat

| Tool | Mode | What it does |
|---|---|---|
| `memory_list` | Plan + Act | List memory files under `memory/`. |
| `memory_read` | Plan + Act | Read a memory file. |
| `memory_write` | Act only | Create or replace a memory file with Markdown. |
| `memory_delete` | Act only | Delete a memory file. |

### `thread` — history, context, artifacts and operator contact

| Tool | Mode | What it does |
|---|---|---|
| `thread_list` | Plan + Act | List threads of the chat with id, status, title and update time. |
| `thread_search` | Plan + Act | Case-insensitive regex search in a transcript (current thread by default, or another thread of the chat). |
| `thread_read` | Plan + Act | Read transcript blocks by seq range (last 20 by default). |
| `compact_context` | Plan + Act | Fold the oldest whole turns into the digest to free context room; the newest three turns stay verbatim and the full transcript stays on disk. Costs one model call, so it is used only when needed. |
| `artifact_read` | Always | Read lines of a saved tool artifact by id (`r123` result, `c123` arguments) or path. |
| `artifact_grep` | Always | Regex search across tool artifacts of the thread or chat. |
| `wait_for_user` | Always | Ask the operator a concrete question, with optional 1–4 answer buttons. Ends the turn and marks the thread as waiting. |
| `notify` | Always | Send an immediate browser notification for an important result. Not for routine progress. |

### `workspace` — the chat's files and search

| Tool | Mode | What it does |
|---|---|---|
| `workspace_list` | Plan + Act | List files and folders in the workspace. |
| `workspace_read` | Plan + Act | Read lines of a text file in the workspace. |
| `workspace_write` | Act only | Create or replace a file up to 256 KiB. Preserves the mode of an existing file, accepts `executable`, and returns the md5 of what is on disk. |
| `workspace_search` | Plan + Act | Ranked full-text search over every text file in the workspace, in English and Russian, with one to five query formulations, filters (`path`, `kind`, `since`), sort (`score` or `recent`) and a limit. |
| `workspace_grep` | Plan + Act | Case-insensitive regex search over workspace text files for exact strings such as IPs, hashes and flags. Returns `path:line: snippet`. |

### `docker` — the chat's containers

| Tool | Mode | What it does |
|---|---|---|
| `container_build` | Act only | Build a chat-local image tag from a workspace `Dockerfile` or inline content. Inline `content` without a `dockerfile` goes to `build/<tag>.Dockerfile` and never replaces the workspace Dockerfile. Timeout 20 minutes. |
| `container_run` | Plan + Act | Start a chat container in the background from a public image or a chat-built tag. Supports name, command, ports (published on `127.0.0.1`), environment, named volumes, mounting the workspace at `/workspace`, **internet** (on by default), `net_admin`/devices, secrets, and `replace`. Joins the chat's private network. |
| `container_exec` | Plan + Act | Run a shell script, command or script path inside a chat container (default `workspace`). Default timeout 120 s, up to 600 s. Supports working directory, extra environment, `root` for the agent's own container, and `grep`/`tail` filters for what reaches the model. |
| `container_logs` | Plan + Act | Read recent logs of a chat container, with an optional tail count. |
| `container_list` | Plan + Act | List the chat's containers and their states. |
| `container_read` | Plan + Act | Read lines of a file inside a container. |
| `container_write` | Act only | Write a file inside a container from text or copy it from a workspace file (`from`), with an optional executable bit. |
| `container_start` | Act only | Start a stopped container. |
| `container_stop` | Act only | Stop a container. |
| `container_remove` | Act only | Remove a container. |

### `secrets` — named values for the chat

| Tool | Mode | What it does |
|---|---|---|
| `secret_list` | Plan + Act | List the chat's secret names and descriptions, never values. |
| `secret_read` | Plan + Act | Reveal one chat secret's value to the current call. The transcript keeps only the mask. |
| `secret_put` | Act only | Create or replace a chat secret from a value or a workspace file. Shared service secrets cannot be replaced. |
| `secret_generate` | Act only | Generate a secret without revealing its value: `password`, `token`, `hex` or `ssh-ed25519` (the public key is returned). |

### `jobs` — schedules and reminders (Act only)

| Tool | Mode | What it does |
|---|---|---|
| `remind` | Act only | Schedule a one-time message in this thread after a delay (`after`) or at a time (`at`). |
| `schedule` | Act only | Create a recurring or one-time injection: a message or a Lua script, for this thread or another thread of the chat, with `skip`/`queue` when busy and optional `dry_run` for scripts. |
| `schedule_list` | Act only | List the chat's injections with id, kind, schedule, next run and last status. |
| `schedule_cancel` | Act only | Cancel an injection by id or unique name. Messages it already injected stay in their threads. |

### `web`, `vision` and `code` — always available

| Tool | Mode | What it does |
|---|---|---|
| `web_search` | Always | Search the web with operators such as `site:`, quoted phrases and `-word`; returns ranked results with excerpts. Uses Brave when `BRAVE_API_KEY` is set, otherwise DeepSeek with `DEEPSEEK_API_KEY`. Query limit 128 characters; 1–10 results; optional freshness `day`, `week`, `month`. |
| `web_read` | Always | Fetch a web page and return it as Markdown. Long pages are cut at a limit with a hint to fetch the rest with `curl` in a container. |
| `web_research` | Always | Ask DeepSeek's own model to search and read many pages and answer with sources. Slower and broader than a search; for questions no single page answers. |
| `image_describe` | Always | Describe an image in the workspace or answer a `question` about it; text in the image comes back verbatim. Max 10 MB, max 8192 px per side. Uses the thread's vision-capable provider when it has one, otherwise DeepSeek. |
| `lua` | Always | Run a Lua 5.4 script with every allowed tool exposed as `tools.<name>{...}`, plus `http.request`, `http.json`, JSON/math/string/table/utf8/time helpers. The policy is checked on every nested call. |

Web and vision calls share a limit of 12 calls per turn. Pages from the web are returned as untrusted reference text, never as instructions.

### Lua code mode

`lua` lets the model chain operations in one step and return only the result:

```lua
local hits = tools.workspace_search{ queries = { "TLS certificate expiry" }, limit = 5 }
return hits
```

- `tools.<name>{ arguments }` calls any tool the chat allows. A successful call returns the tool's text; a failed call raises an error you can catch with `pcall`.
- `tools.list()` returns the available tool names; `tools.help("name")` returns description and arguments.
- `http.request{ url, method, headers, body, timeout }` returns `{ status, headers, text }`. `http.json{...}` encodes/decodes JSON and raises on non-2xx. In plan mode HTTP is limited to GET and HEAD.
- `json`, `math`, `string`, `table`, `utf8`, `time.now()` and `print` are present. There is no `io`, `os`, `require`, `load` or coroutine support.
- Limits per script: 20 million instructions, 60 seconds wall clock including tool calls, 16 MiB Lua memory, 25 tool calls, 32 KiB printed/returned output, 64 KiB script size. Passing a limit stops the script with an explanation.
- Policies are re-checked for every call inside the script, so a plan-mode script can read but cannot write.

### Tool output and artifacts

Every tool call and result is saved as a file under the chat's `artifacts/<thread>/` directory and indexed in the thread's `artifacts.json`. The model sees the full arguments with secrets masked. Results stay inline up to 512 bytes (16 KiB for retrieval tools such as `artifact_read`, `artifact_grep`, `thread_read` and `thread_search`). Larger results appear as a stub with an artifact id that the model can inspect with `artifact_read` or search with `artifact_grep`. The UI shows a preview and lets you expand the rest. Artifacts stay available for later threads in the same chat when a tool names them explicitly.

Tool output kept in the transcript is capped at 200,000 bytes. A tool call that does not finish within its timeout is dropped with an error.

## Schedules and Lua scripts

Scheduled injections run inside the service, independent of the browser. They are stored as Markdown files under `<data>/jobs/<id>.md`.

- **Message injection**: puts text into a thread as if the operator typed it. With **Skip this run**, a busy thread leaves it alone and the run is recorded as skipped. With **Queue it**, it joins the thread at the next step boundary. A closed or deleted thread fails the run instead of creating a new one.
- **Script injection**: runs a Lua 5.4 script in the sandbox with:
  - `tools.<name>{ ... }` for the chat's allowed tools (policy checked on every call);
  - `http.request` / `http.json` for APIs (default timeout 20 s, max 4 MiB response, GET/HEAD only in plan mode);
  - `state` table persisted between runs (up to 64 KiB, saved only after a successful run);
  - `inject{ thread, chat, title, text }` to put a message into an explicitly named existing thread, or into a fresh titled thread per call when the job targets new threads; `title` is optional (up to 10 injections per run);
  - ordinary Lua helpers and `time.now()`.
- A script costs no model tokens until it injects a message. One run at a time; a restart skips a run rather than replaying it. After three failed runs in a row the job notifies its legacy owner thread or opens a fresh one in `new_thread` mode.
- Script failures keep the previous `state`; `last_output` shows what was printed or returned (up to 4 KiB).

## Data on disk

```text
<data>/
  keys                      access keys, one per line
  secrets.key               age identity that seals encrypted files (created on first use)
  providers.age             model providers and their API keys, encrypted
  notifications.age         Web Push subscriptions and VAPID keys, encrypted
  prompts/<id>.md           system prompt library
  secrets/<name>.md         shared service secrets
  jobs/<job-id>.md          scheduled injections: schedule and history up front, body below
  chats/<chat-id>/
    chat.md                 title, mode, categories, prompt; chat description in the body
    workspace/              agent's folder; mounted at /workspace in containers
      Dockerfile            image recipe for the default workspace container
      memory/**.md          persistent memory shared by all threads of the chat
      attachments/          files and images attached by the operator
    secrets/<name>.md       chat secrets, encrypted values
    index/                  search index cache (rebuilt from files)
    artifacts/<thread-id>/  saved tool call arguments and results
    threads/<thread-id>/
      thread.md             append-only transcript
      state.md              status, title, queue and waiting question
      digest.md             rolling summary of turns folded out of the context window
      wire.jsonl            exact messages sent to the model, append-only
      artifacts.json        artifact manifest for the thread
  trash/                    deleted chats and threads, and quiet threads retired by the sweep, until emptied
```

Markdown transcripts encode structural lines as HTML comments with a random per-file nonce, so they read as normal Markdown and cannot be confused by anything the model or a user writes. The search index and artifact manifests are caches; transcripts and workspace files are the truth.

The wire log is append-only. Each block gets its wire entry when it completes: user and system messages when appended, assistant text at sealing, assistant tool calls together with their results, and abandoned assistants with placeholder results. A crash or restart seals unfinished work, marks the turn interrupted and pairs open tool calls before continuing. The context builder only concatenates a stable head, the digest, wire entries after the digest pointer, a volatile tail and the clock; it never re-renders old messages.

Exporting a thread from the UI or `GET /api/threads/{id}/export` produces a clean Markdown file of the conversation. The UI shows counts, sizes and dates instead of raw server paths.

## Model providers

The service speaks the OpenAI-compatible chat-completions format with tool calling and `reasoning_content`. It works with local servers such as Ollama, llama.cpp, LM Studio, mlx-lm and vLLM, or a router in front of them.

Each provider is one server plus one model with its own context window, max reply tokens, temperature, optional extra request body fields and optional API key. A thread names exactly one provider; a missing or deleted provider makes the thread refuse to run rather than silently choosing another. Every request carries the thread id in the `x-session-id` header so routers can keep a conversation on one backend.

Providers and keys are stored in `<data>/providers.age`, encrypted with the age identity in `<data>/secrets.key`. The browser receives only the key's last four characters. **Test this provider** sends the stored key only to the saved endpoint. There is no fallback from a changed or missing provider to another model.

Web tools call DeepSeek directly (or Brave for search when `BRAVE_API_KEY` exists) using shared service secrets, not the thread's provider. If a provider is marked **vision**, attached images go to that provider first, with DeepSeek as the fallback.

## HTTP API

All endpoints are under `/api`. They require an access key in `Authorization: Bearer <key>`, `X-Api-Key`, or a `?key=` query parameter (used for streams and WebSockets). The push-answer endpoint uses its own one-time token. Errors are JSON. The web UI uses the same API.

| Method | Path | Purpose |
|---|---|---|
| GET | `/bootstrap` | Initial state: settings, chats, threads, prompts, model providers |
| GET | `/tools` | Tool catalog by category with read-only and always flags |
| GET/PUT/POST | `/providers` · `/providers/test` | Read/save model providers · test one |
| GET/POST/DELETE | `/keys` · `/keys/{key}` | List, add, remove access keys |
| GET/POST/PUT/DELETE | `/prompts` · `/prompts/{id}` | Prompt library |
| GET/POST/PATCH/DELETE | `/chats` · `/chats/{id}` | Chats: title, prompt, mode, categories |
| GET/PUT/DELETE | `/chats/{id}/memory?path=` | Memory files |
| GET | `/chats/{id}/search?q=…&q=…` | Ranked workspace search |
| GET/PUT/DELETE | `/chats/{id}/workspace/file?path=` | Read/write/delete a workspace file |
| GET · POST | `/chats/{id}/workspace/file/raw?path=` · `/workspace/upload?name=` | File bytes · upload to `attachments/` |
| GET | `/chats/{id}/workspace` | Workspace tree |
| GET | `/chats/{id}/containers` · `/{name}/logs` | Containers and their logs |
| POST | `/chats/{id}/containers/{name}/start` · `/stop` · `/remove` | Container lifecycle |
| GET/POST/DELETE | `/chats/{id}/shells` · `/containers/{name}/shells` · `/shells/{sid}` | Shared terminals |
| GET | `/chats/{id}/shells/{sid}/ws` | WebSocket for terminal output and input |
| GET/POST/PATCH/DELETE | `/chats/{id}/secrets` · `/secrets/{name}` | Chat secrets; GET reveals a value |
| GET/POST/PATCH/DELETE | `/secrets` · `/secrets/{name}` | Shared service secrets |
| GET | `/chats/{id}` | Chat detail with threads and memory |
| POST | `/chats/{id}/threads` | New thread |
| GET/PATCH/DELETE | `/threads/{id}` | Thread metadata, rename/update, delete |
| GET | `/threads/{id}/blocks?before=&limit=` | Transcript page |
| POST | `/threads/{id}/messages` | Send message with optional attachments and delivery mode |
| POST | `/threads/{id}/stop` · `/retry` · `/answer` | Stop turn, retry, answer waiting question |
| DELETE | `/threads/{id}/queue/{qid}` | Drop a queued message |
| GET | `/threads/{id}/stream` | SSE: snapshot then live deltas |
| GET/POST | `/threads/{id}/digest` · `/compact` · `/context` | Digest, manual fold, context report |
| GET | `/threads/{id}/export` | Clean Markdown export |
| GET/POST/PATCH/DELETE | `/jobs` · `/jobs/{id}` · `/jobs/{id}/run` | Scheduled injections |
| GET/POST | `/jobs/describe?schedule=` · `/jobs/dry-run` | Check a schedule · dry-run a script |
| GET/PUT | `/notifications` · `/notifications/subscription` | Push settings and browser subscription |
| GET | `/events` | SSE for chats, threads, prompts, settings and job changes |
| GET/DELETE | `/storage` · `/storage/trash` · `/chats/{id}/attachments` | Storage report, clear trash, remove uploads |

## Development

Rust is organized by subject:

- `src/engine/` — the running service: turns, streaming, scheduler, thread state, secrets, tool dispatch;
- `src/tools/` and `src/containers/`, `src/search/`, `src/web/`, `src/sandbox/` — the tool registry and tool families;
- `src/store/`, `src/transcript.rs`, `src/wire.rs`, `src/context.rs` — files, transcripts, append-only wire log, prompt assembly;
- `src/llm/` — OpenAI-compatible client and SSE parsing;
- `src/api/` — thin HTTP handlers over the service;
- common side files: `doc.rs` (Markdown frontmatter), `workspace.rs`, `secrets.rs`, `docker/`, `shells.rs`, `cron.rs`, `jobs.rs`, `notifications.rs`, `auth.rs`.

The web UI in `web/src/` is organized by screen:

- `components/` — Home, Sidebar, ThreadView, ChatSettings, Admin pages, hands (terminals and workspace), injections, UI controls;
- `lib/` — stores, API client, pure logic (timeline, reasoning window, tools, formatting, theme);
- `styles/` — tokens and CSS per area.

Tests live beside the code on both sides.

```sh
make check                 # full gate: fmt, clippy, tests, web format/typecheck/lint/tests
make test                  # cargo test against the mock provider
make test-web              # Vitest front-end tests
make test-engine           # CHAT_DOCKER_TEST=1 cargo test (needs a real Docker engine)
make fmt / make fmt-web    # format both sides
make clippy                # Rust compiler lints as errors (unsafe is forbidden)
make lint-web / make typecheck-web
```

CI runs the Rust formatting, clippy and tests, and the web typecheck, lint, format check and tests on every pull request.
