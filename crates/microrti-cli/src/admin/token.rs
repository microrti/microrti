//! The bearer token of the administration API: the one its user gives, or the one that a server on this
//! host generated and left in a file of its user ([`token_file`]).
//!
//! The token of a local server must not leave this host. It is looked for only when the URL of the API
//! names a loopback address, in the file of that address and port, and the client that holds it opens
//! connections to that address and port only: see [`Token::address`].

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use microrti_admin_proto::token_file;
use ureq::http::Uri;
use ureq::http::uri::Scheme;

/// The token a client sends, and where it comes from.
#[derive(Clone, PartialEq, Eq)]
pub enum Token {
    /// A token given by the user, with what gave it (an option, an environment variable).
    Given {
        /// The token.
        secret: String,
        /// What gave it, as the user knows it.
        source: String,
    },
    /// The token of a server on this host, for that server only.
    Local {
        /// The token.
        secret: String,
        /// The file the server left it in.
        file: PathBuf,
        /// The address of the server: the only one that may be sent the token.
        address: SocketAddr,
    },
    /// No token, and why none was found (empty when none was looked for).
    None(String),
}

/// The secret is never shown.
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::Given { source, .. } => f.debug_struct("Given").field("source", source).finish(),
            Token::Local { file, address, .. } => {
                f.debug_struct("Local").field("file", file).field("address", address).finish()
            }
            Token::None(reason) => f.debug_tuple("None").field(reason).finish(),
        }
    }
}

impl Token {
    /// The token that the server of the API at `url` left on this host for its user, when `url` names a
    /// loopback address or `localhost` (then `127.0.0.1` first, `::1` next). A file that is missing or
    /// unusable is no failure: the server may have a token of its own choice.
    pub fn local(url: &str) -> Token {
        Token::local_in(token_file::directory().as_deref(), url)
    }

    fn local_in(directory: Option<&Path>, url: &str) -> Token {
        let addresses = loopback_addresses(url);
        if addresses.is_empty() {
            return Token::None(
                "the token that a server generates is found only on its own host, with a loopback address in \
                 --rti"
                    .into(),
            );
        }
        let Some(directory) = directory else {
            return Token::None(format!(
                "this user has no home directory where a server could leave one, and {} is not set",
                token_file::DIRECTORY_VARIABLE
            ));
        };
        let mut looked = Vec::new();
        for address in addresses {
            let name = token_file::file_name(address);
            let file = directory.join(&name);
            match read(directory, &name) {
                Ok(secret) => return Token::Local { secret, file, address },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    looked.push(file.display().to_string());
                }
                Err(error) => looked.push(format!("{} ({error})", file.display())),
            }
        }
        Token::None(format!(
            "no server has left one for this user in {}, so that server has a token in its settings or is run \
             by another user",
            looked.join(" or ")
        ))
    }

    /// The token itself.
    pub fn secret(&self) -> Option<&str> {
        match self {
            Token::Given { secret, .. } | Token::Local { secret, .. } => Some(secret),
            Token::None(_) => None,
        }
    }

    /// The only address the token may be sent to; `None` for a token given by the user, who answers for
    /// the URL it goes to.
    pub fn address(&self) -> Option<SocketAddr> {
        match self {
            Token::Local { address, .. } => Some(*address),
            Token::Given { .. } | Token::None(_) => None,
        }
    }

    /// What to do when the API wants a token, or another one: how to give it, and where this one was found
    /// or looked for.
    pub fn hint(&self) -> String {
        let give = "give a token with --token-file FILE or the environment variable MICRORTI_TOKEN";
        match self {
            Token::Given { source, .. } => {
                format!("{give}: the server does not accept the one that comes from {source}")
            }
            Token::Local { file, address, .. } => format!(
                "{give}: the server does not accept the one left in {} by a server on {address}",
                file.display()
            ),
            Token::None(reason) if reason.is_empty() => give.into(),
            Token::None(reason) => format!("{give}: {reason}"),
        }
    }
}

