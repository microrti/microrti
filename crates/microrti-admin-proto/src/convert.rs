//! Between the values of the FOM codec of `microrti-encoding` and [`HlaValue`](crate::v1::HlaValue).
//!
//! Every value of the codec has a message, so the server loses nothing when it writes one. Reading a
//! message back refuses what no decoding gives: an empty `oneof`, odd or non-hexadecimal digits, an
//! octet above 255, a character that is not exactly one.

use std::fmt;

use microrti_encoding::fom::{Enumerator, Value, VariantValue};

use crate::v1::{self, enumerator, hla_value::Kind};

impl From<&Value> for v1::HlaValue {
    fn from(value: &Value) -> Self {
        let kind = match value {
            Value::Bool(flag) => Kind::Boolean(*flag),
            Value::Integer(number) => integer(*number),
            Value::Float(number) => Kind::Float(*number),
            Value::Octet(octet) => Kind::Octet(u32::from(*octet)),
            Value::Char(character) => Kind::Character(character.to_string()),
            Value::String(text) => Kind::Text(text.clone()),
            Value::Bytes(octets) => Kind::Bytes(hex(octets)),
            Value::Enum(enumerator) => Kind::Enumerator(enumerator.as_ref().into()),
            Value::Array(items) => {
                Kind::Array(v1::HlaArray { items: items.iter().map(Into::into).collect() })
            }
            Value::Record(fields) => Kind::Record(v1::HlaRecord {
                fields: fields
                    .iter()
                    .map(|(name, value)| v1::HlaField { name: name.clone(), value: Some(value.into()) })
                    .collect(),
            }),
            Value::Variant(variant) => Kind::Variant(Box::new(variant.as_ref().into())),
            Value::Handle(octets) => Kind::Handle(hex(octets)),
            Value::Raw(octets) => Kind::Raw(hex(octets)),
        };
        v1::HlaValue { kind: Some(kind) }
    }
}

/// An integer of the codec: decoding gives numbers from `i64::MIN` to `u64::MAX`; a value built by hand
/// outside that range fits no data type and is written as its decimal text.
fn integer(number: i128) -> Kind {
    if let Ok(signed) = i64::try_from(number) {
        Kind::Integer(signed)
    } else if let Ok(unsigned) = u64::try_from(number) {
        Kind::UnsignedInteger(unsigned)
    } else {
        Kind::Text(number.to_string())
    }
}

impl From<&Enumerator> for v1::Enumerator {
    fn from(enumerator: &Enumerator) -> Self {
        let number = enumerator.value.and_then(|number| {
            i64::try_from(number)
                .map(enumerator::Number::Value)
                .or_else(|_| u64::try_from(number).map(enumerator::Number::UnsignedValue))
                .ok()
        });
        v1::Enumerator { name: enumerator.name.clone(), number }
    }
}

impl From<&VariantValue> for v1::HlaVariant {
    fn from(variant: &VariantValue) -> Self {
        v1::HlaVariant {
            discriminant: Some((&variant.discriminant).into()),
            alternative: variant.alternative.clone(),
            value: variant.value.as_ref().map(|value| Box::new(value.into())),
        }
    }
}

/// Why a message is no value of the codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValueError(String);

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ValueError {}

impl TryFrom<&v1::HlaValue> for Value {
    type Error = ValueError;

