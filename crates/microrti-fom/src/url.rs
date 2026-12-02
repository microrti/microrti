//! FOM modules and MIMs named by URL (IEEE 1516.1-2025, 12.13.3.3 a) 1)): what the host of an RTI read
//! for them, handed to the RTI, which reads nothing itself.
//!
//! The RTI decides where a module that could not be read ranks among the exceptions of the service
//! (4.5.5, 4.11.5); the host only says, for each URL, the content it read or why there is none
//! ([`FomUrlError`]). With the feature `url-reader`, [`FomUrlReader`](crate::FomUrlReader) is such a
//! host-side reader.

use std::any::Any;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

/// How many distinct URLs of one service invocation are read: 64. The others are not read, and the RTI
/// looks at one of them only, whose refusal ranks first among the exceptions of the modules.
pub const MAX_URLS_PER_CALL: usize = 64;

/// Upper limit for the content of one module sent by content or as a Zip archive, in bytes, also after
/// decompression: 64 MiB, the default largest message. A module read by URL has a lower limit
/// (`FomUrlReader::MAX_MODULE_SIZE`, 8 MiB).
pub const MAX_MODULE_SIZE: u64 = 64 * 1024 * 1024;

/// `url` without the credentials it may carry before its host (`scheme://user:password@host/...`), which
/// become `***`: `https://***@host/...`. Unchanged when it has none.
///
/// The standard has the designator of a module named by URL be the URL as supplied (4.1.4.2), and says
/// nothing of credentials in it; an RTI shows designators to every federate (MOM, 11) and writes them in
/// its log, so MicroRTI uses this form instead wherever it shows one.
pub fn mask_credentials(url: &str) -> Cow<'_, str> {
    let Some(start) = url.find("://").map(|position| position + 3) else { return Cow::Borrowed(url) };
    let end = url[start..].find(['/', '?', '#']).map_or(url.len(), |position| start + position);
    match url[start..end].rfind('@') {
        Some(at) => Cow::Owned(format!("{}***{}", &url[..start], &url[start + at..])),
        None => Cow::Borrowed(url),
    }
}

/// Why a module named by URL has no content. The RTI raises it with the exception of the role of the
/// module: `CouldNotOpenFOM` or `ErrorReadingFOM` for a FOM module, `CouldNotOpenMIM` or
/// `ErrorReadingMIM` for a MIM. The reason never holds content of the module.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FomUrlError {
    /// The module cannot be located or opened: the URL is refused, malformed or of another scheme, the
    /// file does not exist, the server cannot be reached or does not answer with the module.
    #[error("{0}")]
    CouldNotOpen(String),
    /// The module was located, but its content cannot be read: not a regular file, larger than the
    /// limits of the reader, a read or a download that fails or does not end in time.
    #[error("{0}")]
    ErrorReading(String),
}

/// What the host read for the FOM modules and MIMs one service invocation names by URL, by URL as
/// supplied: the content, or why there is none.
///
/// Contents that a [`FomUrlReader`](crate::FomUrlReader) read hold one of its readers until they are
/// dropped: the RTI drops them once it has executed the invocation, so that what was read and not yet
/// executed stays within the limits of the reader. Two contents are equal when they read the same.
#[derive(Clone, Default)]
pub struct FomUrlContents {
    read: BTreeMap<String, Result<Vec<u8>, FomUrlError>>,
    /// What these contents keep from being released while they live: the reader that read them.
    hold: Option<Arc<dyn Any + Send + Sync>>,
}

impl PartialEq for FomUrlContents {
    fn eq(&self, other: &FomUrlContents) -> bool {
        self.read == other.read
    }
}

impl Eq for FomUrlContents {}

impl fmt::Debug for FomUrlContents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FomUrlContents")
            .field("read", &self.read)
            .field("holds_a_reader", &self.hold.is_some())
            .finish()
    }
}

impl FomUrlContents {
    /// Nothing read.
    pub fn new() -> FomUrlContents {
        FomUrlContents::default()
    }

    /// Records what was read for `url`, replacing what was recorded before.
    pub fn insert(&mut self, url: impl Into<String>, read: Result<Vec<u8>, FomUrlError>) {
        self.read.insert(url.into(), read);
    }

    /// What was read for `url`; `None` when it was not read.
    pub fn get(&self, url: &str) -> Option<&Result<Vec<u8>, FomUrlError>> {
        self.read.get(url)
    }

    /// The number of URLs recorded.
    pub fn len(&self) -> usize {
        self.read.len()
    }

    /// True when no URL is recorded.
    pub fn is_empty(&self) -> bool {
        self.read.is_empty()
    }

    /// True while these contents (or a clone) hold a reader.
    pub fn holds_a_reader(&self) -> bool {
        self.hold.is_some()
    }

    /// Keeps `hold` alive as long as these contents (or a clone).
    #[cfg_attr(not(feature = "url-reader"), allow(dead_code))]
    pub(crate) fn hold(&mut self, hold: Arc<dyn Any + Send + Sync>) {
        self.hold = Some(hold);
    }

    /// The URLs recorded and what was read for each, in the order of the URLs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Result<Vec<u8>, FomUrlError>)> {
        self.read.iter().map(|(url, read)| (url.as_str(), read))
    }
}

impl<U: Into<String>> FromIterator<(U, Result<Vec<u8>, FomUrlError>)> for FomUrlContents {
    fn from_iter<I: IntoIterator<Item = (U, Result<Vec<u8>, FomUrlError>)>>(iter: I) -> Self {
        let mut contents = FomUrlContents::new();
        for (url, read) in iter {
            contents.insert(url, read);
        }
        contents
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_by_url() {
        let mut contents = FomUrlContents::new();
        assert!(contents.is_empty());
        contents.insert("file:///a.xml", Ok(b"<a/>".to_vec()));
        contents.insert("http://h/b.xml", Err(FomUrlError::CouldNotOpen("refused".into())));
        contents.insert("file:///a.xml", Ok(b"<b/>".to_vec()));
        assert_eq!(contents.len(), 2);
        assert_eq!(contents.get("file:///a.xml"), Some(&Ok(b"<b/>".to_vec())));
        assert_eq!(contents.get("file:///c.xml"), None);
        let urls: Vec<&str> = contents.iter().map(|(url, _)| url).collect();
        assert_eq!(urls, ["file:///a.xml", "http://h/b.xml"]);
        let collected: FomUrlContents = contents.iter().map(|(url, read)| (url, read.clone())).collect();
        assert_eq!(collected, contents);
        assert_eq!(FomUrlError::ErrorReading("too large".into()).to_string(), "too large");
    }

    #[test]
    fn credentials_are_masked() {
        for (url, shown) in [
            ("https://user:SECRET@example.org/fom.xml", "https://***@example.org/fom.xml"),
            ("http://TOKEN@example.org:8080/a@b.xml?c@d", "http://***@example.org:8080/a@b.xml?c@d"),
            ("http://a:b@c@host/x", "http://***@host/x"),
            ("https://example.org/fom@1.xml", "https://example.org/fom@1.xml"),
            ("file:///srv/fom@home.xml", "file:///srv/fom@home.xml"),
            ("fom.xml", "fom.xml"),
            ("http://user@host", "http://***@host"),
        ] {
            assert_eq!(mask_credentials(url), shown, "{url}");
        }
    }
}
