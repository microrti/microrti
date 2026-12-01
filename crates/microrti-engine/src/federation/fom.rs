//! From the FOM module arguments of Create and Join Federation Execution to parsed modules.
//!
//! Over the Federate Protocol a FOM module arrives in one of three forms (12.13.3.3 a):
//!
//! | Form | Designator (4.1.4.2) | Content |
//! | --- | --- | --- |
//! | file name and content | the file name | as supplied |
//! | Zip-compressed module | the name of the module file inside the archive | the first file of the archive |
//! | URL | the URL as supplied | read on the RTI host |
//!
//! Only `file:` URLs and plain paths are resolved, on the host of the RTI: the engine performs no network
//! I/O. Any other scheme is answered with `CouldNotOpenFOM` / `CouldNotOpenMIM`.
//!
//! Exceptions: no designator at all, an unsupported URL and a file that cannot be opened are
//! `CouldNotOpen...`; a file that cannot be read, a path that names something else than a regular file
//! (a directory, a named pipe, a device: never opened), an archive that is not a Zip archive or holds no
//! file, and content beyond [`MAX_MODULE_SIZE`] are `ErrorReading...`. Everything about the document itself
//! is decided by `microrti-fom`.

use std::io::{Cursor, Read};
use std::path::PathBuf;

use microrti_fom::{FomError, FomModule, ModuleRole, parse_module};
use microrti_proto as proto;

/// Upper limit for the content of one module, also after decompression.
pub(crate) const MAX_MODULE_SIZE: u64 = 64 * 1024 * 1024;

/// A module that was located: its designator and its raw content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModuleSource {
    /// The designator: file name, name inside the archive, or URL as supplied.
    pub(crate) designator: String,
    /// The document bytes.
    pub(crate) content: Vec<u8>,
}

fn could_not_open(role: ModuleRole, designator: &str, reason: impl Into<String>) -> FomError {
    FomError::CouldNotOpen { role, designator: designator.to_owned(), reason: reason.into() }
}

fn error_reading(role: ModuleRole, designator: &str, reason: impl Into<String>) -> FomError {
    FomError::ErrorReading { role, designator: designator.to_owned(), reason: reason.into() }
}

/// Locates the content of one FOM module argument. `role` selects between the FOM and the MIM
/// exceptions.
pub(crate) fn resolve(module: &proto::FomModule, role: ModuleRole) -> Result<ModuleSource, FomError> {
    use proto::fom_module::FomModule as Form;
    match &module.fom_module {
        None => {
            Err(could_not_open(role, "", "neither a file, nor a compressed module, nor a URL was supplied"))
        }
        Some(Form::File(file)) => {
            Ok(ModuleSource { designator: file.name.clone(), content: file.content.to_vec() })
        }
        Some(Form::CompressedModule(archive)) => unzip(archive, role),
        Some(Form::Url(url)) => read_url(url, role),
    }
}

/// Takes the module file out of a Zip archive: its first entry that is a file.
fn unzip(archive: &[u8], role: ModuleRole) -> Result<ModuleSource, FomError> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive))
        .map_err(|e| error_reading(role, "", format!("the compressed module is not a Zip archive: {e}")))?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(|e| {
            error_reading(role, "", format!("unreadable entry {index} of the Zip archive: {e}"))
        })?;
        if entry.is_dir() {
            continue;
        }
        let designator = match entry.name() {
            Ok(name) => name.into_owned(),
            Err(e) => return Err(error_reading(role, "", format!("unreadable name of entry {index}: {e}"))),
        };
        if entry.size() > MAX_MODULE_SIZE {
            return Err(error_reading(role, &designator, too_large()));
        }
        let mut content = Vec::new();
        entry
            .by_ref()
            .take(MAX_MODULE_SIZE + 1)
            .read_to_end(&mut content)
            .map_err(|e| error_reading(role, &designator, format!("cannot decompress: {e}")))?;
        if content.len() as u64 > MAX_MODULE_SIZE {
            return Err(error_reading(role, &designator, too_large()));
        }
        return Ok(ModuleSource { designator, content });
    }
    Err(error_reading(role, "", "the Zip archive holds no file"))
}

