//! The data types of the codec as it resolved them, for a reader of decoded values that needs more
//! than the values say: how many bits an integer had.

use std::fmt;

use super::types::{Kind, ScalarKind, TypeTable};
use super::value::Enumerator;

/// A data type of the FDD as the codec resolved it; [`FomCodec::resolved`](super::FomCodec::resolved)
/// gives one.
///
/// A [`Value`](super::Value) does not keep the width of its integers: `Integer(7)` may come from an
/// `HLAinteger16BE` or an `HLAunsignedInteger64BE`. Walking the value along with its data type gives it
/// back.
#[derive(Clone, Copy)]
pub struct ResolvedType<'a> {
    table: &'a TypeTable,
    node: usize,
}

/// What a resolved data type is made of, as far as its integers go.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Shape<'a> {
    /// An integer of a basic representation (4.14.3), decoded as `Value::Integer`.
    Integer {
        /// Size in bits, 64 at most: a wider integer decodes as octets.
        bits: u32,
        /// Two's complement or unsigned.
        signed: bool,
    },
    /// An enumerated data type (4.14.5), decoded as `Value::Enum`, or `Value::Bool` for `HLAboolean`.
    Enumerated {
        /// Size in bits of the integer its representation is, 64 at most.
        bits: u32,
        /// Whether that integer is signed.
        signed: bool,
    },
    /// An array whose elements are of this data type.
    Array(ResolvedType<'a>),
    /// A fixed record: the data types of its fields, in order.
    Record(Vec<ResolvedType<'a>>),
    /// A variant record: the data type of its discriminant. [`ResolvedType::alternative`] gives the data
    /// type of an alternative.
    Variant {
        /// The enumerated data type of the discriminant.
        discriminant: ResolvedType<'a>,
    },
    /// A data type without integers: floats, octets, characters, strings, handles, raw data.
    Other,
}

impl<'a> ResolvedType<'a> {
    pub(crate) fn new(table: &'a TypeTable, node: usize) -> Self {
        Self { table, node }
    }

    /// The name of the data type. Simple and reference data types share the name of their
    /// representation; an attribute or a parameter without a usable data type has `NA`.
    pub fn name(&self) -> &'a str {
        self.table.nodes.get(self.node).map_or("NA", |node| node.name.as_str())
    }

    /// What the data type is made of.
    pub fn shape(&self) -> Shape<'a> {
        let Some(node) = self.table.nodes.get(self.node) else { return Shape::Other };
        match &node.kind {
            Kind::Scalar(scalar) => match scalar.kind {
                ScalarKind::Signed => Shape::Integer { bits: scalar.bits, signed: true },
                ScalarKind::Unsigned => Shape::Integer { bits: scalar.bits, signed: false },
                _ => Shape::Other,
            },
            Kind::Enumerated(info) => {
                Shape::Enumerated { bits: info.repr.bits, signed: info.repr.kind == ScalarKind::Signed }
            }
            Kind::Array { element, .. } => Shape::Array(self.at(*element)),
            Kind::Record { fields } => {
                Shape::Record(fields.iter().map(|(_, field)| self.at(*field)).collect())
            }
            Kind::Variant(info) => Shape::Variant { discriminant: self.at(info.discriminant) },
            Kind::Text { .. } | Kind::Octets { .. } | Kind::Raw { .. } => Shape::Other,
        }
    }

    /// For a variant record, the data type of the alternative that `discriminant` selects, as decoding
    /// selects it: by the number, or by the name when there is no number. `None` when the data type is
    /// no variant record, or when no alternative applies or the one that applies carries no data.
    pub fn alternative(&self, discriminant: &Enumerator) -> Option<ResolvedType<'a>> {
        let Kind::Variant(info) = &self.table.nodes.get(self.node)?.kind else { return None };
        let Kind::Enumerated(enumeration) = &self.table.nodes.get(info.discriminant)?.kind else {
            return None;
        };
        let entry = match (discriminant.value, &discriminant.name) {
            (Some(number), _) => enumeration.by_value.get(&number),
            (None, Some(name)) => enumeration.by_name.get(name),
            (None, None) => None,
        };
        let position = entry.and_then(|entry| info.by_entry.get(*entry).copied().flatten()).or(info.other)?;
        info.alternatives.get(position)?.node.map(|node| self.at(node))
    }

    fn at(&self, node: usize) -> Self {
        Self { table: self.table, node }
    }
}

impl fmt::Debug for ResolvedType<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ResolvedType").field(&self.name()).finish()
    }
}
