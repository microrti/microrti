//! Service reporting (11.5): `HLAreportServiceInvocation` for the services a federate invokes and the
//! services the RTI invokes at it, with the arguments in the text form of 11.5.1 and Table 5.
//!
//! The protobuf messages are the service contract (one message per service alternative, one field per
//! argument), and they all implement `serde::Serialize`. [`describe`] walks a message with a serializer
//! that keeps the message and field names, which is enough to give every argument its
//! `HLAargumentType` and its text, without a table per service.
//!
//! The supplied arguments are those of the service narrative, in its order, and an optional argument
//! that is not used is `Null` (11.5.1): where the fields of a message are not that list, `narrative.rs`
//! has the layout. `HLAargumentName` is descriptive: the field name in upper camel case.

use std::fmt::{self, Write as _};

use microrti_core::{RtiError, TimeKind};
use microrti_encoding::fom::Value;
use microrti_proto as proto;
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::call_response::CallResponse as Resp;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::ser::{self, Serialize};

use super::Invoker;
use super::exceptions::{BOOLEAN, UNICODE, exception_text};
use super::narrative::{self, Slot, code};
use crate::conn::ConnId;
use crate::dispatch::Ctx;
use crate::federation::Federation;
use crate::handles::FederateHandle;
use crate::meta::{ServiceGroup, ServiceMeta};

/// One `HLAargument`: the enumerator of `HLAargumentType`, a descriptive name, the text of the value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Argument {
    pub(super) kind: i32,
    pub(super) name: String,
    pub(super) value: String,
}

impl Argument {
    fn null() -> Self {
        Self::unused("")
    }

    /// An optional argument that was not used (11.5.1).
    fn unused(name: &str) -> Self {
        Self { kind: code::NULL, name: name.to_owned(), value: "null".into() }
    }

    fn to_value(&self) -> Value {
        Value::record([
            ("HLAargumentType", Value::enumerator_value(self.kind)),
            ("HLAargumentName", Value::string(self.name.clone())),
            ("HLAargumentValue", Value::string(self.value.clone())),
        ])
    }
}

/// A service invocation as its message tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Described {
    /// Name of the alternative of the `oneof`, as the generated enumeration spells it.
    pub(super) alternative: &'static str,
    /// The title of the service in upper camel case when the alternative is not named after it.
    pub(super) service: Option<&'static str>,
    /// Position of the alternative in the `oneof`, from zero.
    pub(super) index: u32,
    /// One argument per field of the message.
    pub(super) arguments: Vec<Argument>,
}

// -------------------------------------------------------------------------------------------------------
// the hooks

/// Hook of `dispatch`, after the service: the exception report and the service report for the federate
/// that invoked it, each when its switch is enabled.
///
/// Which invocations are reported (11.5): those of a federate that is joined when it invokes the
/// service, with the Service Reporting Switch as it is at that moment.
///
/// * Resign Federation Execution is the last report about its federate, which is not joined any more
///   when the service returns.
/// * Join Federation Execution is not reported: it is not invoked by a joined federate, and no federate
///   handle exists to report about until it has succeeded. What it supplied is the subject of the
///   initial record of the service report log instead (11.5.2).
/// * The invocation that enables the switch is not reported and the one that disables it is.
pub(super) fn service_invoked(
    ctx: &mut Ctx<'_>,
    meta: &ServiceMeta,
    invoker: Option<&Invoker>,
    request: Option<&Req>,
    response: &Resp,
) {
    let Some(invoker) = invoker else { return };
    let federate = invoker.federate;
    let Some(federation) = ctx.rti.federation_mut(&invoker.federation) else { return };
    let error = match response {
        Resp::ExceptionData(data) => Some(RtiError::from(data.clone())),
        _ => None,
    };
    let service = service_name(meta.name);
    if let Some(error) = &error {
        federation.report_service_exception(federate, &service, error);
    }
    // Without the copy of the request the switch was disabled when the service was invoked.
    let Some(request) = request else { return };
    let time = federation.time_kind();
    let Some(supplied) = describe(request, time) else { return };
    let returned = match &error {
        Some(_) => Argument::null(),
        None => returned_argument(response, time),
    };
    let report =
        Report { service, group: meta.group, supplied: supplied.arguments, returned, error: error.as_ref() };
    federation.report_service_invocation(federate, invoker.reports_to_file, report);
}

/// The service report about a callback that waits for the outcome of the callback: what is known when
/// the RTI invokes the service.
#[derive(Debug)]
pub(crate) struct CallbackReport {
    federate: FederateHandle,
    /// The Send Service Reports To File Switch of the federate when the callback was queued.
    to_file: bool,
    service: String,
    group: ServiceGroup,
    supplied: Vec<Argument>,
}

/// Part of `mom::callbacks_delivered`: the callbacks that leave now are services the RTI invokes at
/// their federates. Appends the reports about them for their subscribers. A report is not itself
/// reported: its receiver cannot have service reporting enabled (11.5).
///
/// Table 18 (`HLAreportServiceInvocation`) wants the report to tell whether the invocation succeeded,
/// and for a callback that is known when the federate has answered (`FederateInternalError` is the
/// only exception a callback has). The standard does not say when the report is made, so:
///
/// * for a connection whose host tells the outcome of its callbacks (`awaited`), the report waits for
///   it: it is returned here and made by [`callbacks_answered`], with the serial number it has then;
/// * for any other connection the report is made now, as a success: nothing else will ever be known.
///
/// Both switches of 11.5 are read here, when the RTI invokes the service. `HLAreportException` is not
/// concerned: it is about the services a federate invokes (11.5).
pub(super) fn callbacks_delivered(
    federation: &mut Federation,
    callbacks: &mut Vec<(ConnId, Callback)>,
    awaited: &dyn Fn(ConnId) -> bool,
) -> Vec<(usize, CallbackReport)> {
    let reporting: Vec<(ConnId, FederateHandle, bool)> = federation
        .federates()
        .filter(|federate| federate.switches.service_reporting)
        .map(|federate| (federate.conn(), federate.handle(), federate.switches.send_service_reports_to_file))
        .collect();
    let mut waiting = Vec::new();
    if reporting.is_empty() {
        return waiting;
    }
    let time = federation.time_kind();
    for (index, (conn, callback)) in callbacks.iter().enumerate() {
        let Some(&(_, federate, to_file)) = reporting.iter().find(|(reporting, ..)| reporting == conn) else {
            continue;
        };
        let Some(described) = describe(callback, time) else { continue };
        let service = callback_service_name(&described);
        let group = callback_group(described.index);
        let report = CallbackReport { federate, to_file, service, group, supplied: described.arguments };
        if awaited(*conn) {
            waiting.push((index, report));
        } else {
            federation.report_callback(report, None);
        }
    }
    // The reports are appended: the indices of the callbacks that wait stay what they are.
    callbacks.extend(federation.take_staged_deliveries());
    waiting
}

