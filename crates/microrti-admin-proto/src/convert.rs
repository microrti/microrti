//! Between the values of the FOM codec of `microrti-encoding` and [`HlaValue`](crate::v1::HlaValue).
//!
//! Every value of the codec has a message, so the server loses nothing when it writes one. A value does
//! not keep the width of its integers: [`hla_value`] takes it from the data type the value was decoded
//! from. Reading a message back refuses what no decoding gives: an empty `oneof`, odd or non-hexadecimal
//! digits, an octet above 255, a character that is not exactly one.

use std::fmt;

use microrti_encoding::fom::{Enumerator, ResolvedType, Shape, Value, VariantValue};

use crate::v1::{self, enumerator, hla_value::Kind};

/// `value`, decoded from the data type `data_type`, as a message.
///
/// The data type gives each integer its member: an integer of 32 bits or less is `int32` or `uint32`,
/// one of 33 to 64 bits `int64` or `uint64`, and the number of an enumerator follows the integer that
/// represents its data type. Without a data type, or where the value does not have the shape of its
/// data type (a value built by hand), an integer is taken as 64 bits wide: `int64`, or `uint64` above
/// `i64::MAX`.
pub fn hla_value(value: &Value, data_type: Option<ResolvedType<'_>>) -> v1::HlaValue {
    let shape = data_type.map(|data_type| data_type.shape());
    let kind = match value {
        Value::Bool(flag) => Kind::Boolean(*flag),
        Value::Integer(number) => {
            let width = match shape {
                Some(Shape::Integer { bits, signed }) => Some((bits, signed)),
                _ => None,
            };
            // A number beyond `i64::MIN..=u64::MAX` fits no data type: only a value built by hand has one.
            integer(*number, width).map_or_else(|| Kind::Text(number.to_string()), Sized::kind)
        }
        Value::Float(number) => Kind::Float(*number),
        Value::Octet(octet) => Kind::Octet(u32::from(*octet)),
        Value::Char(character) => Kind::Character(character.to_string()),
        Value::String(text) => Kind::Text(text.clone()),
        Value::Bytes(octets) => Kind::Bytes(hex(octets)),
        Value::Enum(enumerator) => Kind::Enumerator(enumerator_message(enumerator, shape.as_ref())),
        Value::Array(items) => {
            let element = match shape {
                Some(Shape::Array(element)) => Some(element),
                _ => None,
            };
            Kind::Array(v1::HlaArray { items: items.iter().map(|item| hla_value(item, element)).collect() })
        }
        Value::Record(fields) => {
            let types = match shape {
                Some(Shape::Record(types)) if types.len() == fields.len() => types,
                _ => Vec::new(),
            };
            Kind::Record(v1::HlaRecord {
                fields: fields
                    .iter()
                    .enumerate()
                    .map(|(position, (name, value))| v1::HlaField {
                        name: name.clone(),
                        value: Some(hla_value(value, types.get(position).copied())),
                    })
                    .collect(),
            })
        }
        Value::Variant(variant) => {
            let discriminant = match shape {
                Some(Shape::Variant { discriminant }) => Some(discriminant.shape()),
                _ => None,
            };
            let alternative = data_type.and_then(|data_type| data_type.alternative(&variant.discriminant));
            Kind::Variant(Box::new(v1::HlaVariant {
                discriminant: Some(enumerator_message(&variant.discriminant, discriminant.as_ref())),
                alternative: variant.alternative.clone(),
                value: variant.value.as_ref().map(|value| Box::new(hla_value(value, alternative))),
            }))
        }
        Value::Handle(octets) => Kind::Handle(hex(octets)),
        Value::Raw(octets) => Kind::Raw(hex(octets)),
    };
    v1::HlaValue { kind: Some(kind) }
}

/// The value as a message, every integer taken as 64 bits wide: see [`hla_value`], which the server
/// uses with the data type of the value.
impl From<&Value> for v1::HlaValue {
    fn from(value: &Value) -> Self {
        hla_value(value, None)
    }
}

/// An enumerator, its number in the member of the representation of its data type.
fn enumerator_message(enumerator: &Enumerator, shape: Option<&Shape<'_>>) -> v1::Enumerator {
    let width = match shape {
        Some(Shape::Enumerated { bits, signed }) => Some((*bits, *signed)),
        _ => None,
    };
    let number = enumerator.value.and_then(|number| integer(number, width)).map(Sized::number);
    v1::Enumerator { name: enumerator.name.clone(), number }
}

impl From<&Enumerator> for v1::Enumerator {
    fn from(enumerator: &Enumerator) -> Self {
        enumerator_message(enumerator, None)
    }
}

