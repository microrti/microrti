//! The encoding rules of IEEE 1516.2-2025 4.14, one test per rule, in the three layers of the crate: the
//! typed layer, the dynamic containers and the FOM-driven codec (feature `fom`).
//!
//! Every expected octet string is written out from the rule it checks (two's complement, byte order,
//! padding equations of 4.14.10), never taken from the output of the code under test.

mod common;

use common::{check, check_dynamic};
use microrti_encoding::*;

// ---------------------------------------------------------------------------------------------------
// FOM helpers
// ---------------------------------------------------------------------------------------------------

#[cfg(feature = "fom")]
mod fom_support {
    use microrti_encoding::fom::{FomCodec, Value};
    use microrti_fom::{Fdd, parse_module};

    /// The standard MIM with a module made of the given sections.
    pub fn fdd_with(body: &str) -> Fdd {
        let document = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">{body}</objectModel>"
        );
        let module = parse_module("omt.xml", document.as_bytes())
            .unwrap_or_else(|error| panic!("the test module does not parse: {error}"));
        Fdd::create(None, &[module])
            .unwrap_or_else(|error| panic!("the test module does not merge: {error}"))
            .0
    }

    /// Builder of a `dataTypes` section.
    #[derive(Default)]
    pub struct Tables {
        basic: Vec<String>,
        simple: Vec<String>,
        references: Vec<String>,
        enumerated: Vec<String>,
        arrays: Vec<String>,
        records: Vec<String>,
        variants: Vec<String>,
    }

    impl Tables {
        pub fn basic(mut self, name: &str, size: u32, interpretation: &str, endian: &str) -> Self {
            self.basic.push(format!(
                "<basicData><name>{name}</name><size>{size}</size>\
                 <interpretation>{interpretation}</interpretation><endian>{endian}</endian></basicData>"
            ));
            self
        }

        pub fn simple(mut self, name: &str, representation: &str) -> Self {
            self.simple.push(format!(
                "<simpleData><name>{name}</name><representation>{representation}</representation></simpleData>"
            ));
            self
        }

        pub fn reference(mut self, name: &str, representation: &str, class: &str, attribute: &str) -> Self {
            self.references.push(format!(
                "<referenceDataType><name>{name}</name><representation>{representation}</representation>\
                 <referenceClass>{class}</referenceClass><referencedAttribute>{attribute}\
                 </referencedAttribute></referenceDataType>"
            ));
            self
        }

        /// Enumerators with one or more values each.
        pub fn enumerated(
            mut self,
            name: &str,
            representation: &str,
            enumerators: &[(&str, &[i64])],
        ) -> Self {
            let enumerators: String = enumerators
                .iter()
                .map(|(name, values)| {
                    let values: String =
                        values.iter().map(|value| format!("<value>{value}</value>")).collect();
                    format!("<enumerator><name>{name}</name>{values}</enumerator>")
                })
                .collect();
            self.enumerated.push(format!(
                "<enumeratedData><name>{name}</name><representation>{representation}</representation>\
                 {enumerators}</enumeratedData>"
            ));
            self
        }

        pub fn array(mut self, name: &str, element: &str, cardinality: &str, encoding: &str) -> Self {
            self.arrays.push(format!(
                "<arrayData><name>{name}</name><dataType>{element}</dataType>\
                 <cardinality>{cardinality}</cardinality><encoding>{encoding}</encoding></arrayData>"
            ));
            self
        }

        pub fn record(mut self, name: &str, fields: &[(&str, &str)]) -> Self {
            let fields: String = fields
                .iter()
                .map(|(name, data_type)| {
                    format!("<field><name>{name}</name><dataType>{data_type}</dataType></field>")
                })
                .collect();
            self.records.push(format!(
                "<fixedRecordData><name>{name}</name><encoding>HLAfixedRecord</encoding>{fields}</fixedRecordData>"
            ));
            self
        }

        /// Alternatives are (enumerator set, name, data type); an empty name stands for "no data".
        pub fn variant(
            mut self,
            name: &str,
            encoding: &str,
            discriminant_type: &str,
            alternatives: &[(&str, &str, &str)],
        ) -> Self {
            let alternatives: String = alternatives
                .iter()
                .map(|(enumerator, name, data_type)| {
                    let data = if name.is_empty() {
                        String::new()
                    } else {
                        format!("<name>{name}</name><dataType>{data_type}</dataType>")
                    };
                    format!("<alternative><enumerator>{enumerator}</enumerator>{data}</alternative>")
                })
                .collect();
            self.variants.push(format!(
                "<variantRecordData><name>{name}</name><discriminant>D</discriminant>\
                 <dataType>{discriminant_type}</dataType>{alternatives}<encoding>{encoding}</encoding>\
                 </variantRecordData>"
            ));
            self
        }

        pub fn xml(&self) -> String {
            let table = |element: &str, entries: &[String]| {
                if entries.is_empty() {
                    String::new()
                } else {
                    format!("<{element}>{}</{element}>", entries.concat())
                }
            };
            format!(
                "<dataTypes>{}{}{}{}{}{}{}</dataTypes>",
                table("basicDataRepresentations", &self.basic),
                table("simpleDataTypes", &self.simple),
                table("referenceDataTypes", &self.references),
                table("enumeratedDataTypes", &self.enumerated),
                table("arrayDataTypes", &self.arrays),
                table("fixedRecordDataTypes", &self.records),
                table("variantRecordDataTypes", &self.variants),
            )
        }

        pub fn codec(&self) -> FomCodec {
            FomCodec::new(&fdd_with(&self.xml())).expect("the test data types resolve")
        }
    }

    /// Encoding and strict decoding of `value` as `name` give and take exactly `expected`.
    #[track_caller]
    pub fn both_ways(codec: &FomCodec, name: &str, value: &Value, expected: &[u8]) {
        assert_eq!(codec.encode(name, value).as_deref(), Ok(expected), "encoding {value} as {name}");
        assert_eq!(codec.decode(name, expected).as_ref(), Ok(value), "decoding {expected:02x?} as {name}");
    }

    pub fn mim() -> FomCodec {
        FomCodec::new(&Fdd::with_standard_mim()).expect("the MIM resolves")
    }
}

