//! Switches (10.1.2, 10.34 to 10.56).
//!
//! The switches table of the FDD gives the initial values. The federation execution-wide switches can
//! only be read by federates (10.52 to 10.56; MOM may change some of them); the per-federate switches
//! have a setter service and start, for each federate, with the value of the FDD when it joins.
//!
//! The kernel stores the values. The behaviour they control belongs to the service groups: advisories
//! (5.14 to 5.17, 6.19, 6.20, 6.23, 6.24), conveyed regions (9.1.7), MOM reports (11.5), auto provide
//! (6.1.9), delayed subscription evaluation (8.1.8), non-regulated grants (8.1.6), relaxed DDM (9.1.8).

use microrti_fom::{ResignAction, Switches};
use serde::{Deserialize, Serialize};

/// The switches that have one value for the whole federation execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FederationSwitches {
    /// Auto-Provide Switch (6.1.9, 10.52).
    pub(crate) auto_provide: bool,
    /// Delay Subscription Evaluation Switch (8.1.8, 10.53).
    pub(crate) delay_subscription_evaluation: bool,
    /// Advisories Use Known Class Switch (6.1.5, 10.54).
    pub(crate) advisories_use_known_class: bool,
    /// Allow Relaxed DDM Switch (9.1.8, 10.55).
    pub(crate) allow_relaxed_ddm: bool,
    /// Non-Regulated Grant Switch (8.1.6, 10.56).
    pub(crate) non_regulated_grant: bool,
}

impl FederationSwitches {
    /// The values of the switches table of the FDD.
    pub(crate) fn initial(fdd: &Switches) -> Self {
        Self {
            auto_provide: fdd.auto_provide,
            delay_subscription_evaluation: fdd.delay_subscription_evaluation,
            advisories_use_known_class: fdd.advisories_use_known_class,
            allow_relaxed_ddm: fdd.allow_relaxed_ddm,
            non_regulated_grant: fdd.non_regulated_grant,
        }
    }
}

/// The switches every joined federate sets for itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FederateSwitches {
    /// Object Class Relevance Advisory Switch (10.34, 10.35).
    pub(crate) object_class_relevance_advisory: bool,
    /// Attribute Relevance Advisory Switch (10.36, 10.37).
    pub(crate) attribute_relevance_advisory: bool,
    /// Attribute Scope Advisory Switch (10.38, 10.39).
    pub(crate) attribute_scope_advisory: bool,
    /// Interaction Relevance Advisory Switch (10.40, 10.41).
    pub(crate) interaction_relevance_advisory: bool,
    /// Convey Region Designator Sets Switch (10.42, 10.43).
    pub(crate) convey_region_designator_sets: bool,
    /// Automatic Resign Directive (10.44, 10.45), used when the federate is lost (4.1.6).
    pub(crate) automatic_resign_directive: ResignAction,
    /// Service Reporting Switch (10.46, 10.47).
    pub(crate) service_reporting: bool,
    /// Exception Reporting Switch (10.48, 10.49).
    pub(crate) exception_reporting: bool,
    /// Send Service Reports To File Switch (10.50, 10.51).
    pub(crate) send_service_reports_to_file: bool,
}

impl FederateSwitches {
    /// The values of the switches table of the FDD, for a federate that joins.
    pub(crate) fn initial(fdd: &Switches) -> Self {
        Self {
            object_class_relevance_advisory: fdd.object_class_relevance_advisory,
            attribute_relevance_advisory: fdd.attribute_relevance_advisory,
            attribute_scope_advisory: fdd.attribute_scope_advisory,
            interaction_relevance_advisory: fdd.interaction_relevance_advisory,
            convey_region_designator_sets: fdd.convey_region_designator_sets,
            automatic_resign_directive: fdd.automatic_resign_action,
            service_reporting: fdd.service_reporting,
            exception_reporting: fdd.exception_reporting,
            send_service_reports_to_file: fdd.send_service_reports_to_file,
        }
    }
}
