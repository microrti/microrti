//! Reports the RTI sends about a joined federate without being asked (11.4.1, 11.5, Tables 18 and 20):
//! `HLAreportMOMexception`, `HLAreportException` and `HLAreportFederateLost`. The reports of service
//! invocations are in `service_report.rs`.
//!
//! [`report_mom_exception`] is the one way a MOM interaction that cannot be acted on is answered. Every
//! report of this file leaves through [`Federation::send_federate_report`].

use microrti_core::RtiError;
use microrti_encoding::fom::Value;

pub(super) use super::interactions::ReportValue;
pub(super) use super::parameters::{BOOLEAN, UNICODE};
use crate::convert::Range;
use crate::federation::Federation;
use crate::handles::{DimensionHandle, FederateHandle};
use crate::meta::ServiceGroup;
use crate::regions::SentRegions;

/// Prefix of the classes the RTI sends about one joined federate.
const FEDERATE_REPORT: &str = "HLAinteractionRoot.HLAmanager.HLAfederate.HLAreport.";
const FEDERATE_HANDLE: &str = "HLAfederateHandle";
const FEDERATE: &str = "HLAfederate";
const SERVICE_GROUP: &str = "HLAserviceGroup";

/// Answers a MOM interaction the RTI cannot act on with `HLAreportMOMexception`: a service interaction
/// whose preconditions are not met, or any other refusal that is not about the form of the parameters.
///
/// `sender` is the federate that sent the interaction and becomes the `HLAfederate` parameter of the
/// report; `service_name` is the fully qualified name of the interaction class that was sent (Table 20);
/// `exception_text` goes into `HLAexception`. `HLAparameterError` is false: use
/// [`report_mom_parameter_error`] for a missing or malformed parameter.
pub(crate) fn report_mom_exception(
    federation: &mut Federation,
    sender: FederateHandle,
    service_name: &str,
    exception_text: &str,
) {
    send_mom_exception(federation, sender, service_name, exception_text, false);
}

/// [`report_mom_exception`] for an interaction with a missing parameter or one that cannot be decoded:
/// `HLAparameterError` is true (Table 20).
pub(crate) fn report_mom_parameter_error(
    federation: &mut Federation,
    sender: FederateHandle,
    service_name: &str,
    exception_text: &str,
) {
    send_mom_exception(federation, sender, service_name, exception_text, true);
}

fn send_mom_exception(
    federation: &mut Federation,
    sender: FederateHandle,
    service_name: &str,
    exception_text: &str,
    parameter_error: bool,
) {
    federation.send_federate_report(
        "HLAreportMOMexception",
        sender,
        None,
        vec![
            ("HLAservice", UNICODE, Value::string(service_name)),
            ("HLAexception", UNICODE, Value::string(exception_text)),
            ("HLAparameterError", BOOLEAN, Value::Bool(parameter_error)),
        ],
    );
}

/// The text of an exception in `HLAexception`: its standard name, then the details.
pub(super) fn exception_text(error: &RtiError) -> String {
    if error.message.is_empty() {
        error.kind.name().to_owned()
    } else {
        format!("{}: {}", error.kind.name(), error.message)
    }
}

impl Federation {
    /// `HLAreportException` (11.5): a service the federate invoked raised an exception while its
    /// Exception Reporting Switch is enabled. `service` is the name of the service.
    pub(super) fn report_service_exception(
        &mut self,
        federate: FederateHandle,
        service: &str,
        error: &RtiError,
    ) {
        if !self.federate(federate).is_some_and(|state| state.switches.exception_reporting) {
            return;
        }
        self.send_federate_report(
            "HLAreportException",
            federate,
            None,
            vec![
                ("HLAservice", UNICODE, Value::string(service)),
                ("HLAexception", UNICODE, Value::string(exception_text(error))),
            ],
        );
    }

    /// `HLAreportFederateLost` (4.1.6, Table 18): to be called while the lost federate is still in the
    /// federate table, before its resignation. `HLAtimeStamp` is the logical time of the federate, the
    /// last one it was granted.
    pub(crate) fn report_federate_lost(&mut self, federate: FederateHandle, fault: &str) {
        let Some(name) = self.federate(federate).map(|state| state.name().to_owned()) else { return };
        let time = self.logical_time(federate).map(|time| time.encode().to_vec()).unwrap_or_default();
        self.send_federate_report(
            "HLAreportFederateLost",
            federate,
            None,
            vec![
                ("HLAfederateName", UNICODE, Value::string(name)),
                ("HLAtimeStamp", "HLAlogicalTime", Value::bytes(time)),
                ("HLAfaultDescription", UNICODE, Value::string(fault)),
            ],
        );
    }

    /// The point range of a normalized value on a MIM dimension (11.4.1 h to j).
    fn mom_point(&self, dimension: &str, normalized: u32) -> Option<(DimensionHandle, Range)> {
        let handle = self.fdd().dimension_by_name(dimension)?;
        Some((handle.into(), Range::new(normalized, normalized.checked_add(1)?).ok()?))
    }

    /// Sends one interaction of the class `HLAmanager.HLAfederate.HLAreport.<report>` about the federate
    /// `subject`: the `HLAfederate` parameter and `values`, each encoded with its MIM data type, to the
    /// federates whose subscription covers the region of the report. That region specifies the point of
    /// the federate on the `HLAfederate` dimension (11.4.1 j) and, when `service_group` is given, the
    /// point of that group on `HLAserviceGroup` (11.4.1 i, for `HLAreportServiceInvocation`).
    ///
    /// The interaction itself leaves through `Federation::send_mom_interaction`, like every other one
    /// the RTI sends.
    pub(super) fn send_federate_report(
        &mut self,
        report: &str,
        subject: FederateHandle,
        service_group: Option<ServiceGroup>,
        values: Vec<ReportValue>,
    ) {
        let federate_point = self.mom_point(FEDERATE, self.normalized_handle(FEDERATE, subject.0.into()));
        let group_point = service_group.and_then(|group| self.mom_point(SERVICE_GROUP, group.index()));
        if federate_point.is_none() || (service_group.is_some() && group_point.is_none()) {
            return;
        }
        let regions = SentRegions::internal(federate_point.into_iter().chain(group_point));
        let subject_value = (FEDERATE, FEDERATE_HANDLE, Value::handle(subject.encode().to_vec()));
        let values = std::iter::once(subject_value).chain(values).collect();
        self.send_mom_interaction(&format!("{FEDERATE_REPORT}{report}"), Some(regions), values);
    }
}