/// The loopback addresses that `url` names, the preferred one first; none when it names anything else.
fn loopback_addresses(url: &str) -> Vec<SocketAddr> {
    let Ok(uri) = url.parse::<Uri>() else { return Vec::new() };
    let Some(authority) = uri.authority() else { return Vec::new() };
    if authority.as_str().contains('@') {
        // A user name before the host has no use here but to pass for a host.
        return Vec::new();
    }
    let default_port = match uri.scheme() {
        Some(scheme) if *scheme == Scheme::HTTP => 80,
        Some(scheme) if *scheme == Scheme::HTTPS => 443,
        _ => return Vec::new(),
    };
    let port = authority.port_u16().unwrap_or(default_port);
    loopback_ips(&uri).into_iter().map(|ip| SocketAddr::new(ip, port)).collect()
}

/// Whether the host of `url` is this one: a loopback address or `localhost`.
pub(super) fn is_loopback(url: &str) -> bool {
    url.parse().is_ok_and(|uri| !loopback_ips(&uri).is_empty())
}

/// The loopback addresses that the host of `uri` stands for. The URL was read by the parser of the HTTP
/// client, so that both see the same host, and only whole IP addresses and the name `localhost` count: a
/// host that looks like one of them is another host.
fn loopback_ips(uri: &Uri) -> Vec<IpAddr> {
    let host = uri.host().unwrap_or_default();
    if host.eq_ignore_ascii_case("localhost") {
        return vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
    }
    let bare = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    bare.parse().ok().filter(IpAddr::is_loopback).into_iter().collect()
}

/// More than any token.
const LONGEST_TOKEN: u64 = 4096;

/// The token in the file `name` of `directory`: visible ASCII characters, which an HTTP header can carry.
fn read(directory: &Path, name: &str) -> io::Result<String> {
    let mut text = String::new();
    open(directory, name)?.take(LONGEST_TOKEN).read_to_string(&mut text)?;
    let secret = text.trim();
    if secret.is_empty() || !secret.bytes().all(|octet| octet.is_ascii_graphic()) {
        return Err(unusable("it holds no token"));
    }
    Ok(secret.to_owned())
}

fn unusable(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// Opens the file if it is of the making of this user, as the one of a server is.
///
/// What is in it goes to whoever listens on the address it is named after. In a directory where somebody
/// else writes, it could be a link to any secret of this user, or the token of another server under a new
/// name. The checks are made on what was opened: a path may lead elsewhere by the time it is opened again.
#[cfg(unix)]
fn open(directory: &Path, name: &str) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;

    let user = rustix::process::geteuid().as_raw();
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    let directory = File::from(rustix::fs::open(directory, flags | OFlags::DIRECTORY, Mode::empty())?);
    let metadata = directory.metadata()?;
    if let Some(reason) = directory_objection(metadata.uid(), metadata.mode(), user) {
        return Err(unusable(reason));
    }
    // Without NONBLOCK, opening a pipe would wait for its writer.
    let flags = flags | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match rustix::fs::openat(&directory, name, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        // What the systems answer to NOFOLLOW.
        Err(Errno::LOOP | Errno::MLINK) => return Err(unusable("a symbolic link")),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(unusable("not a regular file"));
    }
    match file_objection(metadata.uid(), metadata.mode(), user) {
        Some(reason) => Err(unusable(reason)),
        None => Ok(file),
    }
}

/// Why a directory of `owner` with `mode` is not one where only `user` writes.
#[cfg(unix)]
fn directory_objection(owner: u32, mode: u32, user: u32) -> Option<&'static str> {
    if owner != user {
        Some("its directory belongs to another user")
    } else if mode & 0o022 != 0 {
        Some("other users may write in its directory")
    } else {
        None
    }
}

/// Why a file of `owner` with `mode` is not one that `user` alone reads and writes.
#[cfg(unix)]
fn file_objection(owner: u32, mode: u32, user: u32) -> Option<&'static str> {
    if owner != user {
        Some("it belongs to another user")
    } else if mode & 0o077 != 0 {
        Some("other users have access to it")
    } else {
        None
    }
}

/// Creates the file `name`, which only this user reads, in `directory`, which is made when it is missing and
/// where nobody else may write. A file that exists is left as it is, and refused.
#[cfg(unix)]
pub fn private_file(directory: &Path, name: &str) -> io::Result<File> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    use rustix::fs::{Mode, OFlags};

    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
    let directory = File::from(rustix::fs::open(
        directory,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
    )?);
    let metadata = directory.metadata()?;
    let user = rustix::process::geteuid().as_raw();
    if let Some(reason) = directory_objection(metadata.uid(), metadata.mode(), user) {
        return Err(unusable(reason));
    }
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::openat(&directory, name, flags, Mode::RUSR | Mode::WUSR)?))
}