    fn try_from(message: &v1::HlaValue) -> Result<Self, ValueError> {
        let Some(kind) = &message.kind else {
            return Err(ValueError("a value with no kind".into()));
        };
        Ok(match kind {
            Kind::Boolean(flag) => Value::Bool(*flag),
            Kind::Integer(number) => Value::Integer(i128::from(*number)),
            Kind::UnsignedInteger(number) => Value::Integer(i128::from(*number)),
            Kind::Float(number) => Value::Float(*number),
            Kind::Octet(octet) => Value::Octet(
                u8::try_from(*octet).map_err(|_| ValueError(format!("the octet {octet} is above 255")))?,
            ),
            Kind::Character(text) => {
                let mut characters = text.chars();
                match (characters.next(), characters.next()) {
                    (Some(character), None) => Value::Char(character),
                    _ => return Err(ValueError(format!("{text:?} is not one character"))),
                }
            }
            Kind::Text(text) => Value::String(text.clone()),
            Kind::Bytes(digits) => Value::Bytes(octets(digits)?),
            Kind::Enumerator(enumerator) => Value::Enum(Box::new(enumerator.into())),
            Kind::Array(array) => {
                Value::Array(array.items.iter().map(Value::try_from).collect::<Result<_, _>>()?)
            }
            Kind::Record(record) => Value::Record(
                record
                    .fields
                    .iter()
                    .map(|field| match &field.value {
                        Some(value) => Ok((field.name.clone(), Value::try_from(value)?)),
                        None => Err(ValueError(format!("the field {} has no value", field.name))),
                    })
                    .collect::<Result<_, _>>()?,
            ),
            Kind::Variant(variant) => Value::Variant(Box::new(VariantValue {
                discriminant: variant
                    .discriminant
                    .as_ref()
                    .map(Into::into)
                    .unwrap_or(Enumerator { name: None, value: None }),
                alternative: variant.alternative.clone(),
                value: variant.value.as_deref().map(Value::try_from).transpose()?,
            })),
            Kind::Handle(digits) => Value::Handle(octets(digits)?),
            Kind::Raw(digits) => Value::Raw(octets(digits)?),
        })
    }
}

impl From<&v1::Enumerator> for Enumerator {
    fn from(message: &v1::Enumerator) -> Self {
        let value = message.number.map(|number| match number {
            enumerator::Number::Value(signed) => i128::from(signed),
            enumerator::Number::UnsignedValue(unsigned) => i128::from(unsigned),
        });
        Enumerator { name: message.name.clone(), value }
    }
}

/// Lowercase hexadecimal.
pub fn hex(octets: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(octets.len() * 2);
    for octet in octets {
        text.push(char::from(DIGITS[usize::from(octet >> 4)]));
        text.push(char::from(DIGITS[usize::from(octet & 0x0f)]));
    }
    text
}

