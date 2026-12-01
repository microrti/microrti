//! Encoding a [`Value`] as a resolved data type. The layout rules are those of the typed layer: every
//! element aligns itself to its octet boundary before it writes.

use super::error::{Fail, Reason};
use super::types::{EnumInfo, Kind, Length, Node, Scalar, ScalarKind, TextUnit, TypeTable, VariantInfo};
use super::value::Value;
use crate::buffer::ByteWriter;
use crate::error::EncoderError;
use crate::extendable;

fn fail(writer: &ByteWriter<'_>, reason: Reason) -> Fail {
    Fail::new(writer.position(), reason)
}

fn mismatch(node: &Node, value: &Value, writer: &ByteWriter<'_>) -> Fail {
    fail(writer, Reason::TypeMismatch { expected: node.expected(), found: value.kind().to_owned() })
}

fn alternative_error(writer: &ByteWriter<'_>, detail: String) -> Fail {
    fail(writer, Reason::Alternative { detail })
}

/// The bits of an integer in two's complement, after a range check. The bits above the size of the
/// representation, padding when the size is no multiple of 8 (4.14.10), are zero.
fn integer_bits(node: &Node, scalar: Scalar, number: i128) -> Result<u64, Reason> {
    let (low, high) = scalar.integer_range();
    if number < low || number > high {
        let detail = format!("{number} is outside the range {low}..={high} of {}", node.name);
        return Err(Reason::OutOfRange { detail });
    }
    // Truncation keeps the low 64 bits, which is the two's complement form of a negative number.
    let bits = number as u64;
    Ok(if scalar.bits < 64 { bits & ((1u64 << scalar.bits) - 1) } else { bits })
}

/// Writes a scalar of at most 64 bits, in its byte order, at its octet boundary.
fn put_bits(scalar: Scalar, bits: u64, writer: &mut ByteWriter<'_>) {
    writer.align(scalar.boundary);
    let size = scalar.size.min(8);
    if scalar.little {
        writer.put_slice(&bits.to_le_bytes()[..size]);
    } else {
        writer.put_slice(&bits.to_be_bytes()[8 - size..]);
    }
}

fn encode_scalar(
    node: &Node,
    scalar: Scalar,
    value: &Value,
    writer: &mut ByteWriter<'_>,
) -> Result<(), Fail> {
    let bits = match scalar.kind {
        ScalarKind::Opaque => return encode_opaque(node, scalar, value, writer),
        ScalarKind::Signed | ScalarKind::Unsigned | ScalarKind::Octet => {
            let number = match value {
                Value::Integer(number) => *number,
                Value::Octet(octet) => i128::from(*octet),
                other => return Err(mismatch(node, other, writer)),
            };
            integer_bits(node, scalar, number).map_err(|reason| fail(writer, reason))?
        }
        ScalarKind::Float => {
            let number = match value {
                Value::Float(number) => *number,
                Value::Integer(number) => *number as f64,
                other => return Err(mismatch(node, other, writer)),
            };
            if scalar.size == 4 {
                let narrow = number as f32;
                if number.is_finite() && !narrow.is_finite() {
                    let detail = format!("{number:?} is outside the range of {}", node.name);
                    return Err(fail(writer, Reason::OutOfRange { detail }));
                }
                u64::from(narrow.to_bits())
            } else {
                number.to_bits()
            }
        }
        ScalarKind::AsciiChar | ScalarKind::UnicodeChar => {
            let character = match value {
                Value::Char(character) => *character,
                Value::String(text) => {
                    let mut characters = text.chars();
                    match (characters.next(), characters.next()) {
                        (Some(character), None) => character,
                        _ => return Err(mismatch(node, value, writer)),
                    }
                }
                other => return Err(mismatch(node, other, writer)),
            };
            let mut units = [0u16; 2];
            match character.encode_utf16(&mut units) {
                [unit] if scalar.kind == ScalarKind::UnicodeChar || character.is_ascii() => u64::from(*unit),
                _ => {
                    let detail = format!("{character:?} is not a character of {}", node.name);
                    return Err(fail(writer, Reason::OutOfRange { detail }));
                }
            }
        }
    };
    put_bits(scalar, bits, writer);
    Ok(())
}

