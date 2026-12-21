//! Decoding octets as a resolved data type into a [`Value`]. Never panics. The shape of a value comes
//! from FOM modules that federates supply, so what one decoding may produce is counted before it is
//! allocated: the elements without octets ([`MAX_EMPTY_ELEMENTS`], array elements and record fields
//! alike) and the memory of the value ([`DecodeBudget`]).

use std::mem::size_of;

use super::error::{Fail, Reason, quoted};
use super::types::{EnumInfo, Kind, Length, Node, Scalar, ScalarKind, TextUnit, TypeTable, VariantInfo};
use super::value::{Enumerator, Value, VariantValue};
use crate::buffer::{ByteReader, MAX_EMPTY_ELEMENTS};
use crate::error::DecoderError;
use crate::extendable;

/// Octets of memory any value decoded by the codec driven by the FOM may take: 4 MiB.
pub const MAX_VALUE_OCTETS: usize = 4 << 20;

/// Octets of memory a decoded value may take in addition, per octet of its input: 512.
pub const MAX_VALUE_OCTETS_PER_OCTET: usize = 512;

/// The memory decodings of the codec driven by the FOM may still give the values they make.
///
/// A decoded value holds every element of its arrays, every field of its records with a copy of its
/// name, every enumerator and alternative with a copy of its name, its texts and its octets; FOM modules,
/// which federates supply, decide those shapes and names, so that a short input could otherwise make a
/// large value (4 octets announcing 32 768 empty records with a 4 096-octet field name: 134 MB). Each
/// part is counted at its size in memory before it is allocated, and a decoding that would go past what
/// is left fails with [`Reason::TooLarge`]. What one decoding allocates for its value is what it counts;
/// one that fails also allocates the description of the failure, at most 32 KiB (the names it quotes are
/// cut to 64 octets).
///
/// [`FomCodec::decode`](super::FomCodec::decode) and the other decodings give each value
/// [`DecodeBudget::for_input`]; [`FomCodec::decode_attribute_within`](super::FomCodec::decode_attribute_within)
/// and [`FomCodec::decode_parameter_within`](super::FomCodec::decode_parameter_within) share one budget
/// among several values, those of one response for example.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeBudget {
    left: usize,
    limit: usize,
}

impl DecodeBudget {
    /// A budget of `octets` of memory.
    pub fn new(octets: usize) -> Self {
        DecodeBudget { left: octets, limit: octets }
    }

    /// What one decoding of `input` octets may give its value: [`MAX_VALUE_OCTETS`] plus
    /// [`MAX_VALUE_OCTETS_PER_OCTET`] per octet of input (all the octets given, those after the value
    /// included for [`FomCodec::decode_prefix`](super::FomCodec::decode_prefix)).
    pub fn for_input(input: usize) -> Self {
        DecodeBudget::new(MAX_VALUE_OCTETS.saturating_add(input.saturating_mul(MAX_VALUE_OCTETS_PER_OCTET)))
    }

    /// Octets of memory left.
    pub fn left(&self) -> usize {
        self.left
    }

    /// Octets of memory the budget started with.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// The smaller of what is left of `self` and of `other`, as one budget for a decoding.
    pub(crate) fn within(&self, other: &DecodeBudget) -> DecodeBudget {
        DecodeBudget::new(self.left.min(other.left))
    }

    /// What a decoding that started from `start` took, taken from `self` too.
    pub(crate) fn charge_spent(&mut self, start: &DecodeBudget, end: &DecodeBudget) {
        self.left = self.left.saturating_sub(start.left.saturating_sub(end.left));
    }