/// Part of `mom::callbacks_answered`: the reports that waited for the outcome of their callbacks, oldest
/// first. The one marked `true` has the outcome `response`; the others are about older callbacks the
/// federate did not answer and now never will (against 12.13.4.6 b) 5): the invocation is still to be
/// reported (Table 18), and no exception was raised to the RTI, so they are reported as successes.
///
/// A report whose federate is not the joined federate of the connection any more is dropped.
pub(super) fn callbacks_answered(
    federation: &mut Federation,
    federate: FederateHandle,
    settled: Vec<(CallbackReport, bool)>,
    response: proto::CallbackResponse,
) {
    use proto::callback_response::CallbackResponse as Outcome;
    if federation.federate(federate).is_none() {
        return;
    }
    let failure = match response.callback_response {
        Some(Outcome::CallbackFailed(data)) => Some(RtiError::from(data)),
        Some(Outcome::CallbackSucceeded(_)) | None => None,
    };
    for (report, answered) in settled {
        if report.federate == federate {
            federation.report_callback(report, failure.as_ref().filter(|_| answered));
        }
    }
}

/// What one service report says about its invocation.
pub(super) struct Report<'a> {
    /// The title of the service in upper camel case.
    pub(super) service: String,
    pub(super) group: ServiceGroup,
    pub(super) supplied: Vec<Argument>,
    pub(super) returned: Argument,
    /// The exception the invocation raised, if it did.
    pub(super) error: Option<&'a RtiError>,
}

impl Federation {
    /// `HLAreportServiceInvocation` about a service the RTI invoked at a federate; `failure` is the
    /// exception the federate answered with. A callback returns nothing (`Null`, 11.5.1).
    fn report_callback(&mut self, report: CallbackReport, failure: Option<&RtiError>) {
        let CallbackReport { federate, to_file, service, group, supplied } = report;
        let report = Report { service, group, supplied, returned: Argument::null(), error: failure };
        self.report_service_invocation(federate, to_file, report);
    }

    /// `HLAreportServiceInvocation` (11.5) about one invocation by or at `federate`, whose Service
    /// Reporting Switch the caller found enabled; `to_file` is its Send Service Reports To File Switch.
    /// The serial number counts the reports about the federate from zero.
    fn report_service_invocation(&mut self, federate: FederateHandle, to_file: bool, report: Report<'_>) {
        let Report { service, group, supplied, returned, error } = &report;
        let serial = self.mom_adjust.serials.entry(federate).or_insert(0);
        let number = *serial;
        *serial = serial.wrapping_add(1);
        if self.federate(federate).is_none() {
            // The report of its Resign Federation Execution is the last one about a federate.
            self.mom_adjust.serials.remove(&federate);
        }
        if to_file {
            // 11.5.2: the report is recorded in the log of the federate instead (`report_log.rs`).
            return self.log_service_report(federate, number, &report);
        }
        self.send_federate_report(
            "HLAreportServiceInvocation",
            federate,
            Some(*group),
            vec![
                ("HLAservice", UNICODE, Value::string(service.clone())),
                ("HLAserviceType", "HLAserviceTypeEnum", Value::enumerator_value(group.index())),
                ("HLAsuccessIndicator", BOOLEAN, Value::Bool(error.is_none())),
                (
                    "HLAsuppliedArguments",
                    "HLAargumentList",
                    Value::array(supplied.iter().map(Argument::to_value)),
                ),
                ("HLAreturnedArgument", "HLAargument", returned.to_value()),
                ("HLAexception", UNICODE, Value::string(error.map(exception_text).unwrap_or_default())),
                ("HLAserialNumber", "HLAcount", Value::integer(number)),
            ],
        );
    }
}

/// The name of a service as `HLAservice` has it: the words of its title in upper camel case.
pub(super) fn service_name(title: &str) -> String {
    title.split_whitespace().collect()
}

/// The service of a callback alternative (Table 20, `HLAservice`): the title of its service when
/// `narrative.rs` gives one, else its own name without the suffix that tells alternatives apart.
fn callback_service_name(described: &Described) -> String {
    let alternative = described.alternative;
    let name = alternative.strip_suffix("WithTime").or_else(|| alternative.strip_suffix("WithRate"));
    described.service.unwrap_or(name.unwrap_or(alternative)).to_owned()
}

/// The service group of a callback, from its position in `CallbackRequest`, which follows the clauses:
/// Connection Lost to Federation Restore Status Response (clause 4), the four advisories of clause 5,
/// Object Instance Name Reservation Succeeded to Report Interaction Transportation Type (clause 6),
/// the nine callbacks of clause 7, then clause 8.
fn callback_group(index: u32) -> ServiceGroup {
    match index {
        0..=20 => ServiceGroup::FederationManagement,
        21..=24 => ServiceGroup::DeclarationManagement,
        25..=47 => ServiceGroup::ObjectManagement,
        48..=56 => ServiceGroup::OwnershipManagement,
        _ => ServiceGroup::TimeManagement,
    }
}

/// The returned argument of a successful service: `Null` when the response has no field, the field
/// when it has one, the response as a record otherwise.
fn returned_argument(response: &Resp, time: TimeKind) -> Argument {
    let Ok(Node::Variant(_, _, message)) = response.serialize(Reader) else { return Argument::null() };
    let Node::Record(name, mut fields) = *message else { return Argument::null() };
    let renderer = Renderer { time };
    match fields.len() {
        0 => Argument::null(),
        1 => {
            let (field, node) = fields.remove(0);
            renderer.argument(name, field, &node)
        }
        _ => renderer.argument("", "result", &Node::Record(name, fields)),
    }
}

