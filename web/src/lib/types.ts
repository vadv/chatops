// Mirror of the service's JSON API.

/**
 * One model server. Saved encrypted on the service; its key goes in and never
 * comes out, so a browser can name a key but cannot read one.
 */
export interface Provider {
  name: string;
  base_url: string;
  model: string;
  /** The window this server really allocates. */
  context_window: number;
  /** What one reply may cost, at most. */
  max_output_tokens: number;
  temperature: number;
  /** Extra fields sent in the request body: top_p, top_k, reasoning_effort. */
  extra_body: Record<string, unknown>;
  /** This model looks at images itself. */
  images: boolean;
  /** Trailing volatile tail + clock: right for a prefix-cache server. Off folds them into a
   *  per-turn head for a continuation-cache server (basalt). Absent reads as on. */
  volatile_tail?: boolean;
  /** The built-in model: no server, no key, no network. */
  mock: boolean;
  /** The last characters of the stored key; null when there is none. */
  key_hint: string | null;
}

/** A provider as the admin form sends it. An absent key keeps the stored one. */
export interface ProviderRow {
  name: string;
  base_url: string;
  key?: string;
  /** A clone names its source row: the key comes from it, by name — never from the URL. */
  inherit_from?: string;
  /** The name this row was last saved under: its key is found by this name, not by the URL. */
  previous_name?: string;
  model: string;
  context_window: number;
  max_output_tokens: number;
  temperature?: number;
  extra_body?: Record<string, unknown>;
  images: boolean;
  volatile_tail: boolean;
  mock: boolean;
}

export interface ProviderConfig {
  /** The server the new-thread form preselects; "" when nothing is preselected. It answers no
   *  thread on its own — every thread carries its own `provider`. */
  default: string;
  providers: Provider[];
}

export interface StorageReport {
  trash: { items: number; bytes: number };
  chats: { id: string; title: string; items: number; bytes: number }[];
}

export interface NotificationEventSettings {
  finished: boolean;
  failed: boolean;
  waiting: boolean;
  agent: boolean;
}

export interface PushConfig {
  available: boolean;
  public_key: string | null;
  error: string | null;
  events: NotificationEventSettings;
}

/** The browser's PushSubscription.toJSON(), with no expiration metadata needed here. */
export interface BrowserPushSubscription {
  endpoint: string;
  keys: { p256dh: string; auth: string };
}

/** `plan`: the model may only use read-only tools. `act`: every tool the chat has. */
export type ChatMode = 'plan' | 'act';

export interface ChatMeta {
  id: string;
  title: string;
  prompt: string;
  mode: ChatMode;
  /** Tool categories the chat may use; empty means all of them. */
  categories: string[];
  created: string;
  updated: string;
}

export interface ToolInfo {
  name: string;
  read_only: boolean;
  /** On for every chat, whatever its categories or mode: safe, and read-only. */
  always?: boolean;
  description: string;
}

export interface ToolCategory {
  id: string;
  tools: ToolInfo[];
}

/** What a chat lets its model use; every thread of the chat follows it. */
export interface ToolPolicy {
  mode: ChatMode;
  categories: string[];
}

/** When a message to a busy agent enters the conversation. */
export type Delivery = 'queue' | 'interrupt';

export interface Queued {
  id: string;
  ts: string;
  text: string;
  /** `queue` (the default) or `interrupt` (cut the running turn short). */

  when?: Delivery;
  /** Set when the message comes from a scheduled injection rather than a person. */
  job?: { id: string; name: string } | null;
  /** Files it carries, by path under the workspace. */
  attachments?: string[];
}

/** Where a run's message lands: the job's own thread, or a fresh one per injection. */
export type JobTarget = 'thread' | 'new_thread';

