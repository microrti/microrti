//! Reading the FOM modules and MIMs named by URL on the host of an RTI (feature `url-reader`).
//!
//! [`FomUrlReader`] reads `file:`, `http:` and `https:` URLs as far as its [`FomUrlPolicy`] allows, and
//! gives the content or a [`FomUrlError`] that the RTI raises as `CouldNotOpen...` or `ErrorReading...`
//! (4.5.5, 4.11.5). The standard leaves open which URLs an RTI reads (12.13.3.3 a) 1)): everything here is
//! a choice of this crate.

use std::fmt;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider};

use crate::url::{FomUrlContents, FomUrlError, MAX_MODULE_SIZE};

/// Which FOM modules and MIMs named by URL (12.13.3.3 a) 1)) the host of an RTI reads. Modules sent by
/// content or as a Zip archive are not concerned.
///
/// * [`FomUrlPolicy::unrestricted`], the default: every `file:` URL that names an absolute path the
///   process can read, and every `http:` and `https:` URL. Right for an RTI in the process of its
///   federates, or one that only federates of a trusted network reach: a federate that reaches it has it
///   read any file its process may read and request any address its host may reach, inside its network
///   too (the content is never sent back in a message, but a valid FOM module becomes part of the FDD
///   that the MOM shows).
/// * [`FomUrlPolicy::refused`]: none. Every URL is answered with `CouldNotOpenFOM` / `CouldNotOpenMIM`
///   and the reason [`FomUrlPolicy::REFUSAL`], before it is even parsed.
/// * [`FomUrlPolicy::directory`]: only the regular files inside one directory, named by `file:` URLs;
///   `http:` and `https:` URLs are refused. A relative `file:` URL (`file:fom.xml`) is relative to that
///   directory. The check is lexical first, without any access to the disk: a path with a `..` component
///   and an absolute path that does not begin with the directory (exact comparison, letter case included)
///   are refused. Then the path is resolved, every symbolic link included (`std::fs::canonicalize`), and
///   must still lie inside the directory; the resolved path is the one opened. Whatever does not end in an
///   opened regular file of the directory is refused the same way: a path that cannot be resolved (a file
///   that does not exist among them), and, inside the directory, the directory itself, a subdirectory, a
///   named pipe or a device, and a file the RTI cannot open.
///
/// Every refusal carries the same reason, [`FomUrlPolicy::REFUSAL`]: it does not depend on whether the
/// file exists or can be read, nor on what the path names, and it does not name the directory. A refusal is
/// `CouldNotOpenFOM` or `CouldNotOpenMIM`, the exception for a designator that cannot be located (4.5.5,
/// 4.11.5).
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

    /// Every `file:`, `http:` and `https:` URL is read: the default.
    pub const fn unrestricted() -> FomUrlPolicy {
        FomUrlPolicy(Access::Unrestricted)
    }

    /// No URL is read.
    pub const fn refused() -> FomUrlPolicy {
        FomUrlPolicy(Access::Refused)
    }

    /// Only regular files inside `directory`, named by `file:` URLs, are read. The directory is resolved
    /// now (a relative one against the working directory of the process); an error when it does not
    /// exist, cannot be resolved or is not a directory.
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

    /// The file to open for the path of a `file:` URL: `Err` with the reason of `CouldNotOpen...` when the
    /// policy refuses it.
    fn file_to_open(&self, path: &Path) -> Result<PathBuf, String> {
        let refused = || FomUrlPolicy::REFUSAL.to_owned();
        match &self.0 {
            Access::Unrestricted if path.is_absolute() => Ok(path.to_path_buf()),
            Access::Unrestricted => {
                Err("the file URL names a relative path: write the absolute path, as in \
                                         file:///directory/module.xml"
                    .to_owned())
            }
            Access::Refused => Err(refused()),
            Access::Directory { canonical, given } => {
                let candidate = lexically_inside(path, canonical, given.as_deref()).ok_or_else(refused)?;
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

/// Reads the FOM modules and MIMs named by URL for the host of an RTI: `file:`, `http:` and `https:`, as
/// far as its [`FomUrlPolicy`] allows. Cheap to clone; safe to use from several threads at once. The
/// standard leaves open which URLs an RTI reads (12.13.3.3 a) 1)): what follows is a choice of this crate.
///
/// What is read, whatever the policy:
///
/// * the schemes `file`, `http` and `https` only, in any letter case. A designator without a scheme (a
///   path such as `fom.xml`, `/srv/fom.xml` or `C:\fom.xml`) is not a URL and is refused;
/// * a `file:` URL names a path of the host of the RTI: no host or the host `localhost`, `%XX` escapes
///   decoded. Only a regular file is read: a directory, a named pipe or a device is refused without being
///   opened (opening a pipe waits for a writer, a device need not end);
/// * an `http:` or `https:` URL is downloaded directly, without a proxy, within one time limit for the
///   connection and the whole download ([`FomUrlReader::DEFAULT_TIMEOUT`] by default), following at most
///   [`FomUrlReader::MAX_REDIRECTS`] redirections, never from `https:` to `http:`. An `https:` server is
///   verified against the trust store of the system, or against the certificates given to
///   [`FomUrlReader::with_root_certificates`]. Nothing is decompressed;
/// * at most [`MAX_MODULE_SIZE`] bytes; more is an error, also when the server announces it.
///
/// Exceptions: whatever fails before there is content to read (a refused, malformed or unsupported URL, a
/// file that cannot be opened, a server that cannot be reached, answers with an error status or does not
/// answer in time) is [`FomUrlError::CouldNotOpen`]; whatever fails while reading (not a regular file, too
/// large, a read or a download that breaks or does not end in time) is [`FomUrlError::ErrorReading`]. No
/// reason holds content of what was read.
///
/// ```
/// use microrti_fom::{FomUrlError, FomUrlPolicy, FomUrlReader};
///
/// let reader = FomUrlReader::new(FomUrlPolicy::unrestricted());
/// let refused = reader.read("fom/Restaurant.xml").unwrap_err();
/// assert!(matches!(refused, FomUrlError::CouldNotOpen(reason) if reason.contains("not a URL")));
/// let closed = FomUrlReader::new(FomUrlPolicy::refused());
/// assert_eq!(
///     closed.read("https://example.org/fom.xml"),
///     Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned()))
/// );
/// ```
#[derive(Clone)]
pub struct FomUrlReader {
    policy: FomUrlPolicy,
    timeout: Duration,
    /// The certificates `https:` servers are verified against instead of the trust store of the system.
    roots: Option<Arc<Vec<Certificate<'static>>>>,
    agent: ureq::Agent,
}

impl fmt::Debug for FomUrlReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FomUrlReader")
            .field("policy", &self.policy)
            .field("timeout", &self.timeout)
            .field("root_certificates", &self.roots.as_ref().map(|roots| roots.len()))
            .finish_non_exhaustive()
    }
}

impl Default for FomUrlReader {
    /// [`FomUrlPolicy::unrestricted`], [`FomUrlReader::DEFAULT_TIMEOUT`], the trust store of the system.
    fn default() -> Self {
        FomUrlReader::new(FomUrlPolicy::unrestricted())
    }
}

impl FomUrlReader {
    /// How long one module named by an `http:` or `https:` URL may take by default, from the connection
    /// to the end of its download.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

    /// How many redirections are followed for one module.
    pub const MAX_REDIRECTS: u32 = 5;

    /// A reader with this policy, [`FomUrlReader::DEFAULT_TIMEOUT`] and the trust store of the system.
    pub fn new(policy: FomUrlPolicy) -> FomUrlReader {
        let timeout = FomUrlReader::DEFAULT_TIMEOUT;
        FomUrlReader { policy, timeout, roots: None, agent: agent(timeout, None) }
    }

    /// The same reader with another policy.
    pub fn with_policy(mut self, policy: FomUrlPolicy) -> FomUrlReader {
        self.policy = policy;
        self
    }

    /// The same reader with another time limit for one module named by an `http:` or `https:` URL,
    /// connection and download included. A zero duration is taken as one millisecond.
    pub fn with_timeout(mut self, timeout: Duration) -> FomUrlReader {
        self.timeout = timeout.max(Duration::from_millis(1));
        self.agent = agent(self.timeout, self.roots.as_ref());
        self
    }

    /// The same reader, verifying `https:` servers against the certificates of `pem` (one or more PEM
    /// `CERTIFICATE` blocks) instead of the trust store of the system: for a network with a certificate
    /// authority of its own. An error when `pem` holds no certificate or one that cannot be used.
    pub fn with_root_certificates(mut self, pem: &[u8]) -> std::io::Result<FomUrlReader> {
        let invalid = |message: String| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
        let mut certificates = Vec::new();
        let mut store = rustls::RootCertStore::empty();
        for item in ureq::tls::parse_pem(pem) {
            match item {
                Ok(PemItem::Certificate(certificate)) => {
                    let der = rustls::pki_types::CertificateDer::from(certificate.der().to_vec());
                    store.add(der).map_err(|error| {
                        invalid(format!("certificate {} cannot be used: {error}", certificates.len() + 1))
                    })?;
                    certificates.push(certificate.to_owned());
                }
                Ok(_) => {}
                Err(error) => return Err(invalid(format!("not PEM: {error}"))),
            }
        }
        if certificates.is_empty() {
            return Err(invalid("no PEM certificate".to_owned()));
        }
        self.roots = Some(Arc::new(certificates));
        self.agent = agent(self.timeout, self.roots.as_ref());
        Ok(self)
    }

    /// The policy of the reader.
    pub fn policy(&self) -> &FomUrlPolicy {
        &self.policy
    }

    /// The time limit for one module named by an `http:` or `https:` URL.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// True when `https:` servers are verified against certificates given to
    /// [`FomUrlReader::with_root_certificates`] instead of the trust store of the system.
    pub fn has_root_certificates(&self) -> bool {
        self.roots.is_some()
    }

    /// Reads the module named by `url`.
    pub fn read(&self, url: &str) -> Result<Vec<u8>, FomUrlError> {
        if self.policy.is_refused() {
            return Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned()));
        }
        match target(url).map_err(FomUrlError::CouldNotOpen)? {
            Target::File(path) => {
                let path = self.policy.file_to_open(&path).map_err(FomUrlError::CouldNotOpen)?;
                read_file(&path, self.policy.directory_path().is_some())
            }
            Target::Http { url, secure } => {
                if self.policy.directory_path().is_some() {
                    return Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned()));
                }
                self.download(&url, secure)
            }
        }
    }

    /// Reads every URL, one after the other, each once.
    pub fn read_all(&self, urls: impl IntoIterator<Item = impl Into<String>>) -> FomUrlContents {
        let mut contents = FomUrlContents::new();
        for url in urls {
            let url = url.into();
            if contents.get(&url).is_none() {
                let read = self.read(&url);
                contents.insert(url, read);
            }
        }
        contents
    }

    fn download(&self, url: &str, secure: bool) -> Result<Vec<u8>, FomUrlError> {
        let timeout = self.timeout;
        // From an `https:` URL, no redirection to `http:`.
        let request = self.agent.get(url).config().https_only(secure).build();
        let mut response = request.call().map_err(|error| {
            FomUrlError::CouldNotOpen(match error {
                ureq::Error::StatusCode(status) => {
                    format!("the server answered with the HTTP status {status}")
                }
                ureq::Error::Timeout(_) => format!("no answer within {timeout:?}"),
                ureq::Error::TooManyRedirects => {
                    format!("more than {} redirections", FomUrlReader::MAX_REDIRECTS)
                }
                ureq::Error::RequireHttpsOnly(_) => "a redirection leads from https to http".to_owned(),
                error => error.to_string(),
            })
        })?;
        if response.body().content_length().is_some_and(|length| length > MAX_MODULE_SIZE) {
            return Err(FomUrlError::ErrorReading(too_large()));
        }
        response.body_mut().with_config().limit(MAX_MODULE_SIZE).read_to_vec().map_err(|error| {
            FomUrlError::ErrorReading(match error {
                ureq::Error::BodyExceedsLimit(_) => too_large(),
                ureq::Error::Timeout(_) => format!("the download did not end within {timeout:?}"),
                error => error.to_string(),
            })
        })
    }
}

