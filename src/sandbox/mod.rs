//! Code mode: the agent writes a Lua script, and every tool of the chat is a function in
//! it. The research and the decisions are in `docs/embedded-language.md`.
//!
//! A script runs on a thread of its own, in a Lua state made for that one call and dropped
//! with it, under limits a hook enforces — instructions, time, memory — plus limits of its
//! own on tool calls and output. A tool called from the script goes the way every tool call
//! goes, through the registry and the chat's policy, so the script reaches nothing the
//! chat has not.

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

/// The globals of a script: the chat's tools, `json`, the clock, `print` and `pcall` of the
/// service's own — and nothing of the host's.
fn install(
    lua: &Lua,
    run: &Rc<Run>,
    ctx: &ToolCtx,
    policy: ToolPolicy,
    handle: Handle,
    null: Table,
    extras: &Extras,
) -> mlua::Result<()> {
    let globals = lua.globals();
    // `Lua::new()` leaves `io`, `os` and `load` in place; out they go. A file is the
    // workspace tools' to read, the clock is `time.now`, and no script loads another.
    for name in [
        "io",
        "os",
        "package",
        "require",
        "dofile",
        "load",
        "loadstring",
        "debug",
        "coroutine",
    ] {
        globals.raw_set(name, LuaValue::Nil)?;
    }
    let string: Table = globals.raw_get("string")?;
    string.raw_set("dump", LuaValue::Nil)?;
    lua.load(PRELUDE).exec()?;

    // ---- print: the output, and the page while the script runs
    let printer = {
        let (run, out, null) = (run.clone(), ctx.out.clone(), null.clone());
        lua.create_function(move |_, args: Variadic<LuaValue>| {
            if let Some(why) = run.stopped() {
                return Err(mlua::Error::RuntimeError(why.said()));
            }
            let mut line = String::new();
            for (i, arg) in args.iter().enumerate() {
                if i > 0 {
                    line.push('\t');
                }
                line.push_str(&render(arg, &null, false)?);
            }
            line.push('\n');
            if run.printed.borrow().len() + line.len() > LIMITS.output {
                return Err(mlua::Error::RuntimeError(format!(
                    "the script printed more than {} KiB, the most its output may be",
                    LIMITS.output >> 10
                )));
            }
            run.printed.borrow_mut().push_str(&line);
            out.push(line);
            Ok(())
        })?
    };
    globals.raw_set("print", printer)?;

    // ---- pcall and xpcall: as in Lua, except that a stopped script runs nothing more.
    // A hook's error is catchable like any other; without this a loop of `pcall` would
    // catch its own end forever.
    let pcall = {
        let run = run.clone();
        lua.create_function(
            move |lua, (f, args): (mlua::Function, Variadic<LuaValue>)| {
                if let Some(why) = run.stopped() {
                    return Err(mlua::Error::RuntimeError(why.said()));
                }
                match f.call::<Variadic<LuaValue>>(args) {
                    Ok(values) => {
                        let mut all = vec![LuaValue::Boolean(true)];
                        all.extend(values);
                        Ok(Variadic::from(all))
                    }
                    Err(e) => Ok(Variadic::from(vec![
                        LuaValue::Boolean(false),
                        LuaValue::String(lua.create_string(explain(&e))?),
                    ])),
                }
            },
        )?
    };
    globals.raw_set("pcall", pcall)?;
    let xpcall = {
        let run = run.clone();
        lua.create_function(
            move |lua, (handler, f, args): (mlua::Function, mlua::Function, Variadic<LuaValue>)| {
                if let Some(why) = run.stopped() {
                    return Err(mlua::Error::RuntimeError(why.said()));
                }
                match f.call::<Variadic<LuaValue>>(args) {
                    Ok(values) => {
                        let mut all = vec![LuaValue::Boolean(true)];
                        all.extend(values);
                        Ok(Variadic::from(all))
                    }
                    Err(e) => {
                        let err = LuaValue::String(lua.create_string(explain(&e))?);
                        let message = handler.call::<LuaValue>(err)?;
                        Ok(Variadic::from(vec![LuaValue::Boolean(false), message]))
                    }
                }
            },
        )?
    };
    globals.raw_set("xpcall", xpcall)?;

    // ---- json
    let array_metatable = lua.create_table()?;
    array_metatable.raw_set("__array", true)?;
    let json = lua.create_table()?;
    json.raw_set("null", LuaValue::Table(null.clone()))?;
    let decode = {
        let (null, array_metatable) = (null.clone(), array_metatable.clone());
        lua.create_function(move |lua, text: String| {
            let parsed: Json = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::RuntimeError(format!("not JSON: {e}")))?;
            from_json(lua, &parsed, &null, &array_metatable, 0)
        })?
    };
    json.raw_set("decode", decode)?;
    let encode = {
        let null = null.clone();
        lua.create_function(move |_, (value, pretty): (LuaValue, Option<bool>)| {
            let json = to_json_strict(&value, &null, 0).map_err(mlua::Error::RuntimeError)?;
            json_text(&json, pretty == Some(true))
        })?
    };
    json.raw_set("encode", encode)?;
    let array = {
        let array_metatable = array_metatable.clone();
        lua.create_function(move |lua, items: Variadic<LuaValue>| {
            let t = lua.create_table_with_capacity(items.len(), 0)?;
            for (i, item) in items.iter().enumerate() {
                t.raw_set(i + 1, item.clone())?;
            }
            t.set_metatable(Some(array_metatable.clone()))?;
            Ok(LuaValue::Table(t))
        })?
    };
    // An empty table is `{}` to `json.encode`; this one is `[]`.
    json.raw_set("array", array)?;
    globals.raw_set("json", json)?;

    // ---- time
    let time = lua.create_table()?;
    time.raw_set(
        "now",
        lua.create_function(|_, ()| {
            Ok(SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64))
        })?,
    )?;
    globals.raw_set("time", time)?;

    // ---- the chat's tools
    let tools_table = lua.create_table()?;
    let allowed = ctx.app.tools.specs_allowed(&policy);
    for spec in &allowed {
        tools_table.raw_set(
            spec.name,
            tool_function(lua, run, ctx, &policy, &handle, spec.name, &null)?,
        )?;
    }
    let list = lua.create_table_with_capacity(allowed.len(), 0)?;
    for (i, spec) in allowed.iter().enumerate() {
        list.raw_set(i + 1, spec.name)?;
    }
    tools_table.raw_set("list", lua.create_function(move |_, ()| Ok(list.clone()))?)?;
    let names: Vec<&str> = allowed.iter().map(|s| s.name).collect();
    let help = {
        let names = names.clone();
        let app = ctx.app.clone();
        lua.create_function(move |_, name: String| match app.tools.spec(&name) {
            Some(spec) if names.contains(&spec.name) => Ok(format!(
                "{}\n\nArguments:\n{}",
                spec.description,
                serde_json::to_string_pretty(&spec.parameters).unwrap_or_default()
            )),
            _ => Err(mlua::Error::RuntimeError(format!(
                "no tool `{name}` in this chat. There are: {}",
                names.join(", ")
            ))),
        })?
    };
    tools_table.raw_set("help", help)?;
    // A tool the chat does not have is not a nil to trip over: it says why.
    let metatable = lua.create_table()?;
    let missing = {
        let (app, policy, names) = (ctx.app.clone(), policy.clone(), names.clone());
        lua.create_function(
            move |_, (_, name): (LuaValue, String)| -> mlua::Result<()> {
                // The true reason, which the model can act on: the category is not this
                // chat's, or the mode does not allow it now.
                let said = match app.tools.spec(&name) {
                    Some(spec)
                        if policy.categories.is_empty()
                            || policy.categories.iter().any(|c| c == spec.category) =>
                    {
                        format!(
                            "`{name}` is not available in this chat while it is in {} mode",
                            policy.mode
                        )
                    }
                    Some(spec) => format!(
                        "`{name}` is not among this chat's tools: its category `{}` is not granted here. The operator adds it under Tools.",
                        spec.category
                    ),
                    None => format!(
                        "no tool `{name}` in this chat. There are: {}",
                        names.join(", ")
                    ),
                };
                Err(mlua::Error::RuntimeError(said))
            },
        )?
    };
    metatable.raw_set("__index", missing)?;
    tools_table.set_metatable(Some(metatable))?;
    globals.raw_set("tools", tools_table)?;

    // ---- http: the road to an API
    let http_table = install_http(lua, run, ctx, &policy, &handle, &null, &array_metatable)?;
    globals.raw_set("http", http_table)?;

    // ---- state: the script's memory between runs. A job saves it after a run that finished.
    let state = if extras.state.is_null() {
        LuaValue::Table(lua.create_table()?)
    } else {
        from_json(lua, &extras.state, &null, &array_metatable, 0)?
    };
    globals.raw_set("state", state)?;

    // ---- inject: a job's way of waking a thread. Only a job has it.
    if let Some(inject) = &extras.inject {
        let injected = install_inject(lua, run, ctx, &handle, &null, inject.clone())?;
        globals.raw_set("inject", injected)?;
    }
    Ok(())
}