    /// Takes `octets` for a part of the value decoded at offset `at`.
    fn take(&mut self, octets: usize, at: usize) -> Result<(), Fail> {
        match self.left.checked_sub(octets) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => Err(Fail::new(at, Reason::TooLarge { limit: self.limit })),
        }
    }

    /// `count` parts of `size` octets each.
    fn take_many(&mut self, count: usize, size: usize, at: usize) -> Result<(), Fail> {
        self.take(count.saturating_mul(size), at)
    }

    /// A copy of `name` for the value, decoded at offset `at`.
    fn copy(&mut self, name: &str, at: usize) -> Result<String, Fail> {
        self.take(name.len(), at)?;
        Ok(name.to_owned())
    }

    /// [`DecodeBudget::copy`] of a name that may be absent.
    fn copy_optional(&mut self, name: Option<&str>, at: usize) -> Result<Option<String>, Fail> {
        name.map(|name| self.copy(name, at)).transpose()
    }

    /// A copy of `octets` for the value, decoded at offset `at`.
    fn copy_octets(&mut self, octets: &[u8], at: usize) -> Result<Vec<u8>, Fail> {
        self.take(octets.len(), at)?;
        Ok(octets.to_vec())
    }
}

fn align(reader: &mut ByteReader<'_>, boundary: usize) -> Result<(), Fail> {
    let at = reader.position();
    reader.align(boundary).map_err(|error| Fail::decoder(at, error))
}

fn take<'a>(reader: &mut ByteReader<'a>, len: usize) -> Result<&'a [u8], Fail> {
    let at = reader.position();
    reader.take(len).map_err(|error| Fail::decoder(at, error))
}

fn invalid(at: usize, detail: String) -> Fail {
    Fail::new(at, Reason::InvalidValue { detail })
}

/// Reads the octets of a scalar of at most 64 bits; returns where they start and their value, zero
/// extended. Padding bits, the most significant ones of a size that is no multiple of 8, are ignored
/// like padding octets (4.14.10 requires zeros of the sender only).
fn take_bits(scalar: Scalar, reader: &mut ByteReader<'_>) -> Result<(usize, u64), Fail> {
    align(reader, scalar.boundary)?;
    let at = reader.position();
    let size = scalar.size.min(8);
    let octets = take(reader, size)?;
    let mut wide = [0u8; 8];
    let value = if scalar.little {
        wide[..size].copy_from_slice(octets);
        u64::from_le_bytes(wide)
    } else {
        wide[8 - size..].copy_from_slice(octets);
        u64::from_be_bytes(wide)
    };
    let value = if scalar.bits < 64 { value & ((1u64 << scalar.bits) - 1) } else { value };
    Ok((at, value))
}

/// Reads the octets of a scalar of more than 64 bits as they travel, with its padding bits cleared.
fn take_opaque(
    scalar: Scalar,
    reader: &mut ByteReader<'_>,
    budget: &mut DecodeBudget,
) -> Result<Vec<u8>, Fail> {
    align(reader, scalar.boundary)?;
    let at = reader.position();
    let mut octets = budget.copy_octets(take(reader, scalar.size)?, at)?;
    let most_significant = if scalar.little { octets.last_mut() } else { octets.first_mut() };
    if let Some(octet) = most_significant {
        *octet &= 0xff >> scalar.padding_bits();
    }
    Ok(octets)
}

/// The integer a scalar carries: the sign bit of a signed representation is its most significant bit.
fn integer_of(scalar: Scalar, bits: u64) -> i128 {
    if scalar.kind == ScalarKind::Signed {
        let shift = 64 - scalar.bits.min(64);
        i128::from(((bits << shift) as i64) >> shift)
    } else {
        i128::from(bits)
    }
}

fn decode_scalar(
    scalar: Scalar,
    reader: &mut ByteReader<'_>,
    budget: &mut DecodeBudget,
) -> Result<Value, Fail> {
    let (at, bits) = match scalar.kind {
        ScalarKind::Opaque => return take_opaque(scalar, reader, budget).map(Value::Bytes),
        _ => take_bits(scalar, reader)?,
    };
    match scalar.kind {
        ScalarKind::Signed | ScalarKind::Unsigned => Ok(Value::Integer(integer_of(scalar, bits))),
        ScalarKind::Octet => Ok(Value::Octet(bits as u8)),
        ScalarKind::Float if scalar.size == 4 => Ok(Value::Float(f64::from(f32::from_bits(bits as u32)))),
        ScalarKind::Float => Ok(Value::Float(f64::from_bits(bits))),
        ScalarKind::AsciiChar => match u8::try_from(bits).ok().filter(u8::is_ascii) {
            Some(octet) => Ok(Value::Char(char::from(octet))),
            None => Err(invalid(at, format!("octet {bits:#04x} is not an ASCII character"))),
        },
        ScalarKind::UnicodeChar => match u32::try_from(bits).ok().and_then(char::from_u32) {
            Some(character) => Ok(Value::Char(character)),
            None => Err(invalid(at, format!("the code unit {bits:#06x} is a surrogate, not a character"))),
        },
        // Returned above.
        ScalarKind::Opaque => Ok(Value::Bytes(Vec::new())),
    }
}