/// The octets of hexadecimal digits, either case.
pub fn octets(digits: &str) -> Result<Vec<u8>, ValueError> {
    let invalid = || ValueError(format!("{digits:?} is not an even number of hexadecimal digits"));
    let (pairs, rest) = digits.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return Err(invalid());
    }
    let digit = |character: u8| char::from(character).to_digit(16).and_then(|value| u8::try_from(value).ok());
    pairs
        .iter()
        .map(|[high, low]| {
            digit(*high).zip(digit(*low)).map(|(high, low)| (high << 4) | low).ok_or_else(invalid)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(value: Value) {
        let message = v1::HlaValue::from(&value);
        let json = serde_json::to_string(&message).unwrap();
        let read: v1::HlaValue = serde_json::from_str(&json).unwrap();
        assert_eq!(read, message, "{json}");
        let back = Value::try_from(&read).unwrap();
        match (&value, &back) {
            (Value::Float(left), Value::Float(right)) if left.is_nan() => assert!(right.is_nan(), "{json}"),
            _ => assert_eq!(back, value, "{json}"),
        }
    }

    #[test]
    fn every_value_of_the_codec_survives_protojson() {
        for value in [
            Value::Bool(true),
            Value::from(-5),
            Value::from(i64::MIN),
            Value::from(u64::MAX),
            Value::from(9_007_199_254_740_993_i64),
            Value::from(1.5),
            Value::from(-0.1),
            Value::Octet(255),
            Value::Char('é'),
            Value::from("Jo \"e\""),
            Value::bytes([0x0au8, 0xff]),
            Value::enumerator_with("Cola", 101),
            Value::enumerator("Cola"),
            Value::enumerator_value(u64::MAX),
            Value::array([1, 2, 3]),
            Value::record([("Flavor", Value::enumerator_with("Cola", 101)), ("$odd", Value::from(1))]),
            Value::variant_named(Enumerator::new("Wide", 0), "Wide", 9_007_199_254_740_993_i64),
            Value::variant("Nothing", None),
            Value::handle([0u8, 0, 0, 1]),
            Value::raw([0xdeu8, 0xad]),
        ] {
            round_trip(value);
        }
    }

    /// ProtoJSON writes a `double` that is not finite as "NaN", "Infinity" or "-Infinity", and reads it
    /// back. pbjson 0.9 writes `null` instead (influxdata/pbjson#106; a fix is proposed in #165): this test
    /// waits for a release of pbjson that has the fix.
    #[test]
    #[ignore = "pbjson 0.9 writes a double that is not finite as null: influxdata/pbjson#106, fix in #165"]
    fn floats_that_are_not_finite_survive_protojson() {
        let json = |value: Value| serde_json::to_string(&v1::HlaValue::from(&value)).unwrap();
        assert_eq!(json(Value::Float(f64::NAN)), r#"{"float":"NaN"}"#);
        assert_eq!(json(Value::Float(f64::INFINITY)), r#"{"float":"Infinity"}"#);
        assert_eq!(json(Value::Float(f64::NEG_INFINITY)), r#"{"float":"-Infinity"}"#);
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            round_trip(Value::Float(value));
        }
    }

    /// The known issue as it stands: when an upgrade of pbjson makes this test fail, remove it and take
    /// the `ignore` off `floats_that_are_not_finite_survive_protojson`.
    #[test]
    fn floats_that_are_not_finite_come_out_null_until_pbjson_is_fixed() {
        let json = |value: Value| serde_json::to_string(&v1::HlaValue::from(&value)).unwrap();
        assert_eq!(json(Value::Float(f64::NAN)), r#"{"float":null}"#);
        assert_eq!(json(Value::Float(f64::INFINITY)), r#"{"float":null}"#);
    }

    #[test]
    fn integers_of_64_bits_are_strings() {
        let json = |value: Value| serde_json::to_string(&v1::HlaValue::from(&value)).unwrap();
        assert_eq!(json(Value::from(9_007_199_254_740_993_i64)), r#"{"integer":"9007199254740993"}"#);
        assert_eq!(json(Value::from(u64::MAX)), r#"{"unsigned_integer":"18446744073709551615"}"#);
        assert_eq!(json(Value::from(0.5)), r#"{"float":0.5}"#);
        assert_eq!(json(Value::Octet(7)), r#"{"octet":7}"#);
        assert_eq!(
            json(Value::enumerator_with("Cola", 101)),
            r#"{"enumerator":{"name":"Cola","value":"101"}}"#
        );
        assert_eq!(
            json(Value::record([("Ok", true)])),
            r#"{"record":{"fields":[{"name":"Ok","value":{"boolean":true}}]}}"#
        );
    }

    #[test]
    fn messages_that_no_decoding_gives_are_refused() {
        for json in [
            r#"{}"#,
            r#"{"octet":256}"#,
            r#"{"character":"ab"}"#,
            r#"{"character":""}"#,
            r#"{"bytes":"0"}"#,
            r#"{"bytes":"zz"}"#,
            r#"{"record":{"fields":[{"name":"A"}]}}"#,
        ] {
            let message: v1::HlaValue = serde_json::from_str(json).unwrap();
            assert!(Value::try_from(&message).is_err(), "{json}");
        }
        assert!(
            serde_json::from_str::<v1::HlaValue>(r#"{"integer":"5","text":"a"}"#).is_err(),
            "one kind only"
        );
        assert!(
            serde_json::from_str::<v1::HlaValue>(r#"{"surprise":1}"#).is_err(),
            "unknown fields are refused"
        );
    }
}
