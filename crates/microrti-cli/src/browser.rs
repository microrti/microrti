//! Opening the administration page in the browser of the user, with the program that each system has for
//! that. It is run on the address itself: no shell reads it.
//!
//! The address has a ticket in it, and on macOS every user of the host sees the arguments of every program:
//! there, the browser gets a private file that sends it to the address. Elsewhere it gets the address.
//! Windows does not show the arguments of the programs of others; Linux does, unless it is told not to, but
//! there a browser is often confined (a snap) where it cannot read such a file.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::commands::{PASSWORD_VARIABLE, TOKEN_VARIABLE};

/// How long that program may take to say that it failed. One that still runs after that is the browser.
const OPENING: Duration = Duration::from_secs(3);

/// Opens `address`, or says why no browser has. What is returned is to be kept until the browser has had
/// the time to read it ([`Opened::wait`]).
pub fn open(address: &str) -> Result<Opened, String> {
    let mut command = opener()?;
    #[cfg(target_os = "macos")]
    let opened = Opened(redirection::File::new(address)?);
    #[cfg(not(target_os = "macos"))]
    let opened = Opened(());
    #[cfg(target_os = "macos")]
    command.arg(opened.0.path());
    #[cfg(not(target_os = "macos"))]
    command.arg(address);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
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
            Ok(Some(status)) if status.success() => return Ok(opened),
            Ok(Some(status)) => return Err(format!("{program} failed: {status}")),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("cannot wait for {program}: {error}")),
        }
    }
    Ok(opened)
}

/// What a browser was given to open.
#[cfg(target_os = "macos")]
pub struct Opened(redirection::File);

/// What a browser was given to open.
#[cfg(not(target_os = "macos"))]
pub struct Opened(());

impl Opened {
    /// Waits until the browser has read it, then removes it.
    pub fn wait(self) {
        #[cfg(target_os = "macos")]
        {
            std::thread::sleep(redirection::READING);
            drop(self.0);
        }
        #[cfg(not(target_os = "macos"))]
        let () = self.0;
    }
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

/// A file that sends the browser to an address, which the other users of the host do not read.
#[cfg(target_os = "macos")]
mod redirection {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use microrti_admin_proto::token_file;
    use microrti_cli::admin::token::private_file;

    /// The time a browser that has to start takes to read the file.
    pub const READING: Duration = Duration::from_secs(5);

    /// After that the ticket in a file is good no more: one that is still there was forgotten, by a tool
    /// that was interrupted.
    const FORGOTTEN: Duration = Duration::from_secs(60);

    /// The file, removed on drop.
    pub struct File(PathBuf);

    impl Drop for File {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    impl File {
        pub fn new(address: &str) -> Result<File, String> {
            let directory = token_file::directory().ok_or("this user has no home directory")?;
            let made = || -> std::io::Result<File> {
                let directory = std::path::absolute(&directory)?;
                let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                let name = format!("page-{}-{}.html", std::process::id(), since.as_nanos());
                let mut file = private_file(&directory, &name)?;
                let made = File(directory.join(name));
                file.write_all(document(address).as_bytes())?;
                clean(&directory);
                Ok(made)
            };
            made().map_err(|error| format!("cannot write in {}: {error}", directory.display()))
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    /// The page that sends to `address`.
    fn document(address: &str) -> String {
        let address: String = address
            .chars()
            .map(|c| match c {
                '&' => "&amp;".to_owned(),
                '<' => "&lt;".to_owned(),
                '>' => "&gt;".to_owned(),
                '"' => "&quot;".to_owned(),
                '\'' => "&#39;".to_owned(),
                c => c.to_string(),
            })
            .collect();
        format!(
            "<!DOCTYPE html>\n<meta charset=\"utf-8\">\n<title>MicroRTI</title>\n\
             <meta name=\"referrer\" content=\"no-referrer\">\n\
             <meta http-equiv=\"refresh\" content=\"0;url={address}\">\n\
             <p><a href=\"{address}\">The administration page</a></p>\n"
        )
    }

    /// Removes the files that were forgotten.
    fn clean(directory: &Path) {
        for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let ours = name.to_str().is_some_and(|name| name.starts_with("page-") && name.ends_with(".html"));
            let age = entry.metadata().and_then(|metadata| metadata.modified()).map(|time| time.elapsed());
            if ours && age.is_ok_and(|age| age.is_ok_and(|age| age > FORGOTTEN)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_address_stays_one() {
            let document = document("http://h/?a&b#\"><script>alert('x')</script>");
            assert!(!document.contains("<script>") && !document.contains("\"><"), "{document}");
            assert!(document.contains("0;url=http://h/?a&amp;b#&quot;&gt;&lt;script&gt;"), "{document}");
        }
    }
}
