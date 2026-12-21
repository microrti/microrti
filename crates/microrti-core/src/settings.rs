//! The additional settings of the Connect service (IEEE 1516.1-2025, 4.2) as MicroRTI writes them.
//!
//! Their format is left to the implementation (4.2). MicroRTI reads one `KEY=VALUE` setting per line;
//! blank lines and lines starting with `#` are skipped and keys are not case sensitive. A key starting
//! with `FED_` (the Federate Protocol settings of the federate, Table 32) or `TLS_` is a setting of the
//! federate side: the Federate Protocol link of `microrti-client` applies it, and the RTI server leaves
//! it alone. Every other line is meant for the RTI server.
//!
//! ```
//! use microrti_core::settings::entries;
//!
//! let text = "# federate side\nFED_INT_HEART = 5\nvendorOption=x\nno key here";
//! let seen: Vec<_> = entries(text).map(|s| (s.line, s.key, s.value, s.is_federate_side())).collect();
//! assert_eq!(
//!     seen,
//!     [
//!         (2, Some("FED_INT_HEART"), "5", true),
//!         (3, Some("vendorOption"), "x", false),
//!         (4, None, "no key here", false),
//!     ]
//! );
//! ```

/// One setting line of an additional settings text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting<'a> {
    /// Number of the line in the text, from 1.
    pub line: usize,
    /// The text before the first `=`, trimmed; `None` for a line without `=`.
    pub key: Option<&'a str>,
    /// The text after the first `=`, trimmed; the whole trimmed line when there is no `=`.
    pub value: &'a str,
}

impl Setting<'_> {
    /// True when the key belongs to the federate side (see [`is_federate_key`]).
    pub fn is_federate_side(&self) -> bool {
        self.key.is_some_and(is_federate_key)
    }
}

/// True for a key of the federate side: it starts with `FED_` or `TLS_`, in any case.
pub fn is_federate_key(key: &str) -> bool {
    let prefix = key.get(..4).unwrap_or_default();
    prefix.eq_ignore_ascii_case("FED_") || prefix.eq_ignore_ascii_case("TLS_")
}

/// The setting lines of an additional settings text, in order, without blank and comment lines. A byte
/// order mark at the start of the text, which an editor may leave there, is not part of the first line.
pub fn entries(text: &str) -> impl Iterator<Item = Setting<'_>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.lines().enumerate().filter_map(|(index, raw)| {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (Some(key.trim()), value.trim()),
            None => (None, line),
        };
        Some(Setting { line: index + 1, key, value })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn federate_keys() {
        for key in ["FED_INT_HEART", "fed_timeout_heart", "Tls_Server_Name", "FED_", "TLS_"] {
            assert!(is_federate_key(key), "{key}");
        }
        for key in ["", "FED", "FEDINT", "vendorOption", " FED_INT_HEART", "TLS", "é_FED_", "FÉD_X"] {
            assert!(!is_federate_key(key), "{key}");
        }
    }

    #[test]
    fn lines_keys_and_values() {
        let text = "\n  # comment\r\nFED_INT_HEART=5\r\n  color = blue  \n=3\nkey=\n plain words \na=b=c\n";
        let seen: Vec<_> = entries(text).collect();
        assert_eq!(
            seen,
            [
                Setting { line: 3, key: Some("FED_INT_HEART"), value: "5" },
                Setting { line: 4, key: Some("color"), value: "blue" },
                Setting { line: 5, key: Some(""), value: "3" },
                Setting { line: 6, key: Some("key"), value: "" },
                Setting { line: 7, key: None, value: "plain words" },
                Setting { line: 8, key: Some("a"), value: "b=c" },
            ]
        );
        assert_eq!(seen.iter().filter(|s| s.is_federate_side()).count(), 1);
        assert_eq!(entries("").count(), 0);
        assert_eq!(entries("# only\n\n   \n").count(), 0);
        // A byte order mark at the start of the text is no part of the first key.
        let marked: Vec<_> = entries("\u{feff}TLS_TRUST_ANCHORS=/ca.pem\nx=\u{feff}").collect();
        assert_eq!(
            marked,
            [
                Setting { line: 1, key: Some("TLS_TRUST_ANCHORS"), value: "/ca.pem" },
                Setting { line: 2, key: Some("x"), value: "\u{feff}" },
            ]
        );
        assert!(marked[0].is_federate_side());
    }
}
