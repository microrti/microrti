//! What the tools write on their standard output and standard error. Nothing else in this crate writes
//! there.
//!
//! The text holds names, values and messages chosen by federates, servers and whoever sends them
//! something. A terminal obeys some characters instead of showing them: with the control characters (C0,
//! DEL, C1) a name can erase or rewrite what is on the screen, and the Unicode characters that change the
//! direction of writing make it read as another name. In text they are written as `\u001b`, `\n`... This
//! is how JSON writes them too, so that JSON printed as text stays the same document.
//!
//! JSON asked for by a program goes out unchanged ([`print_json`]), and so does a document unless a
//! terminal reads it ([`print_document`]).

use std::borrow::Cow;
use std::fmt::Display;
use std::io::{self, IsTerminal, Write};

use anyhow::{Context, Result};

/// Writes one line of text to the standard output. A closed pipe (`tool | head -1`) is an error the caller
/// ends on, not a panic.
pub fn print_line(line: impl Display) -> Result<()> {
    to_stdout(format!("{}\n", printable(&line.to_string())).as_bytes())
}

/// Writes text of one or more lines to the standard output.
pub fn print_lines(text: impl Display) -> Result<()> {
    to_stdout(format!("{}\n", printable_lines(&text.to_string())).as_bytes())
}

/// Writes a JSON document of one line to the standard output, unchanged.
pub fn print_json(json: impl Display) -> Result<()> {
    to_stdout(format!("{json}\n").as_bytes())
}

/// Writes a document (XML...) to the standard output: octet for octet to a file or a pipe, as text to a
/// terminal.
pub fn print_document(document: &[u8]) -> Result<()> {
    to_stdout(&document_for(document, io::stdout().is_terminal()))
}

/// Writes one line of text to the standard error. Unlike `eprintln!` it does not panic when nobody reads the
/// standard error any more (`tool 2>&1 | head -1`): the line is lost, which is all that can be done.
pub fn print_error(line: impl Display) {
    to_stderr(format!("{}\n", printable(&line.to_string())));
}

/// Writes text of one or more lines to the standard error, as [`print_error`] does.
pub fn print_error_lines(text: impl Display) {
    to_stderr(format!("{}\n", printable_lines(&text.to_string())));
}

/// Writes a JSON document of one line to the standard error, unchanged.
pub fn print_error_json(json: impl Display) {
    to_stderr(format!("{json}\n"));
}

fn to_stdout(octets: &[u8]) -> Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(octets).and_then(|()| out.flush()).context("cannot write to the standard output")
}

fn to_stderr(text: String) {
    let mut err = io::stderr().lock();
    let _ = err.write_all(text.as_bytes()).and_then(|()| err.flush());
}

fn document_for(document: &[u8], terminal: bool) -> Cow<'_, [u8]> {
    if !terminal {
        return Cow::Borrowed(document);
    }
    let text = String::from_utf8_lossy(document);
    Cow::Owned(format!("{}\n", printable_lines(text.trim_end_matches(['\r', '\n']))).into_bytes())
}

/// Whether a terminal obeys a character instead of showing it: the control characters, and those of
/// Unicode that change the direction of writing.
fn obeyed(character: char) -> bool {
    character.is_control() || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `text` on one line that a terminal shows as it is: every character it would obey is written out, line
/// ends included.
pub fn printable(text: &str) -> Cow<'_, str> {
    if !text.contains(obeyed) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len() + 16);
    for character in text.chars() {
        match character {
            '\n' => shown.push_str("\\n"),
            '\r' => shown.push_str("\\r"),
            '\t' => shown.push_str("\\t"),
            character if obeyed(character) => {
                shown.push_str(&format!("\\u{:04x}", u32::from(character)));
            }
            character => shown.push(character),
        }
    }
    Cow::Owned(shown)
}

/// The same for text of several lines: the line ends and the tabulations are its own.
fn printable_lines(text: &str) -> String {
    let line = |line: &str| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        line.split('\t').map(printable).collect::<Vec<_>>().join("\t")
    };
    text.split('\n').map(line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_obeys_is_written_out() {
        assert_eq!(printable("Waiter"), "Waiter");
        assert_eq!(printable("Le Café, 寿司, עברית, 🍣 \\u001b"), "Le Café, 寿司, עברית, 🍣 \\u001b");
        assert_eq!(printable("\u{1b}]0;title\u{7}\u{1b}[2J"), "\\u001b]0;title\\u0007\\u001b[2J");
        assert_eq!(printable("a\nb\r\nc\td"), "a\\nb\\r\\nc\\td");
        assert_eq!(printable("a\u{202e}b\u{2066}c\u{2069}"), "a\\u202eb\\u2066c\\u2069");
        // Each of them, and none of their neighbours.
        let all = (0..=0x1f).chain(0x7f..=0x9f).chain(0x202a..=0x202e).chain(0x2066..=0x2069);
        for character in all.filter_map(char::from_u32) {
            let text = character.to_string();
            assert!(printable(&text).chars().all(|shown| (' '..='~').contains(&shown)), "{character:?}");
            assert_ne!(printable(&text), text);
            // JSON reads it back.
            let json = format!("\"{}\"", printable(&text));
            assert_eq!(serde_json::from_str::<String>(&json).unwrap(), text, "{json}");
        }
        for neighbour in [' ', '~', '\u{a0}', '\u{2029}', '\u{202f}', '\u{2065}', '\u{206a}'] {
            assert_eq!(printable(&neighbour.to_string()), neighbour.to_string());
        }
    }

    #[test]
    fn text_of_several_lines_keeps_them() {
        assert_eq!(printable_lines("a\n\tb\r\nc\u{1b}\n"), "a\n\tb\nc\\u001b\n");
        // A carriage return inside a line would hide what comes before it.
        assert_eq!(printable_lines("evil\rgood\n"), "evil\\rgood\n");
    }

    #[test]
    fn a_document_is_text_for_a_terminal_only() {
        let document = b"<a>\r\n\t\x1b[2J\xc2\x9b\xff</a>\r\n\n";
        assert_eq!(document_for(document, false), &document[..]);
        let shown = "<a>\n\t\\u001b[2J\\u009b\u{fffd}</a>\n";
        assert_eq!(String::from_utf8_lossy(&document_for(document, true)), shown);
    }
}
