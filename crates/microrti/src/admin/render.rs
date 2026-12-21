//! Rendering of what the taps captured: traffic records and trace records as the API shows them, handles
//! named and values decoded with the digest of the FOM ([`super::digest`]), on the threads of the streams
//! and of the trace writer, never under a lock of the engine.
//!
//! The services that carry data have a structured form: Update Attribute Values, Send Interaction,
//! Register Object Instance and Delete Object Instance, and the callbacks Discover Object Instance,
//! Reflect Attribute Values, Receive Interaction and Remove Object Instance (each with its timed variant).
//! The other services are given as `{"debug": "<the protobuf message>"}`, the text of its `Debug`
//! rendering: complete, readable, but not a stable schema. Records are messages of the schema
//! (`TrafficRecord`, `TraceRecord`).

use axum::body::Bytes;
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::call_response::CallResponse as Response;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{AttributeHandleValueMap, ParameterHandleValueMap};
use std::collections::BTreeMap;

use microrti_admin_proto::v1;

use super::api::rfc3339;
use super::digest::{Digest, ResponseBudget, hex, undecoded};
use super::taps::{TraceCapture, TrafficRecord, callback_name};
use crate::text::written;

fn handle4(data: Option<&Bytes>) -> Option<u32> {
    Some(u32::from_be_bytes(data?.as_ref().try_into().ok()?))
}

fn handle8(data: Option<&Bytes>) -> Option<u64> {
    Some(u64::from_be_bytes(data?.as_ref().try_into().ok()?))
}

fn object_class_name(digest: Option<&Digest>, class: Option<u32>) -> Option<String> {
    digest.zip(class).and_then(|(digest, class)| digest.object_class(class)).map(str::to_owned)
}

fn interaction_class_name(digest: Option<&Digest>, class: Option<u32>) -> Option<String> {
    digest.zip(class).and_then(|(digest, class)| digest.interaction_class(class)).map(str::to_owned)
}

fn time(digest: Option<&Digest>, bytes: Option<&Bytes>) -> Option<v1::LogicalTime> {
    digest.zip(bytes).and_then(|(digest, bytes)| digest.time(bytes))
}

/// The values of attributes by name: `{"Flavor": {raw, decoded, error}}`, decoded within the budget of one
/// record.
fn attribute_values(digest: Option<&Digest>, values: &[(u32, Bytes)]) -> BTreeMap<String, v1::Value> {
    let mut budget = ResponseBudget::new();
    values
        .iter()
        .map(|(id, bytes)| match digest {
            Some(digest) => (digest.attribute(*id), digest.attribute_value(*id, bytes, &mut budget)),
            None => (format!("attribute {id}"), undecoded(bytes)),
        })
        .collect()
}

fn parameter_values(digest: Option<&Digest>, values: &[(u32, Bytes)]) -> BTreeMap<String, v1::Value> {
    let mut budget = ResponseBudget::new();
    values
        .iter()
        .map(|(id, bytes)| match digest {
            Some(digest) => (digest.parameter(*id), digest.parameter_value(*id, bytes, &mut budget)),
            None => (format!("parameter {id}"), undecoded(bytes)),
        })
        .collect()
}

fn attribute_pairs(map: Option<&AttributeHandleValueMap>) -> Vec<(u32, Bytes)> {
    map.map(|map| {
        map.attribute_handle_value
            .iter()
            .filter_map(|pair| {
                Some((handle4(pair.attribute_handle.as_ref().map(|h| &h.data))?, pair.value.clone()))
            })
            .collect()
    })
    .unwrap_or_default()
}

fn parameter_pairs(map: Option<&ParameterHandleValueMap>) -> Vec<(u32, Bytes)> {
    map.map(|map| {
        map.parameter_handle_value
            .iter()
            .filter_map(|pair| {
                Some((handle4(pair.parameter_handle.as_ref().map(|h| &h.data))?, pair.value.clone()))
            })
            .collect()
    })
    .unwrap_or_default()
}

