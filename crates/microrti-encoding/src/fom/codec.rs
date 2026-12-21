//! [`FomCodec`]: the public face of the FOM-driven codec.

use std::borrow::Borrow;
use std::collections::BTreeMap;

use microrti_fom::{AttributeId, Fdd, InteractionClassId, ObjectClassId, ParameterId};

use super::decode::DecodeBudget;
use super::error::{CodecError, Fail, Reason, quoted};
use super::resolved::ResolvedType;
use super::types::{self, Kind, TypeTable};
use super::value::Value;
use crate::buffer::{ByteReader, ByteWriter};

/// One attribute or parameter of the FDD.
#[derive(Debug, Clone)]
struct Member {
    name: String,
    /// Index of the declaring class.
    class: usize,
    /// Data type name as the FDD gives it.
    data_type: Option<String>,
    /// Resolved data type.
    node: usize,
}

impl Member {
    /// Root of error paths: the data type name, `NA` when the FDD gives none.
    fn type_name(&self) -> &str {
        self.data_type.as_deref().unwrap_or("NA")
    }
}

/// One object class or interaction class with its available attributes or parameters.
#[derive(Debug, Clone)]
struct Class {
    /// Fully qualified name.
    name: String,
    /// Available members (declared and inherited) by name.
    members: BTreeMap<String, u32>,
}

/// The attributes of the object classes, or the parameters of the interaction classes.
#[derive(Debug, Clone)]
struct Members {
    /// `attribute` or `parameter`.
    kind: &'static str,
    /// `an attribute` or `a parameter`.
    article: &'static str,
    /// `object class` or `interaction class`.
    class_kind: &'static str,
    items: Vec<Member>,
    classes: Vec<Class>,
}

impl Members {
    fn member(&self, handle: u32) -> Result<&Member, CodecError> {
        usize::try_from(handle)
            .ok()
            .and_then(|position| self.items.get(position))
            .ok_or(CodecError::UnknownHandle { kind: self.kind, handle })
    }

    fn class(&self, handle: u32) -> Result<&Class, CodecError> {
        usize::try_from(handle)
            .ok()
            .and_then(|position| self.classes.get(position))
            .ok_or(CodecError::UnknownHandle { kind: self.class_kind, handle })
    }

    /// `attribute HLAobjectRoot.HLAmanager.HLAfederate.HLAfederateName`.
    fn label(&self, member: &Member) -> String {
        let name = quoted(&member.name);
        match self.classes.get(member.class) {
            Some(class) => format!("{} {}.{name}", self.kind, quoted(&class.name)),
            None => format!("{} {name}", self.kind),
        }
    }

    fn not_a_member(&self, class: &Class, member: &str) -> CodecError {
        CodecError::NotAMember { kind: self.article, class: class.name.clone(), member: member.to_owned() }
    }

    /// The member of `class` called `name`.
    fn by_name(&self, class: &Class, name: &str) -> Result<(u32, &Member), CodecError> {
        let handle = *class.members.get(name).ok_or_else(|| self.not_a_member(class, name))?;
        Ok((handle, self.member(handle)?))
    }

    /// The member with this handle, which must be available in `class`.
    fn in_class(&self, class: &Class, handle: u32) -> Result<&Member, CodecError> {
        let member = self.member(handle)?;
        match class.members.get(&member.name) {
            Some(&available) if available == handle => Ok(member),
            _ => Err(self.not_a_member(class, &member.name)),
        }
    }
}

fn member(table: &TypeTable, name: &str, class: usize, data_type: Option<&str>) -> Member {
    let node = match data_type {
        None | Some("NA") => table.untyped,
        Some(type_name) => table.by_name.get(type_name).copied().unwrap_or(table.untyped),
    };
    Member { name: name.to_owned(), class, data_type: data_type.map(str::to_owned), node }
}

