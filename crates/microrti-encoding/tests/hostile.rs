//! Hostile and malformed inputs: decoding fails with a typed error, never panics and never allocates
//! on the word of an element count.

use crate::common;

use std::fmt::Debug;

use common::XorShift;
use microrti_encoding::*;

hla_enumerated! {
    enum Color: HLAinteger16BE {
        Red = 1,
        Green = 2,
    }
}

hla_fixed_record! {
    struct Inner {
        b: HLAinteger16BE,
        c: HLAfloat64BE,
    }
}

hla_fixed_record! {
    struct Outer {
        a: HLAoctet,
        inner: Inner,
        flag: HLAboolean,
        color: Color,
        names: Vec<String>,
        tail: Vec<HLAinteger16BE>,
    }
}

hla_variant_record! {
    enum Mixed: HLAoctet {
        Small(HLAinteger16BE) = HLAoctet(1),
        Big(HLAfloat64BE) = HLAoctet(2),
        Nothing = HLAoctet(3),
        Text(HLAASCIIstring) = HLAoctet(4),
    }
}

hla_extendable_variant_record! {
    enum Garnish: Color {
        Salt(HLAboolean) = Color::Red,
        Olives(Vec<HLAinteger64BE>) = Color::Green,
    }
}

fn sample_outer() -> Outer {
    Outer {
        a: HLAoctet(1),
        inner: Inner { b: HLAinteger16BE(2), c: HLAfloat64BE(3.5) },
        flag: HLAboolean(true),
        color: Color::Green,
        names: vec!["ab".into(), "\u{1f600}".into()],
        tail: vec![HLAinteger16BE(7), HLAinteger16BE(8)],
    }
}

fn dynamic_sample() -> HLAfixedRecord {
    let mut variant = HLAvariantRecord::new(HLAoctet(0));
    variant.set_variant(HLAoctet(2), HLAunicodeString::new("xy")).unwrap();
    variant.set_variant(HLAoctet(1), HLAinteger64BE(5)).unwrap();
    let mut extendable = HLAextendableVariantRecord::new(HLAinteger16BE(0));
    extendable.set_variant(HLAinteger16BE(1), HLAopaqueData::new([1u8, 2, 3])).unwrap();
    let handles =
        HLAvariableArray::of([HLAfederateHandle::new([0u8, 0, 0, 1]), HLAfederateHandle::new([9u8])]);
    HLAfixedRecord::new()
        .with(HLAoctet(1))
        .with(variant)
        .with(HLAfixedArray::new(HLAinteger16BE(3), 2))
        .with(handles)
        .with(extendable)
        .with(HLAboolean(true))
}

/// Every proper prefix of a valid encoding is an error.
fn prefixes_fail<T: Decode + Debug>(value: &T) {
    let bytes = encode_to_vec(value);
    for len in 0..bytes.len() {
        let result = decode_from_slice_strict::<T>(&bytes[..len]);
        assert!(result.is_err(), "prefix of {len} octets of {value:?} decoded as {result:?}");
    }
}

#[test]
fn truncated_input() {
    assert_eq!(
        decode_from_slice::<HLAinteger32BE>(&[1, 2, 3]),
        Err(DecoderError::Truncated { offset: 0, needed: 4, remaining: 3 })
    );
    assert_eq!(
        decode_from_slice::<HLAfloat64LE>(&[]),
        Err(DecoderError::Truncated { offset: 0, needed: 8, remaining: 0 })
    );
    // The padding itself can be missing.
    assert_eq!(
        decode_from_slice::<Inner>(&[0, 2, 0, 0]),
        Err(DecoderError::Truncated { offset: 2, needed: 6, remaining: 2 })
    );

    prefixes_fail(&sample_outer());
    prefixes_fail(&vec![HLAinteger64BE(1), HLAinteger64BE(2)]);
    prefixes_fail(&[HLAunicodeString::new("a"), HLAunicodeString::new("bcd")]);
    prefixes_fail(&Mixed::Small(HLAinteger16BE(5)));
    prefixes_fail(&Mixed::Big(HLAfloat64BE(5.0)));
    prefixes_fail(&Mixed::Nothing);
    prefixes_fail(&Mixed::Text(HLAASCIIstring::new("text").unwrap()));
    prefixes_fail(&Garnish::Salt(HLAboolean(true)));
    prefixes_fail(&Garnish::Olives(vec![HLAinteger64BE(1), HLAinteger64BE(2)]));
    prefixes_fail(&HLAopaqueData::new([1u8, 2, 3]));
    prefixes_fail(&HLAlogicalTime::new([0u8; 8]));
    prefixes_fail(&vec![HLAobjectInstanceHandle::new([1u8, 2, 3]), HLAobjectInstanceHandle::new([4u8])]);

    let sample = dynamic_sample();
    let bytes = sample.to_bytes().unwrap();
    let mut target = dynamic_sample();
    target.decode_slice_strict(&bytes).unwrap();
    assert_eq!(target, sample);
    for len in 0..bytes.len() {
        assert!(target.decode_slice_strict(&bytes[..len]).is_err(), "prefix of {len} octets");
    }
}

