//! `docs/CONFORMANCE.md` stays true: every test it cites is a test function of the file it links to,
//! every row of its tables of choices, of exceptions and of deviations cites one, and its other links
//! lead somewhere.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const PAGE: &str = include_str!("../../../docs/CONFORMANCE.md");

/// The sections whose table rows must each cite a test.
const PROVED: [&str; 3] =
    ["Choices where the standards leave room", "Exceptions and states that cannot occur", "Known deviations"];

/// The root of the repository.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A Markdown link of the page: its text and its target, with the line it is on.
#[derive(Debug)]
struct Link {
    text: String,
    target: String,
    line: usize,
}

/// The inline links `[text](target)` of `text`, in order. A link is found from its `](`, and its text
/// starts after the last `[` before it: a bracket in the prose before a link (`[n)`) is not taken for
/// the start of the link.
fn links(text: &str) -> Vec<Link> {
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(middle) = rest.find("](") {
            let target_and_more = &rest[middle + 2..];
            let Some(end) = target_and_more.find(')') else { break };
            if let Some(open) = rest[..middle].rfind('[') {
                found.push(Link {
                    text: rest[open + 1..middle].to_owned(),
                    target: target_and_more[..end].to_owned(),
                    line: index + 1,
                });
            }
            rest = &target_and_more[end + 1..];
        }
    }
    found
}

/// The function name a link cites as a test: a name in backticks that links to a Rust file.
fn cited_test(link: &Link) -> Option<&str> {
    let name = link.text.strip_prefix('`')?.strip_suffix('`')?;
    let is_identifier =
        !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    (is_identifier && link.target.ends_with(".rs")).then_some(name)
}

/// Whether `source` defines `name` as a test function: `fn name(` with `#[test]` (or a
/// `#[tokio::test]`) among the attributes and comments right above it.
fn defines_test(source: &str, name: &str) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    lines.iter().enumerate().any(|(index, line)| {
        let line = line.trim_start();
        let signature = line.strip_prefix("async ").unwrap_or(line);
        if !signature.strip_prefix("fn ").is_some_and(|rest| rest.starts_with(&format!("{name}("))) {
            return false;
        }
        lines[..index]
            .iter()
            .rev()
            .map(|above| above.trim())
            .take_while(|above| above.starts_with("#[") || above.starts_with("//"))
            .any(|above| above == "#[test]" || above.starts_with("#[tokio::test"))
    })
}

/// The anchors GitHub gives the headings of the page.
fn anchors(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix('#').map(|heading| heading.trim_start_matches('#').trim()))
        .map(|heading| {
            heading
                .to_lowercase()
                .chars()
                .filter_map(|c| match c {
                    ' ' => Some('-'),
                    c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

#[test]
fn every_test_the_conformance_page_cites_exists() {
    let docs = root().join("docs");
    let mut cited = 0;
    let mut problems = Vec::new();
    for link in links(PAGE) {
        let Some(name) = cited_test(&link) else { continue };
        cited += 1;
        let file = docs.join(&link.target);
        match std::fs::read_to_string(&file) {
            Ok(source) if defines_test(&source, name) => {}
            Ok(_) => problems.push(format!("line {}: no test `{name}` in {}", link.line, link.target)),
            Err(error) => problems.push(format!("line {}: {}: {error}", link.line, link.target)),
        }
    }
    assert!(
        problems.is_empty(),
        "docs/CONFORMANCE.md cites tests that do not exist:\n{}",
        problems.join("\n")
    );
    assert!(cited > 100, "only {cited} tests cited: has the form of the links changed?");
}

#[test]
fn every_row_of_the_conformance_page_cites_a_test() {
    let mut section = "";
    let mut rows = 0;
    let mut problems = Vec::new();
    let lines: Vec<&str> = PAGE.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if let Some(heading) = line.strip_prefix("## ") {
            section = heading;
        }
        let header = lines.get(index + 1).is_some_and(|next| next.starts_with("| ---"));
        if !PROVED.contains(&section) || !line.starts_with('|') || line.starts_with("| ---") || header {
            continue;
        }
        rows += 1;
        if !links(line).iter().any(|link| cited_test(link).is_some()) {
            problems.push(format!("line {} ({section}) cites no test: {line}", index + 1));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(rows > 90, "only {rows} rows found: have the sections been renamed?");
}

#[test]
fn the_other_links_of_the_conformance_page_lead_somewhere() {
    let docs = root().join("docs");
    let anchors = anchors(PAGE);
    let mut problems = Vec::new();
    for link in links(PAGE) {
        if link.target.starts_with("http") {
            continue;
        }
        let found = match link.target.strip_prefix('#') {
            Some(anchor) => anchors.contains(anchor),
            None => docs.join(&link.target).exists(),
        };
        if !found {
            problems.push(format!("line {}: {}", link.line, link.target));
        }
    }
    assert!(problems.is_empty(), "links of docs/CONFORMANCE.md that lead nowhere:\n{}", problems.join("\n"));
}

#[test]
fn the_conformance_page_is_reached_from_the_readme_and_the_matrix() {
    for (file, link) in [("README.md", "(docs/CONFORMANCE.md)"), ("docs/COMPLIANCE.md", "(CONFORMANCE.md)")] {
        let text =
            std::fs::read_to_string(root().join(file)).unwrap_or_else(|error| panic!("{file}: {error}"));
        assert!(text.contains(link), "{file} does not link to the conformance page");
    }
}

#[test]
fn a_test_is_recognized_by_its_attribute_only() {
    let source = "/// Doc.\n#[test]\nfn plain() {}\n#[cfg(unix)]\n#[tokio::test(flavor = \"multi_thread\")]\nasync fn \
                  awaited() {}\n#[test]\nfn plain_with_suffix() {}\nfn helper() {}\n#[test]\n\nfn after_a_blank() {}\n";
    assert!(defines_test(source, "plain"));
    assert!(defines_test(source, "awaited"));
    assert!(!defines_test(source, "helper"), "a function without #[test] is no test");
    assert!(!defines_test(source, "plain_with"), "a prefix of a name is not the name");
    assert!(!defines_test(source, "after_a_blank"), "the attribute must be right above");
    assert!(!defines_test(source, "missing"));
    let page = "| `[n)` | [`plain`](../crates/x/tests/a.rs), [`a.rs`](../crates/x/tests/a.rs) | [doc](COMPLIANCE.md) |";
    let links = links(page);
    let found: Vec<Option<&str>> = links.iter().map(cited_test).collect();
    assert_eq!(found, [Some("plain"), None, None]);
    assert!(anchors("## Known deviations\n### Time (clause 8)").contains("time-clause-8"));
}
