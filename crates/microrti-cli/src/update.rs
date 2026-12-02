//! The update notice of `microrti-cli`: whether a newer release of MicroRTI exists on GitHub, told on the
//! standard error at the end of a command.
//!
//! The check runs on a thread of its own while the command works. It asks GitHub at most once a day; the
//! rest of the time it reads the latest version it saw from a file in the cache directory of the user,
//! which takes no time. At the end of the command the tool waits for the check at most [`WAIT`], so only
//! the run that asks GitHub can take longer, by at most that much.
//!
//! The check is for a person at a terminal. It is skipped when the standard output or the standard error
//! is not a terminal (scripts, pipes, programs that run the tool), with `--json`, when the environment
//! variable `CI` is set, and when [`OPT_OUT`] is set to anything but an empty string or `0`. It never
//! changes the outcome of a command: a failure to check is ignored.

use std::io::IsTerminal;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use update_informer::http_client::{HeaderMap, HttpClient};
use update_informer::{Check, registry};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// The environment variable that turns the check off.
pub const OPT_OUT: &str = "MICRORTI_NO_UPDATE_CHECK";

/// The GitHub repository whose latest release is the latest version.
pub const REPOSITORY: &str = "microrti/microrti";

/// How long after asking GitHub the tool asks again.
pub const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest wait for GitHub, and for the check at the end of a command.
pub const WAIT: Duration = Duration::from_secs(1);

/// The page of the latest release, with the installers and the archives.
pub const RELEASES: &str = "https://github.com/microrti/microrti/releases/latest";

/// Whether a check is wanted, from the circumstances of the run.
///
/// `opt_out` and `ci` are the values of [`OPT_OUT`] and `CI` in the environment, if they are set.
pub fn wanted(
    json: bool,
    opt_out: Option<&str>,
    ci: Option<&str>,
    stdout_terminal: bool,
    stderr_terminal: bool,
) -> bool {
    let set = |value: Option<&str>| value.is_some_and(|value| !value.is_empty() && value != "0");
    !json && !set(opt_out) && ci.is_none() && stdout_terminal && stderr_terminal
}

/// The notice for a newer version `latest` than `current`, with the command that updates the tool on this
/// kind of system.
pub fn notice(current: &str, latest: &str) -> String {
    let installer = if cfg!(windows) {
        format!(
            "powershell -ExecutionPolicy Bypass -c \"irm {RELEASES}/download/microrti-cli-installer.ps1 | iex\""
        )
    } else {
        format!("curl --proto '=https' --tlsv1.2 -LsSf {RELEASES}/download/microrti-cli-installer.sh | sh")
    };
    format!(
        "microrti-cli {latest} is available (this is {current}). Update it with\n    {installer}\n\
         or, if you installed it with Cargo,\n    cargo install microrti-cli\n\
         ({OPT_OUT}=1 turns this check off.)"
    )
}

/// A check started at the beginning of a command.
pub struct UpdateCheck {
    started: Instant,
    thread: Option<JoinHandle<Option<String>>>,
}

impl UpdateCheck {
    /// Starts the check if [`wanted`] says so; `json` is the `--json` option of the command.
    pub fn start(json: bool) -> UpdateCheck {
        let opt_out = std::env::var(OPT_OUT).ok();
        let ci = std::env::var("CI").ok();
        let terminals = (std::io::stdout().is_terminal(), std::io::stderr().is_terminal());
        UpdateCheck::start_if(wanted(json, opt_out.as_deref(), ci.as_deref(), terminals.0, terminals.1))
    }

    /// Starts the check if `wanted`.
    fn start_if(wanted: bool) -> UpdateCheck {
        let thread = wanted.then(|| {
            std::thread::spawn(|| {
                let current = env!("CARGO_PKG_VERSION");
                let informer = update_informer::new(registry::GitHub, REPOSITORY, current)
                    .interval(INTERVAL)
                    .timeout(WAIT)
                    .http_client(Client);
                let latest = informer.check_version().ok().flatten()?;
                let latest = latest.semver().to_string();
                Some(notice(current, &latest))
            })
        });
        UpdateCheck { started: Instant::now(), thread }
    }

    /// Whether a check was started.
    pub fn is_started(&self) -> bool {
        self.thread.is_some()
    }

    /// The notice, if the check finds a newer version within [`WAIT`] of its start; `None` otherwise, and
    /// always `None` when no check was started.
    pub fn finish(self) -> Option<String> {
        let thread = self.thread?;
        let deadline = self.started + WAIT;
        while !thread.is_finished() {
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        thread.join().ok().flatten()
    }
}

/// The HTTP client of the check: ureq with rustls and `ring` as the rest of the workspace uses them, the
/// trust store of the system, the proxy settings of the environment, and `serde_json` for the answer.
struct Client;

impl HttpClient for Client {
    fn get<T: DeserializeOwned>(
        url: &str,
        timeout: Duration,
        headers: HeaderMap,
    ) -> update_informer::Result<T> {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .root_certs(RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        let config = ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(timeout))
            .user_agent(concat!("microrti-cli/", env!("CARGO_PKG_VERSION")))
            .build();
        let mut request = ureq::Agent::new_with_config(config).get(url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let mut response = request.call()?;
        Ok(serde_json::from_reader(response.body_mut().as_reader())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_person_at_a_terminal_gets_the_check() {
        assert!(wanted(false, None, None, true, true));
    }

    #[test]
    fn scripts_json_ci_and_the_opt_out_get_no_check() {
        assert!(!wanted(true, None, None, true, true), "--json");
        assert!(!wanted(false, None, None, false, true), "standard output redirected");
        assert!(!wanted(false, None, None, true, false), "standard error redirected");
        assert!(!wanted(false, None, Some("true"), true, true), "CI");
        assert!(!wanted(false, None, Some(""), true, true), "CI set, even empty");
        assert!(!wanted(false, Some("1"), None, true, true), "opted out");
        assert!(!wanted(false, Some("yes"), None, true, true), "opted out");
    }

    #[test]
    fn an_empty_or_zero_opt_out_keeps_the_check() {
        assert!(wanted(false, Some(""), None, true, true));
        assert!(wanted(false, Some("0"), None, true, true));
    }

    #[test]
    fn the_notice_names_both_versions_the_update_command_and_the_opt_out() {
        let text = notice("0.5.0", "0.6.0");
        assert!(text.starts_with("microrti-cli 0.6.0 is available (this is 0.5.0)."), "{text}");
        assert!(text.contains("cargo install microrti-cli"), "{text}");
        assert!(text.contains("microrti-cli-installer."), "{text}");
        assert!(text.contains("MICRORTI_NO_UPDATE_CHECK=1"), "{text}");
    }

    #[test]
    fn a_check_not_wanted_starts_nothing_and_finish_returns_at_once() {
        // No thread, so no network: the tests never ask GitHub.
        let check = UpdateCheck::start_if(false);
        assert!(!check.is_started());
        let started = Instant::now();
        assert_eq!(check.finish(), None);
        assert!(started.elapsed() < WAIT);
    }
}
