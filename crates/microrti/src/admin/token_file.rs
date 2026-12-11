//! The token the server generates when its settings give none, left in a file for the clients that the user
//! of the server runs on this host (docs/ADMIN-API.md, 2.2). [`microrti_admin_proto::token_file`] tells
//! where, for the server and for `microrti-cli`.
//!
//! The file holds the token and a line end. Only the user of the server can read it: on Unix it has the
//! mode 0600 from its creation on, in a directory that nobody else may write in; on Windows both inherit
//! the access rights of the local application data of the user. It is written under another name, then
//! renamed: nobody reads half a token, and a file left by a server that was killed is replaced, whatever
//! its rights were.

use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use microrti_admin_proto::token_file;

use crate::settings::AdminToken;

/// What to do when the file cannot be written.
fn hint() -> String {
    format!(
        "give the administration API a token (admin_token_file in the [admin] table of the RID, or \
         --admin-token-file), or name a directory for the generated one in the environment variable {}",
        token_file::DIRECTORY_VARIABLE
    )
}

/// The file of a generated token; dropping it removes the file.
#[derive(Debug)]
pub(crate) struct TokenFile {
    path: PathBuf,
    token: AdminToken,
}

impl TokenFile {
    /// Writes the token of the server whose administration API is bound to `address`.
    pub(crate) fn write(address: SocketAddr, token: &AdminToken) -> Result<TokenFile, String> {
        let Some(path) = token_file::path(address) else {
            return Err(format!("there is no directory for the token it generates: {}", hint()));
        };
        TokenFile::write_to(path, token)
    }