/// The attribute and parameter handles a capture holds, so that its digest knows them all.
pub(crate) fn handles_of(capture: &TraceCapture) -> (Vec<u32>, Vec<u32>) {
    match capture {
        TraceCapture::Call { request, .. } => match &request.call_request {
            Some(Request::UpdateAttributeValuesRequest(r)) => {
                (ids(&attribute_pairs(r.attribute_values.as_ref())), vec![])
            }
            Some(Request::UpdateAttributeValuesWithTimeRequest(r)) => {
                (ids(&attribute_pairs(r.attribute_values.as_ref())), vec![])
            }
            Some(Request::SendInteractionRequest(r)) => {
                (vec![], ids(&parameter_pairs(r.parameter_values.as_ref())))
            }
            Some(Request::SendInteractionWithTimeRequest(r)) => {
                (vec![], ids(&parameter_pairs(r.parameter_values.as_ref())))
            }
            Some(Request::SendDirectedInteractionRequest(r)) => {
                (vec![], ids(&parameter_pairs(r.parameter_values.as_ref())))
            }
            Some(Request::SendDirectedInteractionWithTimeRequest(r)) => {
                (vec![], ids(&parameter_pairs(r.parameter_values.as_ref())))
            }
            _ => (vec![], vec![]),
        },
        TraceCapture::Callback { callback, .. } => match &callback.callback_request {
            Some(Callback::ReflectAttributeValues(c)) => {
                (ids(&attribute_pairs(c.attribute_values.as_ref())), vec![])
            }
            Some(Callback::ReflectAttributeValuesWithTime(c)) => {
                (ids(&attribute_pairs(c.attribute_values.as_ref())), vec![])
            }
            Some(Callback::ReceiveInteraction(c)) => {
                (vec![], ids(&parameter_pairs(c.parameter_values.as_ref())))
            }
            Some(Callback::ReceiveInteractionWithTime(c)) => {
                (vec![], ids(&parameter_pairs(c.parameter_values.as_ref())))
            }
            Some(Callback::ReceiveDirectedInteraction(c)) => {
                (vec![], ids(&parameter_pairs(c.parameter_values.as_ref())))
            }
            Some(Callback::ReceiveDirectedInteractionWithTime(c)) => {
                (vec![], ids(&parameter_pairs(c.parameter_values.as_ref())))
            }
            _ => (vec![], vec![]),
        },
    }
}

fn ids(pairs: &[(u32, Bytes)]) -> Vec<u32> {
    pairs.iter().map(|(id, _)| *id).collect()
}

/// The kind of a traffic record, as the taps name it.
pub(crate) fn traffic_kind(kind: &str) -> v1::traffic_record::Kind {
    v1::traffic_record::Kind::from_str_name(kind).unwrap_or(v1::traffic_record::Kind::Unspecified)
}

/// A record of the traffic stream, with the values of its attributes or parameters or not.
pub(crate) fn traffic(record: &TrafficRecord, digest: Option<&Digest>, values: bool) -> v1::TrafficRecord {
    use v1::traffic_record::Kind;
    let kind = traffic_kind(record.kind);
    let interaction = matches!(kind, Kind::Interaction | Kind::DirectedInteraction);
    let class = if interaction {
        interaction_class_name(digest, record.class)
    } else {
        object_class_name(digest, record.class)
    };
    let (values, parameters) = match kind {
        _ if !values => (BTreeMap::new(), BTreeMap::new()),
        Kind::Update => (attribute_values(digest, &record.values), BTreeMap::new()),
        Kind::Interaction | Kind::DirectedInteraction => {
            (BTreeMap::new(), parameter_values(digest, &record.values))
        }
        _ => (BTreeMap::new(), BTreeMap::new()),
    };
    v1::TrafficRecord {
        seq: record.seq,
        kind: kind.into(),
        time: rfc3339(record.time),
        federation: record.federation.clone(),
        federate: record.federate,
        class,
        timestamp: time(digest, record.timestamp.as_ref()),
        // A directed interaction keeps the object instance it is sent to.
        object: if kind == Kind::Interaction { None } else { record.object },
        name: record.name.clone(),
        tag: record.tag.as_ref().map(|tag| hex(tag)),
        values,
        parameters,
        object_name: record.object_name.clone(),
        federate_name: record.federate_name.clone(),
    }
}

/// The longest form of a message that has no structured one, and of the message of an exception.
const LONGEST: usize = 4096;

fn debug(message: &impl std::fmt::Debug) -> v1::TraceArguments {
    v1::TraceArguments { debug: Some(written(format_args!("{message:?}"), LONGEST)), ..Default::default() }
}

