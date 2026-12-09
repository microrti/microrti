//! What the traces, the traffic and the last values need of a FOM to be shown: names by handle, the time
//! representation and a codec of the data types. Built from the FDD under the engine lock, kept per
//! federation execution, and used without any lock. The FDD only grows (12.2), so a digest stays right
//! for every handle it knows; one that meets an unknown handle is built again.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use microrti_encoding::fom::{Exact, FomCodec};
use microrti_fom::{AttributeId, Fdd, ParameterId};
use serde_json::{Value, json};

use crate::service::EngineService;

/// The digest of the FDD of one federation execution.
pub(crate) struct Digest {
    object_classes: Vec<String>,
    interaction_classes: Vec<String>,
    attributes: Vec<String>,
    parameters: Vec<String>,
    /// `HLAinteger64Time` rather than `HLAfloat64Time`.
    integer_time: bool,
    codec: Option<FomCodec>,
}

impl Digest {
    fn build(fdd: &Fdd, time_representation: &str) -> Digest {
        Digest {
            object_classes: fdd.object_classes().iter().map(|class| class.qualified_name.clone()).collect(),
            interaction_classes: fdd
                .interaction_classes()
                .iter()
                .map(|class| class.qualified_name.clone())
                .collect(),
            attributes: fdd.attributes().iter().map(|attribute| attribute.name.clone()).collect(),
            parameters: fdd.parameters().iter().map(|parameter| parameter.name.clone()).collect(),
            integer_time: time_representation == "HLAinteger64Time",
            codec: FomCodec::new(fdd).ok(),
        }
    }

    fn knows(&self, attributes: &[u32], parameters: &[u32]) -> bool {
        attributes.iter().all(|id| (*id as usize) < self.attributes.len())
            && parameters.iter().all(|id| (*id as usize) < self.parameters.len())
    }

    pub(crate) fn object_class(&self, id: u32) -> Option<&str> {
        self.object_classes.get(id as usize).map(String::as_str)
    }

    pub(crate) fn interaction_class(&self, id: u32) -> Option<&str> {
        self.interaction_classes.get(id as usize).map(String::as_str)
    }

    pub(crate) fn attribute(&self, id: u32) -> String {
        self.attributes.get(id as usize).cloned().unwrap_or_else(|| format!("attribute {id}"))
    }

    pub(crate) fn parameter(&self, id: u32) -> String {
        self.parameters.get(id as usize).cloned().unwrap_or_else(|| format!("parameter {id}"))
    }

    /// A logical time as the API gives it, by the time representation: an `HLAinteger64Time` as a
    /// string of decimal digits (exact for any reader, see the handles of 64 bits), an
    /// `HLAfloat64Time` as a number.
    pub(crate) fn time(&self, bytes: &[u8]) -> Value {
        let Ok(bytes) = <[u8; 8]>::try_from(bytes) else { return Value::Null };
        if self.integer_time {
            Value::from(i64::from_be_bytes(bytes).to_string())
        } else {
            Value::from(f64::from_be_bytes(bytes))
        }
    }

    /// The value of an attribute: `{raw, decoded, error}`.
    pub(crate) fn attribute_value(&self, id: u32, bytes: &[u8]) -> Value {
        let attribute = AttributeId(id);
        let decoded = self.codec.as_ref().map(|codec| {
            codec
                .decode_attribute(attribute, bytes)
                .map(|decoded| exact(codec.exact_attribute(attribute, &decoded)))
        });
        value(bytes, decoded)
    }

    /// The value of a parameter: `{raw, decoded, error}`.
    pub(crate) fn parameter_value(&self, id: u32, bytes: &[u8]) -> Value {
        let parameter = ParameterId(id);
        let decoded = self.codec.as_ref().map(|codec| {
            codec
                .decode_parameter(parameter, bytes)
                .map(|decoded| exact(codec.exact_parameter(parameter, &decoded)))
        });
        value(bytes, decoded)
    }
}

/// A decoded value in the exact form of the codec: an integer of a data type wider than 53 bits is
/// `{"$integer": "<decimal digits>"}`, so that a reader that holds numbers as doubles loses nothing.
fn exact(decoded: Exact<'_>) -> Value {
    serde_json::to_value(decoded).unwrap_or(Value::Null)
}

/// Lowercase hexadecimal.
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn value<E: std::fmt::Display>(bytes: &[u8], decoded: Option<Result<Value, E>>) -> Value {
    let (decoded, error) = match decoded {
        Some(Ok(decoded)) => (decoded, Value::Null),
        Some(Err(error)) => (Value::Null, Value::from(error.to_string())),
        None => (Value::Null, Value::from("the data types of the FOM could not be resolved")),
    };
    json!({ "raw": hex(bytes), "decoded": decoded, "error": error })
}

/// The digests of the federation executions.
#[derive(Default)]
pub(crate) struct Digests {
    by_federation: Mutex<BTreeMap<String, Arc<Digest>>>,
}

impl Digests {
    /// The digest of a federation execution that knows these attribute and parameter handles, built
    /// again (under the engine lock) when it does not; `None` when the federation execution is gone.
    pub(crate) fn get(
        &self,
        service: &EngineService,
        federation: &str,
        attributes: &[u32],
        parameters: &[u32],
    ) -> Option<Arc<Digest>> {
        if let Some(digest) =
            self.by_federation.lock().unwrap_or_else(PoisonError::into_inner).get(federation)
            && digest.knows(attributes, parameters)
        {
            return Some(Arc::clone(digest));
        }
        let (digest, _) = service.read(|rti, _| {
            let representation = rti
                .inspect_federations()
                .into_iter()
                .find(|summary| summary.name == federation)
                .map(|summary| summary.time_representation)?;
            rti.federation_fdd(federation).map(|fdd| Arc::new(Digest::build(fdd, &representation)))
        });
        let mut digests = self.by_federation.lock().unwrap_or_else(PoisonError::into_inner);
        match &digest {
            Some(digest) => {
                digests.insert(federation.to_owned(), Arc::clone(digest));
            }
            None => {
                digests.remove(federation);
            }
        }
        digest
    }

    /// Forgets the digest of a federation execution that is gone.
    pub(crate) fn forget(&self, federation: &str) {
        self.by_federation.lock().unwrap_or_else(PoisonError::into_inner).remove(federation);
    }
}