    fn write_to(path: PathBuf, token: &AdminToken) -> Result<TokenFile, String> {
        match put(&path, &content(token)) {
            Ok(()) => Ok(TokenFile { path, token: token.clone() }),
            Err(error) => {
                Err(format!("cannot write the token it generates to {}: {error}; {}", path.display(), hint()))
            }
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TokenFile {
    /// Removes the file, unless another server has put its own token there since. The server does it while
    /// it still holds the address the file is named after, so that no other server can be writing it.
    fn drop(&mut self) {
        if fs::read_to_string(&self.path).is_ok_and(|text| text == content(&self.token)) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn content(token: &AdminToken) -> String {
    format!("{}\n", token.secret())
}

/// Writes `text` to `path`, in a directory and a file that only the user of the process can read.
fn put(path: &Path, text: &str) -> io::Result<()> {
    let (Some(directory), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    private_directory(directory)?;
    let mut temporary_name = name.to_owned();
    temporary_name.push(format!(".{}.new", std::process::id()));
    let temporary = directory.join(temporary_name);
    // Left by a process of the same number that was killed in the middle of this.
    let _ = fs::remove_file(&temporary);
    let written = create_private(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()).and_then(|()| file.flush()))
        .and_then(|()| fs::rename(&temporary, path));
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

/// Creates the directory when it is missing, for the user alone. One that exists keeps its rights, which
/// are not ours to change, and is refused when somebody else could put a file of theirs in it.
#[cfg(unix)]
fn private_directory(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    fs::DirBuilder::new().recursive(true).mode(0o700).create(directory)?;
    let user = rustix::process::geteuid().as_raw();
    // The directory, and the symbolic link that leads to it if it is one: whoever owns either chooses
    // what is read there.
    for metadata in [fs::symlink_metadata(directory)?, fs::metadata(directory)?] {
        if metadata.uid() != user {
            return Err(io::Error::other("its directory belongs to another user"));
        }
    }
    let mode = fs::metadata(directory)?.permissions().mode() & 0o7777;
    if mode & 0o022 != 0 {
        return Err(io::Error::other(format!(
            "other users can write in its directory (mode {mode:o}): use one that only this user writes in"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn private_directory(directory: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)
}

/// Creates a file that does not exist yet, with the mode 0600 on Unix.
fn create_private(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A path of a temporary directory that does not exist yet, removed on drop.
    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Directory {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            Directory(
                std::env::temp_dir().join(format!("microrti-token-file-{}-{unique}", std::process::id())),
            )
        }

        fn names(&self) -> Vec<String> {
            fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn generated_tokens_are_long_and_never_the_same() {
        let (one, other) = (AdminToken::generate().unwrap(), AdminToken::generate().unwrap());
        assert_eq!(one.secret().len(), 64);
        assert!(one.secret().bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        assert_ne!(one.secret(), other.secret());
        assert!(!format!("{one:?}").contains(one.secret()));
    }

    #[test]
    fn the_file_holds_the_token_and_goes_with_the_server() {
        let directory = Directory::new();
        let path = directory.0.join("tokens").join("admin.token");
        let token = AdminToken::generate().unwrap();
        let file = TokenFile::write_to(path.clone(), &token).unwrap();
        assert_eq!(file.path(), path);
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("{}\n", token.secret()));
        // It is a token file for whoever is given its path.
        assert_eq!(AdminToken::from_file("token", &path).unwrap().secret(), token.secret());
        assert!(!format!("{file:?}").contains(token.secret()));
        drop(file);
        assert!(!path.exists(), "removed with the server");

        // Another server put its own token there since: that one stays.
        let first = TokenFile::write_to(path.clone(), &token).unwrap();
        let second = TokenFile::write_to(path.clone(), &AdminToken::generate().unwrap()).unwrap();
        drop(first);
        assert!(path.exists(), "the file of the second server");
        drop(second);
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_reads_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let directory = Directory::new();
        let token = AdminToken::generate().unwrap();
        // Every directory it creates, and the file.
        let path = directory.0.join("tokens").join("admin.token");
        let file = TokenFile::write_to(path.clone(), &token).unwrap();
        assert_eq!(mode(&directory.0), 0o700);
        assert_eq!(mode(&directory.0.join("tokens")), 0o700);
        assert_eq!(mode(&path), 0o600);
        drop(file);

        // A directory that others may read, and a file left there that everybody reads: the directory
        // keeps its rights, the file does not.
        fs::set_permissions(&directory.0, fs::Permissions::from_mode(0o755)).unwrap();
        let path = directory.0.join("admin.token");
        fs::write(&path, "left\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let _file = TokenFile::write_to(path.clone(), &token).unwrap();
        assert_eq!((mode(&directory.0), mode(&path)), (0o755, 0o600));
        let mut names = directory.names();
        names.sort();
        assert_eq!(names, ["admin.token", "tokens"], "nothing else is left");
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_others_write_in_is_refused_and_left_as_it_is() {
        use std::os::unix::fs::PermissionsExt;

        let directory = Directory::new();
        fs::create_dir_all(&directory.0).unwrap();
        // `/tmp` for one (1777), when the server runs as root.
        for mode in [0o1777, 0o777, 0o775, 0o770, 0o720, 0o702] {
            fs::set_permissions(&directory.0, fs::Permissions::from_mode(mode)).unwrap();
            let token = AdminToken::generate().unwrap();
            let refused = TokenFile::write_to(directory.0.join("admin.token"), &token).unwrap_err();
            assert!(refused.contains("other users can write in its directory"), "{refused}");
            assert!(refused.contains(&format!("mode {mode:o}")), "{refused}");
            assert!(refused.contains("MICRORTI_TOKEN_DIRECTORY"), "{refused}");
            let found = fs::metadata(&directory.0).unwrap().permissions().mode() & 0o7777;
            assert_eq!(found, mode, "its rights are not changed");
            assert!(directory.names().is_empty(), "nothing is written");
        }
    }

    /// The mode the file is created with is what counts: checked on the file itself, before the rename.
    #[cfg(unix)]
    #[test]
    fn the_file_is_never_open_to_others_even_before_it_has_its_name() {
        use std::os::unix::fs::PermissionsExt;

        let directory = Directory::new();
        fs::create_dir_all(&directory.0).unwrap();
        let path = directory.0.join("new");
        let file = create_private(&path).unwrap();
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(create_private(&path).is_err(), "never a file that somebody else put there");
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_of_another_user_is_refused() {
        use std::os::unix::fs::{MetadataExt, symlink};

        // The root directory belongs to the administrator of the host; nothing to check for him.
        if fs::metadata("/").unwrap().uid() == rustix::process::geteuid().as_raw() {
            return;
        }
        let token = AdminToken::generate().unwrap();
        let refused = TokenFile::write_to(PathBuf::from("/admin.token"), &token).unwrap_err();
        assert!(refused.contains("belongs to another user"), "{refused}");
        assert!(refused.contains("admin_token_file") && refused.contains("MICRORTI_TOKEN_DIRECTORY"));
        assert!(!refused.contains(token.secret()));
        // Nor through a link of ours.
        let directory = Directory::new();
        fs::create_dir_all(&directory.0).unwrap();
        symlink("/", directory.0.join("link")).unwrap();
        let refused = TokenFile::write_to(directory.0.join("link").join("admin.token"), &token).unwrap_err();
        assert!(refused.contains("belongs to another user"), "{refused}");
    }

    #[test]
    fn a_file_that_cannot_be_written_is_explained() {
        let directory = Directory::new();
        fs::create_dir_all(&directory.0).unwrap();
        // A file where the directory should be, and a directory where the file should be.
        fs::write(directory.0.join("file"), "").unwrap();
        fs::create_dir_all(directory.0.join("admin.token").join("inside")).unwrap();
        for path in [directory.0.join("file").join("admin.token"), directory.0.join("admin.token")] {
            let refused = TokenFile::write_to(path.clone(), &AdminToken::generate().unwrap()).unwrap_err();
            assert!(refused.contains(&path.display().to_string()), "{refused}");
            assert!(refused.contains("admin_token_file") && refused.contains("MICRORTI_TOKEN_DIRECTORY"));
        }
        let mut names = directory.names();
        names.sort();
        assert_eq!(names, ["admin.token", "file"], "no temporary file is left");
    }
}