/// A scalar of more than 64 bits: exactly its size in octets, as they travel, with zero padding bits.
fn encode_opaque(
    node: &Node,
    scalar: Scalar,
    value: &Value,
    writer: &mut ByteWriter<'_>,
) -> Result<(), Fail> {
    let (Value::Bytes(octets) | Value::Raw(octets)) = value else {
        return Err(mismatch(node, value, writer));
    };
    if octets.len() != scalar.size {
        let detail = format!("{} has {} octets, not {}", node.name, scalar.size, octets.len());
        return Err(fail(writer, Reason::OutOfRange { detail }));
    }
    let most_significant = if scalar.little { octets.last() } else { octets.first() };
    let padding = scalar.padding_bits();
    if padding > 0 && most_significant.is_some_and(|octet| octet >> (8 - padding) != 0) {
        let detail = format!("the {padding} padding bit(s) of {} must be zero", node.name);
        return Err(fail(writer, Reason::OutOfRange { detail }));
    }
    writer.align(scalar.boundary);
    writer.put_slice(octets);
    Ok(())
}

/// The number to encode for an enumerator given by name, by number or by both, and the position of
/// its entry in the enumerated data type. `allow_unknown` lets a number without entry pass.
fn enumerator_number(
    node: &Node,
    info: &EnumInfo,
    name: Option<&str>,
    value: Option<i128>,
    allow_unknown: bool,
) -> Result<(i128, Option<usize>), Reason> {
    let unknown = |detail: String| Reason::UnknownEnumerator { detail };
    match (name, value) {
        (Some(name), value) => {
            let Some(&position) = info.by_name.get(name) else {
                return Err(unknown(format!("'{name}' is not an enumerator of {}", node.name)));
            };
            let values = &info.entries[position].values;
            let number = match value {
                Some(number) if values.contains(&number) => number,
                Some(number) => {
                    let detail =
                        format!("the enumerator '{name}' of {} does not have the value {number}", node.name);
                    return Err(unknown(detail));
                }
                None => match values.first() {
                    Some(number) => *number,
                    None => {
                        let detail = format!("the enumerator '{name}' of {} has no usable value", node.name);
                        return Err(unknown(detail));
                    }
                },
            };
            Ok((number, Some(position)))
        }
        (None, Some(number)) => match info.by_value.get(&number) {
            Some(&position) => Ok((number, Some(position))),
            None if allow_unknown => Ok((number, None)),
            None => Err(unknown(format!("{number} is not the value of an enumerator of {}", node.name))),
        },
        (None, None) => Err(unknown(format!("an enumerator of {} needs a name or a number", node.name))),
    }
}

/// The number a value stands for in an enumerated data type.
fn enumerated_number(node: &Node, info: &EnumInfo, value: &Value) -> Result<i128, Reason> {
    let (number, _) = match value {
        Value::Bool(flag) => match info.boolean {
            Some((no, yes)) => (if *flag { yes } else { no }, None),
            None => {
                return Err(Reason::TypeMismatch {
                    expected: node.expected(),
                    found: value.kind().to_owned(),
                });
            }
        },
        Value::Enum(enumerator) => {
            enumerator_number(node, info, enumerator.name.as_deref(), enumerator.value, false)?
        }
        Value::String(name) => enumerator_number(node, info, Some(name), None, false)?,
        Value::Integer(number) => enumerator_number(node, info, None, Some(*number), false)?,
        Value::Octet(octet) => enumerator_number(node, info, None, Some(i128::from(*octet)), false)?,
        other => {
            return Err(Reason::TypeMismatch { expected: node.expected(), found: other.kind().to_owned() });
        }
    };
    Ok(number)
}

/// Checks the element count against the cardinality, aligns for the array, and writes the count of a
/// variable array.
fn begin_elements(
    node: &Node,
    length: Length,
    count: usize,
    writer: &mut ByteWriter<'_>,
) -> Result<(), Fail> {
    if !length.accepts(count) {
        let detail = format!("{count} element(s) do not fit the cardinality {length} of {}", node.name);
        return Err(fail(writer, Reason::OutOfRange { detail }));
    }
    writer.align(node.boundary);
    if let Length::Variable { .. } = length {
        if i32::try_from(count).is_err() {
            return Err(fail(writer, Reason::Encoder(EncoderError::TooManyElements { count })));
        }
        writer.put_count(count);
    }
    Ok(())
}

fn encode_text(
    node: &Node,
    unit: TextUnit,
    length: Length,
    value: &Value,
    writer: &mut ByteWriter<'_>,
) -> Result<(), Fail> {
    let Value::String(text) = value else {
        return Err(mismatch(node, value, writer));
    };
    match unit {
        TextUnit::Ascii => {
            if let Some(character) = text.chars().find(|character| !character.is_ascii()) {
                let detail = format!("{character:?} is not an ASCII character");
                return Err(fail(writer, Reason::OutOfRange { detail }));
            }
            begin_elements(node, length, text.len(), writer)?;
            writer.put_slice(text.as_bytes());
        }
        TextUnit::Utf16 { little } => {
            begin_elements(node, length, text.encode_utf16().count(), writer)?;
            for unit in text.encode_utf16() {
                writer.put_slice(&if little { unit.to_le_bytes() } else { unit.to_be_bytes() });
            }
        }
    }
    Ok(())
}

