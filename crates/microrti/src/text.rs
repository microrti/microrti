//! Texts with a limit. The standard sets none to the names, labels and tags that federates choose; what the
//! server keeps of them for an administrator to read has one.

use std::fmt::{self, Write};

/// The longest text of an event, in octets, and of what the server remembers of a federate that is gone or
/// of an exception.
pub(crate) const LONGEST: usize = 1024;

/// What ends a text that was cut.
const CUT: char = '…';

/// Takes what is written to it up to a size, and forgets the rest.
struct Limited {
    text: String,
    most: usize,
    cut: bool,
}

impl Write for Limited {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.cut {
            return Ok(());
        }
        let room = self.most - self.text.len();
        if text.len() <= room {
            self.text.push_str(text);
        } else {
            self.cut = true;
            let end = (0..=room).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
            self.text.push_str(&text[..end]);
        }
        Ok(())
    }
}

/// What `text` is when written, in `most` octets at most.
pub(crate) fn written(text: fmt::Arguments<'_>, most: usize) -> String {
    let mut limited = Limited { text: String::new(), most, cut: false };
    let _ = limited.write_fmt(text);
    if limited.cut {
        while limited.text.len() + CUT.len_utf8() > most && limited.text.pop().is_some() {}
        limited.text.push(CUT);
    }
    limited.text
}

/// `text` in [`LONGEST`] octets at most.
pub(crate) fn clipped(text: &str) -> String {
    if text.len() <= LONGEST { text.to_owned() } else { written(format_args!("{text}"), LONGEST) }
}

/// Cuts `text` to [`LONGEST`] octets.
pub(crate) fn clip(text: &mut String) {
    if text.len() > LONGEST {
        *text = clipped(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_cut_between_two_characters_and_says_so() {
        for (text, most, expected) in [
            ("", 8, ""),
            ("a name", 6, "a name"),
            ("a name", 5, "a …"),
            ("ééé", 6, "ééé"),
            ("ééé", 5, "é…"),
            ("éééé", 7, "éé…"),
            ("a\u{1f600}b", 5, "a…"),
        ] {
            let cut = written(format_args!("{text}"), most);
            assert_eq!(cut, expected, "{text:?} in {most}");
            assert!(cut.len() <= most);
        }
        // Written in several parts, as `Debug` does.
        assert_eq!(written(format_args!("{:?}", ["ab"; 100]), 12), "[\"ab\", \"a…");
        let long = "x".repeat(3 * LONGEST);
        assert_eq!(clipped(&long).len(), LONGEST);
        let mut short = "short".to_owned();
        clip(&mut short);
        assert_eq!((short.as_str(), clipped(&short).as_str()), ("short", "short"));
    }
}
