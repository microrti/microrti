//! RTI exceptions of IEEE 1516.1-2025.
//!
//! The list of exception names is derived from the normative Java API (`hla.rti1516_2025.exceptions`),
//! Reprinted with permission from IEEE 1516.1(TM)-2025. Over the Federate Protocol an exception travels
//! as its simple name plus a free-form detail string (`ExceptionData`).

use microrti_proto::ExceptionData;
use serde::{Deserialize, Serialize};

macro_rules! exception_kinds {
    ($($name:ident),+ $(,)?) => {
        /// Every exception an HLA 4 RTI can raise, identified by its standard name.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[allow(missing_docs)]
        pub enum ExceptionKind {
            $($name,)+
        }

        impl ExceptionKind {
            /// All exception kinds, in alphabetical order.
            pub const ALL: &'static [ExceptionKind] = &[$(ExceptionKind::$name,)+];

            /// Standard name of the exception (the simple class name of the Java and C++ APIs).
            pub const fn name(self) -> &'static str {
                match self {
                    $(ExceptionKind::$name => stringify!($name),)+
                }
            }

            /// Looks an exception up by its standard name.
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($name) => Some(ExceptionKind::$name),)+
                    _ => None,
                }
            }
        }
    };
}

exception_kinds! {
    AlreadyConnected,
    AsynchronousDeliveryAlreadyDisabled,
    AsynchronousDeliveryAlreadyEnabled,
    AttributeAcquisitionWasNotRequested,
    AttributeAlreadyBeingAcquired,
    AttributeAlreadyBeingChanged,
    AttributeAlreadyBeingDivested,
    AttributeAlreadyOwned,
    AttributeDivestitureWasNotRequested,
    AttributeNotDefined,
    AttributeNotOwned,
    AttributeNotPublished,
    CallNotAllowedFromWithinCallback,
    ConnectionFailed,
    CouldNotCreateLogicalTimeFactory,
    CouldNotDecode,
    CouldNotEncode,
    CouldNotOpenFOM,
    CouldNotOpenMIM,
    DeletePrivilegeNotHeld,
    DesignatorIsHLAstandardMIM,
    ErrorReadingFOM,
    ErrorReadingMIM,
    FederateAlreadyExecutionMember,
    FederateHandleNotKnown,
    FederateHasNotBegunSave,
    FederateInternalError,
    FederateIsExecutionMember,
    FederateNameAlreadyInUse,
    FederateNotExecutionMember,
    FederateOwnsAttributes,
    FederateServiceInvocationsAreBeingReportedViaMOM,
    FederateUnableToUseTime,
    FederatesCurrentlyJoined,
    FederationExecutionAlreadyExists,
    FederationExecutionDoesNotExist,
    IllegalName,
    IllegalTimeArithmetic,
    InTimeAdvancingState,
    InconsistentFOM,
    InteractionClassAlreadyBeingChanged,
    InteractionClassNotDefined,
    InteractionClassNotPublished,
    InteractionParameterNotDefined,
    InvalidAttributeHandle,
    InvalidCredentials,
    InvalidDimensionHandle,
    InvalidFOM,
    InvalidFederateHandle,
    InvalidInteractionClassHandle,
    InvalidLogicalTime,
    InvalidLogicalTimeInterval,
    InvalidLookahead,
    InvalidMIM,
    InvalidMessageRetractionHandle,
    InvalidObjectClassHandle,
    InvalidObjectInstanceHandle,
    InvalidOrderName,
    InvalidOrderType,
    InvalidParameterHandle,
    InvalidRangeBound,
    InvalidRegion,
    InvalidRegionContext,
    InvalidResignAction,
    InvalidServiceGroup,
    InvalidTransportationName,
    InvalidTransportationTypeHandle,
    InvalidUpdateRateDesignator,
    LogicalTimeAlreadyPassed,
    MessageCanNoLongerBeRetracted,
    NameNotFound,
    NameSetWasEmpty,
    NoAcquisitionPending,
    NotConnected,
    ObjectClassNotDefined,
    ObjectClassNotPublished,
    ObjectInstanceNameInUse,
    ObjectInstanceNameNotReserved,
    ObjectInstanceNotKnown,
    OwnershipAcquisitionPending,
    RTIinternalError,
    RegionDoesNotContainSpecifiedDimension,
    RegionInUseForUpdateOrSubscription,
    RegionNotCreatedByThisFederate,
    ReportServiceInvocationsAreSubscribed,
    RequestForTimeConstrainedPending,
    RequestForTimeRegulationPending,
    RestoreInProgress,
    RestoreNotInProgress,
    RestoreNotRequested,
    SaveInProgress,
    SaveNotInProgress,
    SaveNotInitiated,
    SynchronizationPointLabelNotAnnounced,
    TimeConstrainedAlreadyEnabled,
    TimeConstrainedIsNotEnabled,
    TimeRegulationAlreadyEnabled,
    TimeRegulationIsNotEnabled,
    Unauthorized,
    UnsupportedCallbackModel,
}

