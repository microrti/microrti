//! Where each effective setting came from: its default, the RID file, the environment or the command line.
//! The administration API shows it next to every value (`GET /v1/server/settings`).

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// The origin of one effective setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SettingSource {
    /// Nobody set it: the default applies.
    #[default]
    Default,
    /// The RID file (or a RID text given in code).
    Rid,
    /// An environment variable of the server process, named by the RID or the command line (a password or
    /// a token), or the log filter of `RUST_LOG`.
    Environment,
    /// An option of the command line, or another override laid over the RID file.
    CommandLine,
}

impl SettingSource {
    /// `default`, `rid`, `environment` or `command_line`.
    pub const fn as_str(self) -> &'static str {
        match self {
            SettingSource::Default => "default",
            SettingSource::Rid => "rid",
            SettingSource::Environment => "environment",
            SettingSource::CommandLine => "command_line",
        }
    }
}

impl fmt::Display for SettingSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where the effective settings came from: the RID file, and the source of each setting by its RID key
/// (`log_level`, `authorization.password`, `admin.listen`...).
///
/// It is a description of the settings, not a setting: two [`super::ServerSettings`] with the same values
/// are equal whatever their provenance, so this type compares equal to any other.
#[derive(Clone, Debug, Default)]
pub struct Provenance {
    rid_file: Option<PathBuf>,
    sources: BTreeMap<String, SettingSource>,
}

impl PartialEq for Provenance {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Provenance {
    /// The RID file the settings were read from, if any.
    pub fn rid_file(&self) -> Option<&Path> {
        self.rid_file.as_deref()
    }

    /// Records the RID file.
    pub fn set_rid_file(&mut self, file: Option<PathBuf>) {
        self.rid_file = file;
    }

    /// The source of a setting, by its RID key; [`SettingSource::Default`] for a key nobody set.
    pub fn source(&self, key: &str) -> SettingSource {
        self.sources.get(key).copied().unwrap_or_default()
    }

    /// Records the source of a setting.
    pub fn set(&mut self, key: impl Into<String>, source: SettingSource) {
        self.sources.insert(key.into(), source);
    }

    /// Every setting whose source is not the default, by key.
    pub fn sources(&self) -> impl Iterator<Item = (&str, SettingSource)> {
        self.sources.iter().map(|(key, source)| (key.as_str(), *source))
    }
}