/** A scheduled injection: a message put into a thread on a schedule. */
export interface Job {
  id: string;
  thread: string;
  /** Where a run's message lands; a record from before this field reads as `thread`. */
  target: JobTarget;
  chat: string;
  name: string;
  /** As written: a cron, `every 30m`, or `once <time>`. */
  schedule: string;
  /** The schedule in words. */
  schedule_text: string;
  enabled: boolean;
  if_busy: 'skip' | 'queue';
  created: string;
  updated: string;
  next_run: string | null;
  last_run: string | null;
  last_status: string | null;
  runs: number;
  prompt: string;
  thread_title: string;
  chat_title: string;
  /** A message for the thread, or a Lua script the service runs on the schedule. */
  kind: 'message' | 'script';
  /** A script's last output — what it printed, what it called, or why it stopped. */
  last_output: string | null;
  /** Runs in a row that failed or timed out; one that finished starts them over. */
  failures: number;
  /** A script's memory between runs. */
  state: unknown;
}

export type JobInput = {
  thread?: string;
  target?: JobTarget;
  kind?: Job['kind'];
  name?: string;
  prompt?: string;
  schedule?: string;
  if_busy?: Job['if_busy'];
};

/** A script tried: run now, nothing injected, nothing kept. */
export interface DryRun {
  ok: boolean;
  error: string | null;
  output: string;
  calls: string;
  injected: number;
}

/** What a schedule means and when it fires — for one that is only being typed. */
export interface ScheduleInfo {
  ok: boolean;
  text: string;
  next: string[];
  upcoming: string[];
  error: string | null;
}

export type ThreadStatus = 'idle' | 'running' | 'closed';
export interface PendingQuestion {
  id: string;
  question: string;
  choices: { id: string; title: string }[];
  expires: string;
}

export interface ThreadMeta {
  id: string;
  chat: string;
  title: string;
  status: ThreadStatus;
  /** The named server this thread asks, and the only one it can ask. "" means nobody chose:
   *  the thread refuses to run rather than asking whatever the service prefers. */
  provider?: string;
  /** What the running turn is busy with; absent when idle. */
  phase?: string | null;
  created: string;
  updated: string;
  /** Set when a new-thread injection created this conversation; retention uses it. */
  created_by_job?: string;
  digest_upto: number;
  last_error: string | null;
  /** Explicit wait_for_user question; absent during ordinary idle. */
  waiting_for_user?: PendingQuestion | null;
  queue: Queued[];
  blocks: number;
  last_seq: number;
}

export interface PromptMeta {
  id: string;
  title: string;
  description: string;
  updated: string;
}

export interface Prompt extends PromptMeta {
  body: string;
}

export interface MemFile {
  path: string;
  size: number;
  updated: string;
  title: string;
}

export interface Usage {
  input: number | null;
  output: number | null;
  /** How much of the input the server served from its prefix cache. */
  cached?: number | null;
}

export type ThinkingPart = { t: 'thinking'; text: string; ms?: number | null };
export type TextPart = { t: 'text'; text: string; ms?: number | null };
export type ToolPart = { t: 'tool'; id: string; name: string; args: string; input: unknown; ms?: number | null };
export type Part = ThinkingPart | TextPart | ToolPart;

export interface UserBlock {
  seq: number;
  kind: 'user';
  ts: string;
  text: string;
  complete: boolean;
  /** Set when the message came from a scheduled injection. */
  job?: string;
  job_name?: string;
  /** `script` when a scheduled script, not a message, woke the thread. */
  job_kind?: 'message' | 'script';
  /** Files the operator attached, by path under the workspace. */
  attachments?: string[];
}

export interface SystemBlock {
  seq: number;
  kind: 'system';
  ts: string;
  text: string;
  code?: string;
  complete: boolean;
}

export interface AssistantBlock {
  seq: number;
  kind: 'assistant';
  ts: string;
  model?: string;
  stop?: string;
  ms?: number;
  usage?: Usage;
  complete: boolean;
  parts: Part[];
}

export interface ToolBlock {
  seq: number;
  kind: 'tool';
  ts: string;
  call: string;
  name: string;
  ok?: boolean;
  ms?: number;
  output: string;
  complete: boolean;
}

export type Block = UserBlock | SystemBlock | AssistantBlock | ToolBlock;

