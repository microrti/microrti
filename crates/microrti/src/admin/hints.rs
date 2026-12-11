//! What to do about an exception a service raised: a hint per exception kind, in the words of this server.
//! The event log gives it with every `service_exception`, and so do the exceptions of a federate.
//!
//! A hint reads as well in a page as in a terminal: the command of `microrti-cli` that helps, when there is
//! one, goes beside it. Its capitals (`F`, `H`...) are for its reader to replace: a name that comes from a
//! federate has no place in a line that is made to be pasted into a shell.

use microrti_core::ExceptionKind;

/// What to do, and the command that helps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hint {
    pub(crate) text: &'static str,
    pub(crate) command: Option<&'static str>,
}

const fn hint(text: &'static str) -> Option<Hint> {
    Some(Hint { text, command: None })
}

const fn with(text: &'static str, command: &'static str) -> Option<Hint> {
    Some(Hint { text, command: Some(command) })
}

/// The hint for an exception, by its standard name; `None` when there is nothing better to say than the
/// message.
pub(crate) fn for_exception(exception: &str) -> Option<Hint> {
    for_kind(ExceptionKind::from_name(exception)?)
}

fn for_kind(kind: ExceptionKind) -> Option<Hint> {
    use ExceptionKind as K;

    const FOM: &str = "microrti-cli federation fom F";
    const FEDERATION: &str = "microrti-cli federation show F";
    const FEDERATES: &str = "microrti-cli federates list F";
    const TIME: &str = "microrti-cli federation time F";
    const OBJECTS: &str = "microrti-cli federation objects F";
    const OBJECT: &str = "microrti-cli federation object F O";
    const KNOWN: &str = "microrti-cli federate objects F H";
    const DECLARATIONS: &str = "microrti-cli federate declarations F H";
    const REGIONS: &str = "microrti-cli federate ddm F H";
    const POINTS: &str = "microrti-cli federation sync-points F";

    match kind {
        // Federation management.
        K::NotConnected => hint("the federate must call Connect first"),
        K::AlreadyConnected => hint("the federate is connected already: call Disconnect before Connect"),
        K::Unauthorized | K::InvalidCredentials => hint(
            "check the credentials the federate sends (HLAplainTextPassword) against [authorization] in the RID",
        ),
        K::CallNotAllowedFromWithinCallback => hint(
            "a callback is under way: call the service once it has returned, from another thread for example",
        ),
        K::FederateNotExecutionMember => {
            hint("the federate must join a federation execution first (Join Federation Execution)")
        }
        K::FederateAlreadyExecutionMember => {
            hint("the federate is joined already: resign before joining again")
        }
        K::FederateIsExecutionMember => {
            hint("the federate must resign (Resign Federation Execution) before it disconnects")
        }
        K::FederationExecutionDoesNotExist => with(
            "check the name, capitals included; Create Federation Execution makes it",
            "microrti-cli federations list",
        ),
        K::FederationExecutionAlreadyExists => hint("another federate created it already: join it instead"),
        K::FederatesCurrentlyJoined => with(
            "every federate must resign first, or the administrator destroys it and resigns them all",
            "microrti-cli federation destroy F --yes --force --resign-action A",
        ),
        K::FederateNameAlreadyInUse => with(
            "choose another federate name, or give none and let the RTI choose one; a federate that is started \
             again keeps its name in use until its former session ends",
            FEDERATES,
        ),
        K::FederateOwnsAttributes => with(
            "the federate still owns attributes: resign with an action that divests them or deletes the objects",
            KNOWN,
        ),
        K::CouldNotOpenFOM | K::CouldNotOpenMIM => hint(
            "check that the RTI can read the module: its URL, fom_urls and fom_url_directory in the RID, or send \
             the content of the module instead",
        ),
        K::ErrorReadingFOM | K::ErrorReadingMIM | K::InvalidFOM | K::InvalidMIM => {
            hint("check the module against the OMT schema")
        }
        K::InconsistentFOM => with(
            "the module contradicts those already in the federation execution: compare what they both define",
            "microrti-cli federation modules F",
        ),
        K::DesignatorIsHLAstandardMIM => {
            hint("the standard MIM is the one there is without a MIM: give none")
        }
        K::CouldNotCreateLogicalTimeFactory => hint("use HLAinteger64Time or HLAfloat64Time"),
        K::SynchronizationPointLabelNotAnnounced => with(
            "the label was not announced to this federate, or the federation is synchronized there",
            POINTS,
        ),
        K::SaveInProgress => with("a federation save is in progress: wait for Federation Saved", FEDERATION),
        K::RestoreInProgress => {
            with("a federation restore is in progress: wait for Federation Restored", FEDERATION)
        }
        K::SaveNotInitiated => hint("wait for Initiate Federate Save before Federate Save Begun"),
        K::FederateHasNotBegunSave => hint("call Federate Save Begun before Federate Save Complete"),
        K::RestoreNotRequested => hint("wait for Initiate Federate Restore before Federate Restore Complete"),
        K::SaveNotInProgress | K::RestoreNotInProgress => {
            hint("there is nothing to abort: it has ended already")
        }
        K::FederateUnableToUseTime => with(
            "a save at a time needs a time-regulating federate, or one that another regulating federate bounds",
            TIME,
        ),

        // Names and handles.
        K::ObjectClassNotDefined
        | K::InteractionClassNotDefined
        | K::AttributeNotDefined
        | K::InteractionParameterNotDefined => with(
            "the FOM of the federation execution does not have it: check the class it belongs to, and the modules \
             the federate gave",
            FOM,
        ),
        K::NameNotFound => with("the FOM has no such name: check its spelling, capitals included", FOM),
        K::InvalidObjectClassHandle
        | K::InvalidInteractionClassHandle
        | K::InvalidAttributeHandle
        | K::InvalidParameterHandle
        | K::InvalidDimensionHandle => with(
            "use the handles this federation execution gives (Get Object Class Handle...): they are not the same \
             in another one",
            FOM,
        ),
        K::InvalidFederateHandle | K::FederateHandleNotKnown => {
            with("no federate has this handle, or it has left", FEDERATES)
        }
        K::InvalidUpdateRateDesignator => with("use one of the update rates of the FOM", FOM),
        K::IllegalName => hint("a name is not empty and does not start with HLA"),
        K::NameSetWasEmpty => hint("give one name at least"),

        // Declarations and objects.
        K::ObjectClassNotPublished | K::InteractionClassNotPublished | K::AttributeNotPublished => {
            with("publish the class (and its attributes) before using it", DECLARATIONS)
        }
        K::ObjectInstanceNameNotReserved => hint(
            "reserve the name (Reserve Object Instance Name) and wait for Object Instance Name Reservation \
             Succeeded before registering the instance",
        ),
        K::ObjectInstanceNameInUse => with("another object instance has this name: choose another", OBJECTS),
        K::ObjectInstanceNotKnown | K::InvalidObjectInstanceHandle => with(
            "the federate does not know this instance: it must have registered or discovered it, and it may be \
             deleted since",
            KNOWN,
        ),
        K::DeletePrivilegeNotHeld => with(
            "only the owner of HLAprivilegeToDeleteObject deletes the instance: acquire it first",
            OBJECT,
        ),
        K::FederateServiceInvocationsAreBeingReportedViaMOM | K::ReportServiceInvocationsAreSubscribed => {
            hint(
                "a federate does not both report its service invocations and subscribe to their reports: turn the \
             Service Reporting switch off, or unsubscribe",
            )
        }

        // Ownership.
        K::AttributeNotOwned => with("check who owns the attribute", OBJECT),
        K::AttributeAlreadyOwned | K::AttributeAlreadyBeingAcquired | K::AttributeAlreadyBeingDivested => {
            with("check the ownership of the attribute", OBJECT)
        }
        K::OwnershipAcquisitionPending => with(
            "the federate is acquiring attributes: wait for the end of it, or cancel it (Cancel Attribute Ownership \
             Acquisition, or a resign action that cancels)",
            KNOWN,
        ),
        K::AttributeAcquisitionWasNotRequested
        | K::AttributeDivestitureWasNotRequested
        | K::NoAcquisitionPending => {
            with("nothing is pending for this attribute: it was not asked for, or it has ended", OBJECT)
        }

        // Time.
        K::InTimeAdvancingState => {
            with("a time advance is pending: wait for Time Advance Grant before asking again", TIME)
        }
        K::RequestForTimeRegulationPending | K::RequestForTimeConstrainedPending => {
            hint("a request is pending: wait for Time Regulation Enabled or Time Constrained Enabled")
        }
        K::TimeRegulationAlreadyEnabled
        | K::TimeConstrainedAlreadyEnabled
        | K::AsynchronousDeliveryAlreadyEnabled
        | K::AsynchronousDeliveryAlreadyDisabled => hint("nothing to do: it is so already"),
        K::TimeRegulationIsNotEnabled | K::TimeConstrainedIsNotEnabled => with("enable it first", TIME),
        K::LogicalTimeAlreadyPassed | K::InvalidLogicalTime => with(
            "the time must not be earlier than the logical time of the federate (plus its lookahead when it is \
             time-regulating), and is of the time representation of the federation execution",
            TIME,
        ),
        K::InvalidLookahead => hint("the lookahead must not be negative"),
        K::MessageCanNoLongerBeRetracted => {
            hint("the time of the message may be reached already: retract it earlier")
        }

        // Regions.
        K::InvalidRegion | K::RegionNotCreatedByThisFederate => {
            with("a federate only uses the regions it has created, until it deletes them", REGIONS)
        }
        K::InvalidRegionContext => {
            with("the FOM must make the dimensions of the region available to the class or attribute", FOM)
        }
        K::RegionDoesNotContainSpecifiedDimension => {
            with("the region was created without this dimension", REGIONS)
        }
        K::RegionInUseForUpdateOrSubscription => {
            with("unassociate the region and unsubscribe from it before deleting it", REGIONS)
        }
        K::InvalidRangeBound => with(
            "the lower bound must be below the upper one, and both within the upper bound of the dimension",
            FOM,
        ),

        K::RTIinternalError => hint("see the log of the server"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names are those of the standard: the table is written with them, and the compiler checks it.
    #[test]
    fn hints_are_found_by_the_name_of_an_exception() {
        let found = for_exception("AttributeNotOwned").unwrap();
        assert_eq!(found.command, Some("microrti-cli federation object F O"));
        assert!(for_exception("InteractionParameterNotDefined").is_some());
        // Of an earlier version of the standard.
        for unknown in ["CouldNotOpenFDD", "ErrorReadingFDD", "InconsistentFDD", "ParameterNotDefined", ""] {
            assert_eq!(ExceptionKind::from_name(unknown), None);
            assert_eq!(for_exception(unknown), None);
        }
        let without: Vec<&str> = ExceptionKind::ALL
            .iter()
            .filter(|kind| for_kind(**kind).is_none())
            .map(|kind| kind.name())
            .collect();
        assert!(without.len() < 30, "{without:?}");
    }

    #[test]
    fn a_hint_names_no_command_and_a_command_is_one() {
        for kind in ExceptionKind::ALL {
            let Some(hint) = for_kind(*kind) else { continue };
            assert!(!hint.text.contains("microrti-cli") && !hint.text.contains('`'), "{kind}: {hint:?}");
            assert!(!hint.text.is_empty() && !hint.text.ends_with('.'), "{kind}: {hint:?}");
            if let Some(command) = hint.command {
                assert!(command.starts_with("microrti-cli "), "{kind}: {hint:?}");
                // Nothing a shell would do more with than pass it on.
                assert!(command.chars().all(|c| c.is_ascii_alphanumeric() || "- ".contains(c)), "{command}");
            }
        }
    }
}
