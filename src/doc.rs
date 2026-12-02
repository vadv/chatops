//! Markdown documents with a YAML frontmatter block: the unit of storage for
//! everything that is mutable (chats, prompts, settings, thread state).

use serde_json::{Map, Value};

#[derive(Debug, Clone, Default)]
pub struct Doc {
    pub meta: Map<String, Value>,
    pub body: String,
}

/// Split a document into its frontmatter (as a JSON map) and the body below it.
pub fn split(src: &str) -> Doc {
    let mut meta = Map::new();
    let mut body = src;

    if let Some(rest) = src
        .strip_prefix("---\n")
        .or_else(|| src.strip_prefix("---\r\n"))
    {
        let mut consumed = 0;
        for line in rest.split_inclusive('\n') {
            consumed += line.len();
            if line.trim_end() == "---" {
                meta = serde_norway::from_str::<Value>(&rest[..consumed - line.len()])
                    .ok()
                    .and_then(|v| match v {
                        Value::Object(m) => Some(m),
                        _ => None,
                    })
                    .unwrap_or_default();
                let after = &rest[consumed..];
                // `render` puts one blank line between the frontmatter and the body.
                body = after
                    .strip_prefix("\r\n")
                    .or_else(|| after.strip_prefix('\n'))
                    .unwrap_or(after);
                break;
            }
        }
    }

    Doc {
        meta,
        body: body.to_string(),
    }
}

/// Render a document. The emitter quotes strings whenever a plain scalar would be ambiguous.
pub fn render(meta: &Map<String, Value>, body: &str) -> String {
    let yaml = serde_norway::to_string(&Value::Object(meta.clone())).unwrap_or_default();
    let mut out = format!("---\n{yaml}---\n");
    if !body.trim().is_empty() {
        out.push('\n');
        out.push_str(body.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_tricky_strings() {
        let meta = json!({
            "title": "prod: \"east\" #1 [urgent]",
            "note": "true",
            "multi": "line one\nline two\n",
            "n": 42,
            "flag": true,
            "none": null,
        });
        let meta = meta.as_object().unwrap().clone();
        let doc = render(&meta, "body **text**\n");
        let back = split(&doc);
        assert_eq!(Value::Object(back.meta), Value::Object(meta));
        assert_eq!(back.body, "body **text**\n");
    }

    #[test]
    fn body_without_frontmatter_is_whole_text() {
        let d = split("just text\n");
        assert!(d.meta.is_empty());
        assert_eq!(d.body, "just text\n");
    }

    #[test]
    fn closing_delimiter_must_be_its_own_line() {
        let src = "---\ntitle: a\n---not-the-end: 1\n---  \nbody\n";
        let d = split(src);
        assert_eq!(d.meta["title"], "a");
        assert_eq!(d.meta["---not-the-end"], 1);
        assert_eq!(d.body, "body\n");
    }

    #[test]
    fn unterminated_frontmatter_is_treated_as_body() {
        let d = split("---\ntitle: a\nno closing line");
        assert!(d.meta.is_empty());
        assert_eq!(d.body, "---\ntitle: a\nno closing line");
    }
}
