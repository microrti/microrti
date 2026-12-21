//! What the traces, the traffic and the last values need of a FOM to be shown: names by handle, the time
//! representation and a codec of the data types. Built from the FDD under the engine lock, kept per
//! federation execution, and used without any lock. The FDD only grows (12.2), so a digest stays right
//! for every handle it knows; one that meets an unknown handle is built again.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use microrti_admin_proto::convert::hla_value;
use microrti_admin_proto::v1;
use microrti_encoding::fom::{CodecError, DecodeBudget, FomCodec, Reason};
use microrti_engine::inspect::TimeValue;
use microrti_fom::{AttributeId, Fdd, ParameterId};

use crate::service::EngineService;

/// Octets of memory the decoded values of one response of the administration API (one object, one record
/// of traffic or of a trace) may take together: 4 MiB. The FOM modules, which federates supply, decide the
/// shape of a decoded value, and a response decodes one value per attribute or parameter: each of them
/// within its own bound ([`DecodeBudget::for_input`]) could still make a response of hundreds of
/// megabytes from a few octets per value.
pub(crate) const RESPONSE_DECODED_OCTETS: usize = 4 << 20;

/// What a value that goes past [`RESPONSE_DECODED_OCTETS`] says instead of its decoded form.
pub(crate) const NOT_DECODED: &str = "not decoded: the decoded values of one response take 4194304 octets of \
     memory at most, and this one would go past what is left (its octets are in raw)";

/// The memory the decoded values of one response share.
pub(crate) struct ResponseBudget(DecodeBudget);

impl ResponseBudget {
    pub(crate) fn new() -> Self {
        ResponseBudget(DecodeBudget::new(RESPONSE_DECODED_OCTETS))
    }

    /// Decodes with `decode` within what is left, and says so when what is left was not enough.
    fn decode<T>(
        &mut self,
        bytes: &[u8],
        decode: impl FnOnce(&mut DecodeBudget) -> Result<T, CodecError>,
    ) -> Result<T, String> {
        // The response, not the value alone, sets the bound when less is left than the value may take.
        let bound_by_response = self.0.left() < DecodeBudget::for_input(bytes.len()).limit();
        if self.0.left() == 0 {
            return Err(NOT_DECODED.to_owned());
        }
        decode(&mut self.0).map_err(|error| match error.reason() {
            Some(Reason::TooLarge { .. }) if bound_by_response => NOT_DECODED.to_owned(),
            _ => error.to_string(),
        })
    }
}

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
    pub(crate) fn build(fdd: &Fdd, time_representation: &str) -> Digest {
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

    /// A logical time in the representation of the federation execution; `None` when the octets are not
    /// the 8 of a time.
    pub(crate) fn time(&self, bytes: &[u8]) -> Option<v1::LogicalTime> {
        let bytes = <[u8; 8]>::try_from(bytes).ok()?;
        Some(if self.integer_time {
            super::convert::time(TimeValue::Integer(i64::from_be_bytes(bytes)))
        } else {
            super::convert::time(TimeValue::Float(f64::from_be_bytes(bytes)))
        })
    }

    /// The value of an attribute: its octets, decoded by the data type the FOM gives the attribute, within
    /// the budget of the response.
    pub(crate) fn attribute_value(&self, id: u32, bytes: &[u8], budget: &mut ResponseBudget) -> v1::Value {
        let decoded = self.codec.as_ref().map(|codec| {
            let decoded =
                budget.decode(bytes, |budget| codec.decode_attribute_within(AttributeId(id), bytes, budget));
            decoded.map(|value| hla_value(&value, codec.resolved_attribute(AttributeId(id))))
        });
        value(bytes, decoded)
    }

    /// The value of a parameter: its octets, decoded by the data type the FOM gives the parameter, within
    /// the budget of the response.
    pub(crate) fn parameter_value(&self, id: u32, bytes: &[u8], budget: &mut ResponseBudget) -> v1::Value {
        let decoded = self.codec.as_ref().map(|codec| {
            let decoded =
                budget.decode(bytes, |budget| codec.decode_parameter_within(ParameterId(id), bytes, budget));
            decoded.map(|value| hla_value(&value, codec.resolved_parameter(ParameterId(id))))
        });
        value(bytes, decoded)
    }
}

/// Octets that no FOM explains: a federation execution the server does not know any more.
pub(crate) fn undecoded(bytes: &[u8]) -> v1::Value {
    v1::Value { raw: hex(bytes), decoded: None, error: Some("no FOM".to_owned()) }
}

/// The octets with their decoded value; integers have the width of their data type (see
/// [`hla_value`]).
fn value<E: std::fmt::Display>(bytes: &[u8], decoded: Option<Result<v1::HlaValue, E>>) -> v1::Value {
    let (decoded, error) = match decoded {
        Some(Ok(decoded)) => (Some(decoded), None),
        Some(Err(error)) => (None, Some(error.to_string())),
        None => (None, Some("the data types of the FOM could not be resolved".to_owned())),
    };
    v1::Value { raw: hex(bytes), decoded, error }
}

/// Lowercase hexadecimal.
pub(crate) fn hex(bytes: &[u8]) -> String {
    microrti_admin_proto::convert::hex(bytes)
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
