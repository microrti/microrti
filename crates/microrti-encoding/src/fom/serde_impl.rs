//! `Serialize` and `Deserialize` of [`Value`]: natural shapes in human-readable formats, a tagged enum
//! in binary formats (which cannot tell the shapes apart).

use std::cell::Cell;
use std::fmt;

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeStruct, Serializer};
use serde::{Deserialize, Serialize};

use super::types::{EnumInfo, Kind, Scalar, TypeTable, VariantInfo};
use super::value::{Enumerator, Value, VariantValue};

const TAG_OCTET: &str = "$octet";
const TAG_CHAR: &str = "$char";
const TAG_FLOAT: &str = "$float";
const TAG_INTEGER: &str = "$integer";
const TAG_BYTES: &str = "$bytes";
const TAG_HANDLE: &str = "$handle";
const TAG_RAW: &str = "$raw";
const TAG_ENUM: &str = "$enum";
const TAG_VARIANT: &str = "$variant";
const TAGS: &[&str] =
    &[TAG_OCTET, TAG_CHAR, TAG_FLOAT, TAG_INTEGER, TAG_BYTES, TAG_HANDLE, TAG_RAW, TAG_ENUM, TAG_VARIANT];

/// Elements reserved ahead of time while reading a sequence or map of unknown honesty.
const PREALLOCATION_LIMIT: usize = 1024;

/// Deepest nesting of values that is deserialized. Values decoded from HLA data nest at most as deep as
/// the data types (64 levels); the limit keeps hostile input of formats without a limit of their own
/// from exhausting the stack.
const MAX_DEPTH: usize = 128;

