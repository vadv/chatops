//! `http.request` and `http.json` for a script: the chat's tools' own road for APIs, with
//! the script's counters, its remaining time, and the methods its chat's mode allows.

use super::*;
use crate::http;

/// The `http` table: `request` for whatever comes back, `json` for a JSON API.
#[allow(clippy::too_many_arguments)]
pub(super) fn install_http(
    lua: &Lua,
    run: &Rc<Run>,
    ctx: &ToolCtx,
    policy: &ToolPolicy,
    handle: &Handle,
    null: &Table,
    array_metatable: &Table,
) -> mlua::Result<Table> {
    let http = lua.create_table()?;
    let request = {
        let (run, ctx, policy, handle, null) = (
            run.clone(),
            ctx.clone(),
            policy.clone(),
            handle.clone(),
            null.clone(),
        );
        lua.create_function(move |lua, args: LuaValue| {
            let (outgoing, _) =
                http_request(&args, &null, false).map_err(mlua::Error::RuntimeError)?;
            let answer =
                fetch(&run, &ctx, &policy, &handle, outgoing).map_err(mlua::Error::RuntimeError)?;
            let table = lua.create_table()?;
            table.raw_set("status", i64::from(answer.status))?;
            let headers = lua.create_table()?;
            for (name, value) in &answer.headers {
                // Names as Lua reads them best: small; twice the same name: one value, commas.
                let key = name.to_ascii_lowercase();
                let joined = match headers.raw_get::<LuaValue>(key.as_str())? {
                    LuaValue::String(before) => format!("{}{}, {}", text_of(&before), "", value),
                    _ => value.clone(),
                };
                headers.raw_set(key.as_str(), lua.create_string(joined)?)?;
            }
            table.raw_set("headers", headers)?;
            table.raw_set(
                "text",
                lua.create_string(String::from_utf8_lossy(&answer.body).as_bytes())?,
            )?;
            Ok(LuaValue::Table(table))
        })?
    };
    http.raw_set("request", request)?;
    let json = {
        let (run, ctx, policy, handle, null, array_metatable) = (
            run.clone(),
            ctx.clone(),
            policy.clone(),
            handle.clone(),
            null.clone(),
            array_metatable.clone(),
        );
        lua.create_function(move |lua, args: LuaValue| {
            let (mut outgoing, body) =
                http_request(&args, &null, true).map_err(mlua::Error::RuntimeError)?;
            let has = |name: &str| {
                outgoing
                    .headers
                    .iter()
                    .any(|(k, _)| k.eq_ignore_ascii_case(name))
            };
            let (wants_accept, wants_type) = (!has("accept"), body && !has("content-type"));
            if wants_accept {
                outgoing
                    .headers
                    .push(("Accept".into(), "application/json".into()));
            }
            if wants_type {
                outgoing
                    .headers
                    .push(("Content-Type".into(), "application/json".into()));
            }
            let answer =
                fetch(&run, &ctx, &policy, &handle, outgoing).map_err(mlua::Error::RuntimeError)?;
            if !(200..300).contains(&answer.status) {
                return Err(mlua::Error::RuntimeError(format!(
                    "HTTP {}: {}",
                    answer.status,
                    excerpt(&answer.body)
                )));
            }
            let parsed: Json = serde_json::from_slice(&answer.body).map_err(|_| {
                mlua::Error::RuntimeError(format!(
                    "HTTP {} with a body that is not JSON: {}",
                    answer.status,
                    excerpt(&answer.body)
                ))
            })?;
            from_json(lua, &parsed, &null, &array_metatable, 0)
        })?
    };
    http.raw_set("json", json)?;
    Ok(http)
}

