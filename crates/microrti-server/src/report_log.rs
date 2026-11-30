//! The service report logs of the engine as files (IEEE 1516.1-2025, 11.5.2).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use microrti_engine::ServiceReportLog;
use tracing::warn;

/// Writes the service report log of each federate to a file of its own in one directory. The
/// designator of a log, which the RTI gives in the MOM attribute `HLAreportServiceFile`, is the path of
/// its file.
///
/// The directory is created when the first log is opened. A file is named after the federation
/// execution, the federate and its handle; a file of that name left by an earlier federate is replaced.
/// A log that cannot be written is reported in the log of the server and otherwise ignored: the
/// federation execution goes on.
#[derive(Clone, Debug)]
pub struct FileServiceReportLog {
    directory: PathBuf,
}

impl FileServiceReportLog {
    /// Logs in `directory`.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        FileServiceReportLog { directory: directory.into() }
    }

    /// The directory of the logs.
    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

/// A name chosen by a federate as part of a file name: letters, digits, `-` and `_` stay, every other
/// character becomes `%` and its code point in hexadecimal.
fn escaped(name: &str) -> String {
    let mut text = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            text.push(character);
        } else {
            text.push_str(&format!("%{:X}", u32::from(character)));
        }
    }
    text
}

impl ServiceReportLog for FileServiceReportLog {
    fn open(
        &mut self,
        federation: &str,
        federate_name: &str,
        federate_handle: u32,
        initial_record: &str,
    ) -> String {
        let file = format!("{}.{}.{federate_handle}.log", escaped(federation), escaped(federate_name));
        let path = self.directory.join(file);
        let written = std::fs::create_dir_all(&self.directory)
            .and_then(|()| File::create(&path))
            .and_then(|mut file| file.write_all(initial_record.as_bytes()));
        if let Err(error) = written {
            warn!(file = %path.display(), %error, "cannot create the service report log");
        }
        path.display().to_string()
    }

    fn append(&mut self, designator: &str, record: &str) {
        let written = OpenOptions::new()
            .append(true)
            .open(designator)
            .and_then(|mut file| file.write_all(record.as_bytes()));
        if let Err(error) = written {
            warn!(file = designator, %error, "cannot write to the service report log");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_is_a_file_named_after_its_federate_and_grows_record_by_record() {
        let directory =
            std::env::temp_dir().join(format!("microrti-report-log-{}", std::process::id())).join("logs");
        let mut log = FileServiceReportLog::new(&directory);
        let designator = log.open("Lunch / 1", "Chef", 3, "{initial}");
        assert_eq!(designator, directory.join("Lunch%20%2F%201.Chef.3.log").display().to_string());
        log.append(&designator, "{one}");
        log.append(&designator, "{two}");
        assert_eq!(std::fs::read_to_string(&designator).unwrap(), "{initial}{one}{two}");
        // The log of a later federate of the same name and handle starts again.
        assert_eq!(log.open("Lunch / 1", "Chef", 3, "{again}"), designator);
        assert_eq!(std::fs::read_to_string(&designator).unwrap(), "{again}");
        // Nothing to write to: no panic, nothing created.
        log.append(&directory.join("missing.log").display().to_string(), "{lost}");
        assert!(!directory.join("missing.log").exists());
        std::fs::remove_dir_all(directory.parent().unwrap()).unwrap();
    }
}