/// Reads the number of an enumerator; the second part is the position of its entry in the enumerated
/// data type, the third where the number starts. A number that is no enumerator is not an error: it has
/// no entry.
fn decode_enumerator_number(
    info: &EnumInfo,
    reader: &mut ByteReader<'_>,
) -> Result<(i128, Option<usize>, usize), Fail> {
    let (at, bits) = take_bits(info.repr, reader)?;
    let number = integer_of(info.repr, bits);
    Ok((number, info.by_value.get(&number).copied(), at))
}

/// The enumerator of a number read by [`decode_enumerator_number`], with a copy of its name.
fn enumerator(
    info: &EnumInfo,
    (number, entry, at): (i128, Option<usize>, usize),
    budget: &mut DecodeBudget,
) -> Result<Enumerator, Fail> {
    let name = match entry.and_then(|entry| info.entries.get(entry)) {
        Some(entry) => Some(budget.copy(&entry.name, at)?),
        None => None,
    };
    Ok(Enumerator { name, value: Some(number) })
}

/// Aligns for an array and returns its element count: the cardinality of a fixed array, the decoded
/// count of a variable one. Either way the count is checked before the caller allocates; `element_min`
/// is the least number of octets one element takes. Elements that take octets must fit in the octets
/// left; elements that may take none are bounded by the elements without octets the decoding may still
/// produce, which the caller counts one by one ([`ByteReader::count_element`]).
fn begin_elements(
    node: &Node,
    length: Length,
    element_min: usize,
    reader: &mut ByteReader<'_>,
) -> Result<usize, Fail> {
    align(reader, node.boundary)?;
    let at = reader.position();
    match length {
        Length::Variable { .. } => {
            reader.read_count_of(element_min).map_err(|error| Fail::decoder(at, error))
        }
        Length::Fixed(count) => {
            let remaining = reader.remaining();
            let needed = count.saturating_mul(element_min);
            if needed > remaining {
                return Err(Fail::decoder(at, DecoderError::Truncated { offset: at, needed, remaining }));
            }
            if element_min == 0 && count > remaining.saturating_add(MAX_EMPTY_ELEMENTS) {
                let detail = format!(
                    "{} has {count} elements without content, more than the {MAX_EMPTY_ELEMENTS} that one \
                     value may hold",
                    quoted(&node.name)
                );
                return Err(invalid(at, detail));
            }
            if element_min == 0 && count > remaining.saturating_add(reader.empty_elements_left()) {
                let too_many = DecoderError::TooManyEmptyElements { limit: MAX_EMPTY_ELEMENTS };
                return Err(Fail::decoder(at, too_many));
            }
            Ok(count)
        }
    }
}

/// Decodes the element or field of node `index` and counts it among the elements without octets of the
/// decoding when it took none.
fn decode_counted(
    table: &TypeTable,
    index: usize,
    reader: &mut ByteReader<'_>,
    budget: &mut DecodeBudget,
) -> Result<Value, Fail> {
    let start = reader.position();
    let value = table.decode(index, reader, budget)?;
    reader.count_element(start).map_err(|error| Fail::decoder(start, error))?;
    Ok(value)
}

