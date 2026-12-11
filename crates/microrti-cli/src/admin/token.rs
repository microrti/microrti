//! The bearer token of the administration API: the one its user gives, or the one that a server on this
//! host generated and left in a file of its user ([`token_file`]).
//!
//! The token of a local server must not leave this host. It is looked for only when the URL of the API
//! names a loopback address, in the file of that address and port, and the client that holds it opens
//! connections to that address and port only: see [`Token::address`].

use std::fmt;
use std::io;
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
            let file = directory.join(token_file::file_name(address));
            match read(&file) {
                Ok(secret) => return Token::Local { secret, file, address },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    looked.push(file.display().to_string());
                }
                Err(error) => looked.push(format!("{} ({error})", file.display())),
            }
        }
        Token::None(format!(
            "no server on this host has left one for this user in {} (is it run by another user?)",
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

/// The token in `file`: visible ASCII characters, which an HTTP header can carry.
fn read(file: &Path) -> io::Result<String> {
    let unusable = |reason: &str| io::Error::new(io::ErrorKind::InvalidData, reason);
    if !std::fs::metadata(file)?.is_file() {
        // Reading a pipe would wait for its writer.
        return Err(unusable("not a regular file"));
    }
    let text = std::fs::read_to_string(file)?;
    let secret = text.trim();
    if secret.is_empty() || !secret.bytes().all(|octet| octet.is_ascii_graphic()) {
        return Err(unusable("it holds no token"));
    }
    Ok(secret.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of token files, removed on drop.
    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Directory {
            let path = std::env::temp_dir().join(format!("microrti-cli-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Directory(path)
        }

        /// Leaves the token `secret` for the server at `address`.
        fn leave(&self, address: &str, secret: &str) -> PathBuf {
            let file = self.0.join(token_file::file_name(address.parse().unwrap()));
            std::fs::write(&file, secret).unwrap();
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
        std::fs::remove_file(directory.0.join("admin-127.0.0.1-15170.token")).unwrap();
        assert_eq!(directory.find("http://localhost:15170"), v6);
        assert_eq!(directory.find("http://127.0.0.1:15170").secret(), None);
    }

    #[test]
    fn without_a_usable_file_the_hint_says_where_it_was_looked_for() {
        let directory = Directory::new("hints");
        let give = "give a token with --token-file FILE or the environment variable MICRORTI_TOKEN";
        let path = |name: &str| directory.0.join(name).display().to_string();
        let (v4, v6) = (path("admin-127.0.0.1-15170.token"), path("admin-__1-15170.token"));

        let hint = directory.find("http://localhost:15170").hint();
        assert!(hint.starts_with(give) && hint.contains(&format!("{v4} or {v6} (")), "{hint}");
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
}