/// An integer in the member of its width.
#[derive(Clone, Copy)]
enum Sized {
    Int32(i32),
    Uint32(u32),
    Int64(i64),
    Uint64(u64),
}

/// `number` in the member of `width` (bits, signed), or as 64 bits wide when there is no width or when the
/// number does not fit it (decoding never gives such a number); `None` beyond `i64::MIN..=u64::MAX`.
fn integer(number: i128, width: Option<(u32, bool)>) -> Option<Sized> {
    width
        .and_then(|(bits, signed)| sized(number, bits, signed))
        .or_else(|| sized(number, 64, i64::try_from(number).is_ok()))
}

/// `number` as an integer of `bits` bits; `None` when it does not fit.
fn sized(number: i128, bits: u32, signed: bool) -> Option<Sized> {
    match (bits <= 32, signed) {
        (true, true) => i32::try_from(number).ok().map(Sized::Int32),
        (true, false) => u32::try_from(number).ok().map(Sized::Uint32),
        (false, true) => i64::try_from(number).ok().map(Sized::Int64),
        (false, false) => u64::try_from(number).ok().map(Sized::Uint64),
    }
}

impl Sized {
    fn kind(self) -> Kind {
        match self {
            Sized::Int32(number) => Kind::Int32(number),
            Sized::Uint32(number) => Kind::Uint32(number),
            Sized::Int64(number) => Kind::Int64(number),
            Sized::Uint64(number) => Kind::Uint64(number),
        }
    }