fn object(digest: Option<&Digest>, handle: Option<u64>, class: Option<u32>) -> Option<v1::ObjectRef> {
    Some(v1::ObjectRef { handle, class: object_class_name(digest, class) })
}

/// The arguments of a call.
fn call_arguments(request: &Request, digest: Option<&Digest>, class: Option<u32>) -> v1::TraceArguments {
    let tag = |tag: &Bytes| Some(hex(tag));
    match request {
        Request::UpdateAttributeValuesRequest(r) => v1::TraceArguments {
            object: object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            values: attribute_values(digest, &attribute_pairs(r.attribute_values.as_ref())),
            tag: tag(&r.user_supplied_tag),
            ..Default::default()
        },
        Request::UpdateAttributeValuesWithTimeRequest(r) => v1::TraceArguments {
            object: object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            values: attribute_values(digest, &attribute_pairs(r.attribute_values.as_ref())),
            tag: tag(&r.user_supplied_tag),
            timestamp: time(digest, r.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        Request::SendInteractionRequest(r) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(r.interaction_class.as_ref().map(|h| &h.data))),
            parameters: parameter_values(digest, &parameter_pairs(r.parameter_values.as_ref())),
            tag: tag(&r.user_supplied_tag),
            ..Default::default()
        },
        Request::SendInteractionWithTimeRequest(r) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(r.interaction_class.as_ref().map(|h| &h.data))),
            parameters: parameter_values(digest, &parameter_pairs(r.parameter_values.as_ref())),
            tag: tag(&r.user_supplied_tag),
            timestamp: time(digest, r.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        Request::SendDirectedInteractionRequest(r) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(r.interaction_class.as_ref().map(|h| &h.data))),
            object: object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            parameters: parameter_values(digest, &parameter_pairs(r.parameter_values.as_ref())),
            tag: tag(&r.user_supplied_tag),
            ..Default::default()
        },
        Request::SendDirectedInteractionWithTimeRequest(r) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(r.interaction_class.as_ref().map(|h| &h.data))),
            object: object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            parameters: parameter_values(digest, &parameter_pairs(r.parameter_values.as_ref())),
            tag: tag(&r.user_supplied_tag),
            timestamp: time(digest, r.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        Request::RegisterObjectInstanceRequest(r) => v1::TraceArguments {
            class: object_class_name(digest, handle4(r.object_class.as_ref().map(|h| &h.data))),
            ..Default::default()
        },
        Request::RegisterObjectInstanceWithNameRequest(r) => v1::TraceArguments {
            class: object_class_name(digest, handle4(r.object_class.as_ref().map(|h| &h.data))),
            name: Some(r.object_instance_name.clone()),
            ..Default::default()
        },
        Request::DeleteObjectInstanceRequest(r) => v1::TraceArguments {
            object: object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            tag: tag(&r.user_supplied_tag),
            ..Default::default()
        },
        Request::DeleteObjectInstanceWithTimeRequest(r) => v1::TraceArguments {
            object: object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            tag: tag(&r.user_supplied_tag),
            timestamp: time(digest, r.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        other => debug(other),
    }
}

/// The result of a call that succeeded.
fn call_result(response: &Response) -> v1::TraceResult {
    match response {
        Response::RegisterObjectInstanceResponse(r) => {
            v1::TraceResult { object: handle8(r.result.as_ref().map(|h| &h.data)), debug: None }
        }
        Response::RegisterObjectInstanceWithNameResponse(r) => {
            v1::TraceResult { object: handle8(r.result.as_ref().map(|h| &h.data)), debug: None }
        }
        other => v1::TraceResult { object: None, debug: Some(written(format_args!("{other:?}"), LONGEST)) },
    }
}

/// The arguments of a callback.
fn callback_arguments(
    callback: &Callback,
    digest: Option<&Digest>,
    class: Option<u32>,
) -> v1::TraceArguments {
    let tag = |tag: &Bytes| Some(hex(tag));
    let producer = |data: Option<&Bytes>| handle4(data);
    match callback {
        Callback::DiscoverObjectInstance(c) => v1::TraceArguments {
            object: object(
                digest,
                handle8(c.object_instance.as_ref().map(|h| &h.data)),
                handle4(c.object_class.as_ref().map(|h| &h.data)),
            ),
            class: object_class_name(digest, handle4(c.object_class.as_ref().map(|h| &h.data))),
            name: Some(c.object_instance_name.clone()),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            ..Default::default()
        },
        Callback::ReflectAttributeValues(c) => v1::TraceArguments {
            object: object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            values: attribute_values(digest, &attribute_pairs(c.attribute_values.as_ref())),
            tag: tag(&c.user_supplied_tag),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            ..Default::default()
        },
        Callback::ReflectAttributeValuesWithTime(c) => v1::TraceArguments {
            object: object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            values: attribute_values(digest, &attribute_pairs(c.attribute_values.as_ref())),
            tag: tag(&c.user_supplied_tag),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            timestamp: time(digest, c.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        Callback::ReceiveInteraction(c) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(c.interaction_class.as_ref().map(|h| &h.data))),
            parameters: parameter_values(digest, &parameter_pairs(c.parameter_values.as_ref())),
            tag: tag(&c.user_supplied_tag),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            ..Default::default()
        },
        Callback::ReceiveInteractionWithTime(c) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(c.interaction_class.as_ref().map(|h| &h.data))),
            parameters: parameter_values(digest, &parameter_pairs(c.parameter_values.as_ref())),
            tag: tag(&c.user_supplied_tag),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            timestamp: time(digest, c.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        Callback::ReceiveDirectedInteraction(c) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(c.interaction_class.as_ref().map(|h| &h.data))),
            object: object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            parameters: parameter_values(digest, &parameter_pairs(c.parameter_values.as_ref())),
            tag: tag(&c.user_supplied_tag),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            ..Default::default()
        },
        Callback::ReceiveDirectedInteractionWithTime(c) => v1::TraceArguments {
            class: interaction_class_name(digest, handle4(c.interaction_class.as_ref().map(|h| &h.data))),
            object: object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            parameters: parameter_values(digest, &parameter_pairs(c.parameter_values.as_ref())),
            tag: tag(&c.user_supplied_tag),
            producing_federate: producer(c.producing_federate.as_ref().map(|h| &h.data)),
            timestamp: time(digest, c.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        Callback::RemoveObjectInstance(c) => v1::TraceArguments {
            object: object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            tag: tag(&c.user_supplied_tag),
            ..Default::default()
        },
        Callback::RemoveObjectInstanceWithTime(c) => v1::TraceArguments {
            object: object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            tag: tag(&c.user_supplied_tag),
            timestamp: time(digest, c.time.as_ref().map(|t| &t.data)),
            ..Default::default()
        },
        other => debug(other),
    }
}

/// A record of a trace; `kind` is the direction, as every streamed record has a kind.
pub(crate) fn trace(seq: u64, capture: &TraceCapture, digest: Option<&Digest>) -> v1::TraceRecord {
    use v1::trace_record::Direction;
    match capture {
        TraceCapture::Call {
            time,
            federation,
            federate,
            service,
            request,
            response,
            duration,
            object_class,
            ..
        } => {
            let arguments =
                request.call_request.as_ref().map(|request| call_arguments(request, digest, *object_class));
            let (result, exception) = match &response.call_response {
                Some(Response::ExceptionData(exception)) => (
                    None,
                    Some(v1::TraceException {
                        kind: exception.exception_name.clone(),
                        message: written(format_args!("{}", exception.details), LONGEST),
                    }),
                ),
                Some(response) => (Some(call_result(response)), None),
                None => (None, None),
            };
            v1::TraceRecord {
                seq,
                time: rfc3339(*time),
                federation: federation.clone(),
                federate: *federate,
                kind: Direction::Call.into(),
                direction: Direction::Call.into(),
                service: service.clone(),
                arguments,
                result,
                exception,
                duration_us: Some(u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)),
            }
        }
        TraceCapture::Callback { time, federation, federate, callback, object_class, .. } => {
            let (service, arguments) = match &callback.callback_request {
                Some(alternative) => {
                    (callback_name(alternative), Some(callback_arguments(alternative, digest, *object_class)))
                }
                None => ("Callback".to_owned(), None),
            };
            v1::TraceRecord {
                seq,
                time: rfc3339(*time),
                federation: federation.clone(),
                federate: *federate,
                kind: Direction::Callback.into(),
                direction: Direction::Callback.into(),
                service,
                arguments,
                result: None,
                exception: None,
                duration_us: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn a_traffic_record_goes_with_or_without_its_values() {
        for (kind, values, parameters) in
            [("update", 1, 0), ("interaction", 0, 1), ("directed_interaction", 0, 1), ("delete", 0, 0)]
        {
            let record = TrafficRecord {
                seq: 1,
                kind,
                time: SystemTime::UNIX_EPOCH,
                federation: "Lunch".to_owned(),
                federate: 1,
                federate_name: None,
                object: Some(101),
                object_name: None,
                class: None,
                name: None,
                timestamp: None,
                tag: Some(Bytes::from_static(b"t")),
                values: vec![(7, Bytes::from_static(&[1, 2]))],
            };
            let whole = traffic(&record, None, true);
            assert_eq!((whole.values.len(), whole.parameters.len()), (values, parameters), "{kind}");
            let bare = traffic(&record, None, false);
            assert!(bare.values.is_empty() && bare.parameters.is_empty(), "{kind}");
            assert_eq!(
                bare,
                v1::TrafficRecord { values: BTreeMap::new(), parameters: BTreeMap::new(), ..whole }
            );
        }
    }

    /// The decoded values of one record share one budget: 32 values of 4 octets that each decode into a
    /// megabyte (256 empty records with a field name of 4 096 octets) make a record of a few megabytes, the
    /// values beyond the budget said not decoded, with their octets.
    #[test]
    fn the_decoded_values_of_one_record_share_one_budget() {
        use super::super::digest::{Digest, NOT_DECODED};
        let long = "N".repeat(4096);
        let mut attributes = String::new();
        for n in 0..32 {
            attributes.push_str(&format!(
                "<attribute><name>a{n}</name><dataType>Wides</dataType><updateType>Conditional</updateType>\
                 <updateCondition>NA</updateCondition><ownership>NoTransfer</ownership>\
                 <sharing>PublishSubscribe</sharing><transportation>HLAreliable</transportation>\
                 <order>Receive</order></attribute>"
            ));
        }
        let module = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"><objects><objectClass>\
             <name>HLAobjectRoot</name><objectClass><name>Bag</name><sharing>PublishSubscribe</sharing>\
             {attributes}</objectClass></objectClass></objects><dataTypes><arrayDataTypes><arrayData>\
             <name>Wides</name><dataType>Wide</dataType><cardinality>Dynamic</cardinality>\
             <encoding>HLAvariableArray</encoding></arrayData></arrayDataTypes><fixedRecordDataTypes>\
             <fixedRecordData><name>Wide</name><encoding>HLAfixedRecord</encoding><field><name>{long}</name>\
             <dataType>HLAtoken</dataType></field></fixedRecordData></fixedRecordDataTypes></dataTypes>\
             </objectModel>"
        );
        let mut fdd = microrti_fom::Fdd::with_standard_mim();
        fdd.merge(&[microrti_fom::parse_module("Bag.xml", module.as_bytes()).unwrap()]).unwrap();
        let class = fdd.object_class_by_name("Bag").unwrap();
        let ids: Vec<u32> =
            (0..32).map(|n| fdd.attribute_by_name(class, &format!("a{n}")).unwrap().0).collect();
        let digest = Digest::build(&fdd, "HLAfloat64Time");
        let record = TrafficRecord {
            seq: 1,
            kind: "update",
            time: SystemTime::UNIX_EPOCH,
            federation: "Bags".to_owned(),
            federate: 1,
            federate_name: None,
            object: Some(101),
            object_name: None,
            class: None,
            name: None,
            timestamp: None,
            tag: None,
            values: ids.iter().map(|id| (*id, Bytes::copy_from_slice(&256u32.to_be_bytes()))).collect(),
        };
        let rendered = traffic(&record, Some(&digest), true);
        assert_eq!(rendered.values.len(), 32);
        let decoded = rendered.values.values().filter(|value| value.decoded.is_some()).count();
        let refused =
            rendered.values.values().filter(|value| value.error.as_deref() == Some(NOT_DECODED)).count();
        assert!(decoded >= 1 && decoded + refused == 32, "{decoded} decoded, {refused} refused");
        assert!(rendered.values.values().all(|value| value.raw == "00000100"));
        let json = serde_json::to_string(&rendered).unwrap();
        assert!(json.len() < 8 << 20, "{} octets of JSON", json.len());
    }
}
