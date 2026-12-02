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
//!
//! A module read by URL may come from a file or a server the federate cannot read itself: its errors
//! quote nothing of it ([`conceal`]): the exception says what is wrong and where (line and column), the
//! full message goes to the host only (`Rti::fom_url_detail`). Its designator shows the URL without the
//! credentials it may carry (`microrti_fom::mask_credentials`). A module sent by content keeps its
//! detailed messages: they quote the federate's own text.

use std::io::{Cursor, Read};

use microrti_fom::{
    FomError, FomModule, FomUrlContents, FomUrlError, MAX_MODULE_SIZE, ModuleRole, mask_credentials,
    parse_module,
};
use microrti_proto as proto;

/// A module that was located: its designator and its raw content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModuleSource {
    /// The designator: file name, name inside the archive, or URL as supplied, without its credentials.
    pub(crate) designator: String,
    /// The document bytes.
    pub(crate) content: Vec<u8>,
    /// The module was read by URL by the host: its errors quote nothing of it.
    pub(crate) from_url: bool,
}

/// A module, or the modules of an invocation, that cannot be used: the error the federate gets, and the
/// full message when that error was concealed.
#[derive(Debug, PartialEq)]
pub(crate) struct ModuleFailure {
    pub(crate) error: FomError,
    /// The message that quotes the module read by URL, for the host only.
    pub(crate) detail: Option<String>,
}

impl From<FomError> for ModuleFailure {
    fn from(error: FomError) -> ModuleFailure {
        ModuleFailure { error, detail: None }
    }
}

/// What the federate gets instead of an error about a module read by URL: the kind of the error and,
/// for a document that cannot be read, where (line and column, or byte); never a name, a value or a text
/// of the document, which may be a file of the host of the RTI or the answer of a server of its network.
pub(crate) fn conceal(error: FomError) -> ModuleFailure {
    const NOTE: &str = "the RTI quotes nothing of a module it read by URL";
    let detail = Some(error.to_string());
    let error = match error {
        FomError::ErrorReading { role, designator, reason } => {
            let nature = if reason.starts_with("not a well-formed XML document") {
                "not a well-formed XML document"
            } else if ["UTF", "encoding", "ASCII"].iter().any(|word| reason.contains(word)) {
                "its characters cannot be decoded"
            } else {
                "it cannot be read as an XML document"
            };
            let reason = format!("{nature}{}; {NOTE}", position(&reason));
            FomError::ErrorReading { role, designator, reason }
        }
        FomError::Invalid { role, designator, .. } => FomError::Invalid {
            role,
            designator,
            path: "document".to_owned(),
            reason: format!("not a compliant OMT module; {NOTE}"),
        },
        FomError::Inconsistent { designator, .. } => FomError::Inconsistent {
            designator,
            path: "module".to_owned(),
            reason: format!(
                "a definition conflicts with the current FDD or another module of the call; {NOTE}"
            ),
        },
        other => return ModuleFailure { error: other, detail: None },
    };
    ModuleFailure { error, detail }
}

/// Where a reading error happened, from the end of its reason: ` at line L, column C` (`at L:C`), ` at
/// byte N` (`at offset N`), or nothing.
fn position(reason: &str) -> String {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let Some((_, tail)) = reason.rsplit_once(" at ") else { return String::new() };
    if let Some(offset) = tail.strip_prefix("offset ")
        && digits(offset)
    {
        return format!(" at byte {offset}");
    }
    match tail.split_once(':') {
        Some((line, column)) if digits(line) && digits(column) => format!(" at line {line}, column {column}"),
        _ => String::new(),
    }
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
        Some(Form::File(file)) => Ok(ModuleSource {
            designator: file.name.clone(),
            content: file.content.to_vec(),
            from_url: false,
        }),
        Some(Form::CompressedModule(archive)) => unzip(archive, role),
        Some(Form::Url(url)) => {
            let designator = mask_credentials(url).into_owned();
            match contents.get(url) {
                Some(Ok(content)) => {
                    Ok(ModuleSource { designator, content: content.clone(), from_url: true })
                }
                Some(Err(FomUrlError::CouldNotOpen(reason))) => {
                    Err(could_not_open(role, &designator, reason.as_str()))
                }
                Some(Err(FomUrlError::ErrorReading(reason))) => {
                    Err(error_reading(role, &designator, reason.as_str()))
                }
                None => Err(could_not_open(role, &designator, NOT_READ)),
            }
        }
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
        return Ok(ModuleSource { designator, content, from_url: false });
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

/// Locates and parses one module: the parsed module, or the failure, concealed for a module read by URL.
pub(crate) fn load(
    module: &proto::FomModule,
    role: ModuleRole,
    contents: &FomUrlContents,
    parse: impl FnOnce(&str, &[u8]) -> Result<FomModule, FomError>,
) -> Result<(FomModule, bool), ModuleFailure> {
    let source = resolve(module, role, contents)?;
    match parse(&source.designator, &source.content) {
        Ok(parsed) => Ok((parsed, source.from_url)),
        Err(error) if source.from_url => Err(conceal(error)),
        Err(error) => Err(error.into()),
    }
}

/// True when one of the modules is named by URL.
pub(crate) fn names_a_url<'a>(modules: impl IntoIterator<Item = &'a proto::FomModule>) -> bool {
    modules.into_iter().any(|module| matches!(module.fom_module, Some(proto::fom_module::FomModule::Url(_))))
}

/// Locates and parses the FOM modules of one service invocation, in the order they were supplied. When
/// several modules fail, the error with the highest precedence is reported, and among equals the first.
/// `contents` is what the host read for the URLs of the service invocation.
pub(crate) fn load_fom_modules(
    modules: &[proto::FomModule],
    contents: &FomUrlContents,
) -> Result<Vec<FomModule>, ModuleFailure> {
    let mut parsed = Vec::with_capacity(modules.len());
    let mut worst: Option<ModuleFailure> = None;
    for module in modules {
        match load(module, ModuleRole::Fom, contents, parse_module) {
            Ok((module, _)) => parsed.push(module),
            Err(failure) => {
                if worst.as_ref().is_none_or(|worst| rank(&failure.error) < rank(&worst.error)) {
                    worst = Some(failure);
                }
                // Nothing that follows can rank higher, nor come first among equals: the modules after
                // are not looked at (a request may carry a great many URLs).
                if worst.as_ref().is_some_and(|worst| rank(&worst.error) == 0) {
                    break;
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
        assert_eq!(
            source,
            ModuleSource { designator: "file:///a.xml".into(), content: b"<a/>".to_vec(), from_url: true }
        );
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
        let kind = |modules: &[proto::FomModule]| load_fom_modules(modules, &none).unwrap_err().error.kind();
        use microrti_core::ExceptionKind as E;
        assert_eq!(kind(std::slice::from_ref(&invalid)), E::InvalidFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone()]), E::ErrorReadingFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone(), missing.clone()]), E::CouldNotOpenFOM);
        assert_eq!(kind(&[missing, unreadable, invalid]), E::CouldNotOpenFOM);
        // Among equals the first one is reported.
        let first = load_fom_modules(&[file("a.xml", "<x/>"), file("b.xml", "<y/>")], &none).unwrap_err();
        assert_eq!(first.error.designator(), "a.xml");
        assert_eq!(load_fom_modules(&[], &none), Ok(Vec::new()));
    }
}
