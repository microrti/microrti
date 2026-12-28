//! The service report logs (11.5.2): while the Send Service Reports To File Switch of a federate is
//! enabled, its service reports are recorded in a text log instead of being sent.
//!
//! The engine performs no I/O. It writes the records as text and hands them to a [`ServiceReportLog`],
//! the port a host provides with `Rti::set_service_report_log`; [`MemoryServiceReportLog`] keeps them
//! in memory. A record waits in the federation execution, like a callback, until `Rti` commits the
//! deliveries of the service that produced it.
//!
//! * One log per federate, for as long as it is joined, a federation restore included. It is opened
//!   the first time both the Service Reporting and the Send Service Reports To File Switch of the
//!   federate are enabled; `HLAreportServiceFile` is updated then and has the designator the port gave
//!   from then on.
//! * The log begins with the initial record (`ServiceReportInitialRecord` of Table 5): what the
//!   federate supplied to Connect, and the identity of the federation execution and of the federate.
//! * Then one `ServiceReportRecord` per report, in the order of the serial numbers, each in braces,
//!   without separator (11.5.2.1).
//!
//! What is known about a log is not part of a snapshot: it belongs to the connection of the federate,
//! not to the state of the federation execution, and follows the federate through a restore.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, PoisonError};

use microrti_proto::RtiConfiguration;

use super::exceptions::exception_text;
use super::objects::MomObject;
use super::service_report::{Report, quoted};
use crate::federation::Federation;
use crate::handles::FederateHandle;

/// Where the RTI records the service reports of the federates whose Send Service Reports To File
/// Switch is enabled (11.5.2). The name and the location of a log are the choice of the implementation.
///
/// The engine calls it synchronously and expects no failure: an implementation that cannot write
/// keeps that to itself (and its own log), the federation execution goes on.
pub trait ServiceReportLog: Send + Sync {
    /// Opens the log of a joined federate and returns its designator, which becomes the value of the
    /// MOM attribute `HLAreportServiceFile`: unique for the federate, and such that a reader can find
    /// the log. `initial_record` is the first record of the log (11.5.2.1); it is written here.
    ///
    /// `federation` and `federate_name` are arbitrary strings chosen by federates: an implementation
    /// that maps them to a file name has to escape them. `federate_handle` is unique in the
    /// federation execution.
    fn open(
        &mut self,
        federation: &str,
        federate_name: &str,
        federate_handle: u32,
        initial_record: &str,
    ) -> String;

    /// Appends one service report record to the log with this designator, without any separator.
    fn append(&mut self, designator: &str, record: &str);
}

/// A [`ServiceReportLog`] that keeps the logs in memory. Clones share the logs, so a host or a test
/// keeps one clone to read what the engine wrote through the other.
#[derive(Clone, Debug, Default)]
pub struct MemoryServiceReportLog {
    logs: Arc<Mutex<BTreeMap<String, String>>>,
}

impl MemoryServiceReportLog {
    /// No logs.
    pub fn new() -> Self {
        Self::default()
    }

    /// The designators of the logs, in ascending order.
    pub fn designators(&self) -> Vec<String> {
        self.logs.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect()
    }

    /// The text of the log with this designator.
    pub fn text(&self, designator: &str) -> Option<String> {
        self.logs.lock().unwrap_or_else(PoisonError::into_inner).get(designator).cloned()
    }
}

impl ServiceReportLog for MemoryServiceReportLog {
    fn open(
        &mut self,
        federation: &str,
        federate_name: &str,
        federate_handle: u32,
        initial_record: &str,
    ) -> String {
        let designator = format!("memory:{federation}/{federate_name}-{federate_handle}");
        let mut logs = self.logs.lock().unwrap_or_else(PoisonError::into_inner);
        logs.entry(designator.clone()).or_default().push_str(initial_record);
        designator
    }

    fn append(&mut self, designator: &str, record: &str) {
        let mut logs = self.logs.lock().unwrap_or_else(PoisonError::into_inner);
        logs.entry(designator.to_owned()).or_default().push_str(record);
    }
}

/// What a connection tells MOM about the federate behind it; it stays with the federate while it is
/// joined, through a federation restore.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Origin {
    /// The configuration supplied to the Connect service (4.2), if any.
    pub(crate) configuration: Option<RtiConfiguration>,
    /// Name of the host the federate executes on, as the host of the engine knows it; empty when it
    /// does not.
    pub(crate) host: String,
}