#[test]
fn huge_element_counts_are_refused_before_allocating() {
    // i32::MAX elements announced, a handful of octets present.
    let huge = [0x7f, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(
        decode_from_slice::<Vec<HLAinteger64BE>>(&huge),
        Err(DecoderError::CountExceedsInput { count: 0x7fff_ffff, remaining: 8 })
    );
    assert!(matches!(decode_from_slice::<Vec<HLAoctet>>(&huge), Err(DecoderError::CountExceedsInput { .. })));
    assert!(matches!(decode_from_slice::<HLAopaqueData>(&huge), Err(DecoderError::CountExceedsInput { .. })));
    assert!(matches!(
        decode_from_slice::<HLAASCIIstring>(&huge),
        Err(DecoderError::CountExceedsInput { .. })
    ));
    assert!(matches!(decode_from_slice::<String>(&huge), Err(DecoderError::CountExceedsInput { .. })));
    assert!(matches!(
        decode_from_slice::<HLAfederateHandle>(&huge),
        Err(DecoderError::CountExceedsInput { .. })
    ));
    assert!(matches!(
        decode_from_slice::<HLAlogicalTime>(&huge),
        Err(DecoderError::CountExceedsInput { .. })
    ));
    // Elements of length zero do not make a huge count acceptable.
    assert!(matches!(decode_from_slice::<Vec<HLAtoken>>(&huge), Err(DecoderError::CountExceedsInput { .. })));

    // A count that fits the input but not the elements.
    assert_eq!(
        decode_from_slice::<Vec<HLAinteger64BE>>(&[0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        Err(DecoderError::Truncated { offset: 16, needed: 8, remaining: 0 })
    );
    // A UTF-16 count that fits in octets but not in code units.
    assert_eq!(
        decode_from_slice::<String>(&[0, 0, 0, 3, 0, 0x61, 0, 0x62]),
        Err(DecoderError::Truncated { offset: 4, needed: 6, remaining: 4 })
    );
    // Hostile counts nested inside honest ones.
    let mut nested = vec![0, 0, 0, 2, 0, 0, 0, 1, 0xaa, 0, 0, 0];
    nested.extend([0x7f, 0xff, 0xff, 0xf0, 1, 2, 3]);
    assert!(matches!(
        decode_from_slice::<Vec<Vec<HLAoctet>>>(&nested),
        Err(DecoderError::CountExceedsInput { count: 0x7fff_fff0, remaining: 3 })
    ));

    // Negative counts.
    let negative = [0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0];
    assert_eq!(decode_from_slice::<Vec<HLAoctet>>(&negative), Err(DecoderError::InvalidCount { count: -1 }));
    assert_eq!(decode_from_slice::<String>(&negative), Err(DecoderError::InvalidCount { count: -1 }));
    assert_eq!(
        decode_from_slice::<HLAopaqueData>(&[0x80, 0, 0, 0]),
        Err(DecoderError::InvalidCount { count: i32::MIN })
    );

    // The dynamic container applies the same checks.
    let mut array = HLAvariableArray::new(HLAinteger64BE(0));
    assert!(matches!(array.decode_slice(&huge), Err(DecoderError::CountExceedsInput { .. })));
    assert!(matches!(array.decode_slice(&negative), Err(DecoderError::InvalidCount { count: -1 })));
    let mut empties = HLAvariableArray::new(HLAfixedRecord::new());
    assert!(matches!(empties.decode_slice(&huge), Err(DecoderError::CountExceedsInput { .. })));
    assert!(empties.is_empty());
}

#[test]
fn invalid_values() {
    assert_eq!(
        decode_from_slice::<HLAboolean>(&[0, 0, 0, 2]),
        Err(DecoderError::InvalidValue {
            type_name: "HLAboolean",
            detail: "2 is neither HLAfalse (0) nor HLAtrue (1)".into()
        })
    );
    assert!(matches!(
        decode_from_slice::<HLAboolean>(&[1, 0, 0, 0]),
        Err(DecoderError::InvalidValue { type_name: "HLAboolean", .. })
    ));
    assert!(matches!(
        decode_from_slice::<bool_record::Flags>(&[0, 0, 0, 1, 0xff, 0xff, 0xff, 0xff]),
        Err(DecoderError::InvalidValue { type_name: "HLAboolean", .. })
    ));

    // Octets above 0x7f are not ASCII.
    assert!(matches!(
        decode_from_slice::<HLAASCIIstring>(&[0, 0, 0, 2, b'a', 0xe9]),
        Err(DecoderError::InvalidValue { type_name: "HLAASCIIstring", .. })
    ));
    // Unpaired surrogates, high and low.
    assert!(matches!(
        decode_from_slice::<HLAunicodeString>(&[0, 0, 0, 2, 0xd8, 0x3d, 0, 0x61]),
        Err(DecoderError::InvalidValue { type_name: "HLAunicodeString", .. })
    ));
    assert!(matches!(
        decode_from_slice::<String>(&[0, 0, 0, 1, 0xde, 0x00]),
        Err(DecoderError::InvalidValue { type_name: "HLAunicodeString", .. })
    ));
}

mod bool_record {
    use microrti_encoding::{HLAboolean, hla_fixed_record};

    hla_fixed_record! {
        pub struct Flags {
            pub first: bool as HLAboolean,
            pub second: bool as HLAboolean,
        }
    }
}

#[test]
fn bad_discriminants_and_enumerators() {
    assert_eq!(
        decode_from_slice::<Color>(&[0, 3]),
        Err(DecoderError::InvalidEnumerator { type_name: "Color", value: "HLAinteger16BE(3)".into() })
    );
    assert_eq!(
        decode_from_slice::<Mixed>(&[9, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        Err(DecoderError::UnknownDiscriminant { type_name: "Mixed", discriminant: "HLAoctet(9)".into() })
    );
    // An enumerated discriminant that is no enumerator fails as such.
    hla_variant_record! {
        enum ByColor: Color {
            Red(HLAoctet) = Color::Red,
        }
    }
    assert!(matches!(decode_from_slice::<ByColor>(&[0, 7, 1]), Err(DecoderError::InvalidEnumerator { .. })));
    // A valid enumerator that selects no alternative.
    assert_eq!(
        decode_from_slice::<ByColor>(&[0, 2, 1]),
        Err(DecoderError::UnknownDiscriminant { type_name: "ByColor", discriminant: "Green".into() })
    );
    assert_eq!(decode_from_slice::<ByColor>(&[0, 1, 5]), Ok(ByColor::Red(HLAoctet(5))));

    let mut record = HLAvariantRecord::new(HLAoctet(0));
    record.set_variant(HLAoctet(1), HLAinteger16BE(0)).unwrap();
    assert_eq!(
        record.decode_slice(&[9, 0, 0, 0]),
        Err(DecoderError::UnknownDiscriminant {
            type_name: "HLAvariantRecord",
            discriminant: "HLAoctet(9)".into()
        })
    );
    // The failed decoding left the record usable.
    assert_eq!(record.to_bytes().as_deref(), Ok(&[1u8, 0, 0, 0][..]));
}

#[test]
fn trailing_octets_are_rejected_only_when_strict() {
    let mut bytes = encode_to_vec(&sample_outer());
    bytes.extend([0, 0, 0]);
    assert_eq!(decode_from_slice::<Outer>(&bytes), Ok(sample_outer()));
    assert_eq!(decode_from_slice_strict::<Outer>(&bytes), Err(DecoderError::TrailingBytes { count: 3 }));
    let (value, used) = decode_prefix::<Outer>(&bytes).unwrap();
    assert_eq!(value, sample_outer());
    assert_eq!(used, bytes.len() - 3);

    let mut record = dynamic_sample();
    let mut bytes = record.to_bytes().unwrap();
    bytes.push(0);
    assert_eq!(record.decode_slice(&bytes), Ok(()));
    assert_eq!(record.decode_slice_strict(&bytes), Err(DecoderError::TrailingBytes { count: 1 }));
}

/// Decodes arbitrary octets as `T` and returns 1 if they were accepted. A successful decoding must
/// re-encode to something that decodes to the same octets again; nothing may panic.
fn decode_arbitrary<T: Decode>(bytes: &[u8]) -> usize {
    let Ok((value, used)) = decode_prefix::<T>(bytes) else {
        return 0;
    };
    assert!(used <= bytes.len());
    let canonical = encode_to_vec(&value);
    let again = decode_from_slice_strict::<T>(&canonical).expect("canonical encoding decodes");
    assert_eq!(encode_to_vec(&again), canonical);
    1
}

/// Returns how many of the datatypes accepted the octets.
fn decode_arbitrary_everything(bytes: &[u8], dynamic: &mut HLAfixedRecord) -> usize {
    let mut accepted = 0;
    accepted += decode_arbitrary::<Outer>(bytes);
    accepted += decode_arbitrary::<Mixed>(bytes);
    accepted += decode_arbitrary::<Garnish>(bytes);
    accepted += decode_arbitrary::<Vec<Vec<String>>>(bytes);
    accepted += decode_arbitrary::<Vec<Mixed>>(bytes);
    accepted += decode_arbitrary::<Vec<Garnish>>(bytes);
    accepted += decode_arbitrary::<[HLAASCIIstring; 3]>(bytes);
    accepted += decode_arbitrary::<Vec<HLAlogicalTimeInterval>>(bytes);
    accepted += decode_arbitrary::<Vec<[HLAfloat32LE; 2]>>(bytes);
    // Arrays of zero-length elements decode only while the count fits the octets that follow, so
    // they have no round trip guarantee; they must still not panic.
    let _ = decode_from_slice::<Vec<HLAtoken>>(bytes);
    if dynamic.decode_slice(bytes).is_ok()
        && let Ok(canonical) = dynamic.to_bytes()
    {
        let mut again = dynamic.clone();
        again.decode_slice_strict(&canonical).expect("canonical encoding decodes");
        assert_eq!(again.to_bytes().as_ref(), Ok(&canonical));
        accepted += 1;
    }
    accepted
}

#[test]
fn arbitrary_octets_never_panic() {
    let mut random = XorShift(0x1516_2025_dead_beef);
    let mut dynamic = dynamic_sample();
    let mut accepted_noise = 0;
    let mut accepted_mutations = 0;

    // Pure noise, with small leading counts now and then so that decoding gets past the first field.
    for _ in 0..3000 {
        let len = random.below(96);
        let mut bytes = random.bytes(len);
        if bytes.len() >= 4 && random.below(2) == 0 {
            bytes[..3].fill(0);
            bytes[3] = random.below(6) as u8;
        }
        accepted_noise += decode_arbitrary_everything(&bytes, &mut dynamic);
    }

    // Valid encodings with one octet replaced, and with octets removed or added at the end.
    let seeds = [
        encode_to_vec(&sample_outer()),
        encode_to_vec(&vec![Mixed::Text(HLAASCIIstring::new("ok").unwrap()), Mixed::Big(HLAfloat64BE(1.0))]),
        encode_to_vec(&vec![Garnish::Olives(vec![HLAinteger64BE(1)]), Garnish::Salt(HLAboolean(false))]),
        encode_to_vec(&vec![vec![String::from("ab")], vec![String::new(), String::from("\u{10000}")]]),
        dynamic_sample().to_bytes().unwrap(),
    ];
    for seed in &seeds {
        for position in 0..seed.len() {
            for replacement in [0x00, 0x01, 0x04, 0x7f, 0x80, 0xd8, 0xff, random.next() as u8] {
                let mut bytes = seed.clone();
                bytes[position] = replacement;
                accepted_mutations += decode_arbitrary_everything(&bytes, &mut dynamic);
            }
        }
        for len in 0..seed.len() {
            decode_arbitrary_everything(&seed[..len], &mut dynamic);
        }
        let mut longer = seed.clone();
        longer.extend(random.bytes(9));
        assert!(decode_arbitrary_everything(&longer, &mut dynamic) >= 1);
    }

    // The inputs are not all rejected at the first octet: both phases reach many successful decodings
    // (the generator is deterministic, so these numbers do not vary between runs).
    assert!(accepted_noise > 1000, "{accepted_noise} noise inputs accepted");
    assert!(accepted_mutations > 1000, "{accepted_mutations} mutated inputs accepted");
}
