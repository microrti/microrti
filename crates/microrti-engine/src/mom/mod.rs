//! Management Object Model (clause 11).
//!
//! Federation synchronization reports use the FDD and the existing delivery seam. `adjust` acts on
//! the adjust interactions, `exceptions` and `service_report` send the unsolicited federate reports.

pub(crate) mod adjust;
mod exceptions;
pub(crate) mod federate_object;
mod federate_reports;
pub(crate) mod federation_object;
mod interactions;
mod narrative;
pub(crate) mod objects;
mod parameters;
mod report_log;
pub(crate) mod service;
mod service_report;
mod touched;

pub use report_log::{MemoryServiceReportLog, ServiceReportLog};
pub(crate) use report_log::{Origin, open_logs};
pub(crate) use service_report::CallbackReport;

use std::sync::OnceLock;

use microrti_encoding::fom::FomCodec;
use microrti_fom::Fdd;
use microrti_proto::CallbackResponse;
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::call_response::CallResponse as Resp;
use microrti_proto::callback_request::CallbackRequest as Callback;

use crate::conn::ConnId;
use crate::dispatch::Ctx;
use crate::federation::Federation;
use crate::handles::FederateHandle;
use crate::meta::ServiceMeta;
use crate::rti::Rti;

// Reserved producer for RTI-originated FedPro messages; joined handles start at 1.
pub(crate) const RTI_PRODUCER: FederateHandle = FederateHandle(0);

/// The standard MIM, built once: which classes, attributes and parameters are predefined (11.1), and
/// the data types of their values.
fn standard_mim() -> &'static Fdd {
    static MIM: OnceLock<Fdd> = OnceLock::new();
    MIM.get_or_init(Fdd::with_standard_mim)
}

/// The encodings of the MOM values: those of the standard MIM, whatever a FOM module adds.
fn mom_codec() -> &'static FomCodec {
    static CODEC: OnceLock<FomCodec> = OnceLock::new();
    CODEC.get_or_init(|| FomCodec::new(standard_mim()).expect("embedded MIM has valid data types"))
}

/// The joined federate that invokes a service, as it was when the service was invoked: Resign
/// Federation Execution (4.12) leaves nothing to look up afterwards.
#[derive(Clone, Debug)]
pub(crate) struct Invoker {
    /// Name of the federation execution the federate was joined to.
    federation: String,
    federate: FederateHandle,
    /// The Service Reporting and Send Service Reports To File switches (11.5), read when the service
    /// is invoked: the invocation that enables service reporting is not reported, the one that
    /// disables it is.
    service_reporting: bool,
    reports_to_file: bool,
}

impl Invoker {
    /// Does MOM need the arguments of this invocation afterwards? The handler consumes the request,
    /// so `dispatch` keeps a copy only when the answer is yes.
    pub(crate) fn wants_request(&self) -> bool {
        self.service_reporting
    }
}

/// Hook, called before a service runs: who invokes it. `None` for a caller that is not a joined
/// federate (the service reports are about joined federates, 11.5).
pub(crate) fn before_service(ctx: &Ctx<'_>) -> Option<Invoker> {
    let membership = ctx.membership().ok()?;
    let switches = ctx.federation().ok()?.federate(membership.federate)?.switches;
    Some(Invoker {
        federation: membership.federation.clone(),
        federate: membership.federate,
        service_reporting: switches.service_reporting,
        reports_to_file: switches.send_service_reports_to_file,
    })
}

/// Hook, called after every service invocation, successful or not, including the invocations that were
/// refused by a common pre-check. `invoker` is what [`before_service`] answered, `request` is present
/// when it asked for it; an exception arrives as the `ExceptionData` alternative of `response`.
pub(crate) fn service_invoked(
    ctx: &mut Ctx<'_>,
    meta: &ServiceMeta,
    invoker: Option<&Invoker>,
    request: Option<&Req>,
    response: &Resp,
) {
    service_report::service_invoked(ctx, meta, invoker, request, response);
    // The MOM objects of the federation execution the caller is joined to now, or was joined to when
    // it invoked the service: after Resign Federation Execution the federates that stay are compared
    // at once, not at the next service or tick.
    let joined = ctx.membership().ok().map(|membership| membership.federation.clone());
    let name = joined.or_else(|| invoker.map(|invoker| invoker.federation.clone()));
    if let Some(federation) = name.and_then(|name| ctx.rti.federation_mut(&name)) {
        let caller =
            invoker.map(|invoker| invoker.federate).filter(|caller| federation.federate(*caller).is_some());
        federate_object::service_invoked(federation, caller, meta, response);
        federation.sync_mom_federation_object();
    }
    // Last: the services MOM invokes for other federates report themselves like any invocation.
    service::run_pending(ctx, meta, response);
}

/// Hook of `Rti::commit_deliveries`: the callbacks that leave now are services the RTI invokes at
/// their federates (11.5). Appends the service reports about them for their subscribers, and hands the
/// reports that are logged instead to `log` (11.5.2).
///
/// The report about a callback of a connection for which `awaited` holds is not made here: the host
/// will tell the outcome of the callback. It is returned with the index of its callback in `callbacks`,
/// ascending, and comes back through [`callbacks_answered`].
pub(crate) fn callbacks_delivered(
    federation: &mut Federation,
    callbacks: &mut Vec<(ConnId, Callback)>,
    log: &mut dyn ServiceReportLog,
    awaited: &dyn Fn(ConnId) -> bool,
) -> Vec<(usize, CallbackReport)> {
    let waiting = service_report::callbacks_delivered(federation, callbacks, awaited);
    report_log::write_logs(federation, log);
    waiting
}

/// Hook of `Rti::callback_response`: the outcome of a callback at `federate` is known, and with it
/// those of the older callbacks in `settled` that it did not answer (`false`). Stages their service
/// reports; the caller commits.
pub(crate) fn callbacks_answered(
    federation: &mut Federation,
    federate: FederateHandle,
    settled: Vec<(CallbackReport, bool)>,
    response: CallbackResponse,
) {
    service_report::callbacks_answered(federation, federate, settled, response);
}

/// Hook, called from `Rti::tick` once the wall clocks of the federation executions have advanced:
/// wall-clock driven MOM work (periodic `HLAfederate` updates).
pub(crate) fn tick(rti: &mut Rti) {
    adjust::tick(rti);
}
