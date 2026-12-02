//! Values between Lua and JSON: the rules a script can rely on — a sequence of 1..n is an
//! array, string keys an object, `json.null` both ways, and text that is not UTF-8 is
//! taken with a replacement rather than losing the run.

use super::*;

/// A value for `print`: a string as it is, anything else as JSON — on one line, or
/// indented, as asked.
pub(crate) fn render(value: &LuaValue, null: &Table, pretty: bool) -> mlua::Result<String> {
    if let LuaValue::String(s) = value {
        return Ok(text_of(s));
    }
    let json = to_json_strict(value, null, 0).map_err(mlua::Error::RuntimeError)?;
    json_text(&json, pretty)
}

/// A Lua string as text for the model. Seen live: a script cut a Russian sentence by bytes
/// and printed half a character — the script's work is worth more than that byte.
pub(crate) fn text_of(s: &mlua::LuaString) -> String {
    String::from_utf8_lossy(&s.as_bytes()).into_owned()
}

pub(super) fn json_text(json: &Json, pretty: bool) -> mlua::Result<String> {
    let text = if pretty {
        serde_json::to_string_pretty(json)
    } else {
        serde_json::to_string(json)
    };
    text.map_err(|e| mlua::Error::RuntimeError(e.to_string()))
}
pub(super) enum Entries {
    Sequence(Vec<LuaValue>),
    Object(Vec<(String, LuaValue)>),
}

pub(super) fn entries(table: &Table) -> Result<Entries, String> {
    let from_json_array = table.metatable().is_some_and(|mt| {
        matches!(
            mt.raw_get::<LuaValue>("__array"),
            Ok(LuaValue::Boolean(true))
        )
    });
    let mut sequence: Vec<(usize, LuaValue)> = Vec::new();
    let mut object: Vec<(String, LuaValue)> = Vec::new();
    let mut other = false;
    table
        .for_each(|key, value| {
            match key {
                LuaValue::Integer(i) if i >= 1 => sequence.push((i as usize, value)),
                LuaValue::String(s) => object.push((text_of(&s), value)),
                _ => other = true,
            }
            Ok(())
        })
        .map_err(|e| explain(&e))?;
    if other || (!sequence.is_empty() && !object.is_empty()) {
        return Err(
            "a table that is both a sequence and an object, or has keys that are neither \
             positive whole numbers nor strings: make it one or the other"
                .into(),
        );
    }
    if from_json_array || !sequence.is_empty() {
        sequence.sort_by_key(|(i, _)| *i);
        if sequence.iter().enumerate().any(|(at, (i, _))| at + 1 != *i) {
            return Err("a sequence with holes in it — a nil where a value should be".into());
        }
        return Ok(Entries::Sequence(
            sequence.into_iter().map(|(_, value)| value).collect(),
        ));
    }
    object.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(Entries::Object(object))
}

/// A Lua value as the service's tools take their arguments.
pub(crate) fn to_json_strict(value: &LuaValue, null: &Table, depth: usize) -> Result<Json, String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "a value nested more than {MAX_DEPTH} levels — a table that holds itself?"
        ));
    }
    Ok(match value {
        LuaValue::Nil => Json::Null,
        LuaValue::Boolean(b) => Json::Bool(*b),
        LuaValue::Integer(i) => Json::from(*i),
        LuaValue::Number(n) => Json::from(*n),
        LuaValue::String(s) => Json::String(text_of(s)),
        LuaValue::Table(t) if *t == *null => Json::Null,
        LuaValue::Table(t) => match entries(t)? {
            Entries::Sequence(items) => Json::Array(
                items
                    .iter()
                    .map(|v| to_json_strict(v, null, depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            Entries::Object(fields) => Json::Object(
                fields
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), to_json_strict(v, null, depth + 1)?)))
                    .collect::<Result<Map<String, Json>, String>>()?,
            ),
        },
        LuaValue::Function(_) | LuaValue::Thread(_) => {
            return Err("a function is neither an argument nor JSON".into());
        }
        _ => return Err("a value of a kind the service does not take".into()),
    })
}

/// JSON as Lua values: an array is a table of 1..n that encodes back as an array, an
/// object a table of strings, `null` the one table that is `json.null`.
pub(crate) fn from_json(
    lua: &Lua,
    json: &Json,
    null: &Table,
    array_metatable: &Table,
    depth: usize,
) -> mlua::Result<LuaValue> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::RuntimeError(format!(
            "JSON nested more than {MAX_DEPTH} levels"
        )));
    }
    Ok(match json {
        Json::Null => LuaValue::Table(null.clone()),
        Json::Bool(b) => LuaValue::Boolean(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => LuaValue::Integer(i),
            None => LuaValue::Number(n.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(s) => LuaValue::String(lua.create_string(s)?),
        Json::Array(items) => {
            let t = lua.create_table_with_capacity(items.len(), 0)?;
            for (i, item) in items.iter().enumerate() {
                t.raw_set(
                    i + 1,
                    from_json(lua, item, null, array_metatable, depth + 1)?,
                )?;
            }
            t.set_metatable(Some(array_metatable.clone()))?;
            LuaValue::Table(t)
        }
        Json::Object(fields) => {
            let t = lua.create_table_with_capacity(0, fields.len())?;
            for (key, value) in fields {
                t.raw_set(
                    key.as_str(),
                    from_json(lua, value, null, array_metatable, depth + 1)?,
                )?;
            }
            LuaValue::Table(t)
        }
    })
}
