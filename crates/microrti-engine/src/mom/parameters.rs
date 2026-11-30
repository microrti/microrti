//! The one decoder of the parameters of the MOM interactions the RTI receives (11.3.1 b, 11.4.1 l).
//!
//! [`Received`] is an interaction as the RTI receives it: promoted to the predefined class it is or
//! extends, with the parameters of that class only, by name. Every family of MOM interactions reads
//! its parameters through it, with the encodings of the standard MIM, and tells what is wrong with a
//! [`Fault`]; `Federation::receive_mom_interaction` turns a fault into the one `HLAreportMOMexception`
//! (Table 20): a parameter that is missing or not correctly formatted is a parameter error, anything
//! else the interaction cannot do is not.

use std::collections::BTreeMap;

use bytes::Bytes;
use microrti_encoding::fom::Value;

use super::{mom_codec, standard_mim};
use crate::federation::Federation;
use crate::handles::{FederateHandle, InteractionClassHandle, ParameterHandle};

pub(super) const UNICODE: &str = "HLAunicodeString";
pub(super) const BOOLEAN: &str = "HLAboolean";
const OCTETS: &str = "HLAopaqueData";
const INDEX: &str = "HLAindex";
const FEDERATE: &str = "HLAfederate";
/// The parameter of the two `HLArequestFOMmoduleData` classes and of their reports.
pub(super) const MODULE_INDICATOR: &str = "HLAFOMmoduleIndicator";

/// Why a MOM interaction has no effect.
#[derive(Debug)]
pub(super) enum Fault {
    /// A parameter is missing or is not correctly formatted: `HLAparameterError` is true.
    Parameter(String),
    /// The parameters are well formed but the RTI cannot do what the interaction asks.
    Refused(String),
}

pub(super) type Decoded<T> = Result<T, Fault>;

/// A MOM interaction as the RTI receives it.
pub(super) struct Received {
    /// Fully qualified name of the predefined class.
    class: String,
    /// The supplied parameters of the predefined class, by name.
    values: BTreeMap<String, Bytes>,
}

impl Received {
    /// The promoted version of an interaction of class `sent` (11.3.1 b): the closest class of the
    /// standard MIM and the parameters available at it. `None` when no ancestor is a MIM class.
    pub(super) fn new(
        federation: &Federation,
        sent: InteractionClassHandle,
        values: &BTreeMap<ParameterHandle, Bytes>,
    ) -> Option<Self> {
        let fdd = federation.fdd();
        let mim = standard_mim();
        let mut ancestor = sent;
        let class = loop {
            let name = fdd.interaction_class_name(ancestor.into())?;
            if mim.interaction_class_by_name(name).is_some() {
                break name;
            }
            ancestor = fdd.interaction_class_parent(ancestor.into())?.into();
        };
        let values = values
            .iter()
            .filter(|(parameter, _)| fdd.class_has_parameter(ancestor.into(), (**parameter).into()))
            .filter_map(|(parameter, value)| {
                Some((fdd.parameter_name((*parameter).into())?.to_owned(), value.clone()))
            })
            .collect();
        Some(Self { class: class.to_owned(), values })
    }

    /// Fully qualified name of the predefined class: what `HLAservice` of the exception report names.
    pub(super) fn class(&self) -> &str {
        &self.class
    }

    /// Simple name of the predefined class when it is directly below `family` (a name prefix that ends
    /// with a period).
    pub(super) fn leaf(&self, family: &str) -> Option<&str> {
        self.class.strip_prefix(family).filter(|leaf| !leaf.contains('.'))
    }

    /// The decoded value of a parameter; `None` when the sender did not supply it.
    pub(super) fn optional(&self, name: &str, data_type: &str) -> Decoded<Option<Value>> {
        let Some(octets) = self.values.get(name) else { return Ok(None) };
        mom_codec().decode(data_type, octets).map(Some).map_err(|error| {
            Fault::Parameter(format!("parameter {name} is not an encoded {data_type}: {error}"))
        })
    }

    /// The decoded value of a parameter the sender has to supply (11.4.1 l).
    pub(super) fn required(&self, name: &str, data_type: &str) -> Decoded<Value> {
        required(self.optional(name, data_type)?, name)
    }

    /// A required `HLAunicodeString`.
    pub(super) fn text(&self, name: &str) -> Decoded<String> {
        match self.required(name, UNICODE)? {
            Value::String(text) => Ok(text),
            other => Err(Fault::Parameter(format!("parameter {name} is a {}", other.kind()))),
        }
    }

    /// A required array of octets: a handle, a logical time, a lookahead, a tag. Every such data type
    /// of the MIM has the encoding of `HLAopaqueData` (12.2); what the octets mean is for the caller.
    pub(super) fn octets(&self, name: &str) -> Decoded<Bytes> {
        required(self.optional_octets(name)?, name)
    }

    /// [`Received::octets`] for a parameter that may be left out.
    pub(super) fn optional_octets(&self, name: &str) -> Decoded<Option<Bytes>> {
        match self.optional(name, OCTETS)? {
            None => Ok(None),
            Some(Value::Bytes(octets) | Value::Handle(octets) | Value::Raw(octets)) => {
                Ok(Some(Bytes::from(octets)))
            }
            Some(other) => Err(Fault::Parameter(format!("parameter {name} is a {}", other.kind()))),
        }
    }

