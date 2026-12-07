//! Code mode: the agent writes a Lua script, and every tool of the chat is a function in
//! it. The research and the decisions are in `docs/embedded-language.md`.
//!
//! A script runs on a thread of its own, in a Lua state made for that one call and dropped
//! with it, under limits a hook enforces — instructions, time, memory — plus limits of its
//! own on tool calls and output. A tool called from the script goes the way every tool call
//! goes, through the registry and the chat's policy, so the script reaches nothing the
//! chat has not.

use self::api::install;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures::future::BoxFuture;
use mlua::{HookTriggers, Lua, MultiValue, Table, Value as LuaValue, Variadic, VmState};
use serde_json::{Map, Value as Json};
use tokio::runtime::Handle;

use crate::{
    store::{MODE_ACT, ToolPolicy},
    tools::{self, Registry, ToolCtx, ToolSpec},
};

mod convert;
mod http;

use convert::json_text;
pub(super) use convert::{from_json, render, text_of, to_json_strict};
use http::install_http;

pub const NAME: &str = "lua";

/// What one script may use. Small on purpose: a model's loop that never ends is over in a
/// blink, and a useful script fits well inside.
pub struct Limits {
    /// VM instructions, as the hook counts them.
    pub instructions: u64,
    /// Wall clock, tool calls included.
    pub time: Duration,
    /// Lua's own heap.
    pub memory: usize,
    /// What `print` and `return` give the model, together.
    pub output: usize,
    /// Calls to tools from one script.
    pub calls: usize,
    /// The script itself.
    pub code: usize,
}

pub const LIMITS: Limits = Limits {
    instructions: 20_000_000,
    time: Duration::from_secs(60),
    memory: 16 << 20,
    output: 32 << 10,
    calls: 25,
    code: 64 << 10,
};

/// How often the hook looks at the counters, in VM instructions.
const HOOK_EVERY: u32 = 1_000;
/// How deep a value may nest on its way between Lua and JSON.
pub(super) const MAX_DEPTH: usize = 64;
/// Messages one run of a job may put into threads: a dispatcher, not a flood.
pub const MAX_INJECTS: usize = 10;

const PRELUDE: &str = "
function math.round(x) if x >= 0 then return math.floor(x + 0.5) end return math.ceil(x - 0.5) end
function math.sign(x) if x > 0 then return 1 elseif x < 0 then return -1 else return x end end
";

/// Why a script was stopped. Once stopped it stays stopped: the hook raises on every look
/// and `pcall` runs nothing more, so a loop that catches its errors ends with the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Instructions,
    Time,
    Calls,
    Cancelled,
}

impl Stop {
    fn said(self) -> String {
        match self {
            Self::Instructions => format!(
                "the script ran out of instructions ({} million): a loop that never ends?",
                LIMITS.instructions / 1_000_000
            ),
            Self::Time => format!("the script ran out of time ({} s)", LIMITS.time.as_secs()),
            Self::Calls => format!(
                "the script called tools {} times, the most one script may",
                LIMITS.calls
            ),
            Self::Cancelled => "the turn was stopped".into(),
        }
    }
}

/// What a run as a job has, and a run in a turn has not.
#[derive(Default)]
pub struct Extras {
    /// The script's memory from its last good run; `null` for none yet.
    pub state: Json,
    /// Puts a message into a thread the way an injection goes, and answers how it went.
    pub inject: Option<Inject>,
}

/// What a script asks to inject: the text, and where — the job's own chat and thread
/// unless it says.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct InjectArgs {
    #[serde(default)]
    pub chat: Option<String>,
    #[serde(default)]
    pub thread: Option<String>,
    pub text: String,
}

/// How an inject went, in the words the script reads.
#[derive(Debug, PartialEq, Eq)]
pub enum Injected {
    Queued,
    Skipped,
    Closed,
    /// A dry run: shown, not done.
    DryRun,
}

impl Injected {
    fn said(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Skipped => "skipped: the thread is busy and the job does not wait",
            Self::Closed => "not injected: the thread is closed",
            Self::DryRun => "dry run: not injected",
        }
    }
}

pub type Inject =
    Arc<dyn Fn(InjectArgs) -> BoxFuture<'static, Result<Injected, String>> + Send + Sync>;