impl TypeTable {
    /// Appends the encoding of `value` as the data type of node `index`.
    pub(crate) fn encode(
        &self,
        index: usize,
        value: &Value,
        writer: &mut ByteWriter<'_>,
    ) -> Result<(), Fail> {
        let node = &self.nodes[index];
        match &node.kind {
            Kind::Scalar(scalar) => encode_scalar(node, *scalar, value, writer),
            Kind::Enumerated(info) => {
                let bits = enumerated_number(node, info, value)
                    .and_then(|number| integer_bits(node, info.repr, number))
                    .map_err(|reason| fail(writer, reason))?;
                put_bits(info.repr, bits, writer);
                Ok(())
            }
            Kind::Text { unit, length } => encode_text(node, *unit, *length, value, writer),
            Kind::Octets { length, .. } => {
                let (Value::Bytes(octets) | Value::Handle(octets) | Value::Raw(octets)) = value else {
                    return Err(mismatch(node, value, writer));
                };
                begin_elements(node, *length, octets.len(), writer)?;
                writer.put_slice(octets);
                Ok(())
            }
            Kind::Array { element, length } => {
                let Value::Array(items) = value else {
                    return Err(mismatch(node, value, writer));
                };
                begin_elements(node, *length, items.len(), writer)?;
                for (position, item) in items.iter().enumerate() {
                    self.encode(*element, item, writer)
                        .map_err(|fail| fail.inside(format!("[{position}]")))?;
                }
                Ok(())
            }
            Kind::Record { fields } => self.encode_record(node, fields, value, writer),
            Kind::Variant(info) => self.encode_variant(node, info, value, writer),
            Kind::Raw { .. } => {
                let (Value::Raw(octets) | Value::Bytes(octets) | Value::Handle(octets)) = value else {
                    return Err(mismatch(node, value, writer));
                };
                writer.put_slice(octets);
                Ok(())
            }
        }
    }

    /// Fields are matched by name, so the value may list them in any order.
    fn encode_record(
        &self,
        node: &Node,
        fields: &[(String, usize)],
        value: &Value,
        writer: &mut ByteWriter<'_>,
    ) -> Result<(), Fail> {
        let Value::Record(given) = value else {
            return Err(mismatch(node, value, writer));
        };
        let field_error = |detail: String, writer: &ByteWriter<'_>| fail(writer, Reason::Field { detail });
        if let Some((name, _)) = given.iter().find(|(name, _)| !fields.iter().any(|(known, _)| known == name))
        {
            return Err(field_error(format!("'{name}' is not a field of {}", node.name), writer));
        }
        if given.len() > fields.len() {
            return Err(field_error(format!("a field of {} is given more than once", node.name), writer));
        }
        writer.align(node.boundary);
        for (position, (name, field_node)) in fields.iter().enumerate() {
            let field_value = match given.get(position) {
                Some((given_name, field_value)) if given_name == name => field_value,
                _ => match given.iter().find(|(given_name, _)| given_name == name) {
                    Some((_, field_value)) => field_value,
                    None => {
                        let detail = format!("the field '{name}' of {} is missing", node.name);
                        return Err(field_error(detail, writer));
                    }
                },
            };
            self.encode(*field_node, field_value, writer).map_err(|fail| fail.inside(format!(".{name}")))?;
        }
        Ok(())
    }