/// Encodes and decodes values of the data types of one FDD.
///
/// The codec is a snapshot: it owns a resolved copy of the data type, attribute and parameter tables
/// and does not follow later changes of the [`Fdd`]. Build a new one after `Fdd::merge`; handles stay
/// valid because the FDD is append-only. Lookups by handle are table accesses, lookups by data type
/// name are one ordered map access.
///
/// See the [module documentation](super) for the mapping between data types and [`Value`]s.
#[derive(Debug, Clone)]
pub struct FomCodec {
    table: TypeTable,
    attributes: Members,
    parameters: Members,
}

impl FomCodec {
    /// Resolves the data types of `fdd`.
    ///
    /// Fails with [`CodecError::RecursiveDataType`] when a data type contains itself, directly or
    /// through other data types, and with [`CodecError::NestingTooDeep`] when data types nest deeper
    /// than 64 levels. Data types that cannot be resolved for another reason (user-defined encodings,
    /// missing definitions) are not errors: their values are [`Value::Raw`], and
    /// [`FomCodec::raw_reason`] tells why.
    pub fn new(fdd: &Fdd) -> Result<Self, CodecError> {
        let table = types::build(fdd)?;
        let attributes = Members {
            kind: "attribute",
            article: "an attribute",
            class_kind: "object class",
            items: fdd
                .attributes()
                .iter()
                .map(|attribute| {
                    let class = attribute.declaring_class.index();
                    member(&table, &attribute.name, class, attribute.data_type.as_deref())
                })
                .collect(),
            classes: fdd
                .object_classes()
                .iter()
                .map(|class| Class {
                    name: class.qualified_name.clone(),
                    members: class.attribute_by_name.iter().map(|(name, id)| (name.clone(), id.0)).collect(),
                })
                .collect(),
        };
        let parameters = Members {
            kind: "parameter",
            article: "a parameter",
            class_kind: "interaction class",
            items: fdd
                .parameters()
                .iter()
                .map(|parameter| {
                    let class = parameter.declaring_class.index();
                    member(&table, &parameter.name, class, parameter.data_type.as_deref())
                })
                .collect(),
            classes: fdd
                .interaction_classes()
                .iter()
                .map(|class| Class {
                    name: class.qualified_name.clone(),
                    members: class.parameter_by_name.iter().map(|(name, id)| (name.clone(), id.0)).collect(),
                })
                .collect(),
        };
        Ok(Self { table, attributes, parameters })
    }

    /// Names of all data types, in alphabetical order.
    pub fn data_type_names(&self) -> impl Iterator<Item = &str> {
        self.table.by_name.keys().map(String::as_str)
    }

    /// True if the FDD defines a data type of this name.
    pub fn has_data_type(&self, data_type: &str) -> bool {
        self.table.by_name.contains_key(data_type)
    }

    /// Octet boundary of a data type: its encoding starts at a multiple of it.
    pub fn octet_boundary(&self, data_type: &str) -> Option<usize> {
        self.table.by_name.get(data_type).map(|&node| self.table.nodes[node].boundary)
    }

    /// Why the values of a data type are [`Value::Raw`]: a user-defined encoding, an unsupported or
    /// missing definition. `None` for a data type that is resolved, and for an unknown name.
    pub fn raw_reason(&self, data_type: &str) -> Option<&str> {
        match &self.table.nodes[*self.table.by_name.get(data_type)?].kind {
            Kind::Raw { reason } => Some(reason),
            _ => None,
        }
    }

    /// Name of the data type of an attribute, as the FDD gives it.
    pub fn attribute_data_type(&self, attribute: AttributeId) -> Option<&str> {
        self.attributes.member(attribute.0).ok()?.data_type.as_deref()
    }

    /// Name of the data type of a parameter, as the FDD gives it.
    pub fn parameter_data_type(&self, parameter: ParameterId) -> Option<&str> {
        self.parameters.member(parameter.0).ok()?.data_type.as_deref()
    }

