//! Federation saves as files (IEEE 1516.1-2025, 4.1.2): the [`SnapshotStore`] of the server.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use microrti_engine::{SnapshotError, SnapshotStore};
use tracing::{debug, info, warn};

/// Extension of the file of a save.
const EXTENSION: &str = "snapshot";

/// Longest part of a file name taken from the federation execution name or from the save label.
const READABLE_LENGTH: usize = 40;

/// Device names that Windows reserves, with or without an extension.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Makes the names of the temporary files of this process unique.
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Keeps every federation save in a file of its own in one directory, so that saves outlive the
/// federation execution and the RTI process (4.1.2).
///
/// A file holds the bytes the engine hands over, unchanged: the snapshot format, its version and the
/// checksum that ends it are the engine's, and a snapshot the engine cannot read, damaged or of another
/// format, is refused by Request Federation Restore (4.28).
///
/// The key of a save, the federation execution name and the save label, is chosen by federates and may
/// hold anything. The file name never derives a path from it: it is made of a readable part (letters,
/// digits, `-` and `_` of both names, the other characters replaced by `_`, each name cut to 40
/// characters) and the SHA-256 of the exact key in hexadecimal, for example
/// `Lunch.S.3b4c…e1.snapshot`. Two keys thus have different files even on a file system that ignores case,
/// and a name stays short whatever the length of the key.
///
/// A save is written to a hidden temporary file in the same directory, synchronized, then renamed over
/// the previous file of the same key: a reader sees the old save or the new one, never a part. A save that
/// cannot be written or read is reported in the log of the server and to the engine, which tells the
/// federates (`RTI_UNABLE_TO_SAVE`, or a negative Confirm Federation Restoration Request).
#[derive(Clone, Debug)]
pub struct FileSnapshotStore {
    directory: PathBuf,
}

impl FileSnapshotStore {
    /// Saves in `directory`: creates it when it is missing and checks that a file can be written in it.
    pub fn open(directory: impl Into<PathBuf>) -> io::Result<FileSnapshotStore> {
        let directory = directory.into();
        let shown = directory.display();
        if directory.exists() && !directory.is_dir() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{shown} is not a directory")));
        }
        fs::create_dir_all(&directory).map_err(|error| {
            io::Error::new(error.kind(), format!("cannot create the directory {shown}: {error}"))
        })?;
        probe(&directory).map_err(|error| {
            io::Error::new(error.kind(), format!("cannot write in the directory {shown}: {error}"))
        })?;
        Ok(FileSnapshotStore { directory })
    }

    /// What [`FileSnapshotStore::open`] would refuse, found without creating any directory: `directory`
    /// is a directory in which a file can be written, or it is missing and its nearest existing ancestor
    /// is a directory in which a file can be written, so that it can be created. As `open` does, a
    /// hidden probe file is written and removed at once. The answer holds for the user who runs the
    /// check, at the time of the check (`microrti check-config`).
    pub fn check(directory: impl AsRef<Path>) -> io::Result<()> {
        let directory = directory.as_ref();
        let shown = directory.display();
        if fs::symlink_metadata(directory).is_ok() {
            if !directory.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{shown} is not a directory"),
                ));
            }
            return probe(directory).map_err(|error| {
                io::Error::new(error.kind(), format!("cannot write in the directory {shown}: {error}"))
            });
        }
        let cannot_create = |kind, reason: String| {
            io::Error::new(kind, format!("cannot create the directory {shown}: {reason}"))
        };
        // The first directory to create goes into the nearest ancestor that exists; a relative path
        // without one starts in the working directory.
        let ancestor = directory
            .ancestors()
            .skip(1)
            .map(|path| if path.as_os_str().is_empty() { Path::new(".") } else { path })
            .find(|path| fs::symlink_metadata(path).is_ok())
            .unwrap_or(Path::new("."));
        if !ancestor.is_dir() {
            let reason = format!("{} is not a directory", ancestor.display());
            return Err(cannot_create(io::ErrorKind::NotADirectory, reason));
        }
        probe(ancestor).map_err(|error| {
            cannot_create(error.kind(), format!("cannot write in {}: {error}", ancestor.display()))
        })
    }

    /// The directory of the saves.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The file that holds, or would hold, the save `label` of the federation execution `federation`.
    pub fn path_of(&self, federation: &str, label: &str) -> PathBuf {
        self.directory.join(file_name(federation, label))
    }

    fn write(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        // The directory may have been removed since the start; a file in its place is an error.
        fs::create_dir_all(&self.directory)?;
        let final_name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let temporary = self.directory.join(temporary_name(&final_name));
        let written = File::create(&temporary).and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        });
        let renamed = written.and_then(|()| fs::rename(&temporary, path));
        if renamed.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        renamed?;
        // Makes the rename itself durable where the system allows it; a failure changes nothing above.
        if let Ok(directory) = File::open(&self.directory) {
            let _ = directory.sync_all();
        }
        Ok(())
    }
}

/// Writes a hidden file in `directory` and removes it: can the process write there?
fn probe(directory: &Path) -> io::Result<()> {
    let probe = directory.join(temporary_name("probe"));
    let written = File::create(&probe).and_then(|mut file| file.write_all(b"probe"));
    let _ = fs::remove_file(&probe);
    written
}

/// The name of a hidden temporary file for `name`, unique in this process and among processes.
fn temporary_name(name: &str) -> String {
    let unique = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    format!(".{name}.{}-{unique}.tmp", std::process::id())
}