fn too_large() -> String {
    format!("the module is larger than {MAX_MODULE_SIZE} bytes")
}

/// Reads a module named by a `file:` URL or a plain path on the RTI host.
///
/// Only a regular file is read (*inferred*: 4.5.5 and 4.11.5 name the exceptions, not what a designator
/// may name). A named pipe or a device is refused before it is opened, since opening a pipe waits for a
/// writer and reading a device need not end, while every federate of the RTI waits for the engine. A
/// directory was opened and failed to read before; it is refused the same way now, with the same
/// exception.
fn read_url(url: &str, role: ModuleRole) -> Result<ModuleSource, FomError> {
    let path = local_path(url).map_err(|reason| could_not_open(role, url, reason))?;
    let not_regular = || error_reading(role, url, "not a regular file");
    let metadata = std::fs::metadata(&path).map_err(|e| could_not_open(role, url, e.to_string()))?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    let file = std::fs::File::open(&path).map_err(|e| could_not_open(role, url, e.to_string()))?;
    // The path may have changed since it was examined: what was opened is examined again.
    if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
        return Err(not_regular());
    }
    let mut content = Vec::new();
    file.take(MAX_MODULE_SIZE + 1)
        .read_to_end(&mut content)
        .map_err(|e| error_reading(role, url, e.to_string()))?;
    if content.len() as u64 > MAX_MODULE_SIZE {
        return Err(error_reading(role, url, too_large()));
    }
    Ok(ModuleSource { designator: url.to_owned(), content })
}

/// The path on the RTI host a URL designates: the URL itself when it has no scheme, the decoded path of
/// a `file:` URL without host or with the host `localhost`. Everything else is an error with the reason.
pub(crate) fn local_path(url: &str) -> Result<PathBuf, String> {
    if url.is_empty() {
        return Err("the URL is empty".to_owned());
    }
    let Some(colon) = url.find(':') else { return Ok(PathBuf::from(url)) };
    let scheme = &url[..colon];
    // One letter before the colon is a drive, not a scheme.
    let is_scheme = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !is_scheme {
        return Ok(PathBuf::from(url));
    }
    if !scheme.eq_ignore_ascii_case("file") {
        return Err(format!(
            "the URL scheme '{scheme}' is not supported: the RTI opens file URLs and paths on its own host only"
        ));
    }
    let rest = &url[colon + 1..];
    let path = match rest.strip_prefix("//") {
        Some(after_slashes) => {
            let end_of_host = after_slashes.find('/').unwrap_or(after_slashes.len());
            let host = &after_slashes[..end_of_host];
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return Err(format!("the file URL names the host '{host}', which is not the RTI host"));
            }
            &after_slashes[end_of_host..]
        }
        None => rest,
    };
    if path.is_empty() {
        return Err("the file URL has no path".to_owned());
    }
    percent_decode(path).map(PathBuf::from)
}

/// Decodes the `%XX` escapes of a URL path.
fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let escape = bytes.get(index + 1..index + 3).and_then(|hex| std::str::from_utf8(hex).ok());
            let Some(value) = escape.and_then(|hex| u8::from_str_radix(hex, 16).ok()) else {
                return Err(format!("malformed escape at position {index} of the URL path"));
            };
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| "the URL path is not UTF-8 after decoding".to_owned())
}

/// Precedence of the errors of single modules, highest first (4.5.5, 4.11.5): could not open, error
/// reading, invalid.
fn rank(error: &FomError) -> u8 {
    match error {
        FomError::CouldNotOpen { .. } => 0,
        FomError::ErrorReading { .. } => 1,
        FomError::Invalid { .. } => 2,
        _ => 3,
    }
}

