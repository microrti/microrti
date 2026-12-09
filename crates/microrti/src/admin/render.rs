//! Rendering of what the taps captured: traffic records and trace records as the API shows them, handles
//! named and values decoded with the digest of the FOM ([`super::digest`]), on the threads of the streams
//! and of the trace writer, never under a lock of the engine.
//!
//! The services that carry data have a structured form: Update Attribute Values, Send Interaction,
//! Register Object Instance and Delete Object Instance, and the callbacks Discover Object Instance,
//! Reflect Attribute Values, Receive Interaction and Remove Object Instance (each with its timed variant).
//! The other services are given as `{"debug": "<the protobuf message>"}`, the text of its `Debug`
//! rendering: complete, readable, but not a stable schema.

use axum::body::Bytes;
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::call_response::CallResponse as Response;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{AttributeHandleValueMap, ParameterHandleValueMap};
use serde_json::{Map, Value, json};

use super::api::rfc3339;
use super::digest::{Digest, hex};
use super::taps::{TraceCapture, TrafficRecord, callback_name};

fn handle4(data: Option<&Bytes>) -> Option<u32> {
    Some(u32::from_be_bytes(data?.as_ref().try_into().ok()?))
}

fn handle8(data: Option<&Bytes>) -> Option<u64> {
    Some(u64::from_be_bytes(data?.as_ref().try_into().ok()?))
}

/// A 64-bit handle as the API writes it: a string of decimal digits, which a reader holding numbers as
/// doubles still reads exactly (MOM object instances have handles from 2^63 on); `null` when absent.
fn wide(handle: Option<u64>) -> Value {
    handle.map_or(Value::Null, |handle| Value::from(handle.to_string()))
}

fn object_class_name(digest: Option<&Digest>, class: Option<u32>) -> Value {
    match (digest, class) {
        (Some(digest), Some(class)) => digest.object_class(class).map_or(Value::Null, Value::from),
        _ => Value::Null,
    }
}

fn interaction_class_name(digest: Option<&Digest>, class: Option<u32>) -> Value {
    match (digest, class) {
        (Some(digest), Some(class)) => digest.interaction_class(class).map_or(Value::Null, Value::from),
        _ => Value::Null,
    }
}

fn time(digest: Option<&Digest>, bytes: Option<&Bytes>) -> Value {
    match (digest, bytes) {
        (Some(digest), Some(bytes)) => digest.time(bytes),
        _ => Value::Null,
    }
}

/// The values of attributes by name: `{"Flavor": {raw, decoded, error}}`.
fn attribute_values(digest: Option<&Digest>, values: &[(u32, Bytes)]) -> Value {
    let map: Map<String, Value> = values
        .iter()
        .map(|(id, bytes)| match digest {
            Some(digest) => (digest.attribute(*id), digest.attribute_value(*id, bytes)),
            None => {
                (format!("attribute {id}"), json!({ "raw": hex(bytes), "decoded": null, "error": "no FOM" }))
            }
        })
        .collect();
    Value::Object(map)
}

fn parameter_values(digest: Option<&Digest>, values: &[(u32, Bytes)]) -> Value {
    let map: Map<String, Value> = values
        .iter()
        .map(|(id, bytes)| match digest {
            Some(digest) => (digest.parameter(*id), digest.parameter_value(*id, bytes)),
            None => {
                (format!("parameter {id}"), json!({ "raw": hex(bytes), "decoded": null, "error": "no FOM" }))
            }
        })
        .collect();
    Value::Object(map)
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
            _ => (vec![], vec![]),
        },
    }
}

fn ids(pairs: &[(u32, Bytes)]) -> Vec<u32> {
    pairs.iter().map(|(id, _)| *id).collect()
}

