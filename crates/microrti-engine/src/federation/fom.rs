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
//! I/O. Any other scheme is answered with `CouldNotOpenFOM` / `CouldNotOpenMIM`. Which of them are read at
//! all is the [`FomUrlPolicy`] of the RTI, set by its host: every one (the default), none, or only the
//! files of one directory.
//!
//! Exceptions: no designator at all, an unsupported URL and a file that cannot be opened are
//! `CouldNotOpen...`; a file that cannot be read, a path that names something else than a regular file
//! (a directory, a named pipe, a device: never opened), an archive that is not a Zip archive or holds no
//! file, and content beyond [`MAX_MODULE_SIZE`] are `ErrorReading...`. Everything about the document itself
//! is decided by `microrti-fom`.

use std::fmt;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};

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

/// Which FOM modules and MIMs named by URL (12.13.3.3 a) 1)) the RTI reads on its host. Modules sent by
/// content or as a Zip archive are not concerned.
///
/// * [`FomUrlPolicy::unrestricted`], the default of a new [`Rti`](crate::Rti): every `file:` URL and path
///   the process can read. Right for an RTI in the process of its federates, which could read those
///   files themselves.
/// * [`FomUrlPolicy::refused`]: none. Every URL is answered with `CouldNotOpenFOM` / `CouldNotOpenMIM`
///   and the reason [`FomUrlPolicy::REFUSAL`], before it is even parsed.
/// * [`FomUrlPolicy::directory`]: only the regular files inside one directory. A relative path is
///   relative to that directory. The check is lexical first, without any access to the disk: a path
///   with a `..` component, an absolute path that does not begin with the directory (exact comparison,
///   letter case included) and a relative path with a root are refused. Then the path is resolved, every
///   symbolic link included (`std::fs::canonicalize`), and must still lie inside the directory; the
///   resolved path is the one opened. Whatever does not end in an opened regular file of the directory is
///   refused the same way: a path that cannot be resolved (a file that does not exist among them), and,
///   inside the directory, the directory itself, a subdirectory, a named pipe or a device, and a file the
///   RTI cannot open.
///
/// Every refusal carries the same reason, [`FomUrlPolicy::REFUSAL`]: it does not depend on whether the
/// file exists or can be read, nor on what the path names, and it does not name the directory. A refusal is `CouldNotOpenFOM` or
/// `CouldNotOpenMIM`, the exception for a designator that cannot be located (4.5.5, 4.11.5); the standard
/// leaves open which URLs an RTI reads.
///
/// What the directory policy does not cover: a hard link inside the directory to a file elsewhere is a
/// file of the directory, and whoever can change the directory while the RTI reads from it (replace a
/// component by a symbolic link between the check and the opening) is trusted, like the operator who
/// chose it. An absolute path inside the directory is read: a federate that guesses where the directory
/// is and the name of a readable file in it learns from the success that it guessed right, never from a
/// refusal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FomUrlPolicy(Access);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Access {
    #[default]
    Unrestricted,
    Refused,
    Directory {
        /// The directory with every symbolic link resolved: a module file must resolve to a path in it.
        canonical: PathBuf,
        /// The directory as it was given, made absolute, when that differs from `canonical` and has no
        /// `..` component: an absolute path may name the directory either way.
        given: Option<PathBuf>,
    },
}

impl FomUrlPolicy {
    /// The reason of `CouldNotOpenFOM` / `CouldNotOpenMIM` for every URL the policy refuses.
    pub const REFUSAL: &str = "the RTI reads a module named by URL only from the files its operator \
                               makes available, and this URL names none of them; send the content of the \
                               module instead";

    /// Every `file:` URL and path is read: the default.
    pub const fn unrestricted() -> FomUrlPolicy {
        FomUrlPolicy(Access::Unrestricted)
    }

    /// No URL is read.
    pub const fn refused() -> FomUrlPolicy {
        FomUrlPolicy(Access::Refused)
    }