thread_local! {
    /// Nesting of the `Value` being deserialized on this thread.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Counts one level of nesting for as long as it lives.
struct DepthGuard;

impl DepthGuard {
    fn enter<E: de::Error>() -> Result<Self, E> {
        DEPTH.with(|depth| {
            if depth.get() >= MAX_DEPTH {
                return Err(E::custom(format_args!("values nest deeper than {MAX_DEPTH} levels")));
            }
            depth.set(depth.get() + 1);
            Ok(DepthGuard)
        })
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// The binary form, borrowing from a [`Value`]. Variant order and names match [`WireOwned`].
#[derive(Serialize)]
#[serde(rename = "Value")]
enum WireRef<'a> {
    Bool(bool),
    Integer(i128),
    Float(f64),
    Octet(u8),
    Char(char),
    String(&'a str),
    Bytes(&'a [u8]),
    Enum(&'a Enumerator),
    Array(&'a [Value]),
    Record(&'a [(String, Value)]),
    Variant(&'a VariantValue),
    Handle(&'a [u8]),
    Raw(&'a [u8]),
}

/// The binary form, owned.
#[derive(Deserialize)]
#[serde(rename = "Value")]
enum WireOwned {
    Bool(bool),
    Integer(i128),
    Float(f64),
    Octet(u8),
    Char(char),
    String(String),
    Bytes(Vec<u8>),
    Enum(Box<Enumerator>),
    Array(Vec<Value>),
    Record(Vec<(String, Value)>),
    Variant(Box<VariantValue>),
    Handle(Vec<u8>),
    Raw(Vec<u8>),
}

impl<'a> From<&'a Value> for WireRef<'a> {
    fn from(value: &'a Value) -> Self {
        match value {
            Value::Bool(value) => WireRef::Bool(*value),
            Value::Integer(value) => WireRef::Integer(*value),
            Value::Float(value) => WireRef::Float(*value),
            Value::Octet(value) => WireRef::Octet(*value),
            Value::Char(value) => WireRef::Char(*value),
            Value::String(text) => WireRef::String(text),
            Value::Bytes(octets) => WireRef::Bytes(octets),
            Value::Enum(enumerator) => WireRef::Enum(enumerator),
            Value::Array(items) => WireRef::Array(items),
            Value::Record(fields) => WireRef::Record(fields),
            Value::Variant(variant) => WireRef::Variant(variant),
            Value::Handle(octets) => WireRef::Handle(octets),
            Value::Raw(octets) => WireRef::Raw(octets),
        }
    }
}

impl From<WireOwned> for Value {
    fn from(wire: WireOwned) -> Self {
        match wire {
            WireOwned::Bool(value) => Value::Bool(value),
            WireOwned::Integer(value) => Value::Integer(value),
            WireOwned::Float(value) => Value::Float(value),
            WireOwned::Octet(value) => Value::Octet(value),
            WireOwned::Char(value) => Value::Char(value),
            WireOwned::String(text) => Value::String(text),
            WireOwned::Bytes(octets) => Value::Bytes(octets),
            WireOwned::Enum(enumerator) => Value::Enum(enumerator),
            WireOwned::Array(items) => Value::Array(items),
            WireOwned::Record(fields) => Value::Record(fields),
            WireOwned::Variant(variant) => Value::Variant(variant),
            WireOwned::Handle(octets) => Value::Handle(octets),
            WireOwned::Raw(octets) => Value::Raw(octets),
        }
    }
}

fn to_hex(octets: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(octets.len() * 2);
    for octet in octets {
        text.push(char::from(DIGITS[usize::from(octet >> 4)]));
        text.push(char::from(DIGITS[usize::from(octet & 0x0f)]));
    }
    text
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |character: u8| char::from(character).to_digit(16).and_then(|value| u8::try_from(value).ok());
    let (pairs, rest) = text.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs.iter().map(|[high, low]| Some((digit(*high)? << 4) | digit(*low)?)).collect()
}

fn non_finite_name(value: f64) -> &'static str {
    if value.is_nan() {
        "NaN"
    } else if value > 0.0 {
        "inf"
    } else {
        "-inf"
    }
}

fn non_finite_value(name: &str) -> Option<f64> {
    match name {
        "NaN" => Some(f64::NAN),
        "inf" => Some(f64::INFINITY),
        "-inf" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// An object with the single key `tag`.
fn tagged<S: Serializer, T: Serialize + ?Sized>(
    serializer: S,
    tag: &str,
    payload: &T,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(tag, payload)?;
    map.end()
}

impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !serializer.is_human_readable() {
            return WireRef::from(self).serialize(serializer);
        }
        readable(self, None, serializer)
    }
}

/// Widest integer representation, in bits, whose values every reader of a human-readable format holds
/// exactly: a reader that keeps numbers as IEEE 754 doubles, JavaScript among them, is exact up to 2^53.
const EXACT_BITS: u32 = 53;

/// A [`Value`] with the data type it was decoded as, for a serializer that writes it so that readers
/// which hold numbers as doubles (JavaScript among them, exact up to 2^53) read it exactly. Made by
/// [`FomCodec::exact`](super::FomCodec::exact) and its siblings.
///
/// Human-readable formats get the shapes of [`Value`], except that the data type decides: an integer
/// whose basic representation is wider than 53 bits (`HLAinteger64BE`, `HLAunsignedInteger64LE`...)
/// is `{"$integer": "<decimal digits>"}` whatever its size, and the number of an enumerator of such a
/// representation is a string of decimal digits. Binary formats get the form of [`Value`]. Both read
/// back as the same [`Value`]. A part of the value that does not fit the data type is written as
/// [`Value`] writes it.
#[derive(Clone, Copy, Debug)]
pub struct Exact<'a> {
    value: &'a Value,
    typing: Option<Typing<'a>>,
}

impl<'a> Exact<'a> {
    /// `value`, read as the data type of `node` in `table`; without one it is written as [`Value`]
    /// writes it.
    pub(crate) fn new(value: &'a Value, table: &'a TypeTable, node: Option<usize>) -> Self {
        Exact { value, typing: node.map(|node| Typing { table, node }) }
    }
}

/// The data type of a part of a value: a node of the resolved type table.
#[derive(Clone, Copy, Debug)]
struct Typing<'a> {
    table: &'a TypeTable,
    node: usize,
}

impl<'a> Typing<'a> {
    fn kind(self) -> Option<&'a Kind> {
        self.table.nodes.get(self.node).map(|node| &node.kind)
    }

    fn at(self, node: usize) -> Typing<'a> {
        Typing { node, ..self }
    }
}

impl Serialize for Exact<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !serializer.is_human_readable() {
            return WireRef::from(self.value).serialize(serializer);
        }
        readable(self.value, self.typing, serializer)
    }
}

/// Whether the integers of a representation may lie beyond what a double holds exactly.
fn is_wide(scalar: Scalar) -> bool {
    scalar.is_integer() && scalar.bits > EXACT_BITS
}

fn integer<S: Serializer>(serializer: S, value: i128) -> Result<S::Ok, S::Error> {
    if let Ok(narrow) = i64::try_from(value) {
        serializer.serialize_i64(narrow)
    } else if let Ok(narrow) = u64::try_from(value) {
        serializer.serialize_u64(narrow)
    } else {
        serializer.serialize_i128(value)
    }
}

/// The human-readable form of `value`; `typing` is the data type it was decoded as, when it is known.
fn readable<S: Serializer>(
    value: &Value,
    typing: Option<Typing<'_>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let kind = typing.and_then(Typing::kind);
    match value {
        Value::Bool(value) => serializer.serialize_bool(*value),
        Value::Integer(value) => match kind {
            Some(Kind::Scalar(scalar)) if is_wide(*scalar) => {
                tagged(serializer, TAG_INTEGER, &value.to_string())
            }
            _ => integer(serializer, *value),
        },
        Value::Float(value) if value.is_finite() => serializer.serialize_f64(*value),
        Value::Float(value) => tagged(serializer, TAG_FLOAT, non_finite_name(*value)),
        Value::Octet(value) => tagged(serializer, TAG_OCTET, value),
        Value::Char(value) => tagged(serializer, TAG_CHAR, value),
        Value::String(text) => serializer.serialize_str(text),
        Value::Bytes(octets) => tagged(serializer, TAG_BYTES, &to_hex(octets)),
        Value::Enum(enumerator) => match kind {
            Some(Kind::Enumerated(info)) if is_wide(info.repr) => {
                tagged(serializer, TAG_ENUM, &WideEnumerator(enumerator))
            }
            _ => tagged(serializer, TAG_ENUM, &**enumerator),
        },
        Value::Array(items) => {
            let element = match kind {
                Some(Kind::Array { element, .. }) => typing.map(|typing| typing.at(*element)),
                _ => None,
            };
            serializer.collect_seq(items.iter().map(|value| Exact { value, typing: element }))
        }
        Value::Record(fields) => {
            let declared = match kind {
                Some(Kind::Record { fields }) => fields.as_slice(),
                _ => &[],
            };
            let mut map = serializer.serialize_map(Some(fields.len()))?;
            for (position, (name, value)) in fields.iter().enumerate() {
                // Decoding gives the fields in the order of the data type; a value built by hand may not.
                let field = declared
                    .get(position)
                    .filter(|(declared, _)| declared == name)
                    .or_else(|| declared.iter().find(|(declared, _)| declared == name))
                    .and_then(|(_, node)| typing.map(|typing| typing.at(*node)));
                let shown = Exact { value, typing: field };
                if name.starts_with('$') {
                    map.serialize_entry(&format!("${name}"), &shown)?;
                } else {
                    map.serialize_entry(name, &shown)?;
                }
            }
            map.end()
        }
        Value::Variant(variant) => match (kind, typing) {
            (Some(Kind::Variant(info)), Some(typing)) => {
                tagged(serializer, TAG_VARIANT, &TypedVariant { variant, info, typing })
            }
            _ => tagged(serializer, TAG_VARIANT, &**variant),
        },
        Value::Handle(octets) => tagged(serializer, TAG_HANDLE, &to_hex(octets)),
        Value::Raw(octets) => tagged(serializer, TAG_RAW, &to_hex(octets)),
    }
}

/// An enumerator of a representation wider than 53 bits: the fields of [`Enumerator`], the number as
/// a string of decimal digits.
struct WideEnumerator<'a>(&'a Enumerator);

impl Serialize for WideEnumerator<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("Enumerator", 2)?;
        record.serialize_field("name", &self.0.name)?;
        record.serialize_field("value", &self.0.value.map(|value| value.to_string()))?;
        record.end()
    }
}