/// A record of the traffic stream.
pub(crate) fn traffic(record: &TrafficRecord, digest: Option<&Digest>) -> Value {
    let class = match record.kind {
        "interaction" => interaction_class_name(digest, record.class),
        _ => object_class_name(digest, record.class),
    };
    let mut value = json!({
        "seq": record.seq,
        "kind": record.kind,
        "time": rfc3339(record.time),
        "federation": record.federation,
        "federate": record.federate,
        "class": class,
        "timestamp": time(digest, record.timestamp.as_ref()),
    });
    let map = value.as_object_mut().expect("an object");
    if record.kind != "interaction" {
        map.insert("object".to_owned(), wide(record.object));
    }
    if let Some(tag) = &record.tag {
        map.insert("tag".to_owned(), Value::from(hex(tag)));
    }
    match record.kind {
        "update" => {
            map.insert("values".to_owned(), attribute_values(digest, &record.values));
        }
        "interaction" => {
            map.insert("parameters".to_owned(), parameter_values(digest, &record.values));
        }
        "register" => {
            map.insert("name".to_owned(), record.name.clone().map_or(Value::Null, Value::from));
        }
        _ => {}
    }
    value
}

fn debug(message: &impl std::fmt::Debug) -> Value {
    json!({ "debug": format!("{message:?}") })
}

fn object(digest: Option<&Digest>, handle: Option<u64>, class: Option<u32>) -> Value {
    json!({ "handle": wide(handle), "class": object_class_name(digest, class) })
}

/// The arguments of a call.
fn call_arguments(request: &Request, digest: Option<&Digest>, class: Option<u32>) -> Value {
    match request {
        Request::UpdateAttributeValuesRequest(r) => json!({
            "object": object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            "values": attribute_values(digest, &attribute_pairs(r.attribute_values.as_ref())),
            "tag": hex(&r.user_supplied_tag),
        }),
        Request::UpdateAttributeValuesWithTimeRequest(r) => json!({
            "object": object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            "values": attribute_values(digest, &attribute_pairs(r.attribute_values.as_ref())),
            "tag": hex(&r.user_supplied_tag),
            "timestamp": time(digest, r.time.as_ref().map(|t| &t.data)),
        }),
        Request::SendInteractionRequest(r) => json!({
            "class": interaction_class_name(digest, handle4(r.interaction_class.as_ref().map(|h| &h.data))),
            "parameters": parameter_values(digest, &parameter_pairs(r.parameter_values.as_ref())),
            "tag": hex(&r.user_supplied_tag),
        }),
        Request::SendInteractionWithTimeRequest(r) => json!({
            "class": interaction_class_name(digest, handle4(r.interaction_class.as_ref().map(|h| &h.data))),
            "parameters": parameter_values(digest, &parameter_pairs(r.parameter_values.as_ref())),
            "tag": hex(&r.user_supplied_tag),
            "timestamp": time(digest, r.time.as_ref().map(|t| &t.data)),
        }),
        Request::RegisterObjectInstanceRequest(r) => json!({
            "class": object_class_name(digest, handle4(r.object_class.as_ref().map(|h| &h.data))),
        }),
        Request::RegisterObjectInstanceWithNameRequest(r) => json!({
            "class": object_class_name(digest, handle4(r.object_class.as_ref().map(|h| &h.data))),
            "name": r.object_instance_name,
        }),
        Request::DeleteObjectInstanceRequest(r) => json!({
            "object": object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            "tag": hex(&r.user_supplied_tag),
        }),
        Request::DeleteObjectInstanceWithTimeRequest(r) => json!({
            "object": object(digest, handle8(r.object_instance.as_ref().map(|h| &h.data)), class),
            "tag": hex(&r.user_supplied_tag),
            "timestamp": time(digest, r.time.as_ref().map(|t| &t.data)),
        }),
        other => debug(other),
    }
}

/// The result of a call that succeeded.
fn call_result(response: &Response) -> Value {
    match response {
        Response::RegisterObjectInstanceResponse(r) => {
            json!({ "object": wide(handle8(r.result.as_ref().map(|h| &h.data))) })
        }
        Response::RegisterObjectInstanceWithNameResponse(r) => {
            json!({ "object": wide(handle8(r.result.as_ref().map(|h| &h.data))) })
        }
        other => debug(other),
    }
}

