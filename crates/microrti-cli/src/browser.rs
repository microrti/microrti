//! Opening an address in the browser of the user, with the program that each system has for that. It is run
//! on the address itself: no shell reads it.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::commands::{PASSWORD_VARIABLE, TOKEN_VARIABLE};

/// How long that program may take to say that it failed. One that still runs after that is the browser.
const OPENING: Duration = Duration::from_secs(3);

/// Opens `address`, or says why no browser has.
pub fn open(address: &str) -> Result<(), String> {
    let mut command = opener()?;
    command.arg(address).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // A browser has no use for them, and hands its environment to whatever it starts.
    command.env_remove(TOKEN_VARIABLE).env_remove(PASSWORD_VARIABLE);
    // Ctrl-C and the end of this terminal are not for a browser that starts from here.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command.spawn().map_err(|error| format!("cannot run {program}: {error}"))?;
    let deadline = Instant::now() + OPENING;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("{program} failed: {status}")),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("cannot wait for {program}: {error}")),
        }
    }
    Ok(())
}

/// The program that opens an address, unless the user of this session would not see what it opens.
fn opener() -> Result<Command, String> {
    let given = |variable: &str| std::env::var_os(variable).is_some_and(|value| !value.is_empty());
    if cfg!(any(target_os = "macos", windows)) {
        if given("SSH_CONNECTION") {
            return Err("this session comes over SSH".into());
        }
    } else if !["DISPLAY", "WAYLAND_DISPLAY", "BROWSER"].into_iter().any(given) {
        return Err("this session has no display".into());
    }
    if cfg!(windows) {
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        Ok(command)
    } else {
        Ok(Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }))
    }
}