/// The HTTP client of a reader: no proxy, no pooled connection, the time limit over the whole request,
/// a bounded number of redirections, rustls with `ring` and the given roots or the system's.
fn agent(timeout: Duration, roots: Option<&Arc<Vec<Certificate<'static>>>>) -> ureq::Agent {
    let roots = match roots {
        Some(roots) => RootCerts::Specific(Arc::clone(roots)),
        None => RootCerts::PlatformVerifier,
    };
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .proxy(None)
        .timeout_global(Some(timeout))
        .max_redirects(FomUrlReader::MAX_REDIRECTS)
        .max_redirects_will_error(true)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .user_agent(concat!("microrti/", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::new_with_config(config)
}

fn too_large() -> String {
    format!("the module is larger than {MAX_MODULE_SIZE} bytes")
}

/// What a URL names.
#[derive(Debug, PartialEq, Eq)]
enum Target {
    /// The path of a `file:` URL on the host of the RTI, possibly relative.
    File(PathBuf),
    /// An `http:` or `https:` URL, its scheme in lower case.
    Http { url: String, secure: bool },
}

/// The reason for a designator that has no scheme.
const NOT_A_URL: &str = "not a URL: write a file:, http: or https: URL, or send the content of the module";

/// What `url` names; `Err` with the reason of `CouldNotOpen...` for an empty, malformed or unsupported URL
/// and for a designator that is not a URL.
fn target(url: &str) -> Result<Target, String> {
    if url.is_empty() {
        return Err("the URL is empty".to_owned());
    }
    let Some(colon) = url.find(':') else { return Err(NOT_A_URL.to_owned()) };
    let scheme = &url[..colon];
    // One letter before the colon is a drive, not a scheme.
    let is_scheme = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !is_scheme {
        return Err(NOT_A_URL.to_owned());
    }
    let rest = &url[colon + 1..];
    let lower = scheme.to_ascii_lowercase();
    match lower.as_str() {
        "file" => file_path(rest).map(Target::File),
        "http" | "https" => Ok(Target::Http { url: format!("{lower}:{rest}"), secure: lower == "https" }),
        _ => Err(format!(
            "the URL scheme '{scheme}' is not supported: the RTI reads file:, http: and https: URLs"
        )),
    }
}

/// The path of a `file:` URL after its scheme: without host or with the host `localhost`, decoded.
fn file_path(rest: &str) -> Result<PathBuf, String> {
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
    let decoded = percent_decode(path)?;
    // On Windows the path of `file:///C:/foms/R.xml` is `C:/foms/R.xml` (RFC 8089, Appendix E.2).
    if cfg!(windows) {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
            return Ok(PathBuf::from(&decoded[1..]));
        }
    }
    Ok(PathBuf::from(decoded))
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

/// Reads a regular file. `confined`: the file was found through a directory policy, and everything that
/// fails before a regular file of the directory is open is the refusal of the policy, so that an absolute
/// path to the directory, a subdirectory or a file the RTI cannot open does not confirm a guessed path.
///
/// Only a regular file is read (*inferred*: 4.5.5 and 4.11.5 name the exceptions, not what a designator
/// may name). A named pipe or a device is refused before it is opened, since opening a pipe waits for a
/// writer and reading a device need not end.
fn read_file(path: &Path, confined: bool) -> Result<Vec<u8>, FomUrlError> {
    let refusal = || FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned());
    let cannot_open = |error: std::io::Error| {
        if confined { refusal() } else { FomUrlError::CouldNotOpen(error.to_string()) }
    };
    let not_regular =
        || if confined { refusal() } else { FomUrlError::ErrorReading("not a regular file".to_owned()) };
    let metadata = std::fs::metadata(path).map_err(cannot_open)?;
    if !metadata.is_file() {
        return Err(not_regular());
    }
    let file = std::fs::File::open(path).map_err(cannot_open)?;
    // The path may have changed since it was examined: what was opened is examined again.
    let opened = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return Err(not_regular()),
    };
    // Said without reading it, when the file says so; the read below holds in any case.
    if opened.len() > MAX_MODULE_SIZE {
        return Err(FomUrlError::ErrorReading(too_large()));
    }
    let mut content = Vec::new();
    file.take(MAX_MODULE_SIZE + 1)
        .read_to_end(&mut content)
        .map_err(|error| FomUrlError::ErrorReading(error.to_string()))?;
    if content.len() as u64 > MAX_MODULE_SIZE {
        return Err(FomUrlError::ErrorReading(too_large()));
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(url: &str) -> Result<String, String> {
        match target(url)? {
            Target::File(path) => Ok(path.to_string_lossy().into_owned()),
            other => panic!("{url}: {other:?}"),
        }
    }

    #[test]
    fn file_urls() {
        assert_eq!(file("file:///abs/Restaurant.xml").as_deref(), Ok("/abs/Restaurant.xml"));
        assert_eq!(file("file:/abs/Restaurant.xml").as_deref(), Ok("/abs/Restaurant.xml"));
        assert_eq!(file("FILE://localhost/abs/R.xml").as_deref(), Ok("/abs/R.xml"));
        assert_eq!(file("file:relative/R.xml").as_deref(), Ok("relative/R.xml"));
        assert_eq!(file("file:///with%20space/R%2Exml").as_deref(), Ok("/with space/R.xml"));
        assert!(file("file://server/share/R.xml").unwrap_err().contains("server"));
        assert!(file("file://").unwrap_err().contains("no path"));
        assert!(file("file:///bad%2").unwrap_err().contains("malformed escape"));
        assert!(file("file:///bad%zz").unwrap_err().contains("malformed escape"));
        assert!(file("file:///bad%ff").unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn http_urls_keep_everything_but_the_case_of_their_scheme() {
        let http = |url: &str, secure: bool, expected: &str| {
            assert_eq!(target(url), Ok(Target::Http { url: expected.to_owned(), secure }), "{url}");
        };
        http("http://example.org/R.xml", false, "http://example.org/R.xml");
        http("HTTPS://Example.org:8443/a%20b.xml?x=1", true, "https://Example.org:8443/a%20b.xml?x=1");
        http("Http://h/R.xml", false, "http://h/R.xml");
    }

    /// A designator without a scheme is not a URL; a scheme other than the three is not supported.
    #[test]
    fn paths_and_other_schemes_are_refused() {
        for path in [
            "fom/Restaurant.xml",
            "/abs/Restaurant.xml",
            "C:\\foms\\Restaurant.xml",
            "c:/foms/Restaurant.xml",
            "odd name: with colon.xml",
            "1http://example.org/R.xml",
            "./file:x.xml",
        ] {
            assert_eq!(target(path), Err(NOT_A_URL.to_owned()), "{path}");
        }
        for url in ["ftp://h/R.xml", "data:text/xml,x", "jar:file:///a.jar!/R.xml", "fil:///R.xml"] {
            let reason = target(url).unwrap_err();
            assert!(reason.contains("is not supported"), "{url}: {reason}");
        }
        assert_eq!(target(""), Err("the URL is empty".to_owned()));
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

    /// Refused: one reason for every URL, whether it names a file that exists, one that does not, or is
    /// not a URL at all; nothing is parsed or opened.
    #[test]
    fn the_refused_policy_has_one_reason_for_every_url() {
        let refused = FomUrlReader::new(FomUrlPolicy::refused());
        let manifest = env!("CARGO_MANIFEST_DIR");
        for url in [
            format!("{manifest}/Cargo.toml"),
            format!("file://{manifest}/Cargo.toml"),
            format!("file://{manifest}/no-such-file.xml"),
            "file:///dev/zero".to_owned(),
            "http://example.org/R.xml".to_owned(),
            "ftp://example.org/R.xml".to_owned(),
            "file:///bad%zz".to_owned(),
            String::new(),
        ] {
            assert_eq!(
                refused.read(&url),
                Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned())),
                "{url}"
            );
        }
        assert!(refused.policy().is_refused() && !refused.policy().is_unrestricted());
        assert_eq!(refused.policy().to_string(), "refused");
        assert!(FomUrlReader::default().policy().is_unrestricted());
        assert_eq!(FomUrlReader::default().timeout(), FomUrlReader::DEFAULT_TIMEOUT);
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
        let refusal = policy.file_to_open(Path::new("../Cargo.toml")).unwrap_err();
        assert_eq!(refusal, FomUrlPolicy::REFUSAL);
        assert_eq!(policy.file_to_open(Path::new("Cargo.toml")), Ok(canonical.join("Cargo.toml")));
    }

    #[test]
    fn root_certificates_must_be_certificates() {
        let reader = FomUrlReader::default();
        assert!(!reader.has_root_certificates());
        let none = reader.clone().with_root_certificates(b"no PEM here").unwrap_err();
        assert_eq!(none.kind(), std::io::ErrorKind::InvalidData);
        assert!(none.to_string().contains("no PEM certificate"), "{none}");
        let garbage = b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        let unusable = reader.with_root_certificates(garbage).unwrap_err();
        assert!(unusable.to_string().contains("certificate 1 cannot be used"), "{unusable}");
        assert_eq!(FomUrlReader::default().with_timeout(Duration::ZERO).timeout(), Duration::from_millis(1));
    }
}
