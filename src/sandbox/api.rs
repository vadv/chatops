//! The API a script is handed: the globals it may call, and the tool bridge behind them.

use super::*;

/// The globals of a script: the chat's tools, `json`, the clock, `print` and `pcall` of the
/// service's own — and nothing of the host's.
pub fn install(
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

/// `inject{ chat = …, thread = …, text = …, title = … }`: the way a job's script wakes a thread.
pub fn install_inject(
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
                "inject{{ text = …, thread = …, chat = …, title = … }} takes those, as strings: {e}"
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

/// One tool as a function: its arguments as a table, its text back, its failure raised.
/// The call is the service's own — policy, timeout, cancellation — on the thread the
/// script runs in.
pub fn tool_function(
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