    /// The data type called `data_type`, as the codec resolved it; `None` when the FDD has none of that
    /// name.
    pub fn resolved(&self, data_type: &str) -> Option<ResolvedType<'_>> {
        self.table.by_name.get(data_type).map(|node| ResolvedType::new(&self.table, *node))
    }

    /// The data type of an attribute, as the codec resolved it and as [`FomCodec::decode_attribute`]
    /// decodes it; `None` for a handle the FDD does not have.
    pub fn resolved_attribute(&self, attribute: AttributeId) -> Option<ResolvedType<'_>> {
        let member = self.attributes.member(attribute.0).ok()?;
        Some(ResolvedType::new(&self.table, member.node))
    }

    /// The data type of a parameter, as the codec resolved it and as [`FomCodec::decode_parameter`]
    /// decodes it; `None` for a handle the FDD does not have.
    pub fn resolved_parameter(&self, parameter: ParameterId) -> Option<ResolvedType<'_>> {
        let member = self.parameters.member(parameter.0).ok()?;
        Some(ResolvedType::new(&self.table, member.node))
    }

    /// Encodes `value` as the data type called `data_type`.
    pub fn encode(&self, data_type: &str, value: &Value) -> Result<Vec<u8>, CodecError> {
        self.encode_root(self.node(data_type)?, data_type, value)
    }

    /// Decodes `bytes`, which must hold exactly one value of the data type called `data_type`: octets
    /// after the value are an error.
    pub fn decode(&self, data_type: &str, bytes: &[u8]) -> Result<Value, CodecError> {
        self.decode_root(self.node(data_type)?, data_type, bytes, true).map(|(value, _)| value)
    }

    /// Decodes one value from the start of `bytes` and returns it with the number of octets it used;
    /// octets after the value are ignored. The value may take [`DecodeBudget::for_input`] of all of
    /// `bytes`, the octets after it included: nothing tells where it ends before it is decoded.
    pub fn decode_prefix(&self, data_type: &str, bytes: &[u8]) -> Result<(Value, usize), CodecError> {
        self.decode_root(self.node(data_type)?, data_type, bytes, false)
    }

    /// [`FomCodec::decode`] within a budget that several values share: the value may take what is left of
    /// `budget`, and no more than one value alone ([`DecodeBudget::for_input`]); what it takes, also when
    /// it fails, is taken from `budget`.
    pub fn decode_within(
        &self,
        data_type: &str,
        bytes: &[u8],
        budget: &mut DecodeBudget,
    ) -> Result<Value, CodecError> {
        let node = self.node(data_type)?;
        let mut own = DecodeBudget::for_input(bytes.len()).within(budget);
        let start = own.clone();
        let decoded = self.decode_root_within(node, data_type, bytes, true, &mut own);
        budget.charge_spent(&start, &own);
        decoded.map(|(value, _)| value)
    }

    /// Encodes the value of an attribute as the data type the FDD gives it. An attribute without a
    /// usable data type takes [`Value::Raw`] (or bytes) as it is.
    pub fn encode_attribute(&self, attribute: AttributeId, value: &Value) -> Result<Vec<u8>, CodecError> {
        self.encode_member(&self.attributes, self.attributes.member(attribute.0)?, value)
    }

    /// Decodes the value of an attribute; strict like [`FomCodec::decode`]. An attribute without a
    /// usable data type gives [`Value::Raw`].
    pub fn decode_attribute(&self, attribute: AttributeId, bytes: &[u8]) -> Result<Value, CodecError> {
        let mut budget = DecodeBudget::for_input(bytes.len());
        self.decode_member(&self.attributes, self.attributes.member(attribute.0)?, bytes, &mut budget)
    }

    /// [`FomCodec::decode_attribute`] within a budget that several values share, those of one response
    /// for example: the value may take what is left of `budget`, and no more than one value alone
    /// ([`DecodeBudget::for_input`]); what it takes, also when it fails, is taken from `budget`.
    pub fn decode_attribute_within(
        &self,
        attribute: AttributeId,
        bytes: &[u8],
        budget: &mut DecodeBudget,
    ) -> Result<Value, CodecError> {
        self.decode_member(&self.attributes, self.attributes.member(attribute.0)?, bytes, budget)
    }

    /// Encodes the value of a parameter as the data type the FDD gives it.
    pub fn encode_parameter(&self, parameter: ParameterId, value: &Value) -> Result<Vec<u8>, CodecError> {
        self.encode_member(&self.parameters, self.parameters.member(parameter.0)?, value)
    }

    /// Decodes the value of a parameter; strict like [`FomCodec::decode`].
    pub fn decode_parameter(&self, parameter: ParameterId, bytes: &[u8]) -> Result<Value, CodecError> {
        let mut budget = DecodeBudget::for_input(bytes.len());
        self.decode_member(&self.parameters, self.parameters.member(parameter.0)?, bytes, &mut budget)
    }

    /// [`FomCodec::decode_parameter`] within a budget that several values share, as
    /// [`FomCodec::decode_attribute_within`].
    pub fn decode_parameter_within(
        &self,
        parameter: ParameterId,
        bytes: &[u8],
        budget: &mut DecodeBudget,
    ) -> Result<Value, CodecError> {
        self.decode_member(&self.parameters, self.parameters.member(parameter.0)?, bytes, budget)
    }

    /// Encodes attribute values given by attribute name, for example a `&BTreeMap<String, Value>`.
    /// Every name must be an available attribute of `class` (declared or inherited).
    pub fn encode_attributes<I, N, V>(
        &self,
        class: ObjectClassId,
        values: I,
    ) -> Result<BTreeMap<AttributeId, Vec<u8>>, CodecError>
    where
        I: IntoIterator<Item = (N, V)>,
        N: AsRef<str>,
        V: Borrow<Value>,
    {
        let class = self.attributes.class(class.0)?;
        let mut encoded = BTreeMap::new();
        for (name, value) in values {
            let (handle, member) = self.attributes.by_name(class, name.as_ref())?;
            encoded
                .insert(AttributeId(handle), self.encode_member(&self.attributes, member, value.borrow())?);
        }
        Ok(encoded)
    }

    /// Decodes attribute values given by handle, for example a `&BTreeMap<AttributeId, Vec<u8>>`, into
    /// a map by attribute name. Every handle must be an available attribute of `class`.
    pub fn decode_attributes<I, K, B>(
        &self,
        class: ObjectClassId,
        values: I,
    ) -> Result<BTreeMap<String, Value>, CodecError>
    where
        I: IntoIterator<Item = (K, B)>,
        K: Borrow<AttributeId>,
        B: AsRef<[u8]>,
    {
        let class = self.attributes.class(class.0)?;
        // The values share one budget: the memory of all of them is bounded by all their octets.
        let values: Vec<(K, B)> = values.into_iter().collect();
        let octets = values.iter().map(|(_, bytes)| bytes.as_ref().len()).fold(0, usize::saturating_add);
        let mut budget = DecodeBudget::for_input(octets);
        let mut decoded = BTreeMap::new();
        for (attribute, bytes) in &values {
            let member = self.attributes.in_class(class, attribute.borrow().0)?;
            let value = self.decode_member(&self.attributes, member, bytes.as_ref(), &mut budget)?;
            decoded.insert(member.name.clone(), value);
        }
        Ok(decoded)
    }

    /// Encodes parameter values given by parameter name, for example a `&BTreeMap<String, Value>`.
    /// Every name must be an available parameter of `class` (declared or inherited).
    pub fn encode_parameters<I, N, V>(
        &self,
        class: InteractionClassId,
        values: I,
    ) -> Result<BTreeMap<ParameterId, Vec<u8>>, CodecError>
    where
        I: IntoIterator<Item = (N, V)>,
        N: AsRef<str>,
        V: Borrow<Value>,
    {
        let class = self.parameters.class(class.0)?;
        let mut encoded = BTreeMap::new();
        for (name, value) in values {
            let (handle, member) = self.parameters.by_name(class, name.as_ref())?;
            encoded
                .insert(ParameterId(handle), self.encode_member(&self.parameters, member, value.borrow())?);
        }
        Ok(encoded)
    }

    /// Decodes parameter values given by handle, for example a `&BTreeMap<ParameterId, Vec<u8>>`, into
    /// a map by parameter name. Every handle must be an available parameter of `class`.
    pub fn decode_parameters<I, K, B>(
        &self,
        class: InteractionClassId,
        values: I,
    ) -> Result<BTreeMap<String, Value>, CodecError>
    where
        I: IntoIterator<Item = (K, B)>,
        K: Borrow<ParameterId>,
        B: AsRef<[u8]>,
    {
        let class = self.parameters.class(class.0)?;
        // The values share one budget: the memory of all of them is bounded by all their octets.
        let values: Vec<(K, B)> = values.into_iter().collect();
        let octets = values.iter().map(|(_, bytes)| bytes.as_ref().len()).fold(0, usize::saturating_add);
        let mut budget = DecodeBudget::for_input(octets);
        let mut decoded = BTreeMap::new();
        for (parameter, bytes) in &values {
            let member = self.parameters.in_class(class, parameter.borrow().0)?;
            let value = self.decode_member(&self.parameters, member, bytes.as_ref(), &mut budget)?;
            decoded.insert(member.name.clone(), value);
        }
        Ok(decoded)
    }

    fn node(&self, data_type: &str) -> Result<usize, CodecError> {
        self.table
            .by_name
            .get(data_type)
            .copied()
            .ok_or_else(|| CodecError::UnknownDataType { name: data_type.to_owned() })
    }

    fn encode_member(
        &self,
        members: &Members,
        member: &Member,
        value: &Value,
    ) -> Result<Vec<u8>, CodecError> {
        self.encode_root(member.node, member.type_name(), value)
            .map_err(|error| error.with_member(|| members.label(member)))
    }

    fn decode_member(
        &self,
        members: &Members,
        member: &Member,
        bytes: &[u8],
        shared: &mut DecodeBudget,
    ) -> Result<Value, CodecError> {
        let mut budget = DecodeBudget::for_input(bytes.len()).within(shared);
        let start = budget.clone();
        let decoded = self.decode_root_within(member.node, member.type_name(), bytes, true, &mut budget);
        shared.charge_spent(&start, &budget);
        decoded.map(|(value, _)| value).map_err(|error| error.with_member(|| members.label(member)))
    }

    fn encode_root(&self, node: usize, root: &str, value: &Value) -> Result<Vec<u8>, CodecError> {
        let mut buffer = Vec::new();
        let mut writer = ByteWriter::new(&mut buffer);
        let result = self.table.encode(node, value, &mut writer).and_then(|()| {
            writer.status().map_err(|error| Fail::new(writer.position(), Reason::Encoder(error)))
        });
        match result {
            Ok(()) => Ok(buffer),
            Err(fail) => Err(CodecError::Encode(fail.into_failure(root))),
        }
    }

    fn decode_root(
        &self,
        node: usize,
        root: &str,
        bytes: &[u8],
        strict: bool,
    ) -> Result<(Value, usize), CodecError> {
        self.decode_root_within(node, root, bytes, strict, &mut DecodeBudget::for_input(bytes.len()))
    }

    fn decode_root_within(
        &self,
        node: usize,
        root: &str,
        bytes: &[u8],
        strict: bool,
        budget: &mut DecodeBudget,
    ) -> Result<(Value, usize), CodecError> {
        let mut reader = ByteReader::new(bytes);
        let value = self
            .table
            .decode(node, &mut reader, budget)
            .map_err(|fail| CodecError::Decode(fail.into_failure(root)))?;
        if strict && let Err(error) = reader.expect_end() {
            let fail = Fail::decoder(reader.position(), error);
            return Err(CodecError::Decode(fail.into_failure(root)));
        }
        Ok((value, reader.position()))
    }
}