/// How a script ended: what it said, and whether it finished.
#[derive(Debug, Default)]
pub struct Outcome {
    /// What was printed and returned — or why it stopped.
    pub output: String,
    /// Set when the script did not finish: a limit, an error, a script that does not parse.
    pub error: Option<String>,
    /// Stopped by the clock.
    pub timed_out: bool,
    /// The script's memory as it left it — only when it finished.
    pub state: Option<Json>,
    /// Messages the script put into threads.
    pub injected: usize,
}

/// One script's counters, shared by the hook, `print`, `pcall` and the tool functions.
pub(super) struct Run {
    pub(super) started: Instant,
    pub(super) stopped: RefCell<Option<Stop>>,
    pub(super) instructions: Cell<u64>,
    pub(super) calls: Cell<usize>,
    pub(super) printed: RefCell<String>,
    /// Tool calls by name: those that worked and those that did not.
    pub(super) tally: RefCell<BTreeMap<String, (usize, usize)>>,
    /// Messages put into threads.
    pub(super) injected: Cell<usize>,
}

impl Run {
    pub(super) fn stopped(&self) -> Option<Stop> {
        *self.stopped.borrow()
    }

    /// Stops the script for good, with the error the hook raises from here on.
    pub(super) fn stop(&self, why: Stop) -> mlua::Error {
        mlua::Error::RuntimeError(self.halt(why))
    }

    /// The same, in words for wherever they are needed.
    pub(super) fn halt(&self, why: Stop) -> String {
        let mut stopped = self.stopped.borrow_mut();
        // The first reason is the true one.
        let why = (*stopped).unwrap_or(why);
        *stopped = Some(why);
        why.said()
    }

    pub(super) fn tally(&self, name: &str, ok: bool) {
        let mut tally = self.tally.borrow_mut();
        let entry = tally.entry(name.to_string()).or_insert((0, 0));
        if ok {
            entry.0 += 1;
        } else {
            entry.1 += 1;
        }
    }
}

/// Run a script for a turn: what it printed and returned, or why it stopped.
pub async fn run(ctx: ToolCtx, code: String) -> Result<String, String> {
    let outcome = run_with(ctx, code, Extras::default()).await?;
    match outcome.error {
        Some(why) => Err(why),
        None => Ok(outcome.output),
    }
}

/// Run a script and say how it went — for a job, which keeps its memory and its outcome.
/// An `Err` is a run that could not even start.
pub async fn run_with(ctx: ToolCtx, code: String, extras: Extras) -> Result<Outcome, String> {
    if code.len() > LIMITS.code {
        return Err(format!(
            "the script is {} KB; the most one script may be is {}",
            code.len() >> 10,
            LIMITS.code >> 10
        ));
    }
    // The script reaches exactly what the chat allows, checked on every call.
    let policy = match ctx.app.store.read_chat_meta(&ctx.chat_id).await {
        Ok(chat) => ToolPolicy::of(&chat),
        Err(_) => ToolPolicy::locked(),
    };
    // Lua is synchronous and its state is not Send: a thread of its own, the state made and
    // dropped there, every tool call awaited from that thread on the service's runtime.
    let handle = Handle::current();
    tokio::task::spawn_blocking(move || {
        let lua = Lua::new();
        let run = Rc::new(Run {
            started: Instant::now(),
            stopped: RefCell::new(None),
            instructions: Cell::new(0),
            calls: Cell::new(0),
            printed: RefCell::new(String::new()),
            tally: RefCell::new(BTreeMap::new()),
            injected: Cell::new(0),
        });
        // Lua's errors are the crate's; the model gets words.
        (|| -> Result<Outcome, String> {
            lua.set_memory_limit(LIMITS.memory)
                .map_err(|e| explain(&e))?;
            set_hook(&lua, &run, &ctx).map_err(|e| explain(&e))?;
            let null = lua.create_table().map_err(|e| explain(&e))?;
            install(&lua, &run, &ctx, policy, handle, null.clone(), &extras)
                .map_err(|e| explain(&e))?;
            let called = lua.load(&code).set_name("script").call::<MultiValue>(());
            let injected = run.injected.get();
            let mut outcome = match called {
                Ok(returned) => {
                    let printed = finish(&run, returned, &null);
                    // The memory as the script left it — kept only from a run that finished.
                    let state = lua
                        .globals()
                        .raw_get::<LuaValue>("state")
                        .map_err(|e| explain(&e))
                        .and_then(|v| to_json_strict(&v, &null, 0));
                    match (printed, state) {
                        (Ok(output), Ok(state)) => Outcome {
                            output,
                            error: None,
                            timed_out: false,
                            state: Some(state),
                            injected,
                        },
                        (Err(why), _) | (_, Err(why)) => Outcome {
                            output: why.clone(),
                            error: Some(why),
                            timed_out: false,
                            state: None,
                            injected,
                        },
                    }
                }
                Err(e) => {
                    let why = explain(&e);
                    Outcome {
                        timed_out: run.stopped() == Some(Stop::Time),
                        output: why.clone(),
                        error: Some(why),
                        state: None,
                        injected,
                    }
                }
            };
            // What the script said, over what it called.
            if let Some(reason) = &outcome.error {
                outcome.output = reason.clone();
            }
            Ok(outcome)
        })()
    })
    .await
    .map_err(|e| format!("the script's thread ended badly: {e}"))?
}