/// The logs of one federation execution. Transient: see the module documentation.
#[derive(Clone, Debug, Default)]
pub(crate) struct Logs {
    /// Where each joined federate comes from.
    origins: BTreeMap<FederateHandle, Origin>,
    /// The designators of the logs that are open.
    files: BTreeMap<FederateHandle, String>,
    /// The records that wait for the commit of their service.
    staged: Vec<(FederateHandle, String)>,
}

impl Logs {
    /// The designator of the log of a federate; `None` until its log is opened.
    pub(super) fn designator(&self, federate: FederateHandle) -> Option<&str> {
        self.files.get(&federate).map(String::as_str)
    }

    /// Keeps what is known about these federates only.
    pub(super) fn retain(&mut self, joined: &[FederateHandle]) {
        self.origins.retain(|federate, _| joined.contains(federate));
        self.files.retain(|federate, _| joined.contains(federate));
    }

    /// Federation restore: what is known of the federates of the running federation execution, under
    /// the handles of the saved federates they take over (`takeovers`: before, after).
    pub(super) fn renamed(&self, takeovers: &BTreeMap<FederateHandle, FederateHandle>) -> Self {
        fn rename<T: Clone>(
            map: &BTreeMap<FederateHandle, T>,
            takeovers: &BTreeMap<FederateHandle, FederateHandle>,
        ) -> BTreeMap<FederateHandle, T> {
            map.iter().filter_map(|(old, value)| Some((*takeovers.get(old)?, value.clone()))).collect()
        }
        let staged =
            self.staged.iter().filter_map(|(old, record)| Some((*takeovers.get(old)?, record.clone())));
        Self {
            origins: rename(&self.origins, takeovers),
            files: rename(&self.files, takeovers),
            staged: staged.collect(),
        }
    }
}

impl Federation {
    /// Hook of Join Federation Execution (4.11): where the federate that just joined comes from.
    pub(crate) fn mom_federate_joined_from(&mut self, federate: FederateHandle, origin: Origin) {
        self.mom_service.logs.origins.insert(federate, origin);
    }

    /// `HLAfederateHost`: the host a joined federate executes on; empty when it is not known.
    pub(super) fn mom_federate_host(&self, federate: FederateHandle) -> &str {
        self.mom_service.logs.origins.get(&federate).map_or("", |origin| origin.host.as_str())
    }

    /// Federation restore: `self` is the saved state that is about to replace `running`. What MOM
    /// keeps about the running federation execution rather than about its state goes on: the report
    /// periods count on the running wall clock, and each joined federate keeps where it comes from
    /// and its service report log under the handle of the saved federate it takes over (`takeovers`:
    /// handle before the restore, handle after it). To be called before `keep_wall_clock_of`.
    pub(crate) fn keep_mom_of(
        &mut self,
        running: &Federation,
        takeovers: &[(FederateHandle, FederateHandle)],
    ) {
        self.rebase_mom_report_periods(running.wall_clock());
        self.mom_service.logs = running.mom_service.logs.renamed(&takeovers.iter().copied().collect());
        self.mom_federates.compare_all_instances();
    }

    /// One service report goes to the log of the federate instead of its subscribers (11.5.2): the
    /// `ServiceReportRecord` of Table 5, staged until the deliveries are committed.
    pub(super) fn log_service_report(&mut self, federate: FederateHandle, serial: u32, report: &Report<'_>) {
        let Report { service, supplied, returned, error, .. } = report;
        let mut record = String::from("{");
        let _ = write!(record, "\"HLAserialNumber\":{serial},\"HLAreturnedArgument\":");
        let _ = write!(
            record,
            "{{\"HLAargumentType\":{},\"HLAargumentValue\":{}}}",
            returned.kind, returned.value
        );
        record.push_str(",\"HLAservice\":");
        quoted(&mut record, service);
        record.push_str(",\"HLAsuppliedArguments\":[");
        for (position, argument) in supplied.iter().enumerate() {
            if position > 0 {
                record.push(',');
            }
            let _ = write!(record, "{{\"HLAargumentType\":{},\"HLAargumentName\":", argument.kind);
            quoted(&mut record, &argument.name);
            let _ = write!(record, ",\"HLAargumentValue\":{}}}", argument.value);
        }
        let _ = write!(record, "],\"HLAsuccessIndicator\":{},\"HLAexception\":", error.is_none());
        match error {
            Some(error) => quoted(&mut record, &exception_text(error)),
            None => record.push_str("null"),
        }
        record.push('}');
        self.mom_service.logs.staged.push((federate, record));
    }