    /// Only regular files inside `directory` are read. The directory is resolved now (a relative one
    /// against the working directory of the process); an error when it does not exist, cannot be
    /// resolved or is not a directory.
    pub fn directory(directory: impl AsRef<Path>) -> std::io::Result<FomUrlPolicy> {
        let directory = directory.as_ref();
        let canonical = std::fs::canonicalize(directory)?;
        if !std::fs::metadata(&canonical)?.is_dir() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotADirectory, "not a directory"));
        }
        let given = std::path::absolute(directory).ok().filter(|given| {
            *given != canonical && !given.components().any(|part| part == Component::ParentDir)
        });
        Ok(FomUrlPolicy(Access::Directory { canonical, given }))
    }

    /// True for [`FomUrlPolicy::unrestricted`].
    pub fn is_unrestricted(&self) -> bool {
        self.0 == Access::Unrestricted
    }

    /// True for [`FomUrlPolicy::refused`].
    pub fn is_refused(&self) -> bool {
        self.0 == Access::Refused
    }

    /// The directory of [`FomUrlPolicy::directory`], every symbolic link resolved; `None` for the other
    /// policies.
    pub fn directory_path(&self) -> Option<&Path> {
        match &self.0 {
            Access::Directory { canonical, .. } => Some(canonical),
            Access::Unrestricted | Access::Refused => None,
        }
    }

    /// The path to open for a URL: `Err` with the reason of `CouldNotOpen...` when the URL is refused or
    /// does not designate a path on this host.
    fn path_to_open(&self, url: &str) -> Result<PathBuf, String> {
        let refused = || FomUrlPolicy::REFUSAL.to_owned();
        match &self.0 {
            Access::Unrestricted => local_path(url),
            Access::Refused => Err(refused()),
            Access::Directory { canonical, given } => {
                let path = local_path(url)?;
                let candidate = lexically_inside(&path, canonical, given.as_deref()).ok_or_else(refused)?;
                // Only now the disk: every symbolic link resolved, the file must still be inside.
                let resolved = std::fs::canonicalize(&candidate).map_err(|_| refused())?;
                if !resolved.starts_with(canonical) {
                    return Err(refused());
                }
                Ok(resolved)
            }
        }
    }
}

/// How [`FomUrlPolicy`] reads in a log: `unrestricted`, `refused` or `directory <path>`.
impl fmt::Display for FomUrlPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Access::Unrestricted => f.write_str("unrestricted"),
            Access::Refused => f.write_str("refused"),
            Access::Directory { canonical, .. } => write!(f, "directory {}", canonical.display()),
        }
    }
}

/// The path a designator names inside `directory`, judged on its text alone: `None` for a path with a
/// `..` component, an absolute path that does not begin with the directory (as resolved, or as given),
/// and a relative path with a root or a drive. A relative path is joined to the directory.
fn lexically_inside(path: &Path, canonical: &Path, given: Option<&Path>) -> Option<PathBuf> {
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    if path.is_absolute() {
        let inside = path.starts_with(canonical) || given.is_some_and(|given| path.starts_with(given));
        return inside.then(|| path.to_path_buf());
    }
    if path.has_root() || path.components().any(|part| matches!(part, Component::Prefix(_))) {
        return None;
    }
    Some(canonical.join(path))
}

fn could_not_open(role: ModuleRole, designator: &str, reason: impl Into<String>) -> FomError {
    FomError::CouldNotOpen { role, designator: designator.to_owned(), reason: reason.into() }
}

fn error_reading(role: ModuleRole, designator: &str, reason: impl Into<String>) -> FomError {
    FomError::ErrorReading { role, designator: designator.to_owned(), reason: reason.into() }
}

