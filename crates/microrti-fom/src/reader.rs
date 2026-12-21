//! Reading the FOM modules and MIMs named by URL on the host of an RTI (feature `url-reader`).
//!
//! [`FomUrlReader`] reads `file:`, `http:` and `https:` URLs as far as its [`FomUrlPolicy`] allows, and
//! gives the content or a [`FomUrlError`] that the RTI raises as `CouldNotOpen...` or `ErrorReading...`
//! (4.5.5, 4.11.5). The standard leaves open which URLs an RTI reads (12.13.3.3 a) 1)): everything here is
//! a choice of this crate.

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, TlsProvider};

#[cfg(test)]
use crate::url::MAX_MODULE_SIZE;
use crate::url::{FomUrlContents, FomUrlError};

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
    /// policies. On Windows it is written without the prefix `\\?\` that resolving gives, unless the path
    /// needs it (`dunce::simplified`): `C:\foms`, as an operator writes it.
    pub fn directory_path(&self) -> Option<&Path> {
        match &self.0 {
            Access::Directory { canonical, .. } => Some(dunce::simplified(canonical)),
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

/// How [`FomUrlPolicy`] reads in a log: `unrestricted`, `refused` or `directory <path>`, the path as
/// [`FomUrlPolicy::directory_path`] gives it.
impl fmt::Display for FomUrlPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Access::Unrestricted => f.write_str("unrestricted"),
            Access::Refused => f.write_str("refused"),
            Access::Directory { canonical, .. } => {
                write!(f, "directory {}", dunce::simplified(canonical).display())
            }
        }
    }
}

