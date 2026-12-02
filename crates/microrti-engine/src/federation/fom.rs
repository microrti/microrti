//! From the FOM module arguments of Create and Join Federation Execution to parsed modules.
//!
//! Over the Federate Protocol a FOM module arrives in one of three forms (12.13.3.3 a):
//!
//! | Form | Designator (4.1.4.2) | Content |
//! | --- | --- | --- |
//! | file name and content | the file name | as supplied |
//! | Zip-compressed module | the name of the module file inside the archive | the first file of the archive |
//! | URL | the URL as supplied | read by the host of the RTI |
//!
//! The engine reads no URL itself: its host reads them, outside the engine, and hands it what it read
//! ([`FomUrlContents`], see `Rti::fom_urls_to_read` and `Rti::call_with_fom_urls`). A URL the host did not
//! read is answered with `CouldNotOpenFOM` / `CouldNotOpenMIM`; what the host could not read is raised as
//! the host says, `CouldNotOpen...` or `ErrorReading...`, at the place of the module among the exceptions
//! of the service.
//!
//! Exceptions: no designator at all and a URL without content are `CouldNotOpen...`; an archive that is
//! not a Zip archive or holds no file, and content beyond [`MAX_MODULE_SIZE`] are `ErrorReading...`.
//! Everything about the document itself is decided by `microrti-fom`.

use std::io::{Cursor, Read};

use microrti_fom::{
    FomError, FomModule, FomUrlContents, FomUrlError, MAX_MODULE_SIZE, ModuleRole, parse_module,
};
use microrti_proto as proto;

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

/// The reason of `CouldNotOpen...` for a URL whose content the host did not give.
pub(crate) const NOT_READ: &str = "the host of the RTI did not read this URL";

/// Locates the content of one FOM module argument. `role` selects between the FOM and the MIM
/// exceptions; `contents` is what the host read for the URLs of the service invocation.
pub(crate) fn resolve(
    module: &proto::FomModule,
    role: ModuleRole,
    contents: &FomUrlContents,
) -> Result<ModuleSource, FomError> {
    use proto::fom_module::FomModule as Form;
    match &module.fom_module {
        None => {
            Err(could_not_open(role, "", "neither a file, nor a compressed module, nor a URL was supplied"))
        }
        Some(Form::File(file)) => {
            Ok(ModuleSource { designator: file.name.clone(), content: file.content.to_vec() })
        }
        Some(Form::CompressedModule(archive)) => unzip(archive, role),
        Some(Form::Url(url)) => match contents.get(url) {
            Some(Ok(content)) => Ok(ModuleSource { designator: url.clone(), content: content.clone() }),
            Some(Err(FomUrlError::CouldNotOpen(reason))) => Err(could_not_open(role, url, reason.as_str())),
            Some(Err(FomUrlError::ErrorReading(reason))) => Err(error_reading(role, url, reason.as_str())),
            None => Err(could_not_open(role, url, NOT_READ)),
        },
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
/// `contents` is what the host read for the URLs of the service invocation.
pub(crate) fn load_fom_modules(
    modules: &[proto::FomModule],
    contents: &FomUrlContents,
) -> Result<Vec<FomModule>, FomError> {
    let mut parsed = Vec::with_capacity(modules.len());
    let mut worst: Option<FomError> = None;
    for module in modules {
        let result = resolve(module, ModuleRole::Fom, contents)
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

    fn url(url: &str) -> proto::FomModule {
        proto::FomModule { fom_module: Some(proto::fom_module::FomModule::Url(url.to_owned())) }
    }

    /// A URL gives what the host read for it, under the role of the module; one it did not read cannot
    /// be opened.
    #[test]
    fn urls_give_what_the_host_read() {
        let contents: FomUrlContents = [
            ("file:///a.xml", Ok(b"<a/>".to_vec())),
            ("http://h/b.xml", Err(FomUrlError::CouldNotOpen("refused".to_owned()))),
            ("https://h/c.xml", Err(FomUrlError::ErrorReading("too large".to_owned()))),
        ]
        .into_iter()
        .collect();
        let source = resolve(&url("file:///a.xml"), ModuleRole::Fom, &contents).unwrap();
        assert_eq!(source, ModuleSource { designator: "file:///a.xml".into(), content: b"<a/>".to_vec() });
        let error = |designator: &str, role| resolve(&url(designator), role, &contents).unwrap_err();
        use microrti_core::ExceptionKind as E;
        assert_eq!(error("http://h/b.xml", ModuleRole::Fom).kind(), E::CouldNotOpenFOM);
        assert_eq!(error("http://h/b.xml", ModuleRole::Mim).kind(), E::CouldNotOpenMIM);
        assert_eq!(error("https://h/c.xml", ModuleRole::Fom).kind(), E::ErrorReadingFOM);
        assert_eq!(error("https://h/c.xml", ModuleRole::Mim).kind(), E::ErrorReadingMIM);
        assert_eq!(
            error("http://h/b.xml", ModuleRole::Fom).to_string(),
            "could not open FOM module 'http://h/b.xml': refused"
        );
        let unread = error("file:///d.xml", ModuleRole::Fom);
        assert_eq!(unread.to_string(), format!("could not open FOM module 'file:///d.xml': {NOT_READ}"));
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
        let none = FomUrlContents::new();
        let kind = |modules: &[proto::FomModule]| load_fom_modules(modules, &none).unwrap_err().kind();
        use microrti_core::ExceptionKind as E;
        assert_eq!(kind(std::slice::from_ref(&invalid)), E::InvalidFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone()]), E::ErrorReadingFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone(), missing.clone()]), E::CouldNotOpenFOM);
        assert_eq!(kind(&[missing, unreadable, invalid]), E::CouldNotOpenFOM);
        // Among equals the first one is reported.
        let first = load_fom_modules(&[file("a.xml", "<x/>"), file("b.xml", "<y/>")], &none).unwrap_err();
        assert_eq!(first.designator(), "a.xml");
        assert_eq!(load_fom_modules(&[], &none), Ok(Vec::new()));
    }
}