    fn encode_variant(
        &self,
        node: &Node,
        info: &VariantInfo,
        value: &Value,
        writer: &mut ByteWriter<'_>,
    ) -> Result<(), Fail> {
        let discriminant_node = &self.nodes[info.discriminant];
        let (Value::Variant(variant), Kind::Enumerated(enumeration)) = (value, &discriminant_node.kind)
        else {
            return Err(mismatch(node, value, writer));
        };
        let given = &variant.discriminant;
        // A number without enumerator here is passed on: another FOM module may define it (annex C
        // merges the enumerators of an enumerated data type).
        let (bits, entry) =
            enumerator_number(discriminant_node, enumeration, given.name.as_deref(), given.value, true)
                .and_then(|(number, entry)| {
                    Ok((integer_bits(discriminant_node, enumeration.repr, number)?, entry))
                })
                .map_err(|reason| fail(writer, reason).inside(format!(".{}", info.discriminant_name)))?;
        let alternative = entry
            .and_then(|entry| info.by_entry.get(entry).copied().flatten())
            .or(info.other)
            .and_then(|position| info.alternatives.get(position));

        let selected = alternative.and_then(|alternative| alternative.name.as_deref());
        if let Some(named) = variant.alternative.as_deref()
            && selected != Some(named)
        {
            let detail = match selected {
                Some(selected) => {
                    format!(
                        "the discriminant {given} of {} selects the alternative '{selected}', not '{named}'",
                        node.name
                    )
                }
                None => format!(
                    "the discriminant {given} of {} selects no alternative called '{named}'",
                    node.name
                ),
            };
            return Err(alternative_error(writer, detail));
        }

        let Some(alternative) = alternative else {
            if !info.extendable {
                // No alternative applies, to an enumerator that no row names or to a number that no
                // enumerator has here: the discriminant alone, without padding (4.14.10.2).
                if variant.value.is_some() {
                    let detail = format!("the discriminant {given} of {} carries no value", node.name);
                    return Err(alternative_error(writer, detail));
                }
                writer.align(node.boundary);
                put_bits(enumeration.repr, bits, writer);
                return Ok(());
            }
            // An alternative this FDD does not define: its octets are passed on as they are.
            let octets: &[u8] = match &variant.value {
                None => &[],
                Some(Value::Raw(octets) | Value::Bytes(octets)) => octets,
                Some(other) => {
                    let detail = format!(
                        "the discriminant {given} selects no alternative of {}: only raw bytes can be \
                         passed on, not {}",
                        node.name,
                        other.kind()
                    );
                    return Err(alternative_error(writer, detail));
                }
            };
            return put_extendable(enumeration.repr, bits, octets, writer);
        };

        if info.extendable && alternative.node.is_none() {
            // An alternative without data here; octets that another module's alternative brought along
            // when the value was decoded are passed on.
            let octets: &[u8] = match &variant.value {
                None => &[],
                Some(Value::Raw(octets) | Value::Bytes(octets)) => octets,
                Some(other) => {
                    let detail = format!(
                        "the discriminant {given} of {} carries no value here: only raw bytes can be passed \
                         on, not {}",
                        node.name,
                        other.kind()
                    );
                    return Err(alternative_error(writer, detail));
                }
            };
            return put_extendable(enumeration.repr, bits, octets, writer);
        }
        let content = match (alternative.node, &variant.value) {
            (Some(alternative_node), Some(content)) => Some((alternative_node, content)),
            (None, None) => None,
            (Some(_), None) => {
                let detail = format!("the discriminant {given} of {} needs a value", node.name);
                return Err(alternative_error(writer, detail));
            }
            (None, Some(_)) => {
                let detail = format!("the discriminant {given} of {} carries no value", node.name);
                return Err(alternative_error(writer, detail));
            }
        };

        if info.extendable {
            // The length field precedes the alternative, so the alternative is encoded on its own
            // first. It starts at a multiple of 8, the largest octet boundary there is, hence its
            // padding does not depend on where it lands.
            let mut octets = Vec::new();
            if let Some((alternative_node, content)) = content {
                let mut inner = ByteWriter::new(&mut octets);
                self.encode(alternative_node, content, &mut inner)
                    .and_then(|()| inner.status().map_err(|error| fail(&inner, Reason::Encoder(error))))
                    .map_err(|fail| fail.inside(alternative.segment()))?;
            }
            return put_extendable(enumeration.repr, bits, &octets, writer);
        }

        writer.align(node.boundary);
        put_bits(enumeration.repr, bits, writer);
        if let Some((alternative_node, content)) = content {
            writer.align(info.alternative_boundary);
            self.encode(alternative_node, content, writer)
                .map_err(|fail| fail.inside(alternative.segment()))?;
        }
        Ok(())
    }
}

/// An `HLAextendableVariantRecord`: discriminant, length of the alternative, alternative.
fn put_extendable(
    representation: Scalar,
    discriminant: u64,
    alternative: &[u8],
    writer: &mut ByteWriter<'_>,
) -> Result<(), Fail> {
    if i32::try_from(alternative.len()).is_err() {
        let error = EncoderError::AlternativeTooLong { length: alternative.len() };
        return Err(fail(writer, Reason::Encoder(error)));
    }
    extendable::begin_encode(writer);
    put_bits(representation, discriminant, writer);
    extendable::write_length(writer, alternative.len());
    writer.put_slice(alternative);
    Ok(())
}