/// Opens the file; the directory of a user is closed to the others, on Windows.
#[cfg(not(unix))]
fn open(directory: &Path, name: &str) -> io::Result<File> {
    let path = directory.join(name);
    if !std::fs::symlink_metadata(&path)?.is_file() {
        return Err(unusable("not a regular file"));
    }
    File::open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sets the access rights of a file, where there are some to set.
    fn mode(path: &Path, mode: u32) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        #[cfg(not(unix))]
        let _ = (path, mode);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_file_is_for_its_user_alone() {
        use std::os::unix::fs::PermissionsExt;

        let outer = Directory::new("private");
        let directory = outer.0.join("made").join("here");
        let mode_of = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        private_file(&directory, "a").unwrap();
        assert_eq!((mode_of(&directory), mode_of(&directory.join("a"))), (0o700, 0o600));
        // One that is there, or a link, is not written over.
        std::fs::write(outer.0.join("precious"), "precious").unwrap();
        std::os::unix::fs::symlink(outer.0.join("precious"), directory.join("b")).unwrap();
        std::os::unix::fs::symlink(outer.0.join("not-there"), directory.join("c")).unwrap();
        for name in ["a", "b", "c"] {
            let error = private_file(&directory, name).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{name}");
        }
        assert!(!outer.0.join("not-there").exists());
        // Where others write, nothing is.
        mode(&directory, 0o777);
        let error = private_file(&directory, "d").unwrap_err();
        assert!(error.to_string().contains("other users may write"), "{error}");
        assert!(!directory.join("d").exists());
    }

    /// A directory of token files, removed on drop.
    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Directory {
            let path = std::env::temp_dir().join(format!("microrti-cli-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            mode(&path, 0o700);
            Directory(path)
        }

        /// The file of the server at `address`.
        fn file(&self, address: &str) -> PathBuf {
            self.0.join(token_file::file_name(address.parse().unwrap()))
        }

        /// Leaves the token `secret` for the server at `address`.
        fn leave(&self, address: &str, secret: &str) -> PathBuf {
            let file = self.file(address);
            std::fs::write(&file, secret).unwrap();
            mode(&file, 0o600);
            file
        }

        fn find(&self, url: &str) -> Token {
            Token::local_in(Some(&self.0), url)
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn addresses(url: &str) -> Vec<String> {
        loopback_addresses(url).iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_loopback_url_names_the_addresses_to_look_for() {
        assert_eq!(addresses("http://127.0.0.1:15170"), ["127.0.0.1:15170"]);
        assert_eq!(addresses("https://127.0.0.2:1/prefix"), ["127.0.0.2:1"]);
        assert_eq!(addresses("http://[::1]:15170"), ["[::1]:15170"]);
        assert_eq!(addresses("http://localhost:15170"), ["127.0.0.1:15170", "[::1]:15170"]);
        assert_eq!(addresses("HTTPS://LocalHost:15170"), ["127.0.0.1:15170", "[::1]:15170"]);
        // The default ports of the HTTP client.
        assert_eq!(addresses("http://127.0.0.1"), ["127.0.0.1:80"]);
        assert_eq!(addresses("https://127.0.0.1"), ["127.0.0.1:443"]);
        assert_eq!(addresses("HTTPS://127.0.0.1"), ["127.0.0.1:443"]);
    }

    #[test]
    fn any_other_url_names_none() {
        for url in [
            "http://rti.example:15170",
            "http://192.168.1.7:15170",
            "http://10.0.0.1:15170",
            "http://0.0.0.0:15170",
            "http://[::]:15170",
            "http://[::2]:15170",
            "http://[::ffff:127.0.0.1]:15170",
            // Names that begin or end like the loopback address, or like localhost.
            "http://127.0.0.1.evil.example:15170",
            "http://127.0.0.1evil.example:15170",
            "http://evil-127.0.0.1:15170",
            "http://localhost.evil.example:15170",
            "http://localhostevil.example:15170",
            "http://localhost-evil:15170",
            "http://notlocalhost:15170",
            "http://evil.localhost:15170",
            // The loopback address as the user name of another host, or of itself.
            "http://127.0.0.1@evil.example",
            "http://127.0.0.1:15170@evil.example",
            "http://127.0.0.1:15170@evil.example:15170",
            "http://localhost@evil.example:15170",
            "http://localhost:15170@evil.example/",
            "http://evil.example@127.0.0.1:15170",
            // After the host.
            "http://evil.example/@127.0.0.1:15170",
            "http://evil.example?@127.0.0.1:15170",
            "http://evil.example#@127.0.0.1:15170",
            "http://evil.example:15170/127.0.0.1:15170",
            // Numbers that some resolvers take for the loopback address.
            "http://127.1:15170",
            "http://2130706433:15170",
            "http://0x7f.0.0.1:15170",
            "http://0177.0.0.1:15170",
            "http://127.0.0.01:15170",
            "http://127%2E0%2E0%2E1:15170",
            // Not a URL.
            "",
            "http://",
            "http:///",
            "http://[::1",
            "http://::1:15170",
            " http://127.0.0.1:15170",
            "http://127.0.0.1:15170\\@evil.example",
            "127.0.0.1",
            "localhost:15170",
            "tcp://127.0.0.1:15164",
        ] {
            assert_eq!(addresses(url), [""; 0], "{url}");
        }
    }

    #[test]
    fn the_token_of_the_address_and_port_of_the_url_is_found() {
        let directory = Directory::new("found");
        let file = directory.leave("127.0.0.1:15170", "s3cr3t\n");
        let found = |secret: &str, file: &PathBuf, address: &str| Token::Local {
            secret: secret.into(),
            file: file.clone(),
            address: address.parse().unwrap(),
        };
        let v4 = found("s3cr3t", &file, "127.0.0.1:15170");
        assert_eq!(directory.find("http://127.0.0.1:15170"), v4);
        assert_eq!(directory.find("https://127.0.0.1:15170/"), v4);
        assert_eq!(directory.find("http://localhost:15170"), v4);
        assert_eq!(v4.secret(), Some("s3cr3t"));
        assert_eq!(v4.address(), Some("127.0.0.1:15170".parse().unwrap()));
        // Another address or another port is another server.
        for url in
            ["http://127.0.0.1:15171", "http://127.0.0.1", "http://127.0.0.2:15170", "http://[::1]:15170"]
        {
            assert_eq!(directory.find(url).secret(), None, "{url}");
        }
        // localhost: 127.0.0.1 first, ::1 next.
        let file = directory.leave("[::1]:15170", "v6");
        let v6 = found("v6", &file, "[::1]:15170");
        assert_eq!(directory.find("http://[::1]:15170"), v6);
        assert_eq!(directory.find("http://localhost:15170"), v4);
        std::fs::remove_file(directory.file("127.0.0.1:15170")).unwrap();
        assert_eq!(directory.find("http://localhost:15170"), v6);
        assert_eq!(directory.find("http://127.0.0.1:15170").secret(), None);
    }

    #[test]
    fn without_a_usable_file_the_hint_says_where_it_was_looked_for() {
        let directory = Directory::new("hints");
        let give = "give a token with --token-file FILE or the environment variable MICRORTI_TOKEN";
        let path = |address: &str| directory.file(address).display().to_string();
        let (v4, v6) = (path("127.0.0.1:15170"), path("[::1]:15170"));

        let hint = directory.find("http://localhost:15170").hint();
        assert!(hint.starts_with(give) && hint.contains(&format!(" in {v4} or {v6}, so ")), "{hint}");
        // A server leaves none when it has a token of its own, the usual case, or leaves it to its user.
        assert!(hint.ends_with("has a token in its settings or is run by another user"), "{hint}");
        let hint = directory.find("http://rti.example:15170").hint();
        assert!(hint.starts_with(give) && hint.contains("only on its own host"), "{hint}");
        let hint = Token::local_in(None, "http://127.0.0.1:15170").hint();
        assert!(hint.starts_with(give) && hint.contains("MICRORTI_TOKEN_DIRECTORY is not set"), "{hint}");
        // A file that holds no token, and one that is not a file: no token, and the reason.
        for unusable in ["", " \n", "two words", "accentué", "a\nb"] {
            directory.leave("127.0.0.1:15170", unusable);
            let token = directory.find("http://127.0.0.1:15170");
            assert_eq!(token.secret(), None, "{unusable:?}");
            assert!(token.hint().contains(&format!("{v4} (it holds no token)")), "{}", token.hint());
        }
        std::fs::remove_file(&v4).unwrap();
        std::fs::create_dir(&v4).unwrap();
        let hint = directory.find("http://127.0.0.1:15170").hint();
        assert!(hint.contains(&format!("{v4} (not a regular file)")), "{hint}");

        // A token that was refused: which one it was, and never the token.
        directory.leave("[::1]:15170", "s3cr3t");
        let token = directory.find("http://[::1]:15170");
        assert!(token.hint().contains(&v6) && token.hint().contains("[::1]:15170"), "{}", token.hint());
        assert!(!token.hint().contains("s3cr3t") && !format!("{token:?}").contains("s3cr3t"), "{token:?}");
        let token = Token::Given { secret: "s3cr3t".into(), source: "MICRORTI_TOKEN".into() };
        assert!(token.hint().ends_with("comes from MICRORTI_TOKEN"), "{}", token.hint());
        assert!(!format!("{token:?}").contains("s3cr3t"), "{token:?}");
        assert_eq!(Token::None(String::new()).hint(), give);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_another_user_may_have_made_is_not_read() {
        use std::os::unix::fs::symlink;

        const URL: &str = "http://127.0.0.1:15170";
        let directory = Directory::new("not-ours");
        let file = directory.leave("127.0.0.1:15170", "s3cr3t");
        let found = || directory.find(URL).secret().map(str::to_owned);
        #[track_caller]
        fn refused(token: Token, reason: &str) {
            assert_eq!(token.secret(), None, "{reason}");
            assert!(token.hint().contains(reason), "{reason}: {}", token.hint());
        }
        // Rights for anybody else, whatever they are.
        for open in [0o601, 0o602, 0o604, 0o610, 0o620, 0o640, 0o644, 0o666, 0o777] {
            mode(&file, open);
            refused(directory.find(URL), "(other users have access to it)");
        }
        for closed in [0o400, 0o600, 0o700] {
            mode(&file, closed);
            assert_eq!(found().as_deref(), Some("s3cr3t"), "{closed:o}");
        }
        // A directory where somebody else writes; one that the others only read does no harm.
        for open in [0o720, 0o702, 0o777, 0o1777] {
            mode(&directory.0, open);
            refused(directory.find(URL), "(other users may write in its directory)");
        }
        for closed in [0o700, 0o755, 0o500] {
            mode(&directory.0, closed);
            assert_eq!(found().as_deref(), Some("s3cr3t"), "{closed:o}");
        }
        mode(&directory.0, 0o700);
        // A link, to a secret of this user with the right rights.
        let secret = directory.0.join("secret");
        std::fs::rename(&file, &secret).unwrap();
        symlink(&secret, &file).unwrap();
        refused(directory.find(URL), "(a symbolic link)");
        std::fs::remove_file(&file).unwrap();
        // A pipe, whose opening would wait for a writer.
        assert!(std::process::Command::new("mkfifo").arg(&file).status().unwrap().success());
        mode(&file, 0o600);
        refused(directory.find(URL), "(not a regular file)");
        std::fs::remove_file(&file).unwrap();
        // The user may call the directory itself by another name.
        std::fs::rename(&secret, &file).unwrap();
        let link = Directory(directory.0.join("link"));
        symlink(&directory.0, &link.0).unwrap();
        assert_eq!(link.find(URL).secret(), Some("s3cr3t"));
        std::fs::remove_file(&link.0).unwrap();
        // More than a token is none.
        directory.leave("127.0.0.1:15170", &format!("{:>5000}", "s3cr3t"));
        refused(directory.find(URL), "(it holds no token)");
    }

    #[cfg(unix)]
    #[test]
    fn the_file_and_its_directory_belong_to_the_user() {
        let (user, other) = (501, 0);
        assert_eq!(file_objection(user, 0o100_600, user), None);
        assert_eq!(file_objection(other, 0o100_600, user), Some("it belongs to another user"));
        assert_eq!(directory_objection(user, 0o040_700, user), None);
        let objection = Some("its directory belongs to another user");
        assert_eq!(directory_objection(other, 0o040_700, user), objection);
        // For real, unless the tests run as the administrator, whose directory this is.
        if rustix::process::geteuid().as_raw() != other {
            let token = Token::local_in(Some(Path::new("/")), "http://127.0.0.1:15170");
            assert!(token.hint().contains("(its directory belongs to another user)"), "{}", token.hint());
        }
    }
}