    /// The first record of the log of a federate: `ServiceReportInitialRecord` of Table 5. The
    /// callback model never reaches the RTI (12.13.3.2).
    fn initial_report_record(&self, federate: FederateHandle) -> Option<String> {
        let state = self.federate(federate)?;
        let origin = self.mom_service.logs.origins.get(&federate);
        let configuration = origin.and_then(|origin| origin.configuration.clone()).unwrap_or_default();
        let list = |out: &mut String, designators: Vec<&str>| {
            out.push('[');
            for (position, designator) in designators.into_iter().enumerate() {
                if position > 0 {
                    out.push(',');
                }
                quoted(out, designator);
            }
            out.push(']');
        };
        // The callback model is not an argument of Connect for the RTI: the Federate Protocol leaves
        // it out (12.13.3.2) and the client library implements both models, so the value is Null.
        let mut record = String::from("{\"RtiConfiguration\":{\"CallbackModel\":null");
        for (name, value) in [
            ("ConfigurationName", &configuration.configuration_name),
            ("RTIaddress", &configuration.rti_address),
            ("AdditionalSettings", &configuration.additional_settings),
        ] {
            let _ = write!(record, ",\"{name}\":");
            quoted(&mut record, value);
        }
        record.push_str("},\"HLAmanager.HLAfederation\":{");
        for (name, value) in [
            ("HLAfederationName", self.name()),
            ("HLARTIversion", env!("CARGO_PKG_VERSION")),
            ("HLAMIMDesignator", self.fdd().mim_designator()),
        ] {
            let _ = write!(record, "\"{name}\":");
            quoted(&mut record, value);
            record.push(',');
        }
        record.push_str("\"HLAFOMmoduleDesignatorList\":");
        list(&mut record, self.fdd().contributing_module_designators());
        record.push_str(",\"HLAtimeImplementationName\":");
        quoted(&mut record, self.time_kind().name());
        let _ = write!(record, ",\"HLAautoProvide\":{}}}", self.switches.auto_provide);
        let _ = write!(record, ",\"HLAmanager.HLAfederate\":{{\"HLAfederateHandle\":");
        quoted(&mut record, &format!("FederateHandle<{}>", federate.0));
        for (name, value) in [
            ("HLAfederateName", state.name()),
            ("HLAfederateType", state.federate_type()),
            ("HLAfederateHost", self.mom_federate_host(federate)),
        ] {
            let _ = write!(record, ",\"{name}\":");
            quoted(&mut record, value);
        }
        record.push_str(",\"HLAFOMmoduleDesignatorList\":");
        list(&mut record, self.federate_module_designators(federate));
        record.push_str("}}");
        Some(record)
    }

    /// Opens the log of a joined federate that has none yet and updates `HLAreportServiceFile`.
    fn open_report_log(&mut self, federate: FederateHandle, log: &mut dyn ServiceReportLog) {
        if self.mom_service.logs.files.contains_key(&federate) {
            return;
        }
        let Some(initial) = self.initial_report_record(federate) else { return };
        let Some(name) = self.federate(federate).map(|state| state.name().to_owned()) else { return };
        let designator = log.open(self.name(), &name, federate.0, &initial);
        self.mom_service.logs.files.insert(federate, designator);
        self.update_mom_object(MomObject::Federate(federate), &["HLAreportServiceFile"]);
    }
}

/// Hook of `Rti::commit_deliveries`, before the staged callbacks are taken: opens the log of every
/// federate whose two switches are enabled for the first time (the update of `HLAreportServiceFile`
/// leaves with those callbacks).
pub(crate) fn open_logs(federation: &mut Federation, log: &mut dyn ServiceReportLog) {
    let wanted: Vec<FederateHandle> = federation
        .federates()
        .filter(|federate| {
            federate.switches.service_reporting && federate.switches.send_service_reports_to_file
        })
        .map(|federate| federate.handle())
        .filter(|federate| !federation.mom_service.logs.files.contains_key(federate))
        .collect();
    for federate in wanted {
        federation.open_report_log(federate, log);
    }
}

/// Hook of `Rti::commit_deliveries`, last: the staged records leave for their logs.
pub(super) fn write_logs(federation: &mut Federation, log: &mut dyn ServiceReportLog) {
    let logs = &mut federation.mom_service.logs;
    for (federate, record) in std::mem::take(&mut logs.staged) {
        // The log of a federate with reports for it was opened when its second switch was enabled; the
        // record of its Resign Federation Execution still finds the designator here.
        if let Some(designator) = logs.files.get(&federate) {
            log.append(designator, &record);
        }
    }
}