/// The alternative of a `CallRequest` or `CallbackRequest` and the arguments of its service narrative.
/// `None` for a value that is not one alternative holding a message.
pub(super) fn describe<T: Serialize>(invocation: &T, time: TimeKind) -> Option<Described> {
    let Ok(Node::Variant(alternative, index, message)) = invocation.serialize(Reader) else { return None };
    let Node::Record(name, fields) = *message else { return None };
    let renderer = Renderer { time };
    let Some(narrative) = narrative::of(alternative) else {
        // The fields of the message are the arguments of the narrative, in its order.
        let arguments = fields.iter().map(|(field, node)| renderer.argument(name, field, node)).collect();
        return Some(Described { alternative, service: None, index, arguments });
    };
    let field = |wanted: &str| fields.iter().find(|(field, _)| *field == wanted);
    let arguments = narrative.slots.iter().map(|slot| match *slot {
        Slot::Field(wanted) => match field(wanted) {
            Some((field, node)) => renderer.argument(name, field, node),
            None => Argument::unused(&upper_camel(wanted)),
        },
        Slot::Nested(outer, wanted) => match field(outer) {
            Some((_, Node::Record(inner, inner_fields))) => {
                match inner_fields.iter().find(|(field, _)| *field == wanted) {
                    Some((field, node)) => renderer.argument(inner, field, node),
                    None => Argument::unused(&upper_camel(wanted)),
                }
            }
            _ => Argument::unused(&upper_camel(wanted)),
        },
        Slot::Unused(argument) => Argument::unused(argument),
        Slot::Implied(kind, argument, value) => {
            Argument { kind, name: argument.to_owned(), value: value.to_owned() }
        }
        Slot::Passive(active) => match field(active) {
            Some((_, Node::Bool(false))) => {
                Argument { kind: code::BOOLEAN, name: "Passive".into(), value: "true".into() }
            }
            _ => Argument::unused("Passive"),
        },
        Slot::Reserved(wanted, succeeded) => {
            let mut value = String::from("{");
            if let Some((_, Node::List(names))) = field(wanted) {
                for (position, item) in names.iter().enumerate() {
                    if position > 0 {
                        value.push(',');
                    }
                    renderer.write(&mut value, name, wanted, item);
                    let _ = write!(value, ":{succeeded}");
                }
            }
            value.push('}');
            Argument { kind: code::STRING_SET, name: upper_camel(wanted), value }
        }
    });
    Some(Described { alternative, service: narrative.service, index, arguments: arguments.collect() })
}

// -------------------------------------------------------------------------------------------------------
// from the tree of a message to the text of Table 5

/// What a serialized message consists of.
#[derive(Clone, Debug, PartialEq)]
enum Node {
    Null,
    Bool(bool),
    /// A field of an enumeration type: the only signed integers of the protobuf messages.
    Enumerator(i32),
    Number(String),
    Text(String),
    Bytes(Vec<u8>),
    List(Vec<Node>),
    /// A message: its name and its fields in declaration order.
    Record(&'static str, Vec<(&'static str, Node)>),
    /// An alternative of a `oneof`: its name, its position and its content.
    Variant(&'static str, u32, Box<Node>),
}

struct Renderer {
    time: TimeKind,
}

/// The handle messages: their `HLAargumentType` and the name their text starts with.
const HANDLES: [(&str, i32); 10] = [
    ("AttributeHandle", 0),
    ("DimensionHandle", 10),
    ("FederateHandle", 15),
    ("InteractionClassHandle", 27),
    ("MessageRetractionHandle", 33),
    ("ObjectClassHandle", 36),
    ("ObjectInstanceHandle", 37),
    ("ParameterHandle", 39),
    ("RegionHandle", 42),
    ("TransportationTypeHandle", 59),
];

/// The other messages that have an enumerator of `HLAargumentType`.
const COMPOSITES: [(&str, i32); 26] = [
    ("AttributeHandleSet", 1),
    ("AttributeHandleValueMap", 2),
    ("AttributeSetRegionSetPair", 3),
    ("AttributeSetRegionSetPairList", 4),
    ("ConfigurationResult", 8),
    ("Credentials", 9),
    ("DimensionHandleSet", 11),
    ("FederateHandleSaveStatusPair", 16),
    ("FederateHandleSaveStatusPairArray", 17),
    ("FederateHandleSet", 18),
    ("FederateRestoreStatus", 19),
    ("FederateRestoreStatusArray", 20),
    ("FederationExecutionInformation", 21),
    ("FederationExecutionInformationSet", 22),
    ("FederationExecutionMemberInformation", 23),
    ("FederationExecutionMemberInformationSet", 24),
    ("FomModule", 25),
    ("FomModuleSet", 26),
    ("InteractionClassHandleSet", 28),
    ("LogicalTime", 31),
    ("LogicalTimeInterval", 32),
    ("ParameterHandleValueMap", 40),
    ("RangeBounds", 41),
    ("ConveyedRegionSet", 43),
    ("RegionHandleSet", 43),
    ("RtiConfiguration", 47),
];

/// The record fields Table 5 names differently from the message.
const FIELD_NAMES: [((&str, &str), &str); 9] = [
    (("MessageRetractionReturn", "message_retraction_handle"), "handle"),
    (("TimeQueryReturn", "logical_time_is_valid"), "timeIsValid"),
    (("TimeQueryReturn", "logical_time"), "time"),
    (("AttributeSetRegionSetPair", "attribute_set"), "attributeHandleSet"),
    (("AttributeSetRegionSetPair", "region_set"), "regionHandleSet"),
    (("Credentials", "type"), "Type"),
    (("Credentials", "data"), "Data"),
    (("FederateHandleSaveStatusPair", "federate_handle"), "handle"),
    (("FederateHandleSaveStatusPair", "save_status"), "status"),
];

impl Renderer {
    /// The argument a field of a message stands for.
    fn argument(&self, message: &str, field: &str, node: &Node) -> Argument {
        let mut value = String::new();
        self.write(&mut value, message, field, node);
        Argument { kind: self.kind(message, field, node), name: upper_camel(field), value }
    }

    /// The enumerator of `HLAargumentType` for a field.
    fn kind(&self, message: &str, field: &str, node: &Node) -> i32 {
        match node {
            Node::Null => code::NULL,
            Node::Bool(_) => code::BOOLEAN,
            Node::Enumerator(value) => {
                enumerator(message, field, *value).map_or(code::NUMBER, |(kind, _)| kind)
            }
            Node::Number(_) => code::NUMBER,
            Node::Text(_) => code::STRING,
            Node::Bytes(_) if field == "user_supplied_tag" => code::USER_SUPPLIED_TAG,
            Node::Bytes(_) => code::VARIABLE_LENGTH_DATA,
            Node::List(items) if items.iter().all(|item| matches!(item, Node::Text(_))) => code::STRING_SET,
            Node::List(_) => code::STRING,
            Node::Record(name, _) => match *name {
                "MessageRetractionReturn" => 62,
                "TimeQueryReturn" => 58,
                name => HANDLES
                    .iter()
                    .chain(&COMPOSITES)
                    .find(|(known, _)| *known == name)
                    .map_or(code::STRING, |(_, kind)| *kind),
            },
            Node::Variant(_, _, content) => self.kind(message, field, content),
        }
    }

