//! Errors of this crate and their mapping to the RTI exceptions of 4.5.5 and 4.11.5.

use std::fmt;

use microrti_core::{ExceptionKind, RtiError};

/// How a module is used: as a FOM module or as the MIM of a federation execution.
///
/// The role selects between the `...FOM` and the `...MIM` exceptions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModuleRole {
    /// A FOM module supplied to Create Federation Execution or Join Federation Execution.
    Fom,
    /// The MIM supplied to Create Federation Execution.
    Mim,
}

impl fmt::Display for ModuleRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ModuleRole::Fom => "FOM module",
            ModuleRole::Mim => "MIM",
        })
    }
}

/// Everything that can go wrong while locating, reading, validating or merging a module.
///
/// Classification used by this crate (the standard only names the exceptions):
///
/// * `CouldNotOpen`: the designator could not be resolved to content (file missing, URL unreachable).
/// * `ErrorReading`: content was obtained but is not a readable XML document (I/O error, unsupported or
///   broken character encoding, not well-formed, truncated).
/// * `Invalid`: a well-formed XML document that is not a compliant module on its own (wrong root element
///   or namespace, missing mandatory elements, illegal values, duplicate names).
/// * `Inconsistent`: valid modules that cannot be combined with the current FDD or with each other
///   (the rejection rules of 4.1.4.1, classes left without a full definition, unresolved references).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FomError {
    /// The module could not be located or opened.
    #[error("could not open {role} '{designator}': {reason}")]
    CouldNotOpen {
        /// FOM module or MIM.
        role: ModuleRole,
        /// Designator of the module.
        designator: String,
        /// What failed.
        reason: String,
    },
    /// The module content could not be read as an XML document.
    #[error("error reading {role} '{designator}': {reason}")]
    ErrorReading {
        /// FOM module or MIM.
        role: ModuleRole,
        /// Designator of the module.
        designator: String,
        /// What failed.
        reason: String,
    },
    /// The module is not a compliant OMT module.
    #[error("invalid {role} '{designator}': {path}: {reason}")]
    Invalid {
        /// FOM module or MIM.
        role: ModuleRole,
        /// Designator of the module.
        designator: String,
        /// The offending element, for example `attribute HLAobjectRoot.Food.Drink.NumberCups`.
        path: String,
        /// What is wrong.
        reason: String,
    },
    /// The module conflicts with the current FDD or with another module of the same service call.
    #[error("FOM module '{designator}' is inconsistent with the current FDD: {path}: {reason}")]
    Inconsistent {
        /// Designator of the rejected module.
        designator: String,
        /// The offending element.
        path: String,
        /// The conflict, with both values where two definitions disagree.
        reason: String,
    },
    /// A user-supplied MIM uses the designator reserved for the standard MIM (4.5).
    #[error("the MIM designator shall not be \"HLAstandardMIM\"")]
    DesignatorIsHlaStandardMim,
}

impl FomError {
    /// The RTI exception the caller has to raise for this error.
    pub fn kind(&self) -> ExceptionKind {
        match self {
            FomError::CouldNotOpen { role: ModuleRole::Fom, .. } => ExceptionKind::CouldNotOpenFOM,
            FomError::CouldNotOpen { role: ModuleRole::Mim, .. } => ExceptionKind::CouldNotOpenMIM,
            FomError::ErrorReading { role: ModuleRole::Fom, .. } => ExceptionKind::ErrorReadingFOM,
            FomError::ErrorReading { role: ModuleRole::Mim, .. } => ExceptionKind::ErrorReadingMIM,
            FomError::Invalid { role: ModuleRole::Fom, .. } => ExceptionKind::InvalidFOM,
            FomError::Invalid { role: ModuleRole::Mim, .. } => ExceptionKind::InvalidMIM,
            FomError::Inconsistent { .. } => ExceptionKind::InconsistentFOM,
            FomError::DesignatorIsHlaStandardMim => ExceptionKind::DesignatorIsHLAstandardMIM,
        }
    }

    /// Designator of the module the error is about (`"HLAstandardMIM"` for the designator error).
    pub fn designator(&self) -> &str {
        match self {
            FomError::CouldNotOpen { designator, .. }
            | FomError::ErrorReading { designator, .. }
            | FomError::Invalid { designator, .. }
            | FomError::Inconsistent { designator, .. } => designator,
            FomError::DesignatorIsHlaStandardMim => crate::STANDARD_MIM_DESIGNATOR,
        }
    }

    /// Re-labels an error that was raised while handling the MIM argument of Create Federation Execution,
    /// so that [`FomError::kind`] gives the `...MIM` exceptions. There is no "inconsistent MIM" exception:
    /// an inconsistency becomes an invalid MIM.
    pub fn into_mim(self) -> FomError {
        match self {
            FomError::CouldNotOpen { designator, reason, .. } => {
                FomError::CouldNotOpen { role: ModuleRole::Mim, designator, reason }
            }
            FomError::ErrorReading { designator, reason, .. } => {
                FomError::ErrorReading { role: ModuleRole::Mim, designator, reason }
            }
            FomError::Invalid { designator, path, reason, .. } => {
                FomError::Invalid { role: ModuleRole::Mim, designator, path, reason }
            }
            FomError::Inconsistent { designator, path, reason } => {
                FomError::Invalid { role: ModuleRole::Mim, designator, path, reason }
            }
            FomError::DesignatorIsHlaStandardMim => FomError::DesignatorIsHlaStandardMim,
        }
    }
}

impl From<FomError> for RtiError {
    fn from(error: FomError) -> Self {
        RtiError::new(error.kind(), error.to_string())
    }
}
