//! The file where a server leaves the token it generated for its administration API.
//!
//! A server whose settings give no token generates one at each start and writes it to a file that only its
//! user can read; `microrti-cli`, run by the same user on the same host, finds it there. Both need to agree
//! on the place, which is all this module says: one file per address the API listens on, in one directory
//! per user. The file holds the token and a line end, so that it also serves as a `--token-file`.

use std::net::SocketAddr;
use std::path::PathBuf;

/// The environment variable that names the directory of the token files, in place of the one of the user.
pub const DIRECTORY_VARIABLE: &str = "MICRORTI_TOKEN_DIRECTORY";

/// The directory of the token files: [`DIRECTORY_VARIABLE`], else `.microrti/tokens` in the home directory
/// of the user (`microrti\tokens` in the local application data on Windows). `None` when the system tells
/// neither.
pub fn directory() -> Option<PathBuf> {
    if let Some(directory) = std::env::var_os(DIRECTORY_VARIABLE).filter(|text| !text.is_empty()) {
        return Some(PathBuf::from(directory));
    }
    user_directory().filter(|directory| directory.is_absolute())
}

#[cfg(not(windows))]
fn user_directory() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".microrti").join("tokens"))
}

#[cfg(windows)]
fn user_directory() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("microrti").join("tokens"))
}

/// The name of the file of a server whose administration API listens on `address`, the port chosen by the
/// system included: `admin-127.0.0.1-15170.token`, `admin-__1-15170.token` for `[::1]:15170`.
pub fn file_name(address: SocketAddr) -> String {
    // A colon cannot be part of a file name on Windows.
    let ip = address.ip().to_string().replace(':', "_");
    format!("admin-{ip}-{}.token", address.port())
}

/// The path of the token file of `address`; `None` without a [`directory`].
pub fn path(address: SocketAddr) -> Option<PathBuf> {
    Some(directory()?.join(file_name(address)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_per_address() {
        let name = |text: &str| file_name(text.parse().unwrap());
        assert_eq!(name("127.0.0.1:15170"), "admin-127.0.0.1-15170.token");
        assert_eq!(name("127.0.0.1:15171"), "admin-127.0.0.1-15171.token");
        assert_eq!(name("[::1]:15170"), "admin-__1-15170.token");
    }

    #[test]
    fn the_file_is_in_the_directory_of_the_user() {
        let address = "127.0.0.1:15170".parse().unwrap();
        let (directory, path) = (directory().unwrap(), path(address).unwrap());
        assert!(directory.is_absolute(), "{}", directory.display());
        assert_eq!(path, directory.join("admin-127.0.0.1-15170.token"));
    }
}