    /// Appends the text of a value (11.5.1). `message` and `field` say where the value is.
    fn write(&self, out: &mut String, message: &str, field: &str, node: &Node) {
        match node {
            Node::Null => out.push_str("null"),
            Node::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Node::Enumerator(value) => match enumerator(message, field, *value) {
                Some((_, name)) => quoted(out, name),
                None => {
                    let _ = write!(out, "{value}");
                }
            },
            Node::Number(text) => out.push_str(text),
            Node::Text(text) => quoted(out, text),
            Node::Bytes(octets) => quoted(out, &base64(octets)),
            Node::List(items) => self.list(out, message, field, items),
            Node::Record(name, fields) => self.record(out, name, fields),
            Node::Variant(_, _, content) => self.write(out, message, field, content),
        }
    }

    fn list(&self, out: &mut String, message: &str, field: &str, items: &[Node]) {
        out.push('[');
        for (position, item) in items.iter().enumerate() {
            if position > 0 {
                out.push(',');
            }
            self.write(out, message, field, item);
        }
        out.push(']');
    }

    fn record(&self, out: &mut String, name: &'static str, fields: &[(&'static str, Node)]) {
        if HANDLES.iter().any(|(handle, _)| *handle == name) {
            return match fields {
                [(_, Node::Bytes(octets))] => quoted(out, &handle_text(name, octets)),
                _ => out.push_str("null"),
            };
        }
        match (name, fields) {
            ("LogicalTime", [(_, Node::Bytes(octets))]) => quoted(out, &self.time_text("Time", octets)),
            ("LogicalTimeInterval", [(_, Node::Bytes(octets))]) => {
                quoted(out, &self.time_text("TimeInterval", octets));
            }
            // The designator of a module: its file name or its URL.
            ("FileFomModule", [(_, designator), ..]) => self.write(out, name, "name", designator),
            ("FomModule", [(_, Node::Variant("CompressedModule", ..))]) => quoted(out, ""),
            // A handle value map is a pair list keyed by the text of the handle.
            (_, [(_, Node::List(items))]) if name.ends_with("HandleValueMap") => {
                out.push('{');
                for (position, item) in items.iter().enumerate() {
                    let Node::Record(pair_name, pair) = item else { continue };
                    let [(key_field, key), (value_field, value)] = pair.as_slice() else { continue };
                    if position > 0 {
                        out.push(',');
                    }
                    self.write(out, pair_name, key_field, key);
                    out.push(':');
                    self.write(out, pair_name, value_field, value);
                }
                out.push('}');
            }
            // Sets and lists: a message with one repeated field.
            (_, [(field, Node::List(items))]) => self.list(out, name, field, items),
            // A message with one field is the value of that field (`FomModule`, a wrapper).
            (_, [(field, only)]) => self.write(out, name, field, only),
            _ => {
                out.push('{');
                for (position, (field, node)) in fields.iter().enumerate() {
                    if position > 0 {
                        out.push(',');
                    }
                    let known = FIELD_NAMES
                        .iter()
                        .find(|((message, original), _)| *message == name && original == field);
                    let label = match known {
                        Some((_, label)) => (*label).to_owned(),
                        None if *field == "restore_status" => "status".to_owned(),
                        None => lower_camel(field),
                    };
                    quoted(out, &label);
                    out.push(':');
                    self.write(out, name, field, node);
                }
                out.push('}');
            }
        }
    }

    /// `HLAfloat64Time<1.0>`, `HLAinteger64TimeInterval<5>`: the text of an encoded time of the
    /// representation of the federation execution.
    fn time_text(&self, what: &str, octets: &[u8]) -> String {
        let Ok(octets) = <[u8; 8]>::try_from(octets) else { return base64(octets) };
        match self.time {
            TimeKind::Float64 => format!("HLAfloat64{what}<{:?}>", f64::from_be_bytes(octets)),
            TimeKind::Integer64 => format!("HLAinteger64{what}<{}>", i64::from_be_bytes(octets)),
        }
    }
}

/// `AttributeHandle<1001>`: the name of the handle type and the number the octets encode.
fn handle_text(name: &str, octets: &[u8]) -> String {
    if octets.len() > 8 {
        return format!("{name}<{}>", base64(octets));
    }
    let number = octets.iter().fold(0_u64, |number, octet| (number << 8) | u64::from(*octet));
    format!("{name}<{number}>")
}

/// The `HLAargumentType` and the name of an enumerator, for the fields of an enumeration type.
fn enumerator(message: &str, field: &str, value: i32) -> Option<(i32, &'static str)> {
    let resign = |value| proto::ResignAction::try_from(value).ok().map(|e| (44, e.as_str_name()));
    match (message, field) {
        (_, "order_type" | "sent_order_type" | "received_order_type") | ("GetOrderTypeResponse", _) => {
            proto::OrderType::try_from(value).ok().map(|e| (38, e.as_str_name()))
        }
        (_, "resign_action") => resign(value),
        ("GetAutomaticResignDirectiveResponse" | "SetAutomaticResignDirectiveRequest", _) => resign(value),
        (_, "service_group") => proto::ServiceGroup::try_from(value).ok().map(|e| (50, e.as_str_name())),
        ("SynchronizationPointRegistrationFailed", "reason") => {
            proto::SynchronizationPointFailureReason::try_from(value).ok().map(|e| (56, e.as_str_name()))
        }
        ("FederationNotSaved", "reason") => {
            proto::SaveFailureReason::try_from(value).ok().map(|e| (48, e.as_str_name()))
        }
        ("FederationNotRestored", "reason") => {
            proto::RestoreFailureReason::try_from(value).ok().map(|e| (45, e.as_str_name()))
        }
        (_, "save_status") => proto::SaveStatus::try_from(value).ok().map(|e| (49, e.as_str_name())),
        (_, "restore_status") => proto::RestoreStatus::try_from(value).ok().map(|e| (46, e.as_str_name())),
        // Table 5 has no argument type for the result code itself: it is a string of its record.
        (_, "additional_settings_result_code") => {
            proto::AdditionalSettingsResultCode::try_from(value).ok().map(|e| (code::STRING, e.as_str_name()))
        }
        _ => None,
    }
}

