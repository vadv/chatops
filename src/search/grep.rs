//! Exact-string search over the workspace, with no index behind it.

use super::*;

/// A line that matched a regular expression.
#[derive(Clone, Debug, Serialize)]
pub struct Line {
    pub path: String,
    pub line: usize,
    /// The line, or a window of it around the first match.
    pub text: String,
}

/// A regular expression over the text files of the workspace, line by line: for what
/// tokenising loses — an IP, a hash, `10.0.0.12`. Case-insensitive, as the memory
/// search always was.
pub fn grep(
    root: &Path,
    query: &str,
    under: Option<&str>,
    // When set, only paths this accepts are opened. A caller that filters by WHICH FILE a hit
    // may come from (an artifact's tool, say) has to say so here: filtering the returned lines
    // instead reports "no matches" as soon as `max` fills with other files' hits.
    only: Option<&dyn Fn(&str) -> bool>,
    max: usize,
) -> Result<Vec<Line>, String> {
    let re = regex::RegexBuilder::new(query)
        .case_insensitive(true)
        .build()
        .map_err(|e| format!("invalid regex: {e}"))?;
    let under = under
        .map(|u| u.trim_end_matches('/'))
        .filter(|u| !u.is_empty());
    let (files, _) = crawl(root)?;
    let mut out = Vec::new();
    for path in files.keys() {
        if under.is_some_and(|u| path != u && !path.starts_with(&format!("{u}/"))) {
            continue;
        }
        if only.is_some_and(|f| !f(path.as_str())) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(path)) else {
            continue;
        };
        for (i, line) in text.lines().enumerate() {
            if re.is_match(line) {
                out.push(Line {
                    path: path.clone(),
                    line: i + 1,
                    text: window(line, &re, 220),
                });
                if out.len() >= max {
                    return Ok(out);
                }
            }
        }
    }
    Ok(out)
}

/// The line itself when short; otherwise `width` characters around the first match.
fn window(line: &str, re: &regex::Regex, width: usize) -> String {
    let line = line.trim();
    if line.chars().count() <= width {
        return line.to_string();
    }
    let chars: Vec<char> = line.chars().collect();
    let hit = re
        .find(line)
        .map_or(0, |m| line[..m.start()].chars().count());
    let start = hit.saturating_sub(width / 2).min(chars.len() - width);
    format!(
        "…{}",
        chars[start..start + width].iter().collect::<String>()
    )
}

// ---------------------------------------------------------------------------------------
// The tools