/// The arguments of a callback.
fn callback_arguments(callback: &Callback, digest: Option<&Digest>, class: Option<u32>) -> Value {
    match callback {
        Callback::DiscoverObjectInstance(c) => json!({
            "object": wide(handle8(c.object_instance.as_ref().map(|h| &h.data))),
            "class": object_class_name(digest, handle4(c.object_class.as_ref().map(|h| &h.data))),
            "name": c.object_instance_name,
            "producing_federate": handle4(c.producing_federate.as_ref().map(|h| &h.data)),
        }),
        Callback::ReflectAttributeValues(c) => json!({
            "object": object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            "values": attribute_values(digest, &attribute_pairs(c.attribute_values.as_ref())),
            "tag": hex(&c.user_supplied_tag),
            "producing_federate": handle4(c.producing_federate.as_ref().map(|h| &h.data)),
        }),
        Callback::ReflectAttributeValuesWithTime(c) => json!({
            "object": object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            "values": attribute_values(digest, &attribute_pairs(c.attribute_values.as_ref())),
            "tag": hex(&c.user_supplied_tag),
            "producing_federate": handle4(c.producing_federate.as_ref().map(|h| &h.data)),
            "timestamp": time(digest, c.time.as_ref().map(|t| &t.data)),
        }),
        Callback::ReceiveInteraction(c) => json!({
            "class": interaction_class_name(digest, handle4(c.interaction_class.as_ref().map(|h| &h.data))),
            "parameters": parameter_values(digest, &parameter_pairs(c.parameter_values.as_ref())),
            "tag": hex(&c.user_supplied_tag),
            "producing_federate": handle4(c.producing_federate.as_ref().map(|h| &h.data)),
        }),
        Callback::ReceiveInteractionWithTime(c) => json!({
            "class": interaction_class_name(digest, handle4(c.interaction_class.as_ref().map(|h| &h.data))),
            "parameters": parameter_values(digest, &parameter_pairs(c.parameter_values.as_ref())),
            "tag": hex(&c.user_supplied_tag),
            "producing_federate": handle4(c.producing_federate.as_ref().map(|h| &h.data)),
            "timestamp": time(digest, c.time.as_ref().map(|t| &t.data)),
        }),
        Callback::RemoveObjectInstance(c) => json!({
            "object": object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            "tag": hex(&c.user_supplied_tag),
        }),
        Callback::RemoveObjectInstanceWithTime(c) => json!({
            "object": object(digest, handle8(c.object_instance.as_ref().map(|h| &h.data)), class),
            "tag": hex(&c.user_supplied_tag),
            "timestamp": time(digest, c.time.as_ref().map(|t| &t.data)),
        }),
        other => debug(other),
    }
}

/// A record of a trace: `{seq, time, federation, federate, kind, direction, service, arguments, result,
/// exception, duration_us}`; `kind` is the direction, as every streamed record has a kind.
pub(crate) fn trace(seq: u64, capture: &TraceCapture, digest: Option<&Digest>) -> Value {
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
        } => {
            let arguments = request
                .call_request
                .as_ref()
                .map_or(Value::Null, |request| call_arguments(request, digest, *object_class));
            let (result, exception) = match &response.call_response {
                Some(Response::ExceptionData(exception)) => {
                    (Value::Null, json!({ "kind": exception.exception_name, "message": exception.details }))
                }
                Some(response) => (call_result(response), Value::Null),
                None => (Value::Null, Value::Null),
            };
            json!({
                "seq": seq,
                "time": rfc3339(*time),
                "federation": federation,
                "federate": federate,
                "kind": "call",
                "direction": "call",
                "service": service,
                "arguments": arguments,
                "result": result,
                "exception": exception,
                "duration_us": u64::try_from(duration.as_micros()).unwrap_or(u64::MAX),
            })
        }
        TraceCapture::Callback { time, federation, federate, callback, object_class } => {
            let (service, arguments) = match &callback.callback_request {
                Some(alternative) => {
                    (callback_name(alternative), callback_arguments(alternative, digest, *object_class))
                }
                None => ("Callback".to_owned(), Value::Null),
            };
            json!({
                "seq": seq,
                "time": rfc3339(*time),
                "federation": federation,
                "federate": federate,
                "kind": "callback",
                "direction": "callback",
                "service": service,
                "arguments": arguments,
                "result": Value::Null,
                "exception": Value::Null,
                "duration_us": Value::Null,
            })
        }
    }
}