/// `user_supplied_tag` to `UserSuppliedTag`.
fn upper_camel(snake: &str) -> String {
    let mut name = String::with_capacity(snake.len());
    for word in snake.split('_') {
        let mut letters = word.chars();
        if let Some(first) = letters.next() {
            name.extend(first.to_uppercase());
            name.push_str(letters.as_str());
        }
    }
    name
}

fn lower_camel(snake: &str) -> String {
    let name = upper_camel(snake);
    let mut letters = name.chars();
    match letters.next() {
        Some(first) => first.to_lowercase().chain(letters).collect(),
        None => name,
    }
}

/// A String of 11.5.1: between double quotation marks, with the backslash escapes.
pub(super) fn quoted(out: &mut String, text: &str) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            control if u32::from(control) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(control));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

/// Base 64 with the standard alphabet and padding.
fn base64(octets: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(octets.len().div_ceil(3) * 4);
    for chunk in octets.chunks(3) {
        let group = chunk.iter().fold(0_u32, |group, octet| (group << 8) | u32::from(*octet))
            << (8 * (3 - chunk.len()));
        for position in 0..4 {
            if position <= chunk.len() {
                let index = (group >> (18 - 6 * position)) & 0x3f;
                text.push(char::from(ALPHABET[index as usize]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

// -------------------------------------------------------------------------------------------------------
// the serializer that reads a message into a `Node`

/// The serializer never fails by itself; a `Serialize` implementation may.
#[derive(Debug)]
struct Unreadable(String);

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreadable {}

impl ser::Error for Unreadable {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

struct Reader;

/// A message, a sequence or an alternative that is being read.
struct Composite {
    name: &'static str,
    variant: Option<(&'static str, u32)>,
    fields: Vec<(&'static str, Node)>,
    items: Vec<Node>,
    record: bool,
}

impl Composite {
    fn list() -> Self {
        Self { name: "", variant: None, fields: Vec::new(), items: Vec::new(), record: false }
    }

    fn record(name: &'static str) -> Self {
        Self { name, record: true, ..Self::list() }
    }

    fn item<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unreadable> {
        self.items.push(value.serialize(Reader)?);
        Ok(())
    }

    fn field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result<(), Unreadable> {
        self.fields.push((key, value.serialize(Reader)?));
        Ok(())
    }

    fn finish(self) -> Node {
        let node = if self.record { Node::Record(self.name, self.fields) } else { Node::List(self.items) };
        match self.variant {
            Some((variant, index)) => Node::Variant(variant, index, Box::new(node)),
            None => node,
        }
    }
}

macro_rules! numbers {
    ($($method:ident: $type:ty),*) => {
        $(fn $method(self, value: $type) -> Result<Node, Unreadable> {
            Ok(Node::Number(value.to_string()))
        })*
    };
}

impl ser::Serializer for Reader {
    type Ok = Node;
    type Error = Unreadable;
    type SerializeSeq = Composite;
    type SerializeTuple = Composite;
    type SerializeTupleStruct = Composite;
    type SerializeTupleVariant = Composite;
    type SerializeMap = Composite;
    type SerializeStruct = Composite;
    type SerializeStructVariant = Composite;

    numbers!(serialize_i8: i8, serialize_i16: i16, serialize_i64: i64, serialize_u8: u8,
             serialize_u16: u16, serialize_u32: u32, serialize_u64: u64);

    fn serialize_bool(self, value: bool) -> Result<Node, Unreadable> {
        Ok(Node::Bool(value))
    }

    fn serialize_i32(self, value: i32) -> Result<Node, Unreadable> {
        Ok(Node::Enumerator(value))
    }

    fn serialize_f32(self, value: f32) -> Result<Node, Unreadable> {
        self.serialize_f64(value.into())
    }

    fn serialize_f64(self, value: f64) -> Result<Node, Unreadable> {
        // A Number of 11.5.1 has digits on both sides of the period.
        Ok(if value.is_finite() { Node::Number(format!("{value:?}")) } else { Node::Null })
    }

    fn serialize_char(self, value: char) -> Result<Node, Unreadable> {
        Ok(Node::Text(value.to_string()))
    }

    fn serialize_str(self, value: &str) -> Result<Node, Unreadable> {
        Ok(Node::Text(value.to_owned()))
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<Node, Unreadable> {
        Ok(Node::Bytes(value.to_vec()))
    }

    fn serialize_none(self) -> Result<Node, Unreadable> {
        Ok(Node::Null)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Node, Unreadable> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<Node, Unreadable> {
        Ok(Node::Null)
    }

    fn serialize_unit_struct(self, name: &'static str) -> Result<Node, Unreadable> {
        Ok(Node::Record(name, Vec::new()))
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        index: u32,
        variant: &'static str,
    ) -> Result<Node, Unreadable> {
        Ok(Node::Variant(variant, index, Box::new(Node::Null)))
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Node, Unreadable> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Node, Unreadable> {
        Ok(Node::Variant(variant, index, Box::new(value.serialize(self)?)))
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<Composite, Unreadable> {
        Ok(Composite::list())
    }

    fn serialize_tuple(self, _len: usize) -> Result<Composite, Unreadable> {
        Ok(Composite::list())
    }

    fn serialize_tuple_struct(self, _name: &'static str, _len: usize) -> Result<Composite, Unreadable> {
        Ok(Composite::list())
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Composite, Unreadable> {
        Ok(Composite { variant: Some((variant, index)), ..Composite::list() })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<Composite, Unreadable> {
        Ok(Composite::list())
    }

    fn serialize_struct(self, name: &'static str, _len: usize) -> Result<Composite, Unreadable> {
        Ok(Composite::record(name))
    }

    fn serialize_struct_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Composite, Unreadable> {
        Ok(Composite { variant: Some((variant, index)), ..Composite::record(name) })
    }
}

macro_rules! sequences {
    ($($trait:ident: $method:ident),*) => {
        $(impl ser::$trait for Composite {
            type Ok = Node;
            type Error = Unreadable;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unreadable> {
                self.item(value)
            }

            fn end(self) -> Result<Node, Unreadable> {
                Ok(self.finish())
            }
        })*
    };
}

sequences!(SerializeSeq: serialize_element, SerializeTuple: serialize_element,
           SerializeTupleStruct: serialize_field, SerializeTupleVariant: serialize_field);

impl ser::SerializeMap for Composite {
    type Ok = Node;
    type Error = Unreadable;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Unreadable> {
        self.item(key)
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Unreadable> {
        self.item(value)
    }

    fn end(self) -> Result<Node, Unreadable> {
        Ok(self.finish())
    }
}

impl ser::SerializeStruct for Composite {
    type Ok = Node;
    type Error = Unreadable;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Unreadable> {
        self.field(key, value)
    }

    fn end(self) -> Result<Node, Unreadable> {
        Ok(self.finish())
    }
}

impl ser::SerializeStructVariant for Composite {
    type Ok = Node;
    type Error = Unreadable;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Unreadable> {
        self.field(key, value)
    }

    fn end(self) -> Result<Node, Unreadable> {
        Ok(self.finish())
    }
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;
    use crate::handles::{AttributeHandle, ObjectInstanceHandle};

    fn argument(kind: i32, name: &str, value: &str) -> Argument {
        Argument { kind, name: name.into(), value: value.into() }
    }

    #[test]
    fn a_request_is_described_by_its_fields() {
        let request =
            Req::UpdateAttributeValuesWithTimeRequest(proto::UpdateAttributeValuesWithTimeRequest {
                object_instance: Some(ObjectInstanceHandle(10_001).to_proto()),
                attribute_values: Some(proto::AttributeHandleValueMap {
                    attribute_handle_value: vec![
                        proto::AttributeHandleValue {
                            attribute_handle: Some(AttributeHandle(1).to_proto()),
                            value: Bytes::from_static(b"base64EncodedData"),
                        },
                        proto::AttributeHandleValue {
                            attribute_handle: Some(AttributeHandle(3).to_proto()),
                            value: Bytes::new(),
                        },
                    ],
                }),
                user_supplied_tag: Bytes::from_static(b"\"t\\"),
                time: Some(proto::LogicalTime { data: Bytes::copy_from_slice(&1.0_f64.to_be_bytes()) }),
            });
        let described = describe(&request, TimeKind::Float64).unwrap();
        assert_eq!(described.alternative, "UpdateAttributeValuesWithTimeRequest");
        assert_eq!(
            described.arguments,
            [
                argument(37, "ObjectInstance", "\"ObjectInstanceHandle<10001>\""),
                argument(
                    2,
                    "AttributeValues",
                    "{\"AttributeHandle<1>\":\"YmFzZTY0RW5jb2RlZERhdGE=\",\"AttributeHandle<3>\":\"\"}"
                ),
                argument(60, "UserSuppliedTag", "\"InRc\""),
                argument(31, "Time", "\"HLAfloat64Time<1.0>\""),
            ]
        );
        let integer = describe(&request, TimeKind::Integer64).unwrap();
        assert_eq!(integer.arguments[3].value, "\"HLAinteger64Time<4607182418800017408>\"");
    }

    #[test]
    fn absent_arguments_enumerations_sets_and_records_follow_table_5() {
        let time = TimeKind::Float64;
        let arguments = |request: Req| describe(&request, time).unwrap().arguments;
        assert_eq!(
            arguments(Req::ResignFederationExecutionRequest(proto::ResignFederationExecutionRequest {
                resign_action: proto::ResignAction::DeleteObjects as i32,
            })),
            [argument(44, "ResignAction", "\"DELETE_OBJECTS\"")]
        );
        assert_eq!(
            arguments(Req::PublishObjectClassAttributesRequest(proto::PublishObjectClassAttributesRequest {
                object_class: None,
                attributes: Some(crate::convert::encode_handle_set([AttributeHandle(7), AttributeHandle(9)])),
            })),
            [
                argument(34, "ObjectClass", "null"),
                argument(1, "Attributes", "[\"AttributeHandle<7>\",\"AttributeHandle<9>\"]"),
            ]
        );
        assert_eq!(
            arguments(Req::SetRangeBoundsRequest(proto::SetRangeBoundsRequest {
                region: Some(crate::handles::RegionHandle(15).to_proto()),
                dimension: Some(crate::handles::DimensionHandle(2).to_proto()),
                range_bounds: Some(proto::RangeBounds { lower: 34, upper: 76 }),
            })),
            [
                argument(42, "Region", "\"RegionHandle<15>\""),
                argument(10, "Dimension", "\"DimensionHandle<2>\""),
                argument(41, "RangeBounds", "{\"lower\":34,\"upper\":76}"),
            ]
        );
        assert_eq!(
            arguments(Req::ReserveMultipleObjectInstanceNamesRequest(
                proto::ReserveMultipleObjectInstanceNamesRequest {
                    object_instance_names: vec!["Object1".into(), "a\"b\n".into()],
                }
            )),
            [argument(54, "ObjectInstanceNames", "[\"Object1\",\"a\\\"b\\n\"]")]
        );
        assert_eq!(arguments(Req::QueryGaltRequest(proto::QueryGaltRequest {})), []);

        let returned = |response: Resp| returned_argument(&response, time);
        assert_eq!(
            returned(Resp::QueryGaltResponse(proto::QueryGaltResponse {
                result: Some(proto::TimeQueryReturn {
                    logical_time_is_valid: true,
                    logical_time: Some(proto::LogicalTime {
                        data: Bytes::copy_from_slice(&0.5_f64.to_be_bytes())
                    }),
                }),
            })),
            argument(58, "Result", "{\"timeIsValid\":true,\"time\":\"HLAfloat64Time<0.5>\"}")
        );
        assert_eq!(
            returned(Resp::GetAutomaticResignDirectiveResponse(proto::GetAutomaticResignDirectiveResponse {
                result: proto::ResignAction::NoAction as i32,
            })),
            argument(44, "Result", "\"NO_ACTION\"")
        );
        assert_eq!(
            returned(Resp::PublishInteractionClassResponse(proto::PublishInteractionClassResponse {})),
            Argument::null()
        );
    }

    #[test]
    fn a_callback_names_its_service_and_its_service_group() {
        let service = |callback: Callback| {
            let described = describe(&callback, TimeKind::Float64).unwrap();
            (callback_service_name(&described), callback_group(described.index))
        };
        assert_eq!(
            service(Callback::ConnectionLost(Default::default())),
            ("ConnectionLost".into(), ServiceGroup::FederationManagement)
        );
        assert_eq!(
            service(Callback::FederationRestoreStatusResponse(Default::default())),
            ("FederationRestoreStatusResponse".into(), ServiceGroup::FederationManagement)
        );
        assert_eq!(
            service(Callback::StartRegistrationForObjectClass(Default::default())),
            ("StartRegistrationForObjectClass".into(), ServiceGroup::DeclarationManagement)
        );
        assert_eq!(
            service(Callback::TurnInteractionsOff(Default::default())),
            ("TurnInteractionsOff".into(), ServiceGroup::DeclarationManagement)
        );
        assert_eq!(
            service(Callback::ObjectInstanceNameReservationSucceeded(Default::default())),
            ("ObjectInstanceNameReserved".into(), ServiceGroup::ObjectManagement)
        );
        assert_eq!(
            service(Callback::ReflectAttributeValuesWithTime(Default::default())),
            ("ReflectAttributeValues".into(), ServiceGroup::ObjectManagement)
        );
        assert_eq!(
            service(Callback::TurnUpdatesOnForObjectInstanceWithRate(Default::default())),
            ("TurnUpdatesOnForObjectInstance".into(), ServiceGroup::ObjectManagement)
        );
        assert_eq!(
            service(Callback::ReportInteractionTransportationType(Default::default())),
            ("ReportInteractionTransportationType".into(), ServiceGroup::ObjectManagement)
        );
        assert_eq!(
            service(Callback::RequestAttributeOwnershipAssumption(Default::default())),
            ("RequestAttributeOwnershipAssumption".into(), ServiceGroup::OwnershipManagement)
        );
        // The alternatives of one service have the title of that service (Table 20, HLAservice).
        assert_eq!(
            service(Callback::AttributeIsOwnedByRti(Default::default())),
            ("InformAttributeOwnership".into(), ServiceGroup::OwnershipManagement)
        );
        assert_eq!(
            service(Callback::FederationNotSaved(Default::default())),
            ("FederationSaved".into(), ServiceGroup::FederationManagement)
        );
        assert_eq!(
            service(Callback::SynchronizationPointRegistrationFailed(Default::default())),
            ("ConfirmSynchronizationPointRegistration".into(), ServiceGroup::FederationManagement)
        );
        assert_eq!(
            service(Callback::MultipleObjectInstanceNameReservationSucceeded(Default::default())),
            ("MultipleObjectInstanceNamesReserved".into(), ServiceGroup::ObjectManagement)
        );
        assert_eq!(
            service(Callback::TimeRegulationEnabled(Default::default())),
            ("TimeRegulationEnabled".into(), ServiceGroup::TimeManagement)
        );
        assert_eq!(
            service(Callback::RequestRetraction(Default::default())),
            ("RequestRetraction".into(), ServiceGroup::TimeManagement)
        );
    }

    /// The fields a narrative layout names, checked against the message of its alternative.
    fn unknown_fields<T: Serialize>(invocation: &T) -> (&'static str, Vec<&'static str>) {
        let Ok(Node::Variant(alternative, _, message)) = invocation.serialize(Reader) else { panic!() };
        let Node::Record(_, fields) = *message else { panic!("{alternative} holds a message") };
        let narrative = narrative::of(alternative).unwrap_or_else(|| panic!("no layout for {alternative}"));
        let has = |fields: &[(&'static str, Node)], wanted: &str| fields.iter().any(|(f, _)| *f == wanted);
        let unknown = narrative.slots.iter().filter_map(|slot| match *slot {
            Slot::Field(field) | Slot::Passive(field) | Slot::Reserved(field, _) => {
                (!has(&fields, field)).then_some(field)
            }
            Slot::Nested(outer, _) => (!has(&fields, outer)).then_some(outer),
            Slot::Unused(_) | Slot::Implied(..) => None,
        });
        (alternative, unknown.collect())
    }

    #[test]
    fn every_narrative_layout_names_an_alternative_and_fields_of_its_message() {
        macro_rules! alternatives {
            ($enumeration:ident: $($variant:ident),* $(,)?) => {
                vec![$(unknown_fields(&$enumeration::$variant(Default::default()))),*]
            };
        }
        let mut checked = alternatives![Req:
            ConnectRequest, ConnectWithCredentialsRequest, ConnectWithConfigurationRequest,
            ConnectWithConfigurationAndCredentialsRequest, CreateFederationExecutionRequest,
            CreateFederationExecutionWithTimeRequest, CreateFederationExecutionWithModulesRequest,
            CreateFederationExecutionWithModulesAndTimeRequest, CreateFederationExecutionWithMimRequest,
            JoinFederationExecutionRequest, JoinFederationExecutionWithNameRequest,
            JoinFederationExecutionWithModulesRequest, RegisterFederationSynchronizationPointRequest,
            RequestFederationSaveRequest, UnpublishObjectClassRequest, UnsubscribeObjectClassRequest,
            UnpublishObjectClassDirectedInteractionsRequest,
            UnsubscribeObjectClassDirectedInteractionsRequest, SubscribeObjectClassAttributesRequest,
            SubscribeObjectClassAttributesWithRateRequest, SubscribeObjectClassAttributesPassivelyRequest,
            SubscribeObjectClassAttributesPassivelyWithRateRequest, SubscribeInteractionClassRequest,
            SubscribeInteractionClassPassivelyRequest, SubscribeObjectClassDirectedInteractionsRequest,
            SubscribeObjectClassDirectedInteractionsUniversallyRequest, RegisterObjectInstanceRequest,
            RegisterObjectInstanceWithRegionsRequest, UpdateAttributeValuesRequest, SendInteractionRequest,
            SendDirectedInteractionRequest, DeleteObjectInstanceRequest, SendInteractionWithRegionsRequest,
            SubscribeObjectClassAttributesWithRegionsRequest,
            SubscribeObjectClassAttributesWithRegionsAndRateRequest,
            SubscribeInteractionClassWithRegionsRequest,
        ];
        checked.extend(alternatives![Callback:
            SynchronizationPointRegistrationSucceeded, SynchronizationPointRegistrationFailed,
            InitiateFederateSave, FederationSaved, FederationNotSaved, FederationRestored,
            FederationNotRestored, ReportFederationExecutionMembers, ReportFederationExecutionDoesNotExist,
            RequestFederationRestoreSucceeded, RequestFederationRestoreFailed,
            ObjectInstanceNameReservationSucceeded, ObjectInstanceNameReservationFailed,
            MultipleObjectInstanceNameReservationSucceeded, MultipleObjectInstanceNameReservationFailed,
            ReflectAttributeValues, ReflectAttributeValuesWithTime, ReceiveInteraction,
            ReceiveInteractionWithTime, ReceiveDirectedInteraction, ReceiveDirectedInteractionWithTime,
            RemoveObjectInstance, RemoveObjectInstanceWithTime, TurnUpdatesOnForObjectInstance,
            AttributeIsNotOwned, AttributeIsOwnedByRti,
        ]);
        for (alternative, unknown) in &checked {
            assert!(unknown.is_empty(), "{alternative} has no field {unknown:?}");
        }
        let checked: Vec<&str> = checked.iter().map(|(alternative, _)| *alternative).collect();
        for (alternative, _) in narrative::NARRATIVES {
            assert!(checked.contains(alternative), "{alternative} is not an alternative that was checked");
        }
        assert_eq!(checked.len(), narrative::NARRATIVES.len(), "one layout per alternative");
    }

    #[test]
    fn the_supplied_arguments_are_those_of_the_service_narrative() {
        let time = TimeKind::Float64;
        let unused = |name: &str| argument(34, name, "null");
        // 6.10: an optional timestamp that is not used is Null.
        let update = Req::UpdateAttributeValuesRequest(proto::UpdateAttributeValuesRequest {
            object_instance: Some(ObjectInstanceHandle(7).to_proto()),
            attribute_values: Some(proto::AttributeHandleValueMap::default()),
            user_supplied_tag: Bytes::new(),
        });
        assert_eq!(
            describe(&update, time).unwrap().arguments,
            [
                argument(37, "ObjectInstance", "\"ObjectInstanceHandle<7>\""),
                argument(2, "AttributeValues", "{}"),
                argument(60, "UserSuppliedTag", "\"\""),
                unused("Time"),
            ]
        );
        // 5.8: the passive subscription indicator is said by the alternative, the rate is not used.
        let passive = Req::SubscribeObjectClassAttributesPassivelyRequest(Default::default());
        assert_eq!(
            describe(&passive, time).unwrap().arguments[2..],
            [argument(6, "Passive", "true"), unused("UpdateRateDesignator")]
        );
        let active = Req::SubscribeObjectClassAttributesRequest(Default::default());
        assert_eq!(
            describe(&active, time).unwrap().arguments[2..],
            [unused("Passive"), unused("UpdateRateDesignator")]
        );
        // 9.10: narrative order (class, regions, indicator), not field order (class, active, regions).
        let with_regions = |active| {
            let request = proto::SubscribeInteractionClassWithRegionsRequest {
                interaction_class: None,
                active,
                regions: Some(proto::RegionHandleSet::default()),
            };
            describe(&Req::SubscribeInteractionClassWithRegionsRequest(request), time).unwrap().arguments
        };
        assert_eq!(
            with_regions(false),
            [unused("InteractionClass"), argument(43, "Regions", "[]"), argument(6, "Passive", "true")]
        );
        assert_eq!(with_regions(true)[2], unused("Passive"));
        // 4.2: the configuration is three arguments; 4.11: the optional name comes first.
        let connect = Req::ConnectWithConfigurationRequest(proto::ConnectWithConfigurationRequest {
            rti_configuration: Some(proto::RtiConfiguration {
                configuration_name: "Lab".into(),
                rti_address: "host:1".into(),
                additional_settings: String::new(),
            }),
        });
        assert_eq!(
            describe(&connect, time).unwrap().arguments,
            [
                unused("CallbackModel"),
                argument(53, "ConfigurationName", "\"Lab\""),
                argument(53, "RtiAddress", "\"host:1\""),
                argument(53, "AdditionalSettings", "\"\""),
                unused("Credentials"),
            ]
        );
        let join = Req::JoinFederationExecutionRequest(proto::JoinFederationExecutionRequest {
            federate_type: "t".into(),
            federation_name: "F".into(),
        });
        assert_eq!(
            describe(&join, time).unwrap().arguments,
            [
                unused("FederateName"),
                argument(53, "FederateType", "\"t\""),
                argument(53, "FederationName", "\"F\""),
                unused("AdditionalFomModules"),
            ]
        );
        // 6.17, 6.11, 4.23 and 6.6 at the federate: seven, ten, two and one argument.
        let removed = describe(&Callback::RemoveObjectInstance(Default::default()), time).unwrap();
        assert_eq!(
            removed.arguments,
            [
                unused("ObjectInstance"),
                argument(60, "UserSuppliedTag", "\"\""),
                argument(38, "SentOrderType", "\"RECEIVE\""),
                unused("ProducingFederate"),
                unused("Time"),
                unused("ReceivedOrderType"),
                unused("OptionalRetraction"),
            ]
        );
        let reflected =
            describe(&Callback::ReflectAttributeValuesWithTime(Default::default()), time).unwrap();
        let names: Vec<&str> = reflected.arguments.iter().map(|argument| argument.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ObjectInstance",
                "AttributeValues",
                "UserSuppliedTag",
                "SentOrderType",
                "TransportationType",
                "ProducingFederate",
                "Time",
                "ReceivedOrderType",
                "OptionalRetraction",
                "OptionalSentRegions",
            ]
        );
        let not_saved = Callback::FederationNotSaved(proto::FederationNotSaved {
            reason: proto::SaveFailureReason::SaveAborted as i32,
        });
        assert_eq!(
            describe(&not_saved, time).unwrap().arguments,
            [argument(6, "Succeeded", "false"), argument(48, "Reason", "\"SAVE_ABORTED\"")]
        );
        let saved = describe(&Callback::FederationSaved(Default::default()), time).unwrap();
        assert_eq!(saved.arguments, [argument(6, "Succeeded", "true"), unused("Reason")]);
        let reserved = Callback::MultipleObjectInstanceNameReservationFailed(
            proto::MultipleObjectInstanceNameReservationFailed {
                object_instance_names: vec!["a".into(), "b".into()],
            },
        );
        assert_eq!(
            describe(&reserved, time).unwrap().arguments,
            [argument(54, "ObjectInstanceNames", "{\"a\":false,\"b\":false}")]
        );
    }

    #[test]
    fn service_names_and_base_64() {
        assert_eq!(service_name("Update Attribute Values"), "UpdateAttributeValues");
        assert_eq!(service_name("Query GALT"), "QueryGALT");
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
