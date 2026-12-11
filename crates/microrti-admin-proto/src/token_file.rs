//! The file where a server leaves the token it generated for its administration API.
//!
//! A server whose settings give no token generates one at each start and writes it to a file that only its
//! user can read; `microrti-cli`, run by the same user on the same host, finds it there. Both need to agree
//! on the place, which is all this module says: one file per address the API listens on (and per host, where
//! a home directory may be shared), in one directory per user. The file holds the token and a line end, so that it also serves as a `--token-file`.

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
///
/// On Linux the name of the host comes next, `admin-127.0.0.1-15170-kitchen.token`. A home directory is
/// often shared between hosts there, and every host has a `127.0.0.1`: without it, the token of a server
/// on one host would be sent to whatever listens on that address on another. Elsewhere such homes are
/// rare, and the name of the host is not one to rely on: macOS changes it with the network.
pub fn file_name(address: SocketAddr) -> String {
    name_on(host().as_deref(), address)
}

fn name_on(host: Option<&str>, address: SocketAddr) -> String {
    // A colon cannot be part of a file name on Windows.
    let ip = address.ip().to_string().replace(':', "_");
    let plain = |c: char| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' };
    let host: String = host.iter().flat_map(|name| "-".chars().chain(name.chars().map(plain))).collect();
    format!("admin-{ip}-{}{host}.token", address.port())
}

#[cfg(target_os = "linux")]
fn host() -> Option<String> {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

#[cfg(not(target_os = "linux"))]
fn host() -> Option<String> {
    None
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
        let name = |text: &str| name_on(None, text.parse().unwrap());
        assert_eq!(name("127.0.0.1:15170"), "admin-127.0.0.1-15170.token");
        assert_eq!(name("127.0.0.1:15171"), "admin-127.0.0.1-15171.token");
        assert_eq!(name("[::1]:15170"), "admin-__1-15170.token");
    }

    /// The directory may be shared between hosts; their loopback addresses are not.
    #[test]
    fn one_file_per_host() {
        let name = |host: &str| name_on(Some(host), "127.0.0.1:15170".parse().unwrap());
        assert_eq!(name("kitchen"), "admin-127.0.0.1-15170-kitchen.token");
        assert_eq!(name("Kitchen-2.example"), "admin-127.0.0.1-15170-Kitchen-2.example.token");
        assert_eq!(name("../a/b\\c:d e\u{e9}_f"), "admin-127.0.0.1-15170-.._a_b_c_d_e__f.token");
    }

    #[test]
    fn the_name_of_the_host_counts_on_linux() {
        let address = "127.0.0.1:15170".parse().unwrap();
        assert_eq!(file_name(address), name_on(host().as_deref(), address));
        assert_eq!(host().is_some(), cfg!(target_os = "linux"));
    }

    #[test]
    fn the_file_is_in_the_directory_of_the_user() {
        let address = "127.0.0.1:15170".parse().unwrap();
        let (directory, path) = (directory().unwrap(), path(address).unwrap());
        assert!(directory.is_absolute(), "{}", directory.display());
        assert_eq!(path, directory.join(file_name(address)));
    }
}