/// A variant record with its data type: the fields of [`VariantValue`], the discriminant and the
/// value of the alternative written by their data types.
struct TypedVariant<'a> {
    variant: &'a VariantValue,
    info: &'a VariantInfo,
    typing: Typing<'a>,
}

impl TypedVariant<'_> {
    /// The data type of the value: the alternative of that name or, without a name, the one the
    /// discriminant selects, as decoding chooses it.
    fn alternative(&self, discriminant: Option<&EnumInfo>) -> Option<usize> {
        let info = self.info;
        let alternative = match &self.variant.alternative {
            Some(name) => {
                info.alternatives.iter().find(|alternative| alternative.name.as_ref() == Some(name))
            }
            None => discriminant
                .zip(self.variant.discriminant.value)
                .and_then(|(enumeration, number)| enumeration.by_value.get(&number).copied())
                .and_then(|entry| info.by_entry.get(entry).copied().flatten())
                .or(info.other)
                .and_then(|position| info.alternatives.get(position)),
        };
        alternative.and_then(|alternative| alternative.node)
    }
}

impl Serialize for TypedVariant<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let discriminant = match self.typing.at(self.info.discriminant).kind() {
            Some(Kind::Enumerated(enumeration)) => Some(enumeration),
            _ => None,
        };
        let mut record = serializer.serialize_struct("VariantValue", 3)?;
        match discriminant {
            Some(enumeration) if is_wide(enumeration.repr) => {
                record.serialize_field("discriminant", &WideEnumerator(&self.variant.discriminant))?
            }
            _ => record.serialize_field("discriminant", &self.variant.discriminant)?,
        }
        record.serialize_field("alternative", &self.variant.alternative)?;
        let typing = self.alternative(discriminant).map(|node| self.typing.at(node));
        record.serialize_field("value", &self.variant.value.as_ref().map(|value| Exact { value, typing }))?;
        record.end()
    }
}

