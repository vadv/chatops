//! Making a hit readable: the passage, the lines to read on from, and where it came from.

use super::*;

/// What the parser may see: proper `"…"` phrases stay, stray brackets and quotes go —
/// a leftover quote would turn the rest of a query into a phrase that does not exist.
pub(super) fn clean(text: &str) -> String {
    let mut out = String::new();
    let mut in_phrase = false;
    for c in text.chars() {
        match c {
            '"' => {
                in_phrase = !in_phrase;
                out.push(c);
            }
            '[' | ']' | '{' | '}' | ',' if !in_phrase => {}
            c => out.push(c),
        }
    }
    let odd = out.matches('"').count() % 2 == 1;
    if odd { out.replace('"', "") } else { out }
}

/// The passage with the words that found it marked `**so**`: the model sees what matched,
/// and the page shows it emphasized.
pub(super) fn marked(snippet: &Snippet) -> String {
    let text = snippet.fragment();
    let mut out = String::new();
    let mut at = 0;
    for range in snippet.highlighted() {
        if range.start < at || range.end > text.len() {
            continue;
        }
        out.push_str(&text[at..range.start]);
        out.push_str("**");
        out.push_str(&text[range.clone()]);
        out.push_str("**");
        at = range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// A snippet as the model should read it: trimmed lines, single blank lines.
pub(super) fn tidy(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// The answer to the model, in words rather than JSON.
pub fn render(results: &Results, queries: &[String]) -> String {
    let index = &results.index;
    let mut out = format!(
        "{} file{}, {} passage{} · {} · index: {} files, {} passages{} · {} ms\n",
        results.files,
        if results.files == 1 { "" } else { "s" },
        results.passages,
        if results.passages == 1 { "" } else { "s" },
        queries
            .iter()
            .enumerate()
            .map(|(i, _)| format!(
                "q{} {}",
                i + 1,
                results.modes.get(i).map(String::as_str).unwrap_or("none")
            ))
            .collect::<Vec<_>>()
            .join(", "),
        index.files,
        index.passages,
        if index.rebuilt { " (just rebuilt)" } else { "" },
        results.took_ms,
    );
    for (i, q) in queries.iter().enumerate() {
        out.push_str(&format!("  q{}: {q}\n", i + 1));
    }
    if results.hits.is_empty() {
        out.push_str("\nNothing matched. Try other words, another language, or workspace_grep for an exact string.\n");
        return out;
    }
    for (i, hit) in results.hits.iter().enumerate() {
        out.push_str(&format!(
            "\n{}. {}{}   lines {}–{}   score {:.3}\n",
            i + 1,
            hit.path,
            crumbs(hit),
            hit.first_line,
            hit.last_line,
            hit.score
        ));
        let matched = hit
            .matched
            .iter()
            .map(|m| format!("q{} ({}): {}", m.query, m.mode, m.words.join(", ")))
            .collect::<Vec<_>>()
            .join(" · ");
        out.push_str(&format!("   matched {matched}"));
        if hit.hits_in_file > 1 {
            out.push_str(&format!(
                "   · {} more passages in this file",
                hit.hits_in_file - 1
            ));
        }
        out.push('\n');
        for line in hit.snippet.lines() {
            out.push_str(&format!("   | {line}\n"));
        }
    }
    out
}

/// The headings above the title, for the line of a hit.
fn crumbs(hit: &Hit) -> String {
    let Some(inner) = hit
        .headings
        .strip_suffix(&hit.title)
        .map(str::trim_end)
        .filter(|inner| !inner.is_empty())
    else {
        return String::new();
    };
    format!(" › {}", inner.trim_end_matches("›").trim_end())
}

// ---------------------------------------------------------------------------------------
// Exact search