/// The hook: every so many instructions, the counters. Code inside Rust — a tool, a
/// pattern match — is not seen here; the wall clock is kept by the tool's own call.
fn set_hook(lua: &Lua, run: &Rc<Run>, ctx: &ToolCtx) -> mlua::Result<()> {
    let (run, cancel) = (run.clone(), ctx.cancel.clone());
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(HOOK_EVERY),
        move |_, _| {
            if let Some(why) = run.stopped() {
                return Err(mlua::Error::RuntimeError(why.said()));
            }
            let n = run.instructions.get() + u64::from(HOOK_EVERY);
            run.instructions.set(n);
            let why = if n > LIMITS.instructions {
                Some(Stop::Instructions)
            } else if run.started.elapsed() > LIMITS.time {
                Some(Stop::Time)
            } else if cancel.is_cancelled() {
                Some(Stop::Cancelled)
            } else {
                None
            };
            match why {
                Some(why) => Err(run.stop(why)),
                None => Ok(VmState::Continue),
            }
        },
    )
}

/// Whether a script parses — said before it is scheduled, not after it wakes nobody.
pub fn check(code: &str) -> Result<(), String> {
    if code.trim().is_empty() {
        return Err("the script is empty".into());
    }
    if code.len() > LIMITS.code {
        return Err(format!(
            "the script is {} KB; the most one script may be is {}",
            code.len() >> 10,
            LIMITS.code >> 10
        ));
    }
    let lua = Lua::new();
    lua.load(code)
        .set_name("script")
        .into_function()
        .map(|_| ())
        .map_err(|e| explain(&e))
}

/// What the model gets: what was printed, then what was returned — a string as it is,
/// anything else as JSON — then what the script called.
fn finish(run: &Run, returned: MultiValue, null: &Table) -> Result<String, String> {
    let values: Vec<&LuaValue> = returned.iter().filter(|v| !v.is_nil()).collect();
    let mut out = run.printed.borrow().clone();
    let ret = match values.as_slice() {
        [] => String::new(),
        [LuaValue::String(s)] => text_of(s),
        [one] => render(one, null, true).map_err(|e| explain(&e))?,
        many => {
            // Several values: an array, one line each.
            let mut text = String::from("[\n");
            for (i, v) in many.iter().enumerate() {
                if i > 0 {
                    text.push_str(",\n");
                }
                text.push_str("  ");
                // Each as JSON, a string in its quotes: the array stays JSON.
                let item = serde_json::to_string_pretty(&to_json_strict(v, null, 0)?)
                    .map_err(|e| e.to_string())?;
                text.push_str(&item.replace('\n', "\n  "));
            }
            text.push_str("\n]");
            text
        }
    };
    if !out.is_empty() && !ret.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&ret);

    let tally = run.tally.borrow();
    let calls = tally
        .values()
        .map(|(ok, failed)| ok + failed)
        .sum::<usize>();
    if calls > 0 {
        let failed: usize = tally.values().map(|(_, failed)| failed).sum();
        let lines: Vec<String> = tally
            .iter()
            .map(|(name, (ok, failed))| {
                let times = ok + failed;
                format!(
                    "{name} ×{times}{}",
                    if *failed > 0 {
                        format!(" ({failed} failed)")
                    } else {
                        String::new()
                    }
                )
            })
            .collect();
        out.push_str(&format!(
            "\n\n— {calls} tool call{}: {}",
            if calls == 1 { "" } else { "s" },
            lines.join(", ")
        ));
        let _ = failed;
    }
    drop(tally);

    if out.trim().is_empty() {
        return Ok("(the script printed nothing and returned nothing)".into());
    }
    if out.len() > LIMITS.output {
        return Err(format!(
            "the script's output is {} KB; the most is {} — filter or sum up in the script",
            out.len() >> 10,
            LIMITS.output >> 10
        ));
    }
    Ok(out)
}