/// `inject{ chat = …, thread = …, text = … }`: the way a job's script wakes a thread.
fn install_inject(
    lua: &Lua,
    run: &Rc<Run>,
    ctx: &ToolCtx,
    handle: &Handle,
    null: &Table,
    inject: Inject,
) -> mlua::Result<mlua::Function> {
    let run = run.clone();
    let out = ctx.out.clone();
    let (handle, null) = (handle.clone(), null.clone());
    lua.create_function(move |lua, args: LuaValue| {
        if let Some(why) = run.stopped() {
            return Err(mlua::Error::RuntimeError(why.said()));
        }
        if run.injected.get() >= MAX_INJECTS {
            return Err(mlua::Error::RuntimeError(format!(
                "the script injected {MAX_INJECTS} times, the most one run may"
            )));
        }
        let value = to_json_strict(&args, &null, 0).map_err(mlua::Error::RuntimeError)?;
        let args: InjectArgs = serde_json::from_value(value).map_err(|e| {
            mlua::Error::RuntimeError(format!(
                "inject{{ text = …, thread = …, chat = … }} takes those, as strings: {e}"
            ))
        })?;
        if args.text.trim().is_empty() {
            return Err(mlua::Error::RuntimeError(
                "`text` is empty: nothing to inject".into(),
            ));
        }
        let went = handle.block_on(inject(args));
        let said = match went {
            Ok(Injected::Queued) => {
                run.injected.set(run.injected.get() + 1);
                Injected::Queued.said().to_string()
            }
            Ok(other) => other.said().to_string(),
            Err(why) => why,
        };
        out.push(format!("→ inject: {said}"));
        Ok(LuaValue::String(lua.create_string(said)?))
    })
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

/// One tool as a function: its arguments as a table, its text back, its failure raised.
/// The call is the service's own — policy, timeout, cancellation — on the thread the
/// script runs in.
fn tool_function(
    lua: &Lua,
    run: &Rc<Run>,
    ctx: &ToolCtx,
    policy: &ToolPolicy,
    handle: &Handle,
    name: &'static str,
    null: &Table,
) -> mlua::Result<mlua::Function> {
    let (run, ctx, policy, handle, null) = (
        run.clone(),
        ctx.clone(),
        policy.clone(),
        handle.clone(),
        null.clone(),
    );
    lua.create_function(move |lua, args: LuaValue| {
        if let Some(why) = run.stopped() {
            return Err(mlua::Error::RuntimeError(why.said()));
        }
        if name == NAME {
            return Err(mlua::Error::RuntimeError(
                "a script cannot run a script: `tools.lua` is the one running".into(),
            ));
        }
        if run.calls.get() >= LIMITS.calls {
            return Err(run.stop(Stop::Calls));
        }
        let args = if args.is_nil() {
            Json::Object(Map::new())
        } else {
            match to_json_strict(&args, &null, 0).map_err(mlua::Error::RuntimeError)? {
                Json::Object(fields) => Json::Object(fields),
                _ => {
                    return Err(mlua::Error::RuntimeError(format!(
                        "`tools.{name}{{ … }}` takes one table of named arguments"
                    )));
                }
            }
        };
        run.calls.set(run.calls.get() + 1);
        let left = LIMITS.time.saturating_sub(run.started.elapsed());
        if left.is_zero() {
            return Err(run.stop(Stop::Time));
        }
        ctx.out.push(format!(
            "→ {name} {}",
            serde_json::to_string(&args).unwrap_or_default()
        ));
        let at = Instant::now();
        let got = handle.block_on(tokio::time::timeout(
            left,
            ctx.app.tools.call(ctx.clone(), &policy, name, args),
        ));
        let ms = at.elapsed().as_millis();
        match got {
            Ok(Ok(text)) => {
                run.tally(name, true);
                ctx.out
                    .push(format!("← {name} in {ms} ms, {}", size(text.len())));
                Ok(LuaValue::String(lua.create_string(&text)?))
            }
            Ok(Err(message)) => {
                run.tally(name, false);
                ctx.out
                    .push(format!("← {name} failed in {ms} ms: {message}"));
                Err(mlua::Error::RuntimeError(format!(
                    "`{name}` failed: {message}"
                )))
            }
            Err(_) => {
                run.tally(name, false);
                ctx.out
                    .push(format!("← {name} dropped at the script's time limit"));
                Err(run.stop(Stop::Time))
            }
        }
    })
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
            let code = tools::required(&args, "code")?.to_string();
            run(ctx, code).await
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::App,
        store::{self, ChatMeta},
        tools::{LiveOutput, ToolCtx},
    };
    use serde_json::json;
    use std::sync::Arc;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_partial_json, method, path},
    };

    /// A chat with a note to find, in the mode given.
    struct Bed {
        _dir: tempfile::TempDir,
        app: Arc<App>,
        chat: ChatMeta,
    }

    async fn bed(mode: &str) -> Bed {
        let dir = tempfile::tempdir().unwrap();
        let app = App::for_tests(dir.path()).await;
        let chat = app
            .store
            .create_chat_with(
                "c",
                "default",
                mode,
                vec!["memory".into(), "thread".into(), "workspace".into()],
            )
            .await
            .unwrap();
        app.store
            .write_memory(&chat.id, "notes/ports.md", "chat listens on port 7878\n")
            .await
            .unwrap();
        Bed {
            _dir: dir,
            app,
            chat,
        }
    }

    fn ctx(app: &Arc<App>, chat: &str) -> ToolCtx {
        ToolCtx {
            app: app.clone(),
            chat_id: chat.to_string(),
            thread_id: crate::ids::ulid(),
            cancel: Default::default(),
            out: Default::default(),
        }
    }

    /// The way the engine runs it: through the registry, under the chat's own policy.
    async fn script(app: &Arc<App>, chat: &str, code: &str) -> Result<String, String> {
        let policy = ToolPolicy::of(&app.store.read_chat_meta(chat).await.unwrap());
        app.tools
            .call(ctx(app, chat), &policy, NAME, json!({ "code": code }))
            .await
    }

    #[tokio::test]
    async fn a_script_calls_the_chat_s_tools_and_gives_back_what_they_say() {
        let b = bed(store::MODE_ACT).await;
        let out = script(
            &b.app,
            &b.chat.id,
            r#"local t = tools.memory_read{ path = "notes/ports.md" }
print("read", #t, "bytes")
return t:match("port (%d+)")"#,
        )
        .await
        .unwrap();
        assert!(out.starts_with("read\t61\tbytes\n7878"), "{out}");
        assert!(out.contains("7878"), "{out}");
        assert!(out.ends_with("1 tool call: memory_read ×1"), "{out}");
    }

    #[tokio::test]
    async fn every_call_from_a_script_leaves_a_trace_for_the_page() {
        let b = bed(store::MODE_ACT).await;
        let (out, mut lines) = LiveOutput::channel();
        let mut c = ctx(&b.app, &b.chat.id);
        c.out = out;
        let got = run(
            c,
            r#"tools.memory_read{ path = "nope.md" } return "after""#.to_string(),
        )
        .await;
        // A failed call raises: nothing after it ran.
        let err = got.unwrap_err();
        assert!(err.contains("`memory_read` failed"), "{err}");
        let trace = {
            let mut all = Vec::new();
            while let Ok(line) = lines.try_recv() {
                all.push(line);
            }
            all
        };
        assert_eq!(trace.len(), 2, "{trace:?}");
        assert!(trace[0].starts_with("→ memory_read "), "{trace:?}");
        assert!(
            trace[1].starts_with("← memory_read failed in "),
            "{trace:?}"
        );
    }

    #[tokio::test]
    async fn in_plan_mode_a_script_reaches_only_what_plan_reaches() {
        let b = bed(store::MODE_PLAN).await;
        let err = script(
            &b.app,
            &b.chat.id,
            r#"tools.memory_write{ path = "x.md", content = "hi" }"#,
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("`memory_write` is not available in this chat while it is in plan mode"),
            "{err}"
        );
        assert!(!err.contains("stack traceback"), "{err}");
        assert!(
            b.app
                .store
                .list_memory(&b.chat.id)
                .await
                .unwrap()
                .iter()
                .all(|f| f.path != "x.md")
        );
        // And what plan does reach, it reaches — an asynchronous tool, awaited from the
        // script's own thread.
        let found = script(
            &b.app,
            &b.chat.id,
            r#"return (tools.workspace_search{ queries = { "port 7878" } }):find("notes/ports.md", 1, true) and "found""#,
        )
        .await
        .unwrap();
        assert!(found.contains("found"), "{found}");
        // `tools.list` is the policy too.
        let listed = script(
            &b.app,
            &b.chat.id,
            r#"for _, n in ipairs(tools.list()) do if n == "memory_write" then return "listed" end end return "not listed""#,
        )
        .await
        .unwrap();
        assert_eq!(listed, "not listed");
    }

    #[tokio::test]
    async fn a_loop_that_never_ends_is_stopped_and_says_why() {
        let b = bed(store::MODE_PLAN).await;
        let err = script(&b.app, &b.chat.id, "while true do end")
            .await
            .unwrap_err();
        assert_eq!(
            err,
            "the script ran out of instructions (20 million): a loop that never ends?"
        );
        // Seen in the prototype: the hook's error is catchable, so a loop of `pcall` would
        // catch its own end forever. A stopped script's `pcall` runs nothing more.
        let err = script(
            &b.app,
            &b.chat.id,
            "while true do pcall(function() while true do end end) end",
        )
        .await
        .unwrap_err();
        assert!(err.contains("ran out of instructions"), "{err}");
        let err = script(
            &b.app,
            &b.chat.id,
            "while true do xpcall(function() while true do end end, function(e) return e end) end",
        )
        .await
        .unwrap_err();
        assert!(err.contains("ran out of instructions"), "{err}");
    }

    #[tokio::test]
    async fn memory_tool_calls_and_output_have_their_limits() {
        let b = bed(store::MODE_PLAN).await;
        let err = script(
            &b.app,
            &b.chat.id,
            "local t = {} for i = 1, 1000 do t[i] = string.rep('x', 1000000) end return #t",
        )
        .await
        .unwrap_err();
        assert_eq!(err, "the script ran out of memory (16 MiB)");

        let err = script(
            &b.app,
            &b.chat.id,
            "for i = 1, 40 do tools.memory_list{} end",
        )
        .await
        .unwrap_err();
        assert_eq!(
            err,
            "the script called tools 25 times, the most one script may"
        );

        let err = script(
            &b.app,
            &b.chat.id,
            "for i = 1, 1000 do print(string.rep('x', 100)) end",
        )
        .await
        .unwrap_err();
        assert_eq!(
            err,
            "the script printed more than 32 KiB, the most its output may be"
        );

        let err = script(&b.app, &b.chat.id, "return string.rep('x', 100000)")
            .await
            .unwrap_err();
        assert!(
            err.starts_with("the script's output is 97 KB; the most is 32"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_script_runs_no_script_and_touches_nothing_of_the_host() {
        let b = bed(store::MODE_PLAN).await;
        let err = script(&b.app, &b.chat.id, "return tools.lua{ code = 'return 1' }")
            .await
            .unwrap_err();
        assert!(err.contains("a script cannot run a script"), "{err}");

        // `Lua::new()` leaves `io`, `os` and `load` in place: a file of the host reads, a
        // command runs. The script's globals have none of it.
        let types = script(
            &b.app,
            &b.chat.id,
            "return table.concat({ type(io), type(os), type(package), type(require), type(dofile), type(load), type(debug), type(coroutine), type(string.dump) }, ',')",
        )
        .await
        .unwrap();
        assert_eq!(types, "nil,nil,nil,nil,nil,nil,nil,nil,nil");

        // A hook does not reach a coroutine — but there is none to make.
        let err = script(
            &b.app,
            &b.chat.id,
            "local f = coroutine.create(function() end)",
        )
        .await
        .unwrap_err();
        assert!(err.contains("attempt to index a nil value"), "{err}");
    }

    #[tokio::test]
    async fn json_goes_both_ways_by_one_set_of_rules() {
        let b = bed(store::MODE_PLAN).await;
        let out = script(
            &b.app,
            &b.chat.id,
            r#"local d = json.decode('{"a":[1,2.5,null],"b":{},"c":[]}')
return json.encode({ a = d.a, n = (d.a[3] == json.null), e = json.array(), c = d.c, b = d.b })"#,
        )
        .await
        .unwrap();
        assert_eq!(out, r#"{"a":[1,2.5,null],"b":{},"c":[],"e":[],"n":true}"#);
        // A whole number stays whole, a decimal stays a decimal: 3 prints as 3, 3.0 as 3.0.
        let out = script(
            &b.app,
            &b.chat.id,
            r#"local d = json.decode('[3, 3.0]') return d[1] .. " " .. d[2]"#,
        )
        .await
        .unwrap();
        assert_eq!(out, "3 3.0");

        let err = script(&b.app, &b.chat.id, "return json.encode({1, x = 2})")
            .await
            .unwrap_err();
        assert!(err.contains("both a sequence and an object"), "{err}");
        let err = script(
            &b.app,
            &b.chat.id,
            "local t = {} t.self = t return json.encode(t)",
        )
        .await
        .unwrap_err();
        assert!(err.contains("nested more than 64 levels"), "{err}");
        let err = script(&b.app, &b.chat.id, "return json.decode('not json')")
            .await
            .unwrap_err();
        assert!(err.contains("not JSON"), "{err}");
    }

    #[tokio::test]
    async fn what_comes_back_is_what_was_printed_then_what_was_returned() {
        let b = bed(store::MODE_PLAN).await;
        let out = script(
            &b.app,
            &b.chat.id,
            "print('a', 1, { x = 2 }) return { ok = true, n = 3 }",
        )
        .await
        .unwrap();
        assert!(
            out.starts_with("a\t1\t{\"x\":2}\n{\n  \"n\": 3,\n  \"ok\": true\n}"),
            "{out}"
        );
        let out = script(&b.app, &b.chat.id, "return 1, 'two'").await.unwrap();
        assert_eq!(out, "[\n  1,\n  \"two\"\n]");
        let out = script(&b.app, &b.chat.id, "local x = 1").await.unwrap();
        assert_eq!(out, "(the script printed nothing and returned nothing)");
        let err = script(&b.app, &b.chat.id, "return print")
            .await
            .unwrap_err();
        assert!(
            err.contains("a function is neither an argument nor JSON"),
            "{err}"
        );
        // Seen live: a script cut a sentence by bytes and printed half a character. It
        // comes back whole, the broken byte a replacement — not the run lost.
        let out = script(
            &b.app,
            &b.chat.id,
            "local s = 'порт 7878' return s:sub(1, 5) .. ' ' .. #'привет'",
        )
        .await
        .unwrap();
        assert_eq!(out, "по\u{fffd} 12");
        // Lua's words for a script that does not parse.
        let err = script(&b.app, &b.chat.id, "local x = = 1")
            .await
            .unwrap_err();
        assert!(
            err.starts_with("the script does not parse: script:1:"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_tool_takes_a_table_and_the_rest_is_said_in_words() {
        let b = bed(store::MODE_PLAN).await;
        let err = script(
            &b.app,
            &b.chat.id,
            "return tools.memory_read('notes/ports.md')",
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("`tools.memory_read{ … }` takes one table of named arguments"),
            "{err}"
        );
        let err = script(&b.app, &b.chat.id, "return tools.help('nope')")
            .await
            .unwrap_err();
        assert!(
            err.starts_with("no tool `nope` in this chat. There are: memory_list,"),
            "{err}"
        );
        let out = script(
            &b.app,
            &b.chat.id,
            "return type(tools.help('memory_read')) .. ' ' .. math.round(2.5) .. ' ' .. math.sign(-3) .. ' ' .. tostring(time.now() > 1700000000)",
        )
        .await
        .unwrap();
        assert_eq!(out, "string 3 -1 true");
        let long = format!("return 1 --{}", "x".repeat(70_000));
        let err = script(&b.app, &b.chat.id, &long).await.unwrap_err();
        assert!(
            err.starts_with("the script is 68 KB; the most one script may be is 64"),
            "{err}"
        );
    }

    /// A stand-in for an API, and a chat whose script may call it in act mode.
    async fn api() -> (MockServer, Bed) {
        let b = bed(store::MODE_ACT).await;
        (MockServer::start().await, b)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_script_talks_to_an_api_with_request_and_json() {
        let (server, b) = api().await;
        Mock::given(method("GET"))
            .and(path("/alerts"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("Content-Type", "application/json")
                    .insert_header("X-Set-Cookie", "a=1")
                    .append_header("X-Set-Cookie", "b=2")
                    .set_body_json(json!([{ "status": "firing", "labels": { "job": "api" } }])),
            )
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/silence"))
            .and(body_partial_json(json!({ "matchers": ["job=api"] })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "id": "s-7" })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/down"))
            .respond_with(ResponseTemplate::new(503).set_body_string("later\n"))
            .mount(&server)
            .await;
        let out = script(
            &b.app,
            &b.chat.id,
            &format!(
                r#"local r = http.request{{ url = "{server}/alerts" }}
print(r.status, r.headers["content-type"], r.headers["x-set-cookie"], #r.text)
local alerts = http.json{{ url = "{server}/alerts" }}
local s = http.json{{ url = "{server}/silence", method = "post", body = {{ matchers = {{ "job=api" }} }}, headers = {{ Authorization = "Bearer x" }} }}
local ok, err = pcall(http.json, {{ url = "{server}/down" }})
return table.concat({{ #alerts, alerts[1].labels.job, s.id, tostring(ok), tostring(err:find("HTTP 503: later", 1, true) ~= nil) }}, " ") "#,
                server = server.uri()
            ),
        )
        .await
        .unwrap();
        let body =
            serde_json::to_string(&json!([{ "status": "firing", "labels": { "job": "api" } }]))
                .unwrap();
        assert!(
            out.starts_with(&format!(
                "200\tapplication/json\ta=1, b=2\t{}\n",
                body.len()
            )),
            "{out}"
        );
        assert!(out.contains("1 api s-7 false true"), "{out}");
        assert!(out.contains("4 tool calls: http ×4"), "{out}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn http_writes_only_in_act_mode_and_its_arguments_are_checked() {
        let (server, b) = api().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
            .mount(&server)
            .await;
        // In plan mode a script reads: GET and HEAD go, the rest is said to wait for act.
        let plan = {
            let mut plan = b.chat.clone();
            plan.mode = store::MODE_PLAN.to_string();
            b.app.store.write_chat(&plan, "").await.unwrap();
            ToolPolicy::of(&plan)
        };
        let got = b
            .app
            .tools
            .call(
                ctx(&b.app, &b.chat.id),
                &plan,
                NAME,
                json!({ "code": format!(r#"return http.request{{ url = "{}", method = "POST", body = "x" }}.status"#, server.uri()) }),
            )
            .await
            .unwrap_err();
        assert!(
            got.contains("`POST` is for act mode: this chat is in plan mode"),
            "{got}"
        );
        let got = script(
            &b.app,
            &b.chat.id,
            &format!(
                r#"return http.request{{ url = "{}", method = "get" }}.status"#,
                server.uri()
            ),
        )
        .await
        .unwrap();
        assert_eq!(got, "200\n\n— 1 tool call: http ×1");

        for (code, words) in [
            ("return http.request{}", "`url` is required"),
            ("return http.request{ method = 'GET' }", "`url` is required"),
            (
                r#"return http.request{ url = "x", headers = { 1 } }"#,
                "`headers` is a table of names and values",
            ),
            (
                r#"return http.request{ url = "http://127.0.0.1:9/", body = { 1 } }"#,
                "`body` is a string; to send JSON, use `http.json`",
            ),
            (
                r#"return http.request{ url = "http://127.0.0.1:9/", timeout = "soon" }"#,
                "`timeout` is a number of seconds",
            ),
            (
                r#"return http.request{ url = "http://127.0.0.1:9/", timeout = 0 }"#,
                "more than 0",
            ),
            (
                r#"return http.request{ url = "https://user:pass@example.com/" }"#,
                "no password",
            ),
            (
                r#"return http.json{ url = "https://example.com/", body = print }"#,
                "a function is neither an argument nor JSON",
            ),
        ] {
            let err = script(&b.app, &b.chat.id, code).await.unwrap_err();
            assert!(err.contains(words), "{code}: {err}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_answer_that_is_not_json_says_so_with_its_status() {
        let (server, b) = api().await;
        Mock::given(path("/text"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>not json</html>"))
            .mount(&server)
            .await;
        let err = script(
            &b.app,
            &b.chat.id,
            &format!(r#"return http.json{{ url = "{}/text" }}"#, server.uri()),
        )
        .await
        .unwrap_err();
        assert!(
            err.contains("HTTP 200 with a body that is not JSON: <html>not json</html>"),
            "{err}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_job_s_run_keeps_its_state_and_wakes_threads_with_inject() {
        let b = bed(store::MODE_ACT).await;
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let inject: Inject = {
            let sent = sent.clone();
            Arc::new(move |args: InjectArgs| {
                let sent = sent.clone();
                Box::pin(async move {
                    sent.lock().unwrap().push(args.clone());
                    match args.text.as_str() {
                        "gone" => Err("no thread `01M8RVHNQA1QYYNERHG1329049`".to_string()),
                        "shut" => Ok(Injected::Closed),
                        _ => Ok(Injected::Queued),
                    }
                })
            })
        };
        let run_it = |code: &'static str, state: Json| {
            let app = b.app.clone();
            let chat = b.chat.id.clone();
            let inject = inject.clone();
            async move {
                run_with(
                    ctx(&app, &chat),
                    code.to_string(),
                    Extras {
                        state,
                        inject: Some(inject),
                    },
                )
                .await
                .unwrap()
            }
        };

        // The memory from the last good run is `state` at the start, and comes back changed.
        let outcome = run_it(
            r#"table.insert(state.seen, "b") print("seen", #state.seen) return #state.seen"#,
            json!({ "seen": ["a"] }),
        )
        .await;
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.state, Some(json!({ "seen": ["a", "b"] })));
        assert_eq!(outcome.injected, 0);

        // `inject` answers with how it went, a thread that is gone included — the script
        // decides what to make of it — and the count keeps only what was queued.
        let outcome = run_it(
            r#"local a = inject{ text = "one" }
local b = inject{ thread = "01M8RVHNQA1QYYNERHG1329049", chat = "01M8RJR12SK8949W10V93J134Z", text = "two" }
local c = inject{ text = "shut" }
return table.concat({ a, b, c, inject{ text = "gone" } }, " | ")"#,
            Json::Null,
        )
        .await;
        assert_eq!(outcome.error, None, "{outcome:?}");
        assert_eq!(
            outcome.output,
            "queued | queued | not injected: the thread is closed | no thread `01M8RVHNQA1QYYNERHG1329049`"
        );
        assert_eq!(outcome.injected, 2);
        {
            let sent = sent.lock().unwrap();
            assert_eq!(
                sent[1].thread.as_deref(),
                Some("01M8RVHNQA1QYYNERHG1329049")
            );
            assert_eq!(sent[1].chat.as_deref(), Some("01M8RJR12SK8949W10V93J134Z"));
        }

        // Ten is the most one run injects; an empty text is not an injection.
        let err = run_it(
            r#"for i = 1, 20 do inject{ text = "x" .. i } end"#,
            Json::Null,
        )
        .await
        .error
        .unwrap();
        assert!(err.contains("the script injected 10 times"), "{err}");
        let err = run_it(r#"return inject{ text = "  " }"#, Json::Null)
            .await
            .error
            .unwrap();
        assert!(err.contains("`text` is empty"), "{err}");

        // A run that fails keeps nothing: the next one sees the memory as it was.
        let outcome = run_it(r#"state.n = 1 error("half way")"#, json!({ "n": 0 })).await;
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("half way"))
        );
        assert_eq!(outcome.state, None);
        // A memory that is not data is not kept either.
        let outcome = run_it("state.f = print", Json::Null).await;
        assert!(
            outcome
                .error
                .as_deref()
                .is_some_and(|e| e.contains("a function")),
            "{outcome:?}"
        );

        // In a turn there is no inject, and the state starts empty.
        let out = script(
            &b.app,
            &b.chat.id,
            "return type(inject) .. ' ' .. tostring(next(state) == nil)",
        )
        .await
        .unwrap();
        assert_eq!(out, "nil true");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn every_http_call_leaves_a_trace_for_the_page() {
        let (server, b) = api().await;
        Mock::given(path("/ok"))
            .respond_with(ResponseTemplate::new(200).set_body_string("pong"))
            .mount(&server)
            .await;
        Mock::given(path("/no"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let (out, mut lines) = LiveOutput::channel();
        let mut c = ctx(&b.app, &b.chat.id);
        c.out = out;
        run(
            c,
            format!(
                r#"http.request{{ url = "{}/ok" }} pcall(http.json, {{ url = "{}/no" }})"#,
                server.uri(),
                server.uri()
            ),
        )
        .await
        .ok();
        let trace = {
            let mut all = Vec::new();
            while let Ok(line) = lines.try_recv() {
                all.push(line);
            }
            all
        };
        assert!(
            trace[0].starts_with("→ GET ") && trace[0].ends_with("/ok"),
            "{trace:?}"
        );
        assert!(
            trace[1].starts_with("← 200 in ") && trace[1].ends_with("4 B"),
            "{trace:?}"
        );
        assert!(
            trace[2].ends_with("/no") && trace[3].starts_with("← 500 in "),
            "{trace:?}"
        );
    }

    #[test]
    fn a_script_is_checked_before_it_is_scheduled() {
        assert!(check("return 1").is_ok());
        assert!(check("  ").unwrap_err().contains("empty"));
        assert_eq!(
            check("local x = = 1").unwrap_err(),
            "the script does not parse: script:1: unexpected symbol near '='"
        );
        // Parsing is not running: nothing here is asked of anyone.
        assert!(check("return tools.memory_read{ path = 'nope.md' }").is_ok());
    }
}