#[cfg(feature = "fom")]
use fom_support::{Tables, both_ways, mim};
#[cfg(feature = "fom")]
use microrti_encoding::fom::{Reason, Value};

// ---------------------------------------------------------------------------------------------------
// 4.14.3, table 29: the predefined basic data representations
// ---------------------------------------------------------------------------------------------------

/// 3.01 to 3.06 and 3.09 to 3.16: integers in two's complement (signed) or plain binary (unsigned), most
/// significant octet first for Big, last for Little; the octet boundary is the size (4.14.10, table 43).
#[test]
fn table_29_integers_in_the_typed_layer() {
    check(HLAinteger16BE(0x0102), &[0x01, 0x02]);
    check(HLAinteger16BE(-2), &[0xff, 0xfe]);
    check(HLAinteger16BE(i16::MIN), &[0x80, 0x00]);
    check(HLAinteger32BE(0x0102_0304), &[0x01, 0x02, 0x03, 0x04]);
    check(HLAinteger32BE(-2), &[0xff, 0xff, 0xff, 0xfe]);
    check(HLAinteger64BE(0x0102_0304_0506_0708), &[1, 2, 3, 4, 5, 6, 7, 8]);
    check(HLAinteger64BE(i64::MIN), &[0x80, 0, 0, 0, 0, 0, 0, 0]);
    check(HLAunsignedInteger16BE(0xfffe), &[0xff, 0xfe]);
    check(HLAunsignedInteger32BE(0xfffe_fdfc), &[0xff, 0xfe, 0xfd, 0xfc]);
    check(HLAunsignedInteger64BE(u64::MAX - 1), &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe]);
    check(HLAoctetPairBE(0x0102), &[0x01, 0x02]);

    check(HLAinteger16LE(0x0102), &[0x02, 0x01]);
    check(HLAinteger16LE(-2), &[0xfe, 0xff]);
    check(HLAinteger32LE(0x0102_0304), &[0x04, 0x03, 0x02, 0x01]);
    check(HLAinteger32LE(-2), &[0xfe, 0xff, 0xff, 0xff]);
    check(HLAinteger64LE(0x0102_0304_0506_0708), &[8, 7, 6, 5, 4, 3, 2, 1]);
    check(HLAinteger64LE(i64::MIN), &[0, 0, 0, 0, 0, 0, 0, 0x80]);
    check(HLAunsignedInteger8(0xfe), &[0xfe]);
    check(HLAunsignedInteger16LE(0xfffe), &[0xfe, 0xff]);
    check(HLAunsignedInteger32LE(0xfffe_fdfc), &[0xfc, 0xfd, 0xfe, 0xff]);
    check(HLAunsignedInteger64LE(u64::MAX - 1), &[0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    check(HLAoctetPairLE(0x0102), &[0x02, 0x01]);
    check(HLAoctet(0xab), &[0xab]);

    let boundaries = [
        (HLAinteger16BE::OCTET_BOUNDARY, 2),
        (HLAinteger32BE::OCTET_BOUNDARY, 4),
        (HLAinteger64BE::OCTET_BOUNDARY, 8),
        (HLAunsignedInteger16BE::OCTET_BOUNDARY, 2),
        (HLAunsignedInteger32BE::OCTET_BOUNDARY, 4),
        (HLAunsignedInteger64BE::OCTET_BOUNDARY, 8),
        (HLAoctetPairBE::OCTET_BOUNDARY, 2),
        (HLAinteger16LE::OCTET_BOUNDARY, 2),
        (HLAinteger32LE::OCTET_BOUNDARY, 4),
        (HLAinteger64LE::OCTET_BOUNDARY, 8),
        (HLAunsignedInteger8::OCTET_BOUNDARY, 1),
        (HLAunsignedInteger16LE::OCTET_BOUNDARY, 2),
        (HLAunsignedInteger32LE::OCTET_BOUNDARY, 4),
        (HLAunsignedInteger64LE::OCTET_BOUNDARY, 8),
        (HLAoctetPairLE::OCTET_BOUNDARY, 2),
        (HLAoctet::OCTET_BOUNDARY, 1),
    ];
    for (position, (boundary, expected)) in boundaries.into_iter().enumerate() {
        assert_eq!(boundary, expected, "row {position}");
    }
}

/// 3.07, 3.08, 3.17, 3.18: IEEE 754 single and double precision, in both byte orders. -2.5 is
/// sign 1, exponent 1 (biased 0x80 / 0x400), fraction 0.25.
#[test]
fn table_29_floats_in_the_typed_layer() {
    check(HLAfloat32BE(-2.5), &[0xc0, 0x20, 0x00, 0x00]);
    check(HLAfloat32LE(-2.5), &[0x00, 0x00, 0x20, 0xc0]);
    check(HLAfloat64BE(-2.5), &[0xc0, 0x04, 0, 0, 0, 0, 0, 0]);
    check(HLAfloat64LE(-2.5), &[0, 0, 0, 0, 0, 0, 0x04, 0xc0]);
    check(HLAfloat64BE(1.0), &[0x3f, 0xf0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(HLAfloat32BE::OCTET_BOUNDARY, 4);
    assert_eq!(HLAfloat32LE::OCTET_BOUNDARY, 4);
    assert_eq!(HLAfloat64BE::OCTET_BOUNDARY, 8);
    assert_eq!(HLAfloat64LE::OCTET_BOUNDARY, 8);
    // Infinities and NaN keep their bit patterns.
    assert_eq!(encode_to_vec(&HLAfloat32BE(f32::INFINITY)), [0x7f, 0x80, 0, 0]);
    assert!(decode_from_slice_strict::<HLAfloat64LE>(&[0, 0, 0, 0, 0, 0, 0xf8, 0x7f]).unwrap().0.is_nan());
}

/// 3.01 to 3.20 through the FOM codec: each predefined representation by name, with its octet boundary
/// and the range of its interpretation column.
#[cfg(feature = "fom")]
#[test]
fn table_29_in_the_fom_codec() {
    let codec = mim();
    let rows: [(&str, Value, &[u8], usize); 20] = [
        ("HLAinteger16BE", Value::from(-2), &[0xff, 0xfe], 2),
        ("HLAinteger32BE", Value::from(0x0102_0304), &[1, 2, 3, 4], 4),
        ("HLAinteger64BE", Value::from(i64::MIN), &[0x80, 0, 0, 0, 0, 0, 0, 0], 8),
        ("HLAunsignedInteger16BE", Value::from(0xfffe), &[0xff, 0xfe], 2),
        ("HLAunsignedInteger32BE", Value::from(0xfffe_fdfcu32), &[0xff, 0xfe, 0xfd, 0xfc], 4),
        (
            "HLAunsignedInteger64BE",
            Value::from(u64::MAX - 1),
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe],
            8,
        ),
        ("HLAfloat32BE", Value::from(-2.5), &[0xc0, 0x20, 0, 0], 4),
        ("HLAfloat64BE", Value::from(-2.5), &[0xc0, 0x04, 0, 0, 0, 0, 0, 0], 8),
        ("HLAoctetPairBE", Value::from(0x0102), &[1, 2], 2),
        ("HLAinteger16LE", Value::from(-2), &[0xfe, 0xff], 2),
        ("HLAinteger32LE", Value::from(0x0102_0304), &[4, 3, 2, 1], 4),
        ("HLAinteger64LE", Value::from(i64::MIN), &[0, 0, 0, 0, 0, 0, 0, 0x80], 8),
        ("HLAunsignedInteger8", Value::from(0xfe), &[0xfe], 1),
        ("HLAunsignedInteger16LE", Value::from(0xfffe), &[0xfe, 0xff], 2),
        ("HLAunsignedInteger32LE", Value::from(0xfffe_fdfcu32), &[0xfc, 0xfd, 0xfe, 0xff], 4),
        (
            "HLAunsignedInteger64LE",
            Value::from(u64::MAX - 1),
            &[0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
            8,
        ),
        ("HLAfloat32LE", Value::from(-2.5), &[0, 0, 0x20, 0xc0], 4),
        ("HLAfloat64LE", Value::from(-2.5), &[0, 0, 0, 0, 0, 0, 0x04, 0xc0], 8),
        ("HLAoctetPairLE", Value::from(0x0102), &[2, 1], 2),
        ("HLAoctet", Value::Octet(0xab), &[0xab], 1),
    ];
    for (name, value, expected, boundary) in rows {
        both_ways(&codec, name, &value, expected);
        assert_eq!(codec.octet_boundary(name), Some(boundary), "{name}");
        assert_eq!(codec.raw_reason(name), None, "{name}");
    }

    // The interpretation column: [-2^(n-1), 2^(n-1) - 1] for signed, [0, 2^n - 1] for unsigned.
    let ranges: [(&str, i128, i128); 15] = [
        ("HLAinteger16BE", -(1 << 15), (1 << 15) - 1),
        ("HLAinteger32BE", -(1 << 31), (1 << 31) - 1),
        ("HLAinteger64BE", -(1 << 63), (1 << 63) - 1),
        ("HLAunsignedInteger16BE", 0, (1 << 16) - 1),
        ("HLAunsignedInteger32BE", 0, (1 << 32) - 1),
        ("HLAunsignedInteger64BE", 0, (1 << 64) - 1),
        ("HLAinteger16LE", -(1 << 15), (1 << 15) - 1),
        ("HLAinteger32LE", -(1 << 31), (1 << 31) - 1),
        ("HLAinteger64LE", -(1 << 63), (1 << 63) - 1),
        ("HLAunsignedInteger8", 0, (1 << 8) - 1),
        ("HLAunsignedInteger16LE", 0, (1 << 16) - 1),
        ("HLAunsignedInteger32LE", 0, (1 << 32) - 1),
        ("HLAunsignedInteger64LE", 0, (1 << 64) - 1),
        ("HLAoctetPairBE", 0, (1 << 16) - 1),
        ("HLAoctetPairLE", 0, (1 << 16) - 1),
    ];
    for (name, low, high) in ranges {
        for inside in [low, high] {
            let bytes = codec.encode(name, &Value::Integer(inside)).unwrap_or_else(|error| panic!("{error}"));
            assert_eq!(codec.decode(name, &bytes), Ok(Value::Integer(inside)), "{name}");
        }
        for outside in [low - 1, high + 1] {
            let error = codec.encode(name, &Value::Integer(outside)).unwrap_err();
            assert!(matches!(error.reason(), Some(Reason::OutOfRange { .. })), "{name}: {error}");
        }
    }
    // Single precision: a finite double beyond its range has no encoding.
    let error = codec.encode("HLAfloat32BE", &Value::from(1e39)).unwrap_err();
    assert!(matches!(error.reason(), Some(Reason::OutOfRange { .. })), "{error}");
}