/// A table as one thing or the other: a sequence of 1..n with nothing else, or an object
/// of string keys, in the order of the alphabet — Lua keeps none that a reader could count
/// on. An empty table is an object, unless it came from JSON as an array — or was made by
/// `json.array`.
/// An error of Lua as the model reads it: what and where, without the crate's prefixes.
fn explain(error: &mlua::Error) -> String {
    match error {
        mlua::Error::SyntaxError { message, .. } => format!(
            "the script does not parse: {}",
            message.replace("[string \"script\"]", "script")
        ),
        mlua::Error::MemoryError(_) => {
            format!("the script ran out of memory ({} MiB)", LIMITS.memory >> 20)
        }
        mlua::Error::CallbackError { cause, .. } => explain(cause),
        other => {
            let text = other.to_string();
            let first = text.split("\nstack traceback:").next().unwrap_or(&text);
            first
                .trim_start_matches("runtime error: ")
                .replace("[string \"script\"]", "script")
                .to_owned()
        }
    }
}

pub(super) fn size(bytes: usize) -> String {
    if bytes >= 1 << 10 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// The tool's own description: the contract and the limits, in so many words.
pub fn description() -> &'static str {
    format!(
        "Run a Lua 5.4 script in which every tool of this chat is a function: \
         `tools.<name>{{ arguments }}` — one table with the tool's own arguments. A call \
         returns the tool's text, or raises with the tool's message (catch it with `pcall`). \
         `tools.list()` names them; `tools.help(\"name\")` repeats one's description and \
         arguments. Also there: `http.request{{ url, method, headers, body, timeout }}` \
         answering `{{ status, headers, text }}`, and `http.json{{ … }}` for a JSON API — a \
         table in, a table out, a non-2xx answer raised (GET and HEAD only while the chat \
         is in plan mode); `json.decode` and `json.encode` (`json.null`), `math`, `string`, \
         `table`, `utf8`, `time.now()`. `print` goes to the output; `return` a \
         string as it is, anything else as JSON. Limits per script: {} million instructions, \
         {} s, {} MiB of memory, {} tool calls, {} KiB of output — past one, the script \
         stops and says so. For a chain of calls, a loop over results, or filtering and \
         summing before anything reaches you. No `io`, `os`, `require` or `coroutine`.",
        LIMITS.instructions / 1_000_000,
        LIMITS.time.as_secs(),
        LIMITS.memory >> 20,
        LIMITS.calls,
        LIMITS.output >> 10,
    )
    .leak()
}

/// What every system prompt says of it.
pub fn prompt_section() -> &'static str {
    "## Code\n\n`lua` runs a script you write, with every tool of this chat as `tools.name{arguments}`: for chains of lookups, loops over results, and filtering or summing before anything reaches you. A call returns the tool's text; a failed call raises. Prefer it to many steps of the same call — and one call at a time when one will do.\n\n"
}

pub fn register(r: &mut Registry) {
    let mut spec = ToolSpec::new(
        NAME,
        "code",
        true,
        description(),
        tools::obj(
            &[("code", "string", "The whole Lua 5.4 script.")],
            &["code"],
        ),
    );
    // The script keeps its own time; this is that and a moment to let go.
    spec.timeout = Some(LIMITS.time + Duration::from_secs(10));
    // It only runs what the chat already allows, call by call: on for every chat.
    r.register(
        spec.always(),
        |ctx: ToolCtx, args: serde_json::Value| async move {
            let code = tools::raw_required(&args, "code")?.to_string();
            run(ctx, code).await
        },
    );
}

mod api;

#[cfg(test)]
mod tests;
