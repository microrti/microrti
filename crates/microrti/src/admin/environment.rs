//! `GET /v1/server/environment`: the host, the process and the build. Environment variables are never read
//! for it, nor shown.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};

use microrti_admin_proto::v1;

/// The report. `listen_addresses` are the addresses the listeners are bound to.
pub(crate) fn report(listen_addresses: &[IpAddr]) -> v1::Environment {
    v1::Environment {
        host: Some(v1::Host {
            name: host_name(),
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            cpus: std::thread::available_parallelism()
                .map_or(1, |count| u32::try_from(count.get()).unwrap_or(u32::MAX)),
            memory_bytes: memory_bytes(),
            addresses: addresses(listen_addresses),
        }),
        process: Some(v1::Process {
            pid: std::process::id(),
            executable: std::env::current_exe().ok().map(|path| path.display().to_string()),
            working_directory: std::env::current_dir().ok().map(|path| path.display().to_string()),
            user: user(),
            resident_memory_bytes: resident_memory_bytes(),
        }),
        build: Some(v1::Build {
            rustc: option_env!("MICRORTI_RUSTC_VERSION").map(str::to_owned),
            target: env!("MICRORTI_TARGET").to_owned(),
            features: Vec::new(),
        }),
    }
}

/// The addresses of this host other hosts may reach it on: the specific addresses the listeners are bound
/// to, and the addresses the system would send from towards other networks (found without sending
/// anything: a UDP socket connected to a documentation address only chooses its route).
fn addresses(listen_addresses: &[IpAddr]) -> Vec<String> {
    let mut found: Vec<IpAddr> =
        listen_addresses.iter().copied().filter(|ip| !ip.is_unspecified() && !ip.is_loopback()).collect();
    let probes: [(SocketAddr, SocketAddr); 2] = [
        ((Ipv4Addr::UNSPECIFIED, 0).into(), (Ipv4Addr::new(192, 0, 2, 1), 9).into()),
        ((Ipv6Addr::UNSPECIFIED, 0).into(), (Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1), 9).into()),
    ];
    for (local, remote) in probes {
        if let Ok(socket) = UdpSocket::bind(local)
            && socket.connect(remote).is_ok()
            && let Ok(address) = socket.local_addr()
            && !address.ip().is_unspecified()
        {
            found.push(address.ip());
        }
    }
    found.sort();
    found.dedup();
    found.iter().map(IpAddr::to_string).collect()
}

#[cfg(unix)]
fn host_name() -> String {
    rustix::system::uname().nodename().to_string_lossy().into_owned()
}

#[cfg(not(unix))]
fn host_name() -> String {
    // No portable way without `unsafe` here; the address list identifies the host.
    "unknown".to_owned()
}

/// The user the process runs as, when the system's user database is a file the process can read.
#[cfg(unix)]
fn user() -> Option<String> {
    let uid = rustix::process::getuid().as_raw();
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let id: u32 = fields.nth(1)?.parse().ok()?;
        (id == uid).then(|| name.to_owned())
    })
}

#[cfg(not(unix))]
fn user() -> Option<String> {
    None
}

/// Total memory, where the system tells it in a file (Linux).
fn memory_bytes() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

/// Resident memory of the process, where the system tells it in a file (Linux).
#[cfg(unix)]
fn resident_memory_bytes() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    pages.checked_mul(rustix::param::page_size() as u64)
}

#[cfg(not(unix))]
fn resident_memory_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_has_every_field_and_no_environment_variable() {
        let report =
            serde_json::to_value(report(&[IpAddr::from([192, 0, 2, 7]), IpAddr::from([127, 0, 0, 1])]))
                .unwrap();
        assert_eq!(report["host"]["os"], std::env::consts::OS);
        assert!(report["host"]["cpus"].as_u64().unwrap() >= 1);
        assert!(!report["host"]["name"].as_str().unwrap().is_empty());
        let addresses = report["host"]["addresses"].as_array().unwrap();
        assert!(addresses.contains(&serde_json::json!("192.0.2.7")), "{addresses:?}");
        assert!(!addresses.contains(&serde_json::json!("127.0.0.1")), "{addresses:?}");
        assert_eq!(report["process"]["pid"], std::process::id());
        assert!(report["build"]["target"].as_str().unwrap().contains(std::env::consts::ARCH));
        assert!(report.get("environment").is_none());
    }
}
