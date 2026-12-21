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

/// Octets of the SHA-256 of a name that end its cut form, in hexadecimal.
const FINGERPRINT: usize = 16;

/// What comes between the start of a name that [`clipped_name`] changes and its fingerprint.
const MARK: &str = "…#";

/// True when `name` ends as [`clipped_name`] makes a name end: [`MARK`] and 32 lowercase hexadecimal digits.
pub(crate) fn is_marked(name: &str) -> bool {
    name.rsplit_once(MARK).is_some_and(|(_, tail)| {
        tail.len() == 2 * FINGERPRINT && tail.bytes().all(|octet| matches!(octet, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// A name that federates choose (of a federation execution, of a federate) as the server shows it, in
/// [`LONGEST`] octets at most. A longer one is cut and goes on with `…#` and a fingerprint of the whole name
/// (32 hexadecimal digits of its SHA-256): two names that begin with the same kibibyte stay apart, and the
/// whole name, given to a filter, finds what it names. A shorter name that already ends that way (it may be
/// the name shown for a longer one) gets a fingerprint as well, so that it is never shown as another name.
/// Every other name is shown whole.
pub(crate) fn clipped_name(name: &str) -> String {
    if name.len() <= LONGEST && !is_marked(name) {
        return name.to_owned();
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, name.as_bytes());
    let fingerprint: String =
        digest.as_ref()[..FINGERPRINT].iter().map(|octet| format!("{octet:02x}")).collect();
    let room = LONGEST - MARK.len() - fingerprint.len();
    let end = (0..=room.min(name.len())).rev().find(|end| name.is_char_boundary(*end)).unwrap_or(0);
    format!("{}{MARK}{fingerprint}", &name[..end])
}

/// Makes `name` the name the server shows, as [`clipped_name`] does.
pub(crate) fn clip_name(name: &mut String) {
    if name.len() > LONGEST || is_marked(name) {
        *name = clipped_name(name);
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

    #[test]
    fn names_that_begin_alike_stay_apart_when_cut() {
        let first = format!("{}a", "é".repeat(LONGEST));
        let second = format!("{}b", "é".repeat(LONGEST));
        let (first_cut, second_cut) = (clipped_name(&first), clipped_name(&second));
        assert_ne!(first_cut, second_cut);
        for cut in [&first_cut, &second_cut] {
            assert!(cut.len() <= LONGEST, "{}", cut.len());
            let (head, fingerprint) = cut.rsplit_once("…#").expect("cut and fingerprinted");
            assert!(head.starts_with("éé"), "{head}");
            assert_eq!(fingerprint.len(), 2 * FINGERPRINT);
            assert!(fingerprint.bytes().all(|octet| octet.is_ascii_hexdigit()), "{fingerprint}");
            // A name shown cut is marked: given as a name of its own, it gets a fingerprint of its own.
            assert!(is_marked(cut));
            let again = clipped_name(cut);
            assert!(again.len() <= LONGEST && is_marked(&again) && &again != cut, "{again}");
        }
        // Same name, same cut; a name that fits is kept whole.
        assert_eq!(clipped_name(&first), first_cut);
        let fits = "ü".repeat(LONGEST / 2);
        assert_eq!(clipped_name(&fits), fits);
        let mut name = second.clone();
        clip_name(&mut name);
        assert_eq!(name, second_cut);
    }

    #[test]
    fn a_short_name_that_ends_as_a_cut_one_gets_a_fingerprint_too() {
        let long = format!("Lunch{}", "é".repeat(LONGEST));
        let shown_for_long = clipped_name(&long);
        // A federation execution named as the other one is shown.
        let named_so = shown_for_long.clone();
        let shown = clipped_name(&named_so);
        assert_ne!(shown, shown_for_long);
        assert!(shown.len() <= LONGEST && is_marked(&shown), "{shown}");
        // A short one is kept whole before its mark.
        let short = format!("Lunch…#{}", "0123456789abcdef".repeat(2));
        let marked = clipped_name(&short);
        assert!(marked.starts_with(&short) && marked.len() == short.len() + 4 + 32, "{marked}");
        let mut name = short.clone();
        clip_name(&mut name);
        assert_eq!(name, marked);
        // Not marked: upper-case digits, 31 or 33 digits, no ellipsis.
        for kept in [
            format!("Lunch…#{}", "0123456789ABCDEF".repeat(2)),
            format!("Lunch…#{}", &"0123456789abcdef".repeat(2)[1..]),
            format!("Lunch…#{}0", "0123456789abcdef".repeat(2)),
            format!("Lunch#{}", "0123456789abcdef".repeat(2)),
        ] {
            assert!(!is_marked(&kept), "{kept}");
            assert_eq!(clipped_name(&kept), kept);
        }
    }
}