/// The path a designator names inside `directory`, judged on its text alone: `None` for a path with a
/// `..` component, an absolute path that does not begin with the directory (as resolved, also as
/// [`FomUrlPolicy::directory_path`] shows it, or as given), and a relative path with a root or a drive. A
/// relative path is joined to the directory.
fn lexically_inside(path: &Path, canonical: &Path, given: Option<&Path>) -> Option<PathBuf> {
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    if path.is_absolute() {
        let inside = path.starts_with(canonical)
            || path.starts_with(dunce::simplified(canonical))
            || given.is_some_and(|given| path.starts_with(given));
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
///   decoded, never a network path (`//host/share`, `\\host\share`). Only a regular file is read: a
///   directory, a named pipe or a device is refused without being read (a named pipe is opened without
///   waiting for a writer);
/// * an `http:` or `https:` URL is downloaded directly: the proxy settings of the environment
///   (`http_proxy`, `HTTPS_PROXY`, `ALL_PROXY`...) are not followed. At most
///   [`FomUrlReader::MAX_REDIRECTS`] redirections are followed, never from `https:` to `http:`. An `https:`
///   server is verified against the trust store of the system, or against the certificates given to
///   [`FomUrlReader::with_root_certificates`]. Nothing is decompressed.
///
/// Limits, so that the federates of an RTI cannot exhaust it:
///
/// * a module read by URL is at most [`FomUrlReader::MAX_MODULE_SIZE`] bytes, 8 MiB: real FOM modules
///   weigh from a few KiB to a MiB or two (a module sent by content may weigh up to
///   [`MAX_MODULE_SIZE`](crate::MAX_MODULE_SIZE), 64 MiB, the default message size);
/// * one service invocation ([`FomUrlReader::start`]) reads at most [`FomUrlReader::MAX_URLS`] distinct
///   URLs (the others are not read: `CouldNotOpen`), at most [`FomUrlReader::MAX_CALL_SIZE`] bytes, 16
///   MiB, for all of them together (beyond: `ErrorReading`), within ONE time limit for all of them
///   ([`FomUrlReader::timeout`], [`FomUrlReader::DEFAULT_TIMEOUT`] by default, at most
///   [`FomUrlReader::MAX_TIMEOUT`]), the wait for a reader and the reading of files included;
/// * a reader and its clones (one RTI) read for at most [`FomUrlReader::MAX_READING_CALLS`] service
///   invocations at once, each on a thread of the reader that does nothing else; an invocation keeps its
///   reader until the contents it read are dropped, once the RTI has executed it, so that at most that
///   many invocations' contents wait in memory; the others wait in turn, without a thread, within their
///   own time limit. One federate can keep every reader busy and make the others wait until their time
///   limit: there is no limit per federate or per address.
///
/// Exceptions: whatever fails before there is content to read (a refused, malformed or unsupported URL, a
/// file that cannot be opened, a server that cannot be reached, answers with an error status or does not
/// answer in time, a limit of the invocation) is [`FomUrlError::CouldNotOpen`]; whatever fails while
/// reading (not a regular file, too large, a read or a download that breaks or does not end in time) is
/// [`FomUrlError::ErrorReading`]. The reasons are fixed texts and numbers: nothing of what was read, not
/// even a header of an answer or a name in a certificate, is quoted in them.
///
/// ```
/// use microrti_fom::{FomUrlError, FomUrlPolicy, FomUrlReader};
///
/// let reader = FomUrlReader::new(FomUrlPolicy::unrestricted());
/// let read = reader.read_all(["fom/Restaurant.xml"]);
/// let refused = read.get("fom/Restaurant.xml").unwrap();
/// assert!(matches!(refused, Err(FomUrlError::CouldNotOpen(reason)) if reason.contains("not a URL")));
/// let closed = FomUrlReader::new(FomUrlPolicy::refused());
/// assert_eq!(
///     closed.read_all(["https://example.org/fom.xml"]).get("https://example.org/fom.xml"),
///     Some(&Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned())))
/// );
/// ```
#[derive(Clone)]
pub struct FomUrlReader {
    config: Arc<Config>,
    /// The threads that read, shared by the clones of the reader.
    pool: Arc<Pool>,
}

/// What a reader does: its policy, its time limit and its HTTP client.
#[derive(Clone)]
struct Config {
    policy: FomUrlPolicy,
    timeout: Duration,
    /// The certificates `https:` servers are verified against instead of the trust store of the system.
    roots: Option<Arc<Vec<Certificate<'static>>>>,
    agent: ureq::Agent,
}

impl fmt::Debug for FomUrlReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FomUrlReader")
            .field("policy", &self.config.policy)
            .field("timeout", &self.config.timeout)
            .field("root_certificates", &self.config.roots.as_ref().map(|roots| roots.len()))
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
    /// How long the modules named by URL of one service invocation may take by default, from the wait for
    /// a reader to the end of the last download.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

    /// The longest time limit a reader accepts: one hour.
    pub const MAX_TIMEOUT: Duration = Duration::from_secs(3600);

    /// How many redirections are followed for one module.
    pub const MAX_REDIRECTS: u32 = 5;

    /// How many distinct URLs of one service invocation are read; the others are not.
    pub const MAX_URLS: usize = crate::MAX_URLS_PER_CALL;

    /// The largest module read by URL, in bytes: 8 MiB. A module sent by content may be larger, up to
    /// [`MAX_MODULE_SIZE`](crate::MAX_MODULE_SIZE).
    pub const MAX_MODULE_SIZE: u64 = 8 * 1024 * 1024;

    /// How many bytes are read for one service invocation, all its modules named by URL together: 16 MiB.
    /// With [`FomUrlReader::MAX_READING_CALLS`], what is read by URL holds at most 128 MiB of memory.
    pub const MAX_CALL_SIZE: u64 = 16 * 1024 * 1024;

    /// How many service invocations a reader and its clones read for at once.
    pub const MAX_READING_CALLS: usize = 8;

    /// A reader with this policy, [`FomUrlReader::DEFAULT_TIMEOUT`] and the trust store of the system.
    pub fn new(policy: FomUrlPolicy) -> FomUrlReader {
        let config =
            Config { policy, timeout: FomUrlReader::DEFAULT_TIMEOUT, roots: None, agent: agent(None) };
        FomUrlReader { config: Arc::new(config), pool: Arc::new(Pool::default()) }
    }

    /// The same reader with another policy; it shares the threads of this one.
    pub fn with_policy(self, policy: FomUrlPolicy) -> FomUrlReader {
        self.with_config(|config| config.policy = policy)
    }

    /// The same reader with another time limit for the modules named by URL of one service invocation,
    /// all of them together. A limit under a millisecond is taken as one millisecond, one beyond
    /// [`FomUrlReader::MAX_TIMEOUT`] as that.
    pub fn with_timeout(self, timeout: Duration) -> FomUrlReader {
        let timeout = timeout.clamp(Duration::from_millis(1), FomUrlReader::MAX_TIMEOUT);
        self.with_config(|config| config.timeout = timeout)
    }

    /// The same reader, verifying `https:` servers against the certificates of `pem` (one or more PEM
    /// `CERTIFICATE` blocks) instead of the trust store of the system: for a network with a certificate
    /// authority of its own, or a host without a trust store (a container image without certificates).
    /// An error when `pem` holds no certificate or one that cannot be used.
    pub fn with_root_certificates(self, pem: &[u8]) -> std::io::Result<FomUrlReader> {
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
        let roots = Arc::new(certificates);
        Ok(self.with_config(|config| {
            config.agent = agent(Some(&roots));
            config.roots = Some(roots);
        }))
    }

    fn with_config(self, change: impl FnOnce(&mut Config)) -> FomUrlReader {
        let mut config = Config::clone(&self.config);
        change(&mut config);
        FomUrlReader { config: Arc::new(config), pool: self.pool }
    }

    /// The policy of the reader.
    pub fn policy(&self) -> &FomUrlPolicy {
        &self.config.policy
    }

    /// The time limit for the modules named by URL of one service invocation.
    pub fn timeout(&self) -> Duration {
        self.config.timeout
    }

    /// True when `https:` servers are verified against certificates given to
    /// [`FomUrlReader::with_root_certificates`] instead of the trust store of the system.
    pub fn has_root_certificates(&self) -> bool {
        self.config.roots.is_some()
    }

    /// Starts reading the modules named by `urls` for one service invocation, each URL once, within the
    /// limits of the reader; the time limit runs from now. The reading happens on a thread of the reader,
    /// at once or when one is free: [`FomUrlRead`] waits for it, blocking ([`FomUrlRead::wait`]) or as a
    /// future, and dropping it abandons the reading. The contents it gives hold the reader until they are
    /// dropped ([`FomUrlContents`]).
    ///
    /// Only the first [`FomUrlReader::MAX_URLS`] distinct URLs and the one after them are kept, in their
    /// order: the others are not even looked at (the one after is answered as not read, which ranks first
    /// among the exceptions of the modules, 4.5.5, 4.11.5). The cost is linear in the URLs looked at.
    pub fn start(&self, urls: impl IntoIterator<Item = impl Into<String>>) -> FomUrlRead {
        let mut seen = std::collections::HashSet::new();
        let mut unique = Vec::new();
        for url in urls {
            if unique.len() > FomUrlReader::MAX_URLS {
                break;
            }
            let url = url.into();
            if seen.insert(url.clone()) {
                unique.push(url);
            }
        }
        let job = Arc::new(Job {
            config: Arc::clone(&self.config),
            urls: unique,
            deadline: Instant::now() + self.config.timeout,
            slot: Mutex::new(Slot::Waiting(None)),
            done: Condvar::new(),
        });
        self.pool.submit(Arc::clone(&job));
        FomUrlRead { job }
    }

    /// Reads the modules named by `urls` for one service invocation and waits for them:
    /// [`FomUrlReader::start`], then [`FomUrlRead::wait`].
    pub fn read_all(&self, urls: impl IntoIterator<Item = impl Into<String>>) -> FomUrlContents {
        self.start(urls).wait()
    }

    /// How many service invocations hold a reader of this reader and its clones now: being read, or read
    /// and not yet executed (their contents are not dropped). At most
    /// [`FomUrlReader::MAX_READING_CALLS`].
    pub fn reading_calls(&self) -> usize {
        lock(&self.pool.state).readers
    }
}

/// How long a waiter waits beyond the time limit for a reader that is stuck where nothing can interrupt it
/// (a file system that does not answer), before it gives up.
const GRACE: Duration = Duration::from_secs(1);

/// Under this much time left, a module is not even begun.
const MIN_TIME: Duration = Duration::from_millis(10);

/// The modules named by URL of one service invocation, being read: see [`FomUrlReader::start`]. Dropped
/// before the end, the reading is abandoned: the modules not begun are not read, and nothing is kept.
pub struct FomUrlRead {
    job: Arc<Job>,
}

impl fmt::Debug for FomUrlRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FomUrlRead").field("urls", &self.job.urls).finish_non_exhaustive()
    }
}

