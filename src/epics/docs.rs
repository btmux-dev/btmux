//! The order prompts quote an epic's docs in, and their token estimates.

use std::collections::{BTreeMap, HashSet};

use super::folder::{INDEX, LOG};

/// Estimated tokens: a byte per four, which BPE tokenizers come close to
/// for English prose and Markdown. Shown as approximate, since agents'
/// tokenizers differ anyway.
pub fn tokens(text: &str) -> u64 {
    (text.len() as u64).div_ceil(4)
}

/// The first non-empty line, as by-reference docs are listed.
pub fn first_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    crate::tasks::trimmed(line.unwrap_or_default(), 200)
}

/// How doc `path` is listed by reference: its first line, but a fixed
/// description for the log, whose first line is its oldest entry's heading.
pub fn describe(path: &str, text: &str) -> String {
    if path == LOG {
        super::log::description(text)
    } else {
        first_line(text)
    }
}

/// Docs in link order: `index.md` first, then a depth-first walk of its
/// relative links, each doc once; docs nothing reached come last, by name,
/// each followed by what it links to in turn.
pub fn order(docs: &BTreeMap<String, String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let starts = std::iter::once(INDEX.to_string()).chain(docs.keys().cloned());
    for start in starts {
        let mut stack = vec![start];
        while let Some(path) = stack.pop() {
            let Some(text) = docs.get(&path) else {
                continue;
            };
            if !seen.insert(path.clone()) {
                continue;
            }
            let mut linked: Vec<String> = links(text)
                .into_iter()
                .filter_map(|target| resolve(&path, &target))
                .collect();
            out.push(path);
            linked.reverse();
            stack.extend(linked);
        }
    }
    out
}

/// Link targets in Markdown `text`, in the order they occur: inline and
/// reference links (where they're used, not where they're defined), never
/// examples in code.
fn links(text: &str) -> Vec<String> {
    use pulldown_cmark::{Event, Parser, Tag};
    Parser::new(text)
        .filter_map(|event| match event {
            Event::Start(Tag::Link { dest_url, .. }) => Some(dest_url.into_string()),
            _ => None,
        })
        .collect()
}

/// The doc `target`, linked from `from`, names: a relative `.md` path in
/// the folder, without its fragment.
fn resolve(from: &str, target: &str) -> Option<String> {
    if target.contains("://") || target.starts_with("mailto:") || target.starts_with('#') {
        return None;
    }
    let target = target.split(['#', '?']).next()?;
    let target = decode(target);
    if !target.ends_with(".md") {
        return None;
    }
    let mut parts: Vec<&str> = if let Some(rooted) = target.strip_prefix('/') {
        return normalize(Vec::new(), rooted);
    } else {
        from.split('/').collect()
    };
    parts.pop();
    normalize(parts, &target)
}

fn normalize<'a>(mut parts: Vec<&'a str>, target: &'a str) -> Option<String> {
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Decodes `%XX` escapes, as in `My%20Doc.md`.
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok());
        if let (b'%', Some(hex)) = (bytes[i], hex) {
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn docs(list: &[(&str, &str)]) -> BTreeMap<String, String> {
        list.iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect()
    }

    #[test]
    fn quotes_docs_in_link_order() {
        let docs = docs(&[
            (
                "index.md",
                "# Goal\n\nSee [the design](design.md#top), [notes](<notes/a b.md>) and \
[the log](./log.md).\n\n[unused]: a.md\n",
            ),
            (
                "design.md",
                "Uses [the API](specs/api.md) and ![x](diagram.png).\n",
            ),
            (
                "specs/api.md",
                "# API\n[back](../index.md) [web](https://x.dev/a.md)\n",
            ),
            ("notes/a b.md", "Notes\n"),
            ("log.md", ""),
            (
                "zz.md",
                "Links `[code](fenced.md)` [y](zzz.md)\n```\n[fenced](fenced.md)\n```\n",
            ),
            ("fenced.md", "f"),
            ("zzz.md", "z"),
            ("a.md", "unlinked"),
        ]);
        assert_eq!(
            order(&docs),
            [
                "index.md",
                "design.md",
                "specs/api.md",
                "notes/a b.md",
                "log.md",
                "a.md",
                "fenced.md",
                "zz.md",
                "zzz.md",
            ]
        );
    }

    #[test]
    fn reference_links_count_where_used() {
        let docs = docs(&[
            (
                "index.md",
                "[Second][z], then [First][a], then [b].\n\n[a]: a.md\n[z]: z.md\n[b]: <b c.md>\n",
            ),
            ("a.md", "a"),
            ("z.md", "z"),
            ("b c.md", "b"),
        ]);
        assert_eq!(order(&docs), ["index.md", "z.md", "a.md", "b c.md"]);
    }

    #[test]
    fn resolves_relative_links_in_the_folder() {
        assert_eq!(resolve("a/b.md", "../c.md"), Some("c.md".into()));
        assert_eq!(resolve("a/b.md", "/d/e.md"), Some("d/e.md".into()));
        assert_eq!(resolve("a/b.md", "My%20Doc.md"), Some("a/My Doc.md".into()));
        assert_eq!(resolve("b.md", "../../c.md"), None);
        assert_eq!(resolve("b.md", "image.png"), None);
        assert_eq!(resolve("b.md", "#section"), None);
    }

    #[test]
    fn counts_and_names_docs() {
        assert_eq!(tokens(""), 0);
        assert_eq!(tokens("abcde"), 2);
        assert_eq!(first_line("\n\n  # Title  \nbody"), "# Title");
    }
}