/** A shell the service keeps in one of the chat's containers; it outlives the page that looks at it. */
export interface ShellInfo {
  id: string;
  /** The container's short name. */
  name: string;
  created: string;
  exited: boolean;
}

/** What a requested fold did: where the digest now reaches, and its size. */
export interface FoldReport {
  folded_upto: number;
  digest_w: number;
  digest_tokens: number;
}

/** What the next prompt of a thread will hold: the composer's context readout. Tokens are the builder's estimate. */
export interface ContextReport {
  /** The model's context window, as configured. */
  window: number;
  /** What the prompt may use: the window less the reply and a margin. */
  budget: number;
  reply: number;
  estimated: number;
  /** Seq of the first block sent after the digest. */
  window_from: number;
  digest_upto: number;
  /** Whole turns above the digest. */
  whole_turns: number;
  /** Whether a fold has anything to do yet. */
  foldable: boolean;
  /** The prompt is larger than the budget and nothing older could be folded. */
  over_budget: boolean;
  /** Input tokens of the newest model call, as the model server counted them. */
  reported: number | null;
  parts: Record<'instructions' | 'tools' | 'digest' | 'user' | 'assistant' | 'reasoning' | 'calls' | 'results', number>;
}

export interface Bootstrap {
  providers: ProviderConfig;
  chats: ChatMeta[];
  threads: ThreadMeta[];
  prompts: PromptMeta[];
  tools: ToolCategory[];
  jobs: Job[];
  docker: EngineStatus;
  secrets: SecretsStatus;
}

/** One of a chat's containers, as the engine sees it. */
export interface Container {
  name: string;
  id: string;
  image: string;
  /** `created`, `running`, `exited`, `restarting`, `paused`, … */
  state: string;
  /** The engine's own words: `Up 3 minutes`, `Exited (0) 2 hours ago`. */
  status: string;
  /** `workspace` (the agent's own shell) or `service`. */
  role: string;
  command: string | null;
  /** Ports published on the host's 127.0.0.1. */
  ports: number[];
  secrets: string[];
  /** The chat's folder is mounted at /workspace. */
  workspace: boolean;
  internet: boolean;
  thread: string | null;
  exit_code: number | null;
}

export interface EngineStatus {
  ok: boolean;
  version?: string | null;
  host?: string;
  error?: string;
}

export interface SecretMeta {
  name: string;
  description: string;
  created: string;
  updated: string;
}

export interface SecretsStatus {
  ok: boolean;
  /** The age public key: what a person seals a file to, to hand it to the service. */
  public?: string | null;
  error?: string;
}

export type SecretKind = 'password' | 'token' | 'hex' | 'ssh-ed25519';

/** A passage the search found, as the model and the page both see it. */
export interface SearchHit {
  path: string;
  title: string;
  headings: string;
  first_line: number;
  last_line: number;
  score: number;
  bm25: number;
  matched: { query: number; words: string[]; mode: string }[];
  snippet: string;
  hits_in_file: number;
  mtime: number;
}

export interface SearchResults {
  hits: SearchHit[];
  files: number;
  passages: number;
  /** The stage each query was answered at: and, or, fuzzy or none. */
  modes: string[];
  index: { files: number; passages: number; added: number; changed: number; removed: number; skipped: number; rebuilt: boolean };
  took_ms: number;
}

export interface WorkspaceEntry {
  /** Relative to the workspace, with `/`. */
  path: string;
  dir: boolean;
  link: boolean;
  size: number;
}

export interface ChatDetail extends ChatMeta {
  description: string;
  threads: ThreadMeta[];
  memory: MemFile[];
}

export interface ThreadPage {
  meta: ThreadMeta;
  blocks: Block[];
  total: number;
  has_more: boolean;
}

export interface BusEvent {
  type:
    | 'chat'
    | 'chat_deleted'
    | 'thread'
    | 'thread_deleted'
    | 'job'
    | 'job_deleted'
    | 'prompts'
    | 'providers'
    | 'memory'
    | 'containers'
    | 'secrets'
    | 'resync';
  data: unknown;
}