impl FomUrlRead {
    /// When the time limit of the invocation ends.
    pub fn deadline(&self) -> Instant {
        self.job.deadline
    }

    /// The URLs being read, each once, in their order.
    pub fn urls(&self) -> &[String] {
        &self.job.urls
    }

    /// Waits for the reading, at most a second beyond the time limit (a reader stuck where nothing can
    /// interrupt it is then given up, [`FomUrlRead::give_up`]).
    pub fn wait(self) -> FomUrlContents {
        let limit = self.job.deadline + GRACE;
        let mut slot = lock(&self.job.slot);
        loop {
            if matches!(*slot, Slot::Done(_))
                && let Slot::Done(contents) = std::mem::replace(&mut *slot, Slot::Taken)
            {
                return contents;
            }
            let now = Instant::now();
            if now >= limit {
                drop(slot);
                return self.give_up();
            }
            slot = self.job.done.wait_timeout(slot, limit - now).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Abandons the reading: every URL is answered as a module that could not be opened within the time
    /// limit.
    pub fn give_up(self) -> FomUrlContents {
        let reason = format!(
            "the modules named by URL were not read within the time limit of the call ({:?})",
            self.job.config.timeout
        );
        self.job
            .urls
            .iter()
            .map(|url| (url.as_str(), Err(FomUrlError::CouldNotOpen(reason.clone()))))
            .collect()
    }
}

impl Future for FomUrlRead {
    type Output = FomUrlContents;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<FomUrlContents> {
        let mut slot = lock(&self.job.slot);
        match std::mem::replace(&mut *slot, Slot::Taken) {
            Slot::Done(contents) => Poll::Ready(contents),
            Slot::Waiting(_) => {
                *slot = Slot::Waiting(Some(context.waker().clone()));
                Poll::Pending
            }
            // Polled again after the end: nothing more to give.
            Slot::Taken | Slot::Abandoned => Poll::Ready(FomUrlContents::new()),
        }
    }
}

impl Drop for FomUrlRead {
    fn drop(&mut self) {
        let mut slot = lock(&self.job.slot);
        if matches!(*slot, Slot::Waiting(_)) {
            *slot = Slot::Abandoned;
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One service invocation to read for.
struct Job {
    config: Arc<Config>,
    urls: Vec<String>,
    deadline: Instant,
    slot: Mutex<Slot>,
    done: Condvar,
}

enum Slot {
    /// Not read yet; the waker of the future that waits, if any.
    Waiting(Option<Waker>),
    Done(FomUrlContents),
    /// The result was taken.
    Taken,
    /// Nobody waits any more.
    Abandoned,
}

impl Job {
    fn is_abandoned(&self) -> bool {
        matches!(*lock(&self.slot), Slot::Abandoned)
    }

    /// Reads, with `reader` held by the contents until they are dropped.
    fn run(&self, reader: Reader) {
        if self.is_abandoned() {
            return;
        }
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.config.read_call(&self.urls, self.deadline, &|| self.is_abandoned())
        }));
        let mut contents = read.unwrap_or_else(|_| self.unread("the reader of the RTI failed"));
        contents.hold(Arc::new(reader));
        self.complete(contents);
    }

    /// Every URL answered with the same reason, without reading.
    fn unread(&self, reason: &str) -> FomUrlContents {
        self.urls
            .iter()
            .map(|url| (url.as_str(), Err(FomUrlError::CouldNotOpen(reason.to_owned()))))
            .collect()
    }

    fn complete(&self, contents: FomUrlContents) {
        let mut slot = lock(&self.slot);
        if !matches!(*slot, Slot::Waiting(_)) {
            // Abandoned meanwhile: what was read is dropped, and its reader released, out of the lock.
            drop(slot);
            drop(contents);
            return;
        }
        if let Slot::Waiting(waker) = std::mem::replace(&mut *slot, Slot::Done(contents)) {
            drop(slot);
            self.done.notify_all();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

/// One of the [`FomUrlReader::MAX_READING_CALLS`] readers of a pool, held from the start of the reading of
/// an invocation to the drop of what it read: once the RTI has executed the invocation. Released, it
/// goes to the next invocation that waits.
struct Reader(Arc<Pool>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The readers of a [`FomUrlReader`] and its clones: at most [`FomUrlReader::MAX_READING_CALLS`]
/// invocations hold one ([`Reader`]), each read on a thread of its own; the invocations beyond wait in a
/// queue, without a thread. A reader is released when what it read is dropped, after the execution of
/// the invocation: what was read and not yet executed stays within the limits.
#[derive(Default)]
struct Pool {
    state: Mutex<PoolState>,
}

#[derive(Default)]
struct PoolState {
    /// Readers held.
    readers: usize,
    waiting: VecDeque<Arc<Job>>,
}

impl Pool {
    fn submit(self: &Arc<Pool>, job: Arc<Job>) {
        {
            let mut state = lock(&self.state);
            if state.readers >= FomUrlReader::MAX_READING_CALLS {
                state.waiting.push_back(job);
                return;
            }
            state.readers += 1;
        }
        if !self.begin(job) {
            self.release();
        }
    }

    /// Reads `job` on a thread of its own, for a reader already counted. False when no thread can be
    /// started: the job is then answered without reading, and the reader is still counted.
    fn begin(self: &Arc<Pool>, job: Arc<Job>) -> bool {
        let pool = Arc::clone(self);
        let reading = Arc::clone(&job);
        let spawned = std::thread::Builder::new()
            .name("microrti-fom-url".to_owned())
            .spawn(move || reading.run(Reader(pool)));
        if spawned.is_err() {
            job.complete(job.unread("the RTI cannot start a reader"));
        }
        spawned.is_ok()
    }

    /// A reader is free: it goes to the next invocation that still waits, or is given back.
    fn release(self: &Arc<Pool>) {
        loop {
            let next = {
                let mut state = lock(&self.state);
                loop {
                    match state.waiting.pop_front() {
                        Some(job) if job.is_abandoned() => {}
                        Some(job) => break Some(job),
                        None => {
                            state.readers -= 1;
                            break None;
                        }
                    }
                }
            };
            match next {
                Some(job) => {
                    if self.begin(job) {
                        return;
                    }
                }
                None => return,
            }
        }
    }
}

impl Config {
    /// Reads the URLs of one service invocation, in their order, within its limits.
    fn read_call(&self, urls: &[String], deadline: Instant, abandoned: &dyn Fn() -> bool) -> FomUrlContents {
        let mut contents = FomUrlContents::new();
        let mut left = FomUrlReader::MAX_CALL_SIZE;
        for (index, url) in urls.iter().enumerate() {
            let time = deadline.saturating_duration_since(Instant::now());
            let read = if index >= FomUrlReader::MAX_URLS {
                Err(FomUrlError::CouldNotOpen(format!(
                    "more than {} modules named by URL in one call: this one is not read",
                    FomUrlReader::MAX_URLS
                )))
            } else if abandoned() {
                Err(FomUrlError::CouldNotOpen("not read: the call was abandoned".to_owned()))
            } else if time < MIN_TIME {
                Err(FomUrlError::CouldNotOpen(format!(
                    "not read: the time limit of the call ({:?}) ran out first",
                    self.timeout
                )))
            } else if left == 0 {
                Err(FomUrlError::ErrorReading(size_exceeded(left)))
            } else {
                self.read_one(url, deadline, time, left.min(FomUrlReader::MAX_MODULE_SIZE))
            };
            if let Ok(content) = &read {
                left = left.saturating_sub(content.len() as u64);
            }
            contents.insert(url.clone(), read);
        }
        contents
    }

    /// Reads one module within `time` (until `deadline`) and `limit` bytes.
    fn read_one(
        &self,
        url: &str,
        deadline: Instant,
        time: Duration,
        limit: u64,
    ) -> Result<Vec<u8>, FomUrlError> {
        if self.policy.is_refused() {
            return Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned()));
        }
        match target(url).map_err(FomUrlError::CouldNotOpen)? {
            Target::File(path) => {
                let path = self.policy.file_to_open(&path).map_err(FomUrlError::CouldNotOpen)?;
                let confined = self.policy.directory_path().is_some();
                read_file(&path, confined, limit, deadline, self.timeout)
            }
            Target::Http { url, secure } => {
                if self.policy.directory_path().is_some() {
                    return Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned()));
                }
                self.download(&url, secure, time, limit)
            }
        }
    }

    fn download(&self, url: &str, secure: bool, time: Duration, limit: u64) -> Result<Vec<u8>, FomUrlError> {
        // From an `https:` URL, no redirection to `http:`.
        let request = self.agent.get(url).config().https_only(secure).timeout_global(Some(time)).build();
        let mut response = request
            .call()
            .map_err(|error| FomUrlError::CouldNotOpen(opening_failure(&error, self.timeout)))?;
        if response.body().content_length().is_some_and(|length| length > limit) {
            return Err(FomUrlError::ErrorReading(size_exceeded(limit)));
        }
        response.body_mut().with_config().limit(limit).read_to_vec().map_err(|error| {
            FomUrlError::ErrorReading(match error {
                ureq::Error::BodyExceedsLimit(_) => size_exceeded(limit),
                ureq::Error::Timeout(_) => {
                    format!("the download did not end within the time limit of the call ({:?})", self.timeout)
                }
                ureq::Error::Io(error) => format!("the download failed: {}", error.kind()),
                _ => "the download failed".to_owned(),
            })
        })
    }
}

/// Why a request got no answer to read, in fixed words: never the text of the error, which may quote
/// what the server sent (a header, a name in its certificate).
fn opening_failure(error: &ureq::Error, timeout: Duration) -> String {
    use ureq::Error as E;
    match error {
        E::StatusCode(status) => format!("the server answered with the HTTP status {status}"),
        E::Timeout(_) => format!("no answer within the time limit of the call ({timeout:?})"),
        E::TooManyRedirects => format!("more than {} redirections", FomUrlReader::MAX_REDIRECTS),
        E::RequireHttpsOnly(_) => "a redirection leads from https to http".to_owned(),
        E::HostNotFound => "the host of the URL is not found".to_owned(),
        // The TLS layer reports its errors through the I/O of the connection.
        E::Io(error) => match error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
            Some(tls) => tls_failure(tls),
            None => format!("the connection failed: {}", error.kind()),
        },
        E::ConnectionFailed => "the connection failed".to_owned(),
        E::Rustls(tls) => tls_failure(tls),
        E::Tls(_) | E::Pem(_) | E::TlsRequired => "the TLS connection with the server failed".to_owned(),
        E::BadUri(_) | E::Http(_) => "the URL, or the location of a redirection, is malformed".to_owned(),
        E::LargeResponseHeader(..) => "the head of the answer of the server is too large".to_owned(),
        E::RedirectFailed => "a redirection cannot be followed".to_owned(),
        _ => "the answer of the server cannot be used".to_owned(),
    }
}

/// Why a TLS connection failed, in fixed words: a certificate error would quote the names the server
/// presented.
fn tls_failure(error: &rustls::Error) -> String {
    match error {
        rustls::Error::InvalidCertificate(_) => {
            "the certificate of the server is not trusted, or not valid for its name".to_owned()
        }
        _ => "the TLS connection with the server failed".to_owned(),
    }
}

/// The *ring* provider of rustls, whose constructor rustls 0.23.48 deprecates (*ring* has no post-quantum
/// key exchange), with the key exchange groups X25519, P-256 and P-384 in that order: the reader sends a
/// key share for X25519 and lists the other two. That is the order of *ring* up to rustls 0.23.47; from
/// 0.23.48 *ring* puts P-384 first, hence the groups set here, so that the TLS of the reader does not depend
/// on the rustls that is built.
#[allow(deprecated)]
fn ring_provider() -> rustls::crypto::CryptoProvider {
    use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
    rustls::crypto::CryptoProvider {
        kx_groups: vec![X25519, SECP256R1, SECP384R1],
        ..rustls::crypto::ring::default_provider()
    }
}

/// The HTTP client of a reader: no proxy, no pooled connection, a bounded number of redirections, rustls
/// with `ring` and the given roots or the system's. The time limit is given to each request.
fn agent(roots: Option<&Arc<Vec<Certificate<'static>>>>) -> ureq::Agent {
    let roots = match roots {
        Some(roots) => RootCerts::Specific(Arc::clone(roots)),
        None => RootCerts::PlatformVerifier,
    };
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(Arc::new(ring_provider()))
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        // The proxy settings of the environment are not followed.
        .proxy(None)
        .max_redirects(FomUrlReader::MAX_REDIRECTS)
        .max_redirects_will_error(true)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .user_agent(concat!("microrti/", env!("CARGO_PKG_VERSION")))
        .build();
    ureq::Agent::new_with_config(config)
}

/// The reason for content beyond `limit` bytes: the limit of one module, or of the invocation.
fn size_exceeded(limit: u64) -> String {
    if limit >= FomUrlReader::MAX_MODULE_SIZE {
        format!("the module is larger than {} bytes", FomUrlReader::MAX_MODULE_SIZE)
    } else {
        format!(
            "the modules named by URL in one call are larger than {} bytes together",
            FomUrlReader::MAX_CALL_SIZE
        )
    }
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
    // A network path (`file:////host/share`, `file:\\host\share`, `\\?\UNC\...`) would have the host
    // of the RTI reach another one, with its credentials on Windows.
    let separator = |byte: u8| byte == b'/' || byte == b'\\';
    if decoded.len() >= 2 && decoded.bytes().take(2).all(separator) {
        return Err("the file URL names a network path, which the RTI does not read".to_owned());
    }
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

/// Opens a file to read without waiting: a named pipe without a writer opens at once (`O_NONBLOCK`) instead
/// of holding the thread until one comes. On a regular file the flag changes nothing.
fn open_without_waiting(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

/// Reads a regular file of at most `limit` bytes before `deadline`. `confined`: the file was found through
/// a directory policy, and everything that fails before a regular file of the directory is open is the
/// refusal of the policy, so that an absolute path to the directory, a subdirectory or a file the RTI
/// cannot open does not confirm a guessed path.
///
/// Only a regular file is read (*inferred*: 4.5.5 and 4.11.5 name the exceptions, not what a designator
/// may name). A named pipe or a device is refused: opening a pipe would wait for a writer (it is opened
/// without waiting, in case the file was replaced by one after it was examined) and reading a device need
/// not end. A file system that does not answer at all is beyond what a thread can interrupt: the waiter of
/// the invocation gives the reading up at its time limit.
fn read_file(
    path: &Path,
    confined: bool,
    limit: u64,
    deadline: Instant,
    timeout: Duration,
) -> Result<Vec<u8>, FomUrlError> {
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
    let mut file = open_without_waiting(path).map_err(cannot_open)?;
    // The path may have changed since it was examined: what was opened is examined again.
    let opened = match file.metadata() {
        Ok(metadata) if metadata.is_file() => metadata,
        _ => return Err(not_regular()),
    };
    // Said without reading it, when the file says so; the reading below holds in any case.
    if opened.len() > limit {
        return Err(FomUrlError::ErrorReading(size_exceeded(limit)));
    }
    let mut content = Vec::new();
    let mut chunk = vec![0_u8; 1024 * 1024];
    loop {
        if Instant::now() >= deadline {
            return Err(FomUrlError::ErrorReading(format!(
                "the reading did not end within the time limit of the call ({timeout:?})"
            )));
        }
        let read = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(FomUrlError::ErrorReading(error.to_string())),
        };
        if content.len() as u64 + read as u64 > limit {
            return Err(FomUrlError::ErrorReading(size_exceeded(limit)));
        }
        content.extend_from_slice(&chunk[..read]);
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
                refused.read_all([url.clone()]).get(&url),
                Some(&Err(FomUrlError::CouldNotOpen(FomUrlPolicy::REFUSAL.to_owned()))),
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
        assert_eq!(policy.directory_path(), Some(dunce::simplified(&canonical)));
        assert_eq!(policy.to_string(), format!("directory {}", dunce::simplified(&canonical).display()));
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

    /// Resolving a path on Windows gives `\\?\C:\...`: the directory is shown as it is written, and stays the
    /// one the policy reads from. The policy is given the directory in another letter case, which Windows
    /// ignores: an absolute path written from the directory as it is shown is then neither the directory as
    /// resolved nor as given, and is read all the same.
    #[cfg(windows)]
    #[test]
    fn a_directory_policy_shows_its_directory_without_the_verbatim_prefix() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let resolved = std::fs::canonicalize(manifest).unwrap();
        assert!(resolved.as_os_str().to_string_lossy().starts_with(r"\\?\"), "{}", resolved.display());
        let as_written = dunce::simplified(&resolved).to_string_lossy().into_owned();
        let upper = manifest.to_ascii_uppercase();
        let spelling = if upper != as_written { upper } else { manifest.to_ascii_lowercase() };
        assert_ne!(spelling, as_written, "no other spelling of {as_written}");
        let policy = FomUrlPolicy::directory(&spelling).unwrap();
        let shown = policy.directory_path().unwrap();
        assert!(!shown.as_os_str().to_string_lossy().starts_with(r"\\?\"), "{}", shown.display());
        assert_eq!(std::fs::canonicalize(shown).unwrap(), resolved);
        let text = policy.to_string();
        assert!(text.starts_with("directory ") && !text.contains(r"\\?\"), "{text}");
        // A file named by the directory as it is shown is still read.
        let named = shown.join("Cargo.toml");
        assert_eq!(policy.file_to_open(&named), Ok(resolved.join("Cargo.toml")));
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
        // Never beyond an hour: a larger limit would overflow the clock of the HTTP client.
        assert_eq!(FomUrlReader::default().with_timeout(Duration::MAX).timeout(), FomUrlReader::MAX_TIMEOUT);
    }

    /// A network path is not read, whatever its spelling, also where the host is empty.
    #[test]
    fn network_paths_are_refused() {
        for url in [
            "file:////server/share/R.xml",
            "file://///server/share/R.xml",
            "file:\\\\server\\share\\R.xml",
            "file:%5C%5Cserver%5Cshare%5CR.xml",
            "file:/%2Fserver/share/R.xml",
            "file:\\\\?\\UNC\\server\\share\\R.xml",
            "file://localhost//server/share/R.xml",
        ] {
            assert_eq!(
                file(url),
                Err("the file URL names a network path, which the RTI does not read".to_owned()),
                "{url}"
            );
        }
        assert!(file("file://server/share/R.xml").unwrap_err().contains("names the host 'server'"));
        assert_eq!(file("file:///srv/R.xml").as_deref(), Ok("/srv/R.xml"));
    }

    /// A directory of its own in the temporary directory of the system, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let path =
                std::env::temp_dir().join(format!("microrti-fom-reader-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Scratch(path)
        }

        fn file(&self, name: &str, size: u64) -> String {
            let path = self.0.join(name);
            std::fs::File::create(&path).unwrap().set_len(size).unwrap();
            // `file:///tmp/...` on Unix, `file:///C:/Users/...` on Windows (RFC 8089, Appendix E.2).
            let text = path.display().to_string().replace('\\', "/");
            if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One invocation reads at most `MAX_URLS` distinct URLs, `MAX_MODULE_SIZE` bytes for each and
    /// `MAX_CALL_SIZE` bytes in all: memory stays bounded whatever the federate names. Here 70 spellings of
    /// the same file of 6 MiB: two are read, the others no more.
    #[cfg(unix)]
    #[test]
    fn one_call_reads_a_bounded_number_of_urls_and_bytes() {
        const MIB: u64 = 1024 * 1024;
        let scratch = Scratch::new("limits");
        let big = scratch.file("big.bin", 6 * MIB);
        let spellings: Vec<String> =
            (0..70).map(|n| big.replacen("big.bin", &format!("{}big.bin", "./".repeat(n)), 1)).collect();
        let read = FomUrlReader::default().read_all(spellings.clone());
        assert_eq!(read.len(), FomUrlReader::MAX_URLS + 1, "the first 64 spellings and the one after");
        let outcome = |url: &str| read.get(url).unwrap().clone();
        for url in &spellings[..2] {
            assert_eq!(outcome(url).map(|content| content.len() as u64), Ok(6 * MIB));
        }
        let together = format!(
            "the modules named by URL in one call are larger than {} bytes together",
            FomUrlReader::MAX_CALL_SIZE
        );
        for url in &spellings[2..FomUrlReader::MAX_URLS] {
            assert_eq!(outcome(url), Err(FomUrlError::ErrorReading(together.clone())), "{url}");
        }
        let too_many = format!(
            "more than {} modules named by URL in one call: this one is not read",
            FomUrlReader::MAX_URLS
        );
        assert_eq!(outcome(&spellings[FomUrlReader::MAX_URLS]), Err(FomUrlError::CouldNotOpen(too_many)));
        for url in &spellings[FomUrlReader::MAX_URLS + 1..] {
            assert_eq!(read.get(url), None, "{url} is not even looked at");
        }
        let bytes: usize = read.iter().filter_map(|(_, read)| read.as_ref().ok()).map(Vec::len).sum();
        assert!(bytes as u64 <= FomUrlReader::MAX_CALL_SIZE, "{bytes}");
        // One module of 8 MiB is read, one byte more is not: a module sent by content may weigh more.
        let largest = scratch.file("largest.bin", FomUrlReader::MAX_MODULE_SIZE);
        let beyond = scratch.file("beyond.bin", FomUrlReader::MAX_MODULE_SIZE + 1);
        let read = FomUrlReader::default().read_all([largest.clone()]);
        assert!(read.get(&largest).unwrap().is_ok());
        let read = FomUrlReader::default().read_all([beyond.clone()]);
        let reason = format!("the module is larger than {} bytes", FomUrlReader::MAX_MODULE_SIZE);
        assert_eq!(read.get(&beyond), Some(&Err(FomUrlError::ErrorReading(reason))));
        const { assert!(FomUrlReader::MAX_MODULE_SIZE < MAX_MODULE_SIZE) };
        // Two files that fit alone and not together.
        let first = scratch.file("first.bin", 7 * MIB);
        let second = scratch.file("second.bin", 7 * MIB);
        let third = scratch.file("third.bin", 3 * MIB);
        let read = FomUrlReader::default().read_all([first.clone(), second.clone(), third.clone()]);
        assert!(read.get(&first).unwrap().is_ok() && read.get(&second).unwrap().is_ok());
        assert_eq!(read.get(&third), Some(&Err(FomUrlError::ErrorReading(together))));
    }

    /// The time limit is one for the whole invocation, the wait for a reader included: an invocation
    /// that waited longer than its limit reads nothing.
    #[test]
    fn the_time_limit_is_one_for_the_invocation() {
        let scratch = Scratch::new("deadline");
        let small = scratch.file("small.xml", 10);
        let reader = FomUrlReader::default().with_timeout(Duration::from_millis(20));
        let pending = reader.start([small.clone()]);
        assert!(pending.deadline() <= Instant::now() + Duration::from_millis(20));
        assert_eq!(pending.urls(), std::slice::from_ref(&small));
        let read = pending.wait();
        // Read at once, or found past its limit by a busy machine: never anything else.
        match read.get(&small).unwrap() {
            Ok(content) => assert_eq!(content.len(), 10),
            Err(FomUrlError::CouldNotOpen(reason)) => assert!(reason.contains("ran out"), "{reason}"),
            Err(other) => panic!("{other:?}"),
        }
        // Given up: every URL could not be opened within the limit.
        let given_up = reader.start([small.clone(), "http://127.0.0.1:9/R.xml".to_owned()]).give_up();
        for (_, read) in given_up.iter() {
            let reason = "the modules named by URL were not read within the time limit of the call (20ms)";
            assert_eq!(read, &Err(FomUrlError::CouldNotOpen(reason.to_owned())));
        }
    }

    /// A named pipe that replaced a file after it was examined does not hold the reader: it opens at once,
    /// and is then refused as not a regular file.
    #[cfg(unix)]
    #[test]
    fn a_named_pipe_opens_without_waiting_for_a_writer() {
        let scratch = Scratch::new("fifo");
        let pipe = scratch.0.join("pipe.xml");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status().expect("run mkfifo");
        assert!(made.success());
        let (done, opened) = std::sync::mpsc::channel();
        let path = pipe.clone();
        std::thread::spawn(move || {
            let _ = done.send(open_without_waiting(&path).map(|file| file.metadata().map(|m| m.is_file())));
        });
        let Ok(result) = opened.recv_timeout(Duration::from_secs(10)) else {
            // Free the thread that waits in the pipe before failing.
            let _ = std::fs::OpenOptions::new().write(true).open(&pipe);
            panic!("the opening waits for a writer");
        };
        assert!(matches!(result, Ok(Ok(false))), "{result:?}");
    }

    /// A reader stays held until the contents it read are dropped, after the execution of the call: a
    /// ninth invocation waits for it, without a thread.
    #[cfg(unix)]
    #[test]
    fn a_reader_is_held_until_its_contents_are_dropped() {
        let scratch = Scratch::new("held");
        let reader = FomUrlReader::default();
        let urls: Vec<String> =
            (0..=FomUrlReader::MAX_READING_CALLS).map(|n| scratch.file(&format!("m{n}.xml"), 10)).collect();
        let mut pending: Vec<FomUrlRead> = urls.iter().map(|url| reader.start([url.clone()])).collect();
        let mut ninth = pending.pop().expect("the ninth");
        let held: Vec<FomUrlContents> = pending.into_iter().map(FomUrlRead::wait).collect();
        assert!(held.iter().all(FomUrlContents::holds_a_reader));
        assert_eq!(reader.reading_calls(), FomUrlReader::MAX_READING_CALLS);
        let mut context = Context::from_waker(Waker::noop());
        assert!(Pin::new(&mut ninth).poll(&mut context).is_pending(), "read while eight readers are held");
        // One call executed: its contents are dropped, the ninth is read.
        let mut held = held;
        drop(held.pop());
        let read = ninth.wait();
        assert_eq!(read.get(&urls[FomUrlReader::MAX_READING_CALLS]).unwrap().as_ref().map(Vec::len), Ok(10));
        drop(held);
        drop(read);
        assert_eq!(reader.reading_calls(), 0, "every reader given back");
    }

    /// Only the first `MAX_URLS` distinct URLs and the one after are looked at, whatever their number.
    #[test]
    fn an_invocation_keeps_the_first_urls_only() {
        let reader = FomUrlReader::new(FomUrlPolicy::refused());
        let urls = (0..200_000).map(|n| format!("http://127.0.0.1:1/u{}", n % 150_000));
        let read = reader.start(urls);
        let kept: Vec<String> =
            (0..=FomUrlReader::MAX_URLS).map(|n| format!("http://127.0.0.1:1/u{n}")).collect();
        assert_eq!(read.urls(), kept.as_slice());
        let contents = read.wait();
        assert_eq!(contents.len(), FomUrlReader::MAX_URLS + 1);
        let last = contents.get(&kept[FomUrlReader::MAX_URLS]).unwrap();
        assert!(matches!(last, Err(FomUrlError::CouldNotOpen(reason)) if reason.contains("more than 64")));
    }

    /// Reading a file counts in the time limit of the invocation.
    #[cfg(unix)]
    #[test]
    fn reading_a_file_ends_at_the_time_limit() {
        let scratch = Scratch::new("file-deadline");
        let url = scratch.file("module.xml", 10);
        let path = PathBuf::from(url.trim_start_matches("file://"));
        let late = read_file(&path, false, MAX_MODULE_SIZE, Instant::now(), Duration::from_millis(5));
        let reason = "the reading did not end within the time limit of the call (5ms)";
        assert_eq!(late, Err(FomUrlError::ErrorReading(reason.to_owned())));
        let deadline = Instant::now() + Duration::from_secs(60);
        let read = read_file(&path, false, MAX_MODULE_SIZE, deadline, Duration::from_secs(60));
        assert_eq!(read.map(|content| content.len()), Ok(10));
    }

    /// The reasons of a failed request are fixed words: never the text of the error.
    #[test]
    fn the_reasons_of_a_failed_request_quote_nothing() {
        let timeout = Duration::from_secs(1);
        let quoted = "http://exa mple.invalid/?token=SECRET";
        for error in [
            ureq::Error::BadUri(quoted.to_owned()),
            ureq::Error::Tls("SECRET"),
            ureq::Error::ConnectProxyFailed(quoted.to_owned()),
            ureq::Error::RequireHttpsOnly(quoted.to_owned()),
            ureq::Error::Other(Box::new(std::io::Error::other("SECRET"))),
            ureq::Error::Io(std::io::Error::other("SECRET")),
            ureq::Error::Rustls(rustls::Error::General("SECRET".to_owned())),
            ureq::Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                rustls::Error::General("SECRET".to_owned()),
            )),
        ] {
            let reason = opening_failure(&error, timeout);
            assert!(!reason.contains("SECRET") && !reason.contains("exa mple"), "{error:?}: {reason}");
        }
        assert_eq!(
            opening_failure(&ureq::Error::StatusCode(404), timeout),
            "the server answered with the HTTP status 404"
        );
        let name = rustls::Error::InvalidCertificate(rustls::CertificateError::NotValidForName);
        let wrapped = ureq::Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, name));
        assert_eq!(
            opening_failure(&wrapped, timeout),
            "the certificate of the server is not trusted, or not valid for its name"
        );
    }
}