fn decode_text(
    node: &Node,
    unit: TextUnit,
    length: Length,
    reader: &mut ByteReader<'_>,
    budget: &mut DecodeBudget,
) -> Result<Value, Fail> {
    match unit {
        TextUnit::Ascii => {
            let count = begin_elements(node, length, 1, reader)?;
            let at = reader.position();
            let octets = take(reader, count)?;
            if let Some(position) = octets.iter().position(|octet| !octet.is_ascii()) {
                let detail = format!("octet {:#04x} is not an ASCII character", octets[position]);
                return Err(invalid(at + position, detail));
            }
            budget.take(octets.len(), at)?;
            // Allocated at its length: what is counted.
            let mut text = String::with_capacity(octets.len());
            text.extend(octets.iter().map(|&octet| char::from(octet)));
            Ok(Value::String(text))
        }
        TextUnit::Utf16 { little } => {
            let count = begin_elements(node, length, 2, reader)?;
            let at = reader.position();
            let octets = take(reader, count.saturating_mul(2))?;
            let units = || {
                octets.as_chunks::<2>().0.iter().map(move |pair| {
                    if little { u16::from_le_bytes(*pair) } else { u16::from_be_bytes(*pair) }
                })
            };
            // The length of the text first, so that it is counted and allocated once, as it is.
            let mut len = 0usize;
            for character in char::decode_utf16(units()) {
                let character = character.map_err(|error| {
                    invalid(at, format!("unpaired surrogate {:#06x}", error.unpaired_surrogate()))
                })?;
                len += character.len_utf8();
            }
            budget.take(len, at)?;
            let mut text = String::with_capacity(len);
            text.extend(
                char::decode_utf16(units()).map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER)),
            );
            Ok(Value::String(text))
        }
    }
}

impl TypeTable {
    /// Decodes one value of the data type of node `index`. Its parts other than the value itself (which
    /// the caller holds) are counted in `budget` before they are allocated.
    pub(crate) fn decode(
        &self,
        index: usize,
        reader: &mut ByteReader<'_>,
        budget: &mut DecodeBudget,
    ) -> Result<Value, Fail> {
        let node = &self.nodes[index];
        match &node.kind {
            Kind::Scalar(scalar) => decode_scalar(*scalar, reader, budget),
            Kind::Enumerated(info) => {
                let read = decode_enumerator_number(info, reader)?;
                Ok(match (info.boolean, read.0) {
                    (Some((no, _)), number) if number == no => Value::Bool(false),
                    (Some((_, yes)), number) if number == yes => Value::Bool(true),
                    _ => {
                        budget.take(size_of::<Enumerator>(), read.2)?;
                        Value::Enum(Box::new(enumerator(info, read, budget)?))
                    }
                })
            }
            Kind::Text { unit, length } => decode_text(node, *unit, *length, reader, budget),
            Kind::Octets { handle, length } => {
                let count = begin_elements(node, *length, 1, reader)?;
                let at = reader.position();
                let octets = budget.copy_octets(take(reader, count)?, at)?;
                Ok(if *handle { Value::Handle(octets) } else { Value::Bytes(octets) })
            }
            Kind::Array { element, length } => {
                let count = begin_elements(node, *length, self.nodes[*element].min_size, reader)?;
                // Every element is a value of the array: counted, then reserved at once, as many as the
                // count says (an element that takes octets, or one without, is checked by then).
                budget.take_many(count, size_of::<Value>(), reader.position())?;
                let mut items = Vec::with_capacity(count);
                for position in 0..count {
                    let item = decode_counted(self, *element, reader, budget)
                        .map_err(|fail| fail.inside(format!("[{position}]")))?;
                    items.push(item);
                }
                Ok(Value::Array(items))
            }
            Kind::Record { fields } => {
                align(reader, node.boundary)?;
                budget.take_many(fields.len(), size_of::<(String, Value)>(), reader.position())?;
                let mut values = Vec::with_capacity(fields.len());
                for (name, field_node) in fields {
                    let at = reader.position();
                    let value = decode_counted(self, *field_node, reader, budget)
                        .map_err(|fail| fail.inside(format!(".{}", quoted(name))))?;
                    values.push((budget.copy(name, at)?, value));
                }
                Ok(Value::Record(values))
            }
            Kind::Variant(info) => {
                budget.take(size_of::<VariantValue>(), reader.position())?;
                self.decode_variant(node, info, reader, budget)
            }
            Kind::Raw { .. } => {
                let at = reader.position();
                let rest = reader.remaining();
                Ok(Value::Raw(budget.copy_octets(take(reader, rest)?, at)?))
            }
        }
    }