/// Locates and parses the FOM modules of one service invocation, in the order they were supplied. When
/// several modules fail, the error with the highest precedence is reported, and among equals the first.
pub(crate) fn load_fom_modules(modules: &[proto::FomModule]) -> Result<Vec<FomModule>, FomError> {
    let mut parsed = Vec::with_capacity(modules.len());
    let mut worst: Option<FomError> = None;
    for module in modules {
        let result = resolve(module, ModuleRole::Fom)
            .and_then(|source| parse_module(&source.designator, &source.content));
        match result {
            Ok(module) => parsed.push(module),
            Err(error) => {
                if worst.as_ref().is_none_or(|worst| rank(&error) < rank(worst)) {
                    worst = Some(error);
                }
            }
        }
    }
    match worst {
        Some(error) => Err(error),
        None => Ok(parsed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(url: &str) -> Result<String, String> {
        local_path(url).map(|p| p.to_string_lossy().into_owned())
    }

    #[test]
    fn plain_paths_and_file_urls() {
        assert_eq!(path("fom/Restaurant.xml").as_deref(), Ok("fom/Restaurant.xml"));
        assert_eq!(path("/abs/Restaurant.xml").as_deref(), Ok("/abs/Restaurant.xml"));
        assert_eq!(path("C:\\foms\\Restaurant.xml").as_deref(), Ok("C:\\foms\\Restaurant.xml"));
        assert_eq!(path("odd name: with colon.xml").as_deref(), Ok("odd name: with colon.xml"));
        assert_eq!(path("file:///abs/Restaurant.xml").as_deref(), Ok("/abs/Restaurant.xml"));
        assert_eq!(path("file:/abs/Restaurant.xml").as_deref(), Ok("/abs/Restaurant.xml"));
        assert_eq!(path("FILE://localhost/abs/R.xml").as_deref(), Ok("/abs/R.xml"));
        assert_eq!(path("file:relative/R.xml").as_deref(), Ok("relative/R.xml"));
        assert_eq!(path("file:///with%20space/R%2Exml").as_deref(), Ok("/with space/R.xml"));
    }

    #[test]
    fn unsupported_urls() {
        for url in
            ["http://example.org/R.xml", "https://example.org/R.xml", "ftp://h/R.xml", "data:text/xml,x"]
        {
            let reason = path(url).unwrap_err();
            assert!(reason.contains("not supported"), "{url}: {reason}");
        }
        assert!(path("file://server/share/R.xml").unwrap_err().contains("server"));
        assert!(path("file://").unwrap_err().contains("no path"));
        assert!(path("").unwrap_err().contains("empty"));
        assert!(path("file:///bad%2").unwrap_err().contains("malformed escape"));
        assert!(path("file:///bad%zz").unwrap_err().contains("malformed escape"));
        assert!(path("file:///bad%ff").unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn errors_are_ranked_by_precedence() {
        let file = |name: &str, content: &str| proto::FomModule {
            fom_module: Some(proto::fom_module::FomModule::File(proto::FileFomModule {
                name: name.to_owned(),
                content: bytes::Bytes::copy_from_slice(content.as_bytes()),
            })),
        };
        let invalid = file("invalid.xml", "<notAnObjectModel/>");
        let unreadable = file("unreadable.xml", "<objectModel");
        let missing = proto::FomModule { fom_module: None };
        let kind = |modules: &[proto::FomModule]| load_fom_modules(modules).unwrap_err().kind();
        use microrti_core::ExceptionKind as E;
        assert_eq!(kind(std::slice::from_ref(&invalid)), E::InvalidFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone()]), E::ErrorReadingFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone(), missing.clone()]), E::CouldNotOpenFOM);
        assert_eq!(kind(&[missing, unreadable, invalid]), E::CouldNotOpenFOM);
        // Among equals the first one is reported.
        let first = load_fom_modules(&[file("a.xml", "<x/>"), file("b.xml", "<y/>")]).unwrap_err();
        assert_eq!(first.designator(), "a.xml");
        assert_eq!(load_fom_modules(&[]), Ok(Vec::new()));
    }
}