impl std::fmt::Display for ExceptionKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// An RTI exception: a standard [`ExceptionKind`] plus a human readable detail message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{kind}: {message}")]
pub struct RtiError {
    /// Which standard exception this is.
    pub kind: ExceptionKind,
    /// Free-form details for humans; never parsed.
    pub message: String,
}

/// Result type of every RTI service.
pub type RtiResult<T> = Result<T, RtiError>;

impl RtiError {
    /// Creates an exception of the given kind.
    pub fn new(kind: ExceptionKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }

    /// Shorthand for an `RTIinternalError`.
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ExceptionKind::RTIinternalError, message)
    }

    /// Standard name of the exception.
    pub fn name(&self) -> &'static str {
        self.kind.name()
    }

    /// Converts the exception to its Federate Protocol representation.
    pub fn to_exception_data(&self) -> ExceptionData {
        ExceptionData { exception_name: self.kind.name().to_owned(), details: self.message.clone() }
    }

    /// Rebuilds an exception from its Federate Protocol representation. Unknown names (which a conforming
    /// peer never sends) map to `RTIinternalError` and keep the original name in the message.
    pub fn from_exception_data(data: &ExceptionData) -> Self {
        match ExceptionKind::from_name(&data.exception_name) {
            Some(kind) => Self::new(kind, data.details.clone()),
            None => Self::internal(format!("unknown exception {}: {}", data.exception_name, data.details)),
        }
    }
}

impl From<RtiError> for ExceptionData {
    fn from(e: RtiError) -> Self {
        ExceptionData { exception_name: e.kind.name().to_owned(), details: e.message }
    }
}

impl From<ExceptionData> for RtiError {
    fn from(data: ExceptionData) -> Self {
        Self::from_exception_data(&data)
    }
}

impl From<ExceptionKind> for RtiError {
    fn from(kind: ExceptionKind) -> Self {
        Self::new(kind, String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_roundtrip() {
        assert_eq!(ExceptionKind::ALL.len(), 100);
        for k in ExceptionKind::ALL {
            assert_eq!(ExceptionKind::from_name(k.name()), Some(*k));
        }
        assert_eq!(ExceptionKind::RTIinternalError.name(), "RTIinternalError");
        assert_eq!(ExceptionKind::from_name("NoSuchThing"), None);
    }

    #[test]
    fn exception_data_roundtrip() {
        let e = RtiError::new(ExceptionKind::FederateNotExecutionMember, "join first");
        let d: ExceptionData = e.clone().into();
        assert_eq!(d.exception_name, "FederateNotExecutionMember");
        assert_eq!(RtiError::from(d), e);
        let unknown = ExceptionData { exception_name: "Weird".into(), details: "x".into() };
        assert_eq!(RtiError::from(unknown).kind, ExceptionKind::RTIinternalError);
    }

    #[test]
    fn serde_roundtrip() {
        let e = RtiError::new(ExceptionKind::InvalidLookahead, "negative");
        let bytes = postcard::to_stdvec(&e).unwrap();
        assert_eq!(postcard::from_bytes::<RtiError>(&bytes).unwrap(), e);
    }
}