    fn decode_variant(
        &self,
        node: &Node,
        info: &VariantInfo,
        reader: &mut ByteReader<'_>,
        budget: &mut DecodeBudget,
    ) -> Result<Value, Fail> {
        let Kind::Enumerated(enumeration) = &self.nodes[info.discriminant].kind else {
            let detail = format!("the discriminant of {} is not an enumerated data type", quoted(&node.name));
            return Err(invalid(reader.position(), detail));
        };
        if info.extendable {
            let at = reader.position();
            extendable::begin_decode(reader).map_err(|error| Fail::decoder(at, error))?;
        } else {
            align(reader, node.boundary)?;
        }
        let read = decode_enumerator_number(enumeration, reader)
            .map_err(|fail| fail.inside(format!(".{}", quoted(&info.discriminant_name))))?;
        let (entry, at) = (read.1, read.2);
        let discriminant = enumerator(enumeration, read, budget)
            .map_err(|fail| fail.inside(format!(".{}", quoted(&info.discriminant_name))))?;

        let alternative = entry
            .and_then(|entry| info.by_entry.get(entry).copied().flatten())
            .or(info.other)
            .and_then(|position| info.alternatives.get(position));

        if info.extendable {
            let length_at = reader.position();
            let mut window =
                extendable::read_alternative(reader).map_err(|error| Fail::decoder(length_at, error))?;
            let (name, value) = match alternative {
                Some(alternative) => {
                    let value = match alternative.node {
                        Some(alternative_node) => {
                            let value = self
                                .decode(alternative_node, window.reader(), budget)
                                .map_err(|fail| fail.inside(alternative.segment()))?;
                            reader.rejoin(window.reader());
                            let end = window.reader().position();
                            window
                                .finish()
                                .map_err(|error| Fail::decoder(end, error).inside(alternative.segment()))?;
                            Some(value)
                        }
                        // No data here, but octets arrive: another FOM module gives this enumerator an
                        // alternative (annex C merges them). They are kept as they are, as by the typed
                        // layer and the dynamic container.
                        None => {
                            budget.take(window.len(), length_at)?;
                            let octets = window.into_bytes();
                            (!octets.is_empty()).then_some(Value::Raw(octets))
                        }
                    };
                    (budget.copy_optional(alternative.name.as_deref(), at)?, value)
                }
                // An alternative this FDD does not define: its octets are kept as they are.
                None => {
                    budget.take(window.len(), length_at)?;
                    let octets = window.into_bytes();
                    (None, (!octets.is_empty()).then_some(Value::Raw(octets)))
                }
            };
            return Ok(Value::Variant(Box::new(VariantValue { discriminant, alternative: name, value })));
        }

        // When no alternative applies to the value of the discriminant, the record is the discriminant
        // alone (4.14.10.2). That is the case of an enumerator that no row names and, without HLAother,
        // of a number that no enumerator has here: annex C lets other FOM modules add enumerators, and
        // all modules give an HLAvariantRecord the same alternatives (4.14.8), so such an enumerator
        // has none of its own.
        let Some(alternative) = alternative else {
            return Ok(Value::Variant(Box::new(VariantValue {
                discriminant,
                alternative: None,
                value: None,
            })));
        };
        let value = match alternative.node {
            Some(alternative_node) => {
                align(reader, info.alternative_boundary)?;
                Some(
                    self.decode(alternative_node, reader, budget)
                        .map_err(|fail| fail.inside(alternative.segment()))?,
                )
            }
            None => None,
        };
        Ok(Value::Variant(Box::new(VariantValue {
            discriminant,
            alternative: budget.copy_optional(alternative.name.as_deref(), at)?,
            value,
        })))
    }
}