/// The file name of the save with this key: see [`FileSnapshotStore`].
fn file_name(federation: &str, label: &str) -> String {
    let mut readable_federation = readable(federation);
    if RESERVED.iter().any(|reserved| readable_federation.eq_ignore_ascii_case(reserved)) {
        readable_federation.push('_');
    }
    format!("{readable_federation}.{}.{}.{EXTENSION}", readable(label), key_digest(federation, label))
}

/// The letters, digits, `-` and `_` of a name, every other character as `_`, at most
/// [`READABLE_LENGTH`] characters; `_` for the empty name.
fn readable(name: &str) -> String {
    let text: String = name
        .chars()
        .take(READABLE_LENGTH)
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect();
    if text.is_empty() { "_".to_owned() } else { text }
}

/// SHA-256 of the key, the length of the federation execution name first so that the boundary between
/// the two names is part of it, in lower-case hexadecimal.
fn key_digest(federation: &str, label: &str) -> String {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    context.update(&(federation.len() as u64).to_be_bytes());
    context.update(federation.as_bytes());
    context.update(label.as_bytes());
    context.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn storage_error(what: &str, path: &Path, error: &io::Error) -> SnapshotError {
    SnapshotError::Storage(format!("cannot {what} {}: {error}", path.display()))
}

impl SnapshotStore for FileSnapshotStore {
    fn store(&mut self, federation: &str, label: &str, bytes: &[u8]) -> Result<(), SnapshotError> {
        let path = self.path_of(federation, label);
        match self.write(&path, bytes) {
            Ok(()) => {
                info!(%federation, %label, file = %path.display(), "federation save written");
                Ok(())
            }
            Err(error) => {
                warn!(%federation, %label, file = %path.display(), %error, "cannot write the federation save");
                Err(storage_error("write", &path, &error))
            }
        }
    }

    fn load(&self, federation: &str, label: &str) -> Result<Option<Vec<u8>>, SnapshotError> {
        let path = self.path_of(federation, label);
        match fs::read(&path) {
            Ok(bytes) => {
                info!(%federation, %label, file = %path.display(), "federation save read");
                Ok(Some(bytes))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                debug!(%federation, %label, file = %path.display(), "no such federation save");
                Ok(None)
            }
            Err(error) => {
                warn!(%federation, %label, file = %path.display(), %error, "cannot read the federation save");
                Err(storage_error("read", &path, &error))
            }
        }
    }

    fn exists(&self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        let path = self.path_of(federation, label);
        match fs::metadata(&path) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(storage_error("inspect", &path, &error)),
        }
    }

    fn delete(&mut self, federation: &str, label: &str) -> Result<bool, SnapshotError> {
        let path = self.path_of(federation, label);
        match fs::remove_file(&path) {
            Ok(()) => {
                info!(%federation, %label, file = %path.display(), "federation save deleted");
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(storage_error("delete", &path, &error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_is_readable_bounded_and_free_of_separators() {
        let name = file_name("Lunch", "S");
        assert!(name.starts_with("Lunch.S.") && name.ends_with(".snapshot"), "{name}");
        assert_eq!(name.len(), "Lunch.S.".len() + 64 + ".snapshot".len(), "{name}");
        // The digest of the empty federation name and the label "S" differs from the reverse.
        assert_ne!(key_digest("", "S"), key_digest("S", ""));
        assert_ne!(key_digest("ab", "c"), key_digest("a", "bc"));
        assert_eq!(file_name("", "").split('.').take(2).collect::<Vec<_>>(), ["_", "_"]);
        assert!(file_name("con", "x").starts_with("con_."), "a device name of Windows is avoided");
        let long = "x".repeat(10_000);
        assert!(file_name(&long, &long).len() < 200);
        for dangerous in ["../../etc/passwd", "/", "..", "a\\b", "C:\\Windows", "a\0b", "日本語 ✓"] {
            let name = file_name(dangerous, dangerous);
            assert!(!name.contains(['/', '\\', ':', '\0']) && !name.starts_with('.'), "{name}");
        }
        assert_eq!(readable("é/a"), "__a", "one replacement per character");
    }

    #[test]
    fn check_finds_what_open_refuses_and_creates_nothing() {
        let base = std::env::temp_dir().join(format!("microrti-save-check-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir(&base).unwrap();
        let entries = || fs::read_dir(&base).unwrap().count();

        // A directory that exists, and one that can be created: nothing is left behind.
        FileSnapshotStore::check(&base).unwrap();
        let missing = base.join("a").join("b");
        FileSnapshotStore::check(&missing).unwrap();
        assert_eq!(entries(), 0, "no probe file, no directory");

        // A file, and a directory that would have to be created below a file.
        let file = base.join("file");
        fs::write(&file, "").unwrap();
        let error = FileSnapshotStore::check(&file).unwrap_err().to_string();
        assert_eq!(error, format!("{} is not a directory", file.display()));
        let below = file.join("saves");
        let error = FileSnapshotStore::check(&below).unwrap_err().to_string();
        let expected =
            format!("cannot create the directory {}: {} is not a directory", below.display(), file.display());
        assert_eq!(error, expected);
        // `open` refuses the same paths.
        assert!(FileSnapshotStore::open(&file).is_err() && FileSnapshotStore::open(&below).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