    fn number(self) -> enumerator::Number {
        match self {
            Sized::Int32(number) => enumerator::Number::Int32(number),
            Sized::Uint32(number) => enumerator::Number::Uint32(number),
            Sized::Int64(number) => enumerator::Number::Int64(number),
            Sized::Uint64(number) => enumerator::Number::Uint64(number),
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
            Kind::Int32(number) => Value::Integer(i128::from(*number)),
            Kind::Uint32(number) => Value::Integer(i128::from(*number)),
            Kind::Int64(number) => Value::Integer(i128::from(*number)),
            Kind::Uint64(number) => Value::Integer(i128::from(*number)),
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
            enumerator::Number::Int32(number) => i128::from(number),
            enumerator::Number::Uint32(number) => i128::from(number),
            enumerator::Number::Int64(number) => i128::from(number),
            enumerator::Number::Uint64(number) => i128::from(number),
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
    fn without_a_data_type_integers_are_of_64_bits() {
        let json = |value: Value| serde_json::to_string(&v1::HlaValue::from(&value)).unwrap();
        assert_eq!(json(Value::from(7)), r#"{"int64":"7"}"#);
        assert_eq!(json(Value::from(9_007_199_254_740_993_i64)), r#"{"int64":"9007199254740993"}"#);
        assert_eq!(json(Value::from(u64::MAX)), r#"{"uint64":"18446744073709551615"}"#);
        assert_eq!(json(Value::integer(1i128 << 70)), r#"{"text":"1180591620717411303424"}"#);
        assert_eq!(json(Value::from(0.5)), r#"{"float":0.5}"#);
        assert_eq!(json(Value::Octet(7)), r#"{"octet":7}"#);
        assert_eq!(
            json(Value::enumerator_with("Cola", 101)),
            r#"{"enumerator":{"name":"Cola","int64":"101"}}"#
        );
        assert_eq!(
            json(Value::record([("Ok", true)])),
            r#"{"record":{"fields":[{"name":"Ok","value":{"boolean":true}}]}}"#
        );
    }

    /// Data types with integers of every width, in every place an integer can be.
    fn codec() -> microrti_encoding::fom::FomCodec {
        let document = r#"<?xml version="1.0" encoding="UTF-8"?>
            <objectModel xmlns="http://standards.ieee.org/IEEE1516-2025"><dataTypes>
            <enumeratedDataTypes>
              <enumeratedData><name>Color</name><representation>HLAinteger32BE</representation>
                <enumerator><name>Red</name><value>1</value></enumerator>
                <enumerator><name>Blue</name><value>2</value></enumerator></enumeratedData>
              <enumeratedData><name>Far</name><representation>HLAunsignedInteger64BE</representation>
                <enumerator><name>Away</name><value>1</value></enumerator></enumeratedData>
            </enumeratedDataTypes>
            <arrayDataTypes>
              <arrayData><name>Counts</name><dataType>HLAunsignedInteger16BE</dataType>
                <cardinality>Dynamic</cardinality><encoding>HLAvariableArray</encoding></arrayData>
            </arrayDataTypes>
            <fixedRecordDataTypes>
              <fixedRecordData><name>Sample</name><encoding>HLAfixedRecord</encoding>
                <field><name>Small</name><dataType>HLAinteger16BE</dataType></field>
                <field><name>Unsigned</name><dataType>HLAunsignedInteger32BE</dataType></field>
                <field><name>Big</name><dataType>HLAinteger64BE</dataType></field>
                <field><name>Huge</name><dataType>HLAunsignedInteger64BE</dataType></field>
                <field><name>Flag</name><dataType>HLAboolean</dataType></field>
                <field><name>Hue</name><dataType>Color</dataType></field>
                <field><name>Way</name><dataType>Far</dataType></field>
                <field><name>Counts</name><dataType>Counts</dataType></field>
                <field><name>Choice</name><dataType>Choice</dataType></field></fixedRecordData>
            </fixedRecordDataTypes>
            <variantRecordDataTypes>
              <variantRecordData><name>Choice</name><discriminant>Kind</discriminant><dataType>Color</dataType>
                <alternative><enumerator>Red</enumerator><name>Short</name><dataType>HLAinteger16BE</dataType></alternative>
                <alternative><enumerator>Blue</enumerator><name>Long</name><dataType>HLAinteger64BE</dataType></alternative>
                <encoding>HLAvariantRecord</encoding></variantRecordData>
            </variantRecordDataTypes>
            </dataTypes></objectModel>"#;
        let module = microrti_fom::parse_module("widths.xml", document.as_bytes()).unwrap();
        let fdd = microrti_fom::Fdd::create(None, &[module]).unwrap().0;
        microrti_encoding::fom::FomCodec::new(&fdd).unwrap()
    }

    #[test]
    fn integers_take_the_width_of_their_data_type() {
        let codec = codec();
        let sample = Value::record([
            ("Small", Value::from(-7)),
            ("Unsigned", Value::from(u32::MAX)),
            ("Big", Value::from(7)),
            ("Huge", Value::from(u64::MAX)),
            ("Flag", Value::Bool(true)),
            ("Hue", Value::enumerator("Blue")),
            ("Way", Value::enumerator("Away")),
            ("Counts", Value::array([1, 65535])),
            ("Choice", Value::variant_named("Blue", "Long", -5)),
        ]);
        let octets = codec.encode("Sample", &sample).unwrap();
        let decoded = codec.decode("Sample", &octets).unwrap();
        let message = hla_value(&decoded, codec.resolved("Sample"));
        let field = |name: &str, value: &str| format!(r#"{{"name":"{name}","value":{value}}}"#);
        let expected = [
            field("Small", r#"{"int32":-7}"#),
            field("Unsigned", r#"{"uint32":4294967295}"#),
            // The data type decides, never the number: 7 in an HLAinteger64BE is an int64.
            field("Big", r#"{"int64":"7"}"#),
            field("Huge", r#"{"uint64":"18446744073709551615"}"#),
            field("Flag", r#"{"boolean":true}"#),
            field("Hue", r#"{"enumerator":{"name":"Blue","int32":2}}"#),
            field("Way", r#"{"enumerator":{"name":"Away","uint64":"1"}}"#),
            field("Counts", r#"{"array":{"items":[{"uint32":1},{"uint32":65535}]}}"#),
            field(
                "Choice",
                r#"{"variant":{"discriminant":{"name":"Blue","int32":2},"alternative":"Long","value":{"int64":"-5"}}}"#,
            ),
        ];
        let json = serde_json::to_string(&message).unwrap();
        assert_eq!(json, format!(r#"{{"record":{{"fields":[{}]}}}}"#, expected.join(",")));

        let read: v1::HlaValue = serde_json::from_str(&json).unwrap();
        assert_eq!(Value::try_from(&read).unwrap(), decoded);

        // The other alternative, and a value that does not have the shape of its data type: an integer
        // where the record is, taken as 64 bits wide.
        let short = codec
            .decode("Choice", &codec.encode("Choice", &Value::variant_named("Red", "Short", 3)).unwrap());
        let json = serde_json::to_string(&hla_value(&short.unwrap(), codec.resolved("Choice"))).unwrap();
        assert_eq!(
            json,
            r#"{"variant":{"discriminant":{"name":"Red","int32":1},"alternative":"Short","value":{"int32":3}}}"#
        );
        let json = serde_json::to_string(&hla_value(&Value::from(3), codec.resolved("Sample"))).unwrap();
        assert_eq!(json, r#"{"int64":"3"}"#);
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
            serde_json::from_str::<v1::HlaValue>(r#"{"int64":"5","text":"a"}"#).is_err(),
            "one kind only"
        );
        assert!(
            serde_json::from_str::<v1::HlaValue>(r#"{"surprise":1}"#).is_err(),
            "unknown fields are refused"
        );
    }
}
