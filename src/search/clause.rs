//! Turning the operator’s words into tantivy clauses, including the fuzzy expansion that forgives a typo.

use super::*;

/// One clause of a formulation — a word, a phrase or a `prefix*` — with the stems it
/// stands for, as the answer names them.
pub(super) struct Clause {
    pub(super) words: Vec<String>,
    pub(super) query: Box<dyn Query>,
}

/// The pipeline for one formulation: AND, then OR, then a fuzzy pass — the first stage
/// with hits — clause by clause, so the answer can say which of them found a passage.
/// OR over many words matches on any stray one: from three clauses on, a passage has to
/// satisfy at least two. A word ending in `*` is a prefix at every stage.
pub(super) fn stage(
    searcher: &Searcher,
    index: &Index,
    f: &Fields,
    text: &str,
) -> Option<(String, Box<dyn Query>, Vec<Clause>)> {
    let plain = clean(text);
    let mut parser = QueryParser::for_index(index, vec![f.title, f.headings, f.body]);
    parser.set_field_boost(f.title, 3.0);
    parser.set_field_boost(f.headings, 2.0);
    parser.set_conjunction_by_default();
    // A word on its own is a clause, so is a quoted phrase; a stop word is none.
    let exact: Vec<Clause> = pieces(&plain)
        .into_iter()
        .filter(|piece| piece.starts_with('"') || !terms_of(piece).is_empty())
        .map(|piece| Clause {
            words: terms_of(&piece),
            query: parser.parse_query_lenient(&piece).0,
        })
        .collect();
    // Made twice: a prefix clause belongs to the strict stages and to the fuzzy one.
    let prefixes = || {
        text.split_whitespace()
            .filter(|w| w.ends_with('*'))
            .filter_map(|w| {
                let prefix = w.trim_end_matches('*').to_ascii_lowercase();
                (!prefix.is_empty()).then(|| Clause {
                    words: vec![
                        terms_of(&prefix)
                            .first()
                            .cloned()
                            .unwrap_or_else(|| prefix.clone()),
                    ],
                    query: term_clause(searcher, f, &prefix, 0),
                })
            })
            .collect::<Vec<Clause>>()
    };
    let mut strict: Vec<Clause> = exact;
    strict.extend(prefixes());
    if strict.is_empty() {
        return None;
    }
    for (mode, conjunction) in [("and", true), ("or", false)] {
        let query = combine(&strict, conjunction);
        if searcher.search(query.as_ref(), &Count).is_ok_and(|n| n > 0) {
            return Some((mode.into(), query, strict));
        }
    }
    // A typo: one edit away, for a word long enough to tell a typo from another word.
    // A word with several stems, like `kube-proxy`, stays what it is.
    let mut loose: Vec<Clause> = pieces(&plain)
        .into_iter()
        .filter_map(|piece| {
            if piece.starts_with('"') {
                return Some(Clause {
                    words: terms_of(&piece),
                    query: parser.parse_query_lenient(&piece).0,
                });
            }
            let stems = terms_of(&piece);
            if stems.is_empty() {
                return None;
            }
            if stems.len() > 1 {
                return Some(Clause {
                    words: stems,
                    query: parser.parse_query_lenient(&piece).0,
                });
            }
            let query = term_clause(searcher, f, &stems[0], 1);
            Some(Clause {
                words: stems,
                query,
            })
        })
        .collect();
    loose.extend(prefixes());
    if loose.is_empty() {
        return None;
    }
    let query = combine(&loose, false);
    searcher
        .search(query.as_ref(), &Count)
        .is_ok_and(|n| n > 0)
        .then(|| ("fuzzy".into(), query, loose))
}

/// The clauses together: all of them, or any — with two of them once there are three.
fn combine(clauses: &[Clause], conjunction: bool) -> Box<dyn Query> {
    let parts: Vec<Box<dyn Query>> = clauses.iter().map(|c| c.query.box_clone()).collect();
    if conjunction {
        Box::new(BooleanQuery::intersection(parts))
    } else if parts.len() >= 3 {
        Box::new(BooleanQuery::union_with_minimum_required_clauses(parts, 2))
    } else {
        Box::new(BooleanQuery::union(parts))
    }
}

/// The formulation as the parser sees it: a quoted phrase whole, the rest by whitespace.
fn pieces(plain: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_phrase = false;
    for c in plain.chars() {
        match c {
            '"' => {
                in_phrase = !in_phrase;
                current.push(c);
                if !in_phrase {
                    out.push(std::mem::take(&mut current));
                }
            }
            c if c.is_whitespace() && !in_phrase => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// The three text fields and what a hit in each is worth.
fn fields_of(f: &Fields) -> [(Field, Score); 3] {
    [(f.title, 3.0), (f.headings, 2.0), (f.body, 1.0)]
}

/// A stem as a clause of plain term queries over the three fields: every term the fuzzy
/// automaton accepts — `distance` 0 for a prefix, 1 for a typo — with a title counting
/// three times and a heading twice. Not a `FuzzyTermQuery`: it gives the snippet
/// generator no terms, and a hit comes back without a passage. A typo is looked for
/// only in a stem long enough to tell one from another word; a short word is itself.
fn term_clause(searcher: &Searcher, f: &Fields, stem: &str, distance: u8) -> Box<dyn Query> {
    let typo = distance == 1 && stem.chars().count() >= FUZZY_MIN_CHARS;
    let mut parts: Vec<Box<dyn Query>> = Vec::new();
    for (field, boost) in fields_of(f) {
        let found = match (distance, typo) {
            (0, _) => expanded(
                searcher,
                field,
                &FuzzyTermQuery::new_prefix(Term::from_field_text(field, stem), 0, true),
            ),
            (_, true) => expanded(
                searcher,
                field,
                &FuzzyTermQuery::new(Term::from_field_text(field, stem), 1, true),
            )
            .into_iter()
            .filter(|term| starts_alike(term, stem))
            .collect(),
            (_, false) => vec![Term::from_field_text(field, stem)],
        };
        parts.extend(found.into_iter().map(|term| {
            Box::new(BoostQuery::new(
                Box::new(TermQuery::new(term, IndexRecordOption::Basic)),
                boost,
            )) as Box<dyn Query>
        }));
    }
    Box::new(BooleanQuery::union(parts))
}

/// The first letters of a term are the stem's own.
fn starts_alike(term: &Term, stem: &str) -> bool {
    match term.value().as_str() {
        Some(text) => text
            .chars()
            .zip(stem.chars())
            .take(FUZZY_SAME_START)
            .all(|(a, b)| a == b),
        None => false,
    }
}

/// The terms of a field a fuzzy automaton accepts, over every segment.
fn expanded(searcher: &Searcher, field: Field, fuzzy: &FuzzyTermQuery) -> Vec<Term> {
    let mut out: Vec<Term> = Vec::new();
    for segment in searcher.segment_readers() {
        let (Ok(automaton), Ok(inverted)) = (fuzzy.automaton(), segment.inverted_index(field))
        else {
            continue;
        };
        let Ok(mut stream) = inverted.terms().search(automaton).into_stream() else {
            continue;
        };
        while let Some((bytes, _)) = stream.next() {
            if let Ok(text) = std::str::from_utf8(bytes) {
                out.push(Term::from_field_text(field, text));
            }
        }
    }
    out.sort();
    out.dedup();
    out.truncate(MAX_EXPANDED);
    out
}