/// Locates the content of one FOM module argument. `role` selects between the FOM and the MIM
/// exceptions; `policy` says which URLs are read.
pub(crate) fn resolve(
    module: &proto::FomModule,
    role: ModuleRole,
    policy: &FomUrlPolicy,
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
        Some(Form::Url(url)) => read_url(url, role, policy),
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

/// Reads a module named by a `file:` URL or a plain path on the RTI host, if `policy` allows it.
///
/// Only a regular file is read (*inferred*: 4.5.5 and 4.11.5 name the exceptions, not what a designator
/// may name). A named pipe or a device is refused before it is opened, since opening a pipe waits for a
/// writer and reading a device need not end, while every federate of the RTI waits for the engine. A
/// directory was opened and failed to read before; it is refused the same way now, with the same
/// exception.
///
/// Under a directory policy, everything that fails before a regular file of the directory is open is the
/// refusal of the policy instead: an absolute path that names the directory, a subdirectory or a file the
/// RTI cannot open would otherwise confirm a path a federate guessed.
fn read_url(url: &str, role: ModuleRole, policy: &FomUrlPolicy) -> Result<ModuleSource, FomError> {
    let path = policy.path_to_open(url).map_err(|reason| could_not_open(role, url, reason))?;
    let confined = policy.directory_path().is_some();
    let refusal = || could_not_open(role, url, FomUrlPolicy::REFUSAL);
    let cannot_open = |error: std::io::Error| {
        if confined { refusal() } else { could_not_open(role, url, error.to_string()) }
    };
    let not_regular = || if confined { refusal() } else { error_reading(role, url, "not a regular file") };
    let metadata = std::fs::metadata(&path).map_err(cannot_open)?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    let file = std::fs::File::open(&path).map_err(cannot_open)?;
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
/// `policy` says which URLs are read.
pub(crate) fn load_fom_modules(
    modules: &[proto::FomModule],
    policy: &FomUrlPolicy,
) -> Result<Vec<FomModule>, FomError> {
    let mut parsed = Vec::with_capacity(modules.len());
    let mut worst: Option<FomError> = None;
    for module in modules {
        let result = resolve(module, ModuleRole::Fom, policy)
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

    /// The lexical part of the directory policy, on a directory that does not exist: it decides on the
    /// text alone.
    #[cfg(unix)]
    #[test]
    fn the_lexical_check_judges_the_text_alone() {
        let canonical = Path::new("/no/such/microrti/foms");
        let given = Path::new("/no/such/link/foms");
        let inside = |text: &str| lexically_inside(Path::new(text), canonical, Some(given));
        let joined = |text: &str| Some(canonical.join(text));
        assert_eq!(inside("R.xml"), joined("R.xml"));
        assert_eq!(inside("sub/./R.xml"), joined("sub/./R.xml"));
        assert_eq!(inside("C:\\foms\\R.xml"), joined("C:\\foms\\R.xml"), "a backslash is a letter here");
        assert_eq!(
            inside("/no/such/microrti/foms/sub/R.xml"),
            Some("/no/such/microrti/foms/sub/R.xml".into())
        );
        assert_eq!(inside("/no/such/link/foms/R.xml"), Some("/no/such/link/foms/R.xml".into()));
        assert_eq!(inside("/no/such/microrti/foms"), Some(canonical.to_path_buf()));
        for refused in [
            "../R.xml",
            "sub/../R.xml",
            "sub/../../R.xml",
            "/no/such/microrti/foms/../foms/R.xml",
            "/no/such/microrti/foms/sub/../R.xml",
            "/no/such/microrti/foms-other/R.xml",
            "/no/such/microrti/FOMS/R.xml",
            "/no/such/microrti/R.xml",
            "/etc/passwd",
            "/",
        ] {
            assert_eq!(inside(refused), None, "{refused}");
        }
        assert_eq!(lexically_inside(Path::new("/no/such/link/foms/R.xml"), canonical, None), None);
    }

    /// Refused: one reason for every URL, whether it names a file that exists, one that does not, or
    /// is not a file URL at all; nothing is parsed or opened.
    #[test]
    fn the_refused_policy_has_one_reason_for_every_url() {
        let refused = FomUrlPolicy::refused();
        let manifest = env!("CARGO_MANIFEST_DIR");
        for url in [
            format!("{manifest}/Cargo.toml"),
            format!("file://{manifest}/Cargo.toml"),
            format!("{manifest}/no-such-file.xml"),
            "/dev/zero".to_owned(),
            "http://example.org/R.xml".to_owned(),
            "file:///bad%zz".to_owned(),
            String::new(),
        ] {
            assert_eq!(refused.path_to_open(&url), Err(FomUrlPolicy::REFUSAL.to_owned()), "{url}");
        }
        assert!(refused.is_refused() && !refused.is_unrestricted());
        assert_eq!(refused.to_string(), "refused");
        assert!(FomUrlPolicy::default().is_unrestricted());
        assert_eq!(FomUrlPolicy::default().path_to_open("R.xml"), Ok(PathBuf::from("R.xml")));
    }

    #[test]
    fn a_directory_policy_needs_a_directory() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let policy = FomUrlPolicy::directory(manifest).unwrap();
        let canonical = std::fs::canonicalize(manifest).unwrap();
        assert_eq!(policy.directory_path(), Some(canonical.as_path()));
        assert_eq!(policy.to_string(), format!("directory {}", canonical.display()));
        let file = FomUrlPolicy::directory(format!("{manifest}/Cargo.toml")).unwrap_err();
        assert_eq!(file.kind(), std::io::ErrorKind::NotADirectory);
        let missing = FomUrlPolicy::directory(format!("{manifest}/no-such-directory")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        // A refusal does not name the directory.
        assert!(!FomUrlPolicy::REFUSAL.contains(manifest));
        let refusal = policy.path_to_open("../Cargo.toml").unwrap_err();
        assert_eq!(refusal, FomUrlPolicy::REFUSAL);
        assert_eq!(policy.path_to_open("Cargo.toml"), Ok(canonical.join("Cargo.toml")));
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
        let all = FomUrlPolicy::unrestricted();
        let kind = |modules: &[proto::FomModule]| load_fom_modules(modules, &all).unwrap_err().kind();
        use microrti_core::ExceptionKind as E;
        assert_eq!(kind(std::slice::from_ref(&invalid)), E::InvalidFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone()]), E::ErrorReadingFOM);
        assert_eq!(kind(&[invalid.clone(), unreadable.clone(), missing.clone()]), E::CouldNotOpenFOM);
        assert_eq!(kind(&[missing, unreadable, invalid]), E::CouldNotOpenFOM);
        // Among equals the first one is reported.
        let first = load_fom_modules(&[file("a.xml", "<x/>"), file("b.xml", "<y/>")], &all).unwrap_err();
        assert_eq!(first.designator(), "a.xml");
        assert_eq!(load_fom_modules(&[], &all), Ok(Vec::new()));
    }
}
