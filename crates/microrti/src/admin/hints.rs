//! What to do about an exception a service raised: a hint per exception kind, in the words of this server.
//! The event log gives it with every `service_exception`, and the exceptions of a federate will too.

/// The hint for an exception, by its standard name; `None` when there is nothing better to say than the
/// message.
pub(crate) fn for_exception(exception: &str) -> Option<&'static str> {
    Some(match exception {
        "NotConnected" => "the federate must call Connect first",
        "AlreadyConnected" => "the federate is connected already: call Disconnect before connecting again",
        "Unauthorized" | "InvalidCredentials" => {
            "check the credentials the federate sends (HLAplainTextPassword) against [authorization] in the RID"
        }
        "FederateNotExecutionMember" => {
            "the federate must join a federation execution first (Join Federation Execution)"
        }
        "FederateAlreadyExecutionMember" => "the federate is joined already: resign before joining again",
        "FederationExecutionDoesNotExist" => {
            "check the name with `microrti-cli federations list`; Create Federation Execution makes it"
        }
        "FederationExecutionAlreadyExists" => "another federate created it already: join it instead",
        "FederatesCurrentlyJoined" => {
            "every federate must resign first, or destroy with `microrti-cli federation destroy F --force`"
        }
        "FederateNameAlreadyInUse" => "choose another federate name, or give none and let the RTI choose one",
        "CouldNotOpenFDD" | "CouldNotOpenFOM" | "CouldNotOpenMIM" => {
            "check that the RTI can read the module: its URL, fom_urls and fom_url_directory in the RID, or send \
             the content of the module instead"
        }
        "ErrorReadingFDD"
        | "ErrorReadingFOM"
        | "ErrorReadingMIM"
        | "InconsistentFDD"
        | "InvalidFOM"
        | "InvalidMIM"
        | "DesignatorIsHLAstandardMIM" => {
            "check the module against the OMT schema and against the modules already in the federation execution"
        }
        "CouldNotCreateLogicalTimeFactory" => "use HLAinteger64Time or HLAfloat64Time",
        "SaveInProgress" => "a federation save is in progress: wait for Federation Saved",
        "RestoreInProgress" => "a federation restore is in progress: wait for Federation Restored",
        "ObjectClassNotDefined"
        | "InteractionClassNotDefined"
        | "AttributeNotDefined"
        | "ParameterNotDefined" => {
            "check the names and handles against the FOM: `microrti-cli federation fom F`"
        }
        "ObjectClassNotPublished" | "InteractionClassNotPublished" | "AttributeNotPublished" => {
            "publish the class (and its attributes) before using it: `microrti-cli federate declarations F H`"
        }
        "ObjectInstanceNotKnown" => {
            "the federate does not know this instance: it must have registered or discovered it"
        }
        "AttributeNotOwned" => "check who owns the attribute with `microrti-cli federation object F O`",
        "AttributeAlreadyOwned" | "AttributeAlreadyBeingAcquired" | "AttributeAlreadyBeingDivested" => {
            "check the ownership of the attribute with `microrti-cli federation object F O`"
        }
        "InTimeAdvancingState" => {
            "a time advance is pending: wait for Time Advance Grant before asking again"
        }
        "RequestForTimeRegulationPending" | "RequestForTimeConstrainedPending" => {
            "a request is pending: wait for Time Regulation Enabled or Time Constrained Enabled"
        }
        "TimeRegulationAlreadyEnabled" | "TimeConstrainedAlreadyEnabled" => {
            "nothing to do: it is enabled already"
        }
        "TimeRegulationIsNotEnabled" | "TimeConstrainedIsNotEnabled" => "enable it first",
        "LogicalTimeAlreadyPassed" | "InvalidLogicalTime" => {
            "the time must not be earlier than the logical time of the federate (plus its lookahead when it is \
             time-regulating): `microrti-cli federation time F`"
        }
        "InvalidLookahead" => "the lookahead must not be negative",
        "SynchronizationPointLabelNotAnnounced" => {
            "the label was not announced to this federate: `microrti-cli federation sync-points F`"
        }
        "RTIinternalError" => "see the log of the server",
        _ => return None,
    })
}