    /// A list of arrays of octets (the handle lists); `None` when the sender left it out.
    pub(super) fn list(&self, name: &str, data_type: &str) -> Decoded<Option<Vec<Bytes>>> {
        let Some(value) = self.optional(name, data_type)? else { return Ok(None) };
        let items = value.items().unwrap_or_default();
        let octets = items.iter().filter_map(|item| match item {
            Value::Bytes(octets) | Value::Handle(octets) | Value::Raw(octets) => {
                Some(Bytes::copy_from_slice(octets))
            }
            _ => None,
        });
        Ok(Some(octets.collect()))
    }

    /// The handle in the parameter `HLAfederate` of every class of `HLAmanager.HLAfederate`. Whether a
    /// federate with that handle is joined is not a matter of form: `Federation::mom_subject`.
    pub(super) fn federate(&self) -> Decoded<FederateHandle> {
        let octets = self.octets(FEDERATE)?;
        FederateHandle::decode(&octets)
            .ok_or_else(|| Fault::Parameter(format!("parameter {FEDERATE} has {} octets", octets.len())))
    }

    /// An optional `HLAboolean`.
    pub(super) fn boolean(&self, name: &str) -> Decoded<Option<bool>> {
        let Some(value) = self.optional(name, BOOLEAN)? else { return Ok(None) };
        value.as_bool().map(Some).ok_or_else(|| not_an_enumerator(name, BOOLEAN))
    }

    /// The name of the enumerator in an optional parameter of an enumerated data type of the MIM.
    pub(super) fn enumerator_name(&self, name: &str, data_type: &str) -> Decoded<Option<String>> {
        let Some(value) = self.optional(name, data_type)? else { return Ok(None) };
        let enumerator = value.as_enumerator().and_then(|enumerator| enumerator.name.clone());
        enumerator.map(Some).ok_or_else(|| not_an_enumerator(name, data_type))
    }

    /// The number in a required parameter of an enumerated data type. A number the data type does not
    /// have is handed on: the caller, or the service it invokes, has an answer for it.
    pub(super) fn enumerator_number(&self, name: &str, data_type: &str) -> Decoded<i32> {
        let value = self.required(name, data_type)?;
        let number = value.as_enumerator().and_then(|enumerator| enumerator.value);
        number.and_then(|number| i32::try_from(number).ok()).ok_or_else(|| not_an_enumerator(name, data_type))
    }

    /// A required number of a simple data type of the MIM (`HLAseconds`, `HLAindex`).
    pub(super) fn number(&self, name: &str, data_type: &str) -> Decoded<i32> {
        let number = self.required(name, data_type)?.as_i64();
        number
            .and_then(|number| i32::try_from(number).ok())
            .ok_or_else(|| Fault::Parameter(format!("parameter {name} is not a number of {data_type}")))
    }

    /// `HLAFOMmoduleIndicator`: the order number of a FOM module in a designator list (Table 20).
    pub(super) fn module_indicator(&self) -> Decoded<i32> {
        self.number(MODULE_INDICATOR, INDEX)
    }
}

fn missing(name: &str) -> Fault {
    Fault::Parameter(format!("parameter {name} is missing"))
}

fn not_an_enumerator(name: &str, data_type: &str) -> Fault {
    Fault::Parameter(format!("parameter {name} is not an enumerator of {data_type}"))
}

/// The value of a parameter that stands for a required argument.
pub(super) fn required<T>(value: Option<T>, name: &str) -> Decoded<T> {
    value.ok_or_else(|| missing(name))
}

/// The text of the refusal for a federate handle nobody is joined with.
pub(super) fn not_joined(federate: FederateHandle) -> String {
    format!("FederateNotExecutionMember: federate {federate} is not joined")
}

impl Federation {
    /// The joined federate an interaction of `HLAmanager.HLAfederate` is about. A well-formed handle
    /// nobody is joined with is not a parameter error (Table 20, `HLAparameterError`).
    pub(super) fn mom_subject(&self, received: &Received) -> Decoded<FederateHandle> {
        let handle = received.federate()?;
        match self.federate(handle) {
            Some(_) => Ok(handle),
            None => Err(Fault::Refused(not_joined(handle))),
        }
    }

    /// The XML text of the FOM module with the order number `number` in a list of module designators.
    /// The order number is a zero-based index into the value of `HLAFOMmoduleDesignatorList` the RTI
    /// publishes for the federation or the federate: its first designator is module 0. Table 20 and
    /// Table 18 say "order number" without a base and the type is `HLAindex`; zero is the base the
    /// other RTI this one was compared with uses.
    pub(super) fn mom_module_data<'a>(
        &self,
        designators: impl IntoIterator<Item = &'a str>,
        number: i32,
    ) -> Decoded<String> {
        let position = usize::try_from(number).ok();
        let designator = position.and_then(|position| designators.into_iter().nth(position));
        let module = designator.and_then(|designator| self.fdd().module(designator));
        let Some(module) = module else {
            return Err(Fault::Refused(format!("there is no FOM module with order number {number}")));
        };
        module
            .xml_text()
            .map_err(|error| Fault::Refused(format!("FOM module {number} cannot be written as XML: {error}")))
    }
}