/// The arguments of `http.request`/`http.json` as a request: `url` required; `method`
/// GET unless said; `headers` a table of names and values; `body` a string — or, for
/// `http.json`, any value, sent as JSON (and said so in the answer); `timeout` in seconds.
fn http_request(
    args: &LuaValue,
    null: &Table,
    json: bool,
) -> Result<(http::Request, bool), String> {
    let value = to_json_strict(args, null, 0)?;
    let Json::Object(fields) = value else {
        return Err(
            "`http.request{ … }` takes one table: url, method, headers, body, timeout".into(),
        );
    };
    let url = fields
        .get("url")
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("`url` is required")?
        .to_string();
    let method = fields
        .get("method")
        .and_then(Json::as_str)
        .unwrap_or("GET")
        .to_string();
    let headers = match fields.get("headers") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Object(map)) => map
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    Json::String(s) => s.clone(),
                    other => other.to_string(),
                };
                Ok((name.clone(), value))
            })
            .collect::<Result<Vec<_>, String>>()?,
        Some(_) => return Err("`headers` is a table of names and values".into()),
    };
    let body = match fields.get("body") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) => Some(s.clone().into_bytes()),
        Some(other) if json => {
            let text = serde_json::to_vec(other).map_err(|e| e.to_string())?;
            return Ok((
                http::Request {
                    method,
                    url,
                    headers,
                    body: Some(text),
                    timeout: timeout_of(&fields)?,
                },
                true,
            ));
        }
        Some(_) => {
            return Err("`body` is a string; to send JSON, use `http.json`".into());
        }
    };
    Ok((
        http::Request {
            method,
            url,
            headers,
            body,
            timeout: timeout_of(&fields)?,
        },
        false,
    ))
}

fn timeout_of(fields: &Map<String, Json>) -> Result<Option<Duration>, String> {
    match fields.get("timeout") {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Number(n)) => {
            let seconds = n.as_f64().unwrap_or(0.0);
            if seconds.is_nan() || seconds <= 0.0 {
                return Err("`timeout` is a number of seconds, more than 0".into());
            }
            Ok(Some(Duration::from_secs_f64(
                seconds.min(LIMITS.time.as_secs_f64()),
            )))
        }
        Some(_) => Err("`timeout` is a number of seconds".into()),
    }
}

/// One request from a script: the same counters as a tool call, the method by the chat's
/// mode, the time that is left of the script's.
fn fetch(
    run: &Rc<Run>,
    ctx: &ToolCtx,
    policy: &ToolPolicy,
    handle: &Handle,
    request: http::Request,
) -> Result<http::Response, String> {
    if let Some(why) = run.stopped() {
        return Err(why.said());
    }
    if run.calls.get() >= LIMITS.calls {
        return Err(run.halt(Stop::Calls));
    }
    let method = if request.method.trim().is_empty() {
        "GET".to_string()
    } else {
        request.method.trim().to_ascii_uppercase()
    };
    if policy.mode != MODE_ACT && !matches!(method.as_str(), "GET" | "HEAD") {
        return Err(format!(
            "`{method}` is for act mode: this chat is in plan mode, where a script only reads"
        ));
    }
    run.calls.set(run.calls.get() + 1);
    let left = LIMITS.time.saturating_sub(run.started.elapsed());
    if left.is_zero() {
        return Err(run.halt(Stop::Time));
    }
    ctx.out.push(format!("→ {method} {}", request.url));
    let at = Instant::now();
    let got = handle.block_on(tokio::time::timeout(left, http::send(request)));
    let ms = at.elapsed().as_millis();
    match got {
        Ok(Ok(answer)) => {
            run.tally("http", true);
            ctx.out.push(format!(
                "← {} in {ms} ms, {}",
                answer.status,
                size(answer.body.len())
            ));
            Ok(answer)
        }
        Ok(Err(message)) => {
            run.tally("http", false);
            ctx.out.push(format!("← failed in {ms} ms: {message}"));
            Err(message)
        }
        Err(_) => {
            run.tally("http", false);
            ctx.out.push("← dropped at the script's time limit");
            Err(run.halt(Stop::Time))
        }
    }
}

/// The start of an answer, on one line, when it is the thing being reported.
fn excerpt(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let mut flat = String::new();
    for word in text.split_whitespace() {
        if !flat.is_empty() {
            flat.push(' ');
        }
        flat.push_str(word);
        if flat.chars().count() > 300 {
            break;
        }
    }
    let mut cut: String = flat.chars().take(300).collect();
    if cut.chars().count() < flat.chars().count() {
        cut.push('…');
    }
    cut
}