/// The number of an enumerator in a human-readable format: a number or a string of decimal digits.
pub(super) fn enumerator_number<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i128>, D::Error> {
    if deserializer.is_human_readable() {
        deserializer.deserialize_option(NumberVisitor)
    } else {
        Option::<i128>::deserialize(deserializer)
    }
}

/// An optional integer, given as a number or as a string of decimal digits.
struct NumberVisitor;

impl<'de> Visitor<'de> for NumberVisitor {
    type Value = Option<i128>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an integer, as a number or a string of decimal digits")
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
        Ok(Some(i128::from(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(Some(i128::from(value)))
    }

    fn visit_i128<E: de::Error>(self, value: i128) -> Result<Self::Value, E> {
        Ok(Some(value))
    }

    fn visit_u128<E: de::Error>(self, value: u128) -> Result<Self::Value, E> {
        i128::try_from(value)
            .map(Some)
            .map_err(|_| E::custom(format_args!("the integer {value} is too large")))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Self::Value, E> {
        decimal(text).map(Some).ok_or_else(|| E::invalid_value(de::Unexpected::Str(text), &self))
    }
}

/// An integer written in decimal digits, with a minus sign when it is negative.
fn decimal(text: &str) -> Option<i128> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let _depth = DepthGuard::enter::<D::Error>()?;
        if deserializer.is_human_readable() {
            // Self-describing formats only; the binary branch never asks the format what comes next.
            deserializer.deserialize_any(ReadableVisitor)
        } else {
            WireOwned::deserialize(deserializer).map(Value::from)
        }
    }
}

struct ReadableVisitor;

impl ReadableVisitor {
    fn octets<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Vec<u8>, A::Error> {
        let text: String = map.next_value()?;
        from_hex(&text).ok_or_else(|| {
            de::Error::invalid_value(de::Unexpected::Str(&text), &"an even number of hex digits")
        })
    }
}

impl<'de> Visitor<'de> for ReadableVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an HLA value: a boolean, a number, a string, an array or an object")
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Integer(i128::from(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Integer(i128::from(value)))
    }

    fn visit_i128<E: de::Error>(self, value: i128) -> Result<Value, E> {
        Ok(Value::Integer(value))
    }

    fn visit_u128<E: de::Error>(self, value: u128) -> Result<Value, E> {
        i128::try_from(value)
            .map(Value::Integer)
            .map_err(|_| E::custom(format_args!("the integer {value} is too large")))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Ok(Value::Float(value))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Value, E> {
        Ok(Value::String(text.to_owned()))
    }

    fn visit_string<E: de::Error>(self, text: String) -> Result<Value, E> {
        Ok(Value::String(text))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(PREALLOCATION_LIMIT));
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let Some(first) = map.next_key::<String>()? else {
            return Ok(Value::Record(Vec::new()));
        };
        if first.starts_with('$') && !first.starts_with("$$") {
            let value = match first.as_str() {
                TAG_OCTET => Value::Octet(map.next_value()?),
                TAG_CHAR => Value::Char(map.next_value()?),
                TAG_FLOAT => {
                    let name: String = map.next_value()?;
                    Value::Float(non_finite_value(&name).ok_or_else(|| {
                        de::Error::invalid_value(de::Unexpected::Str(&name), &"NaN, inf or -inf")
                    })?)
                }
                TAG_INTEGER => {
                    let text: String = map.next_value()?;
                    Value::Integer(decimal(&text).ok_or_else(|| {
                        de::Error::invalid_value(de::Unexpected::Str(&text), &"decimal digits")
                    })?)
                }
                TAG_BYTES => Value::Bytes(Self::octets(&mut map)?),
                TAG_HANDLE => Value::Handle(Self::octets(&mut map)?),
                TAG_RAW => Value::Raw(Self::octets(&mut map)?),
                TAG_ENUM => Value::Enum(Box::new(map.next_value()?)),
                TAG_VARIANT => Value::Variant(Box::new(map.next_value()?)),
                other => return Err(de::Error::unknown_field(other, TAGS)),
            };
            return match map.next_key::<String>()? {
                None => Ok(value),
                Some(extra) => Err(de::Error::custom(format_args!(
                    "'{first}' must be the only key of its object, found '{extra}' too"
                ))),
            };
        }

        let mut fields = Vec::with_capacity(map.size_hint().unwrap_or(0).min(PREALLOCATION_LIMIT));
        let mut next = Some(first);
        while let Some(key) = next {
            let name = match key.strip_prefix('$') {
                None => key,
                Some(escaped) if escaped.starts_with('$') => escaped.to_owned(),
                Some(_) => {
                    return Err(de::Error::custom(format_args!(
                        "'{key}' cannot be mixed with record fields; a field name that starts with '$' is \
                         written with '$$'"
                    )));
                }
            };
            fields.push((name, map.next_value()?));
            next = map.next_key::<String>()?;
        }
        Ok(Value::Record(fields))
    }
}
