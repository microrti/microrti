//! Byte-exact vectors for the constructed datatypes: padding in records and arrays, variant records,
//! and the agreement of the typed layer with the dynamic containers.

use crate::common;

use common::{check, check_dynamic};
use microrti_encoding::*;

hla_fixed_record! {
    struct OctetThenInt {
        a: HLAoctet,
        b: HLAinteger32BE,
    }
}

hla_fixed_record! {
    struct IntThenOctet {
        a: HLAinteger32BE,
        b: HLAoctet,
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
        tail: Vec<HLAinteger16BE>,
    }
}

hla_fixed_record! {
    struct ArrayThenOctet {
        values: Vec<HLAinteger64BE>,
        b: HLAoctet,
    }
}

hla_fixed_record! {
    #[derive(Default)]
    struct Empty {}
}

hla_fixed_record! {
    struct Markers {
        x: f64 as HLAfloat64LE,
        v: Vec<u16> as VariableArrayOf<HLAunsignedInteger16LE>,
        p: [f32; 2] as FixedArrayOf<HLAfloat32BE>,
        ok: bool as HLAboolean,
        raw: Vec<u8> as HLAopaqueData,
        name: String as HLAunicodeString,
    }
}

hla_variant_record! {
    enum Mixed: HLAoctet {
        Small(HLAinteger16BE) = HLAoctet(1),
        Big(HLAfloat64BE) = HLAoctet(2),
        Nothing = HLAoctet(3),
    }
}

hla_fixed_record! {
    struct MixedThenOctet {
        v: Mixed,
        x: HLAoctet,
    }
}

hla_enumerated! {
    /// `ExperienceLevel` of the Restaurant sample FOM.
    enum ExperienceLevel: HLAinteger32BE {
        Trainee = 0,
        Apprentice = 1,
        Journeyman = 2,
        Senior = 3,
        Temporary = 4,
        Master = 5,
    }
}

hla_variant_record! {
    /// `ServerValue` of the Restaurant sample FOM; the `HLAother` alternative is spelled out.
    enum ServerValue: ExperienceLevel {
        CoursePassed(HLAboolean) = ExperienceLevel::Trainee,
        ApprenticeRating(HLAinteger32BE) = ExperienceLevel::Apprentice,
        JourneymanRating(HLAinteger32BE) = ExperienceLevel::Journeyman,
        SeniorRating(HLAinteger32BE) = ExperienceLevel::Senior,
        TempAgency(HLAunicodeString) = ExperienceLevel::Temporary,
        MasterRating(HLAinteger32BE) = ExperienceLevel::Master,
    }
}

const ONE_F64: [u8; 8] = [0x3f, 0xf0, 0, 0, 0, 0, 0, 0];

#[test]
fn variable_array_of_64_bit_elements_pads_after_the_count() {
    let expected = [0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2];
    check(vec![HLAinteger64BE(1), HLAinteger64BE(2)], &expected);
    assert_eq!(<Vec<HLAinteger64BE> as Encode>::OCTET_BOUNDARY, 8);
    assert_eq!(<Vec<HLAoctet> as Encode>::OCTET_BOUNDARY, 4);

    let array = HLAvariableArray::of([HLAinteger64BE(1), HLAinteger64BE(2)]);
    assert_eq!(array.octet_boundary(), 8);
    check_dynamic(&array, HLAvariableArray::new(HLAinteger64BE(0)), &expected);
}

#[test]
fn fixed_record_pads_to_the_boundary_of_the_next_field() {
    let expected = [0xaa, 0, 0, 0, 0, 0, 0, 5];
    check(OctetThenInt { a: HLAoctet(0xaa), b: HLAinteger32BE(5) }, &expected);
    assert_eq!(OctetThenInt::OCTET_BOUNDARY, 4);

    let record = HLAfixedRecord::new().with(HLAoctet(0xaa)).with(HLAinteger32BE(5));
    assert_eq!(record.octet_boundary(), 4);
    check_dynamic(&record, HLAfixedRecord::new().with(HLAoctet(0)).with(HLAinteger32BE(0)), &expected);
}

#[test]
fn no_padding_after_the_last_field_but_between_array_elements() {
    let first = IntThenOctet { a: HLAinteger32BE(5), b: HLAoctet(0xaa) };
    let second = IntThenOctet { a: HLAinteger32BE(6), b: HLAoctet(0xbb) };
    check(first.clone(), &[0, 0, 0, 5, 0xaa]);

    let in_fixed_array = [0, 0, 0, 5, 0xaa, 0, 0, 0, 0, 0, 0, 6, 0xbb];
    check([first.clone(), second.clone()], &in_fixed_array);

    let in_variable_array = [0, 0, 0, 2, 0, 0, 0, 5, 0xaa, 0, 0, 0, 0, 0, 0, 6, 0xbb];
    check(vec![first, second], &in_variable_array);

    let record = |a: i32, b: u8| HLAfixedRecord::new().with(HLAinteger32BE(a)).with(HLAoctet(b));
    check_dynamic(&record(5, 0xaa), record(0, 0), &[0, 0, 0, 5, 0xaa]);

    let mut fixed = HLAfixedArray::new(record(0, 0), 2);
    fixed.set(0, record(5, 0xaa)).unwrap();
    fixed.set(1, record(6, 0xbb)).unwrap();
    check_dynamic(&fixed, HLAfixedArray::new(record(0, 0), 2), &in_fixed_array);

    let variable = HLAvariableArray::from_elements(record(0, 0), [record(5, 0xaa), record(6, 0xbb)]).unwrap();
    check_dynamic(&variable, HLAvariableArray::new(record(0, 0)), &in_variable_array);
}

#[test]
fn nested_records_and_arrays() {
    let value = Outer {
        a: HLAoctet(1),
        inner: Inner { b: HLAinteger16BE(0x0203), c: HLAfloat64BE(1.0) },
        tail: vec![HLAinteger16BE(1), HLAinteger16BE(2)],
    };
    let mut expected = vec![1, 0, 0, 0, 0, 0, 0, 0]; // a, padding to the boundary 8 of inner
    expected.extend([2, 3, 0, 0, 0, 0, 0, 0]); // inner.b, padding to the boundary of inner.c
    expected.extend(ONE_F64); // inner.c
    expected.extend([0, 0, 0, 2, 0, 1, 0, 2]); // tail: count and two elements
    assert_eq!(expected.len(), 32);
    check(value, &expected);
    assert_eq!(Outer::OCTET_BOUNDARY, 8);
    assert_eq!(Inner::OCTET_BOUNDARY, 8);

    let build = |a: u8, b: i16, c: f64, tail: &[i16]| {
        let inner = HLAfixedRecord::new().with(HLAinteger16BE(b)).with(HLAfloat64BE(c));
        let tail = HLAvariableArray::of(tail.iter().map(|value| HLAinteger16BE(*value)));
        HLAfixedRecord::new().with(HLAoctet(a)).with(inner).with(tail)
    };
    check_dynamic(&build(1, 0x0203, 1.0, &[1, 2]), build(0, 0, 0.0, &[]), &expected);
}

#[test]
fn nested_variable_arrays() {
    // Each inner array starts at a multiple of 4.
    check(
        vec![vec![HLAoctet(1)], vec![HLAoctet(2), HLAoctet(3)]],
        &[0, 0, 0, 2, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 0, 2, 2, 3],
    );
    check(
        vec![String::from("a"), String::from("bc")],
        &[0, 0, 0, 2, 0, 0, 0, 1, 0, 0x61, 0, 0, 0, 0, 0, 2, 0, 0x62, 0, 0x63],
    );
    check([HLAinteger16BE(1), HLAinteger16BE(2), HLAinteger16BE(3)], &[0, 1, 0, 2, 0, 3]);
    check(Box::new(HLAinteger16BE(7)), &[0, 7]);
}

#[test]
fn empty_arrays() {
    // An empty variable array is its count; nothing is aligned for elements that do not exist.
    check(Vec::<HLAinteger64BE>::new(), &[0, 0, 0, 0]);
    check(ArrayThenOctet { values: Vec::new(), b: HLAoctet(7) }, &[0, 0, 0, 0, 7]);
    check(
        ArrayThenOctet { values: vec![HLAinteger64BE(9)], b: HLAoctet(7) },
        &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9, 7],
    );
    check([HLAinteger32BE(0); 0], &[]);
    let token: HLAtoken = [];
    check(token, &[]);
    check(Empty::default(), &[]);
    assert_eq!(Empty::OCTET_BOUNDARY, 1);

    check_dynamic(
        &HLAvariableArray::new(HLAinteger64BE(0)),
        HLAvariableArray::of([HLAinteger64BE(4)]),
        &[0; 4],
    );
    check_dynamic(&HLAfixedArray::new(HLAbyte(0), 0), HLAfixedArray::new(HLAbyte(1), 0), &[]);
    check_dynamic(&HLAfixedRecord::new(), HLAfixedRecord::new(), &[]);
    assert_eq!(HLAfixedRecord::new().octet_boundary(), 1);
}

hla_fixed_record! {
    struct TokensThenOctets {
        tokens: Vec<HLAtoken>,
        tail: [HLAoctet; 3],
    }
}

hla_extendable_variant_record! {
    /// Records whose alternative holds elements without octets: those of every alternative count together.
    enum TokenBag: HLAoctet {
        Tokens(Vec<HLAtoken>) = HLAoctet(1),
    }
}

/// The count of a variable array (1516.2 4.14.10.5) has no bound in the standard, and an array of elements
/// without octets (`HLAtoken`, empty records or fixed arrays) encodes as its count alone: it decodes,
/// whatever follows it. What bounds memory is [`MAX_EMPTY_ELEMENTS`]: one decoding produces at most that
/// many elements without octets, those of nested arrays and of the alternatives of extendable variant
/// records together. A count above the octets left plus what is left of that is refused at once.
#[test]
fn an_array_of_elements_without_octets_decodes_on_its_count_alone() {
    let tokens: Vec<HLAtoken> = vec![[]; 3];
    let alone = encode_to_vec(&tokens);
    assert_eq!(alone, [0, 0, 0, 3]);
    assert_eq!(decode_from_slice::<Vec<HLAtoken>>(&alone), Ok(tokens.clone()));
    let mut dynamic = HLAvariableArray::new(HLAfixedArray::new(HLAbyte(0), 0));
    assert_eq!(dynamic.decode_slice(&alone), Ok(()));
    assert_eq!(dynamic.len(), 3);
    let mut records = HLAvariableArray::new(HLAfixedRecord::new());
    assert_eq!(records.decode_slice(&alone), Ok(()));
    assert_eq!(records.len(), 3);
    check(TokensThenOctets { tokens, tail: [HLAoctet(7); 3] }, &[0, 0, 0, 3, 7, 7, 7]);
    check(TokensThenOctets { tokens: vec![[]; 4], tail: [HLAoctet(7); 3] }, &[0, 0, 0, 4, 7, 7, 7]);

    // As many as one value may hold, and one more.
    let count = |count: usize| u32::try_from(count).unwrap().to_be_bytes();
    let most = decode_from_slice::<Vec<HLAtoken>>(&count(MAX_EMPTY_ELEMENTS)).unwrap();
    assert_eq!(most.len(), MAX_EMPTY_ELEMENTS);
    let over = MAX_EMPTY_ELEMENTS + 1;
    let refused = DecoderError::CountExceedsInput { count: over, remaining: 0 };
    assert_eq!(decode_from_slice::<Vec<HLAtoken>>(&count(over)), Err(refused.clone()));
    assert_eq!(records.decode_slice(&count(over)), Err(refused));
    // Octets after the array do not pay for elements that take none: the decoding stops at the bound.
    let mut input = count(over).to_vec();
    input.extend([7, 7, 7]);
    assert_eq!(
        decode_prefix::<Vec<HLAtoken>>(&input).map(|(tokens, _)| tokens.len()),
        Err(DecoderError::TooManyEmptyElements { limit: MAX_EMPTY_ELEMENTS })
    );

    // Elements that take octets and run out of them: the count was the error, as before the bound.
    let mut input = count(MAX_EMPTY_ELEMENTS + 8).to_vec();
    input.extend([0; 32]);
    let dishonest = DecoderError::CountExceedsInput { count: MAX_EMPTY_ELEMENTS + 8, remaining: 32 };
    assert_eq!(decode_from_slice::<Vec<HLAinteger32BE>>(&input), Err(dishonest.clone()));
    assert_eq!(HLAvariableArray::new(HLAinteger32BE(0)).decode_slice(&input), Err(dishonest));
    // A count the octets can hold is not: the input is short.
    assert!(matches!(
        decode_from_slice::<Vec<HLAinteger32BE>>(&[0, 0, 0, 3, 0, 0, 0, 1]),
        Err(DecoderError::Truncated { .. })
    ));

    // Nested arrays share the bound: every element of the inner fixed arrays counts, and each of these
    // arrays as an element of the outer one. 20 000 elements of three tokens are 80 000.
    let nested = count(20_000);
    assert_eq!(
        decode_from_slice::<Vec<[HLAtoken; 3]>>(&nested),
        Err(DecoderError::TooManyEmptyElements { limit: MAX_EMPTY_ELEMENTS })
    );
    assert_eq!(decode_from_slice::<Vec<[HLAtoken; 3]>>(&count(16_000)).map(|v| v.len()), Ok(16_000));
    let mut triples = HLAvariableArray::new(HLAfixedArray::new(HLAfixedRecord::new(), 3));
    assert_eq!(
        triples.decode_slice(&nested),
        Err(DecoderError::TooManyEmptyElements { limit: MAX_EMPTY_ELEMENTS })
    );
    let lists = [count(2), count(40_000), count(40_000)].concat();
    assert_eq!(
        decode_from_slice::<Vec<Vec<HLAtoken>>>(&lists),
        Err(DecoderError::CountExceedsInput { count: 40_000, remaining: 0 })
    );

    // So do the alternatives of extendable variant records, read through windows of their own.
    let bags = |each: usize| vec![TokenBag::Tokens(vec![[]; each]), TokenBag::Tokens(vec![[]; each])];
    let within = bags(MAX_EMPTY_ELEMENTS / 2 - 1);
    assert_eq!(decode_from_slice::<Vec<TokenBag>>(&encode_to_vec(&within)), Ok(within));
    let beyond = encode_to_vec(&bags(40_000));
    assert_eq!(
        decode_from_slice::<Vec<TokenBag>>(&beyond),
        Err(DecoderError::CountExceedsInput { count: 40_000, remaining: 0 })
    );
    let mut bag = HLAextendableVariantRecord::new(HLAoctet(0));
    bag.set_variant(HLAoctet(1), HLAvariableArray::new(HLAfixedRecord::new())).unwrap();
    let mut dynamic_bags = HLAvariableArray::new(bag);
    assert_eq!(
        dynamic_bags.decode_slice(&beyond),
        Err(DecoderError::CountExceedsInput { count: 40_000, remaining: 0 })
    );
}

#[test]
fn encoding_markers_keep_plain_rust_fields() {
    let value = Markers {
        x: 1.0,
        v: vec![0x0102, 0x0304],
        p: [1.0, 2.0],
        ok: true,
        raw: vec![9, 8, 7],
        name: "z".into(),
    };
    let mut expected = vec![0, 0, 0, 0, 0, 0, 0xf0, 0x3f]; // x, little endian
    expected.extend([0, 0, 0, 2, 2, 1, 4, 3]); // v: count, two little-endian elements
    expected.extend([0x3f, 0x80, 0, 0, 0x40, 0, 0, 0]); // p
    expected.extend([0, 0, 0, 1]); // ok
    expected.extend([0, 0, 0, 3, 9, 8, 7, 0]); // raw, padding to the boundary of name
    expected.extend([0, 0, 0, 1, 0, 0x7a]); // name
    assert_eq!(expected.len(), 42);
    check(value, &expected);
    assert_eq!(Markers::OCTET_BOUNDARY, 8);
}

#[test]
fn variant_record_with_alternatives_of_different_boundaries() {
    assert_eq!(Mixed::OCTET_BOUNDARY, 8);
    assert_eq!(Mixed::ALTERNATIVE_BOUNDARY, 8);

    // The padding after the discriminant follows the largest alternative boundary, whatever is active.
    let small = [1, 0, 0, 0, 0, 0, 0, 0, 1, 2];
    let mut big = vec![2, 0, 0, 0, 0, 0, 0, 0];
    big.extend(ONE_F64);
    check(Mixed::Small(HLAinteger16BE(0x0102)), &small);
    check(Mixed::Big(HLAfloat64BE(1.0)), &big);
    check(Mixed::Nothing, &[3]);

    check(
        MixedThenOctet { v: Mixed::Small(HLAinteger16BE(0x0102)), x: HLAoctet(9) },
        &[1, 0, 0, 0, 0, 0, 0, 0, 1, 2, 9],
    );
    check(MixedThenOctet { v: Mixed::Nothing, x: HLAoctet(9) }, &[3, 9]);

    let mut in_array = vec![0, 0, 0, 2, 0, 0, 0, 0]; // count, padding to the boundary 8
    in_array.extend([3, 0, 0, 0, 0, 0, 0, 0]); // Nothing, padding to the next element
    in_array.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 5]); // Small(5)
    check(vec![Mixed::Nothing, Mixed::Small(HLAinteger16BE(5))], &in_array);

    // The dynamic container produces the same octets.
    let mut record = HLAvariantRecord::new(HLAoctet(0));
    record.set_variant(HLAoctet(1), HLAinteger16BE(0x0102)).unwrap();
    record.set_variant(HLAoctet(2), HLAfloat64BE(1.0)).unwrap();
    record.set_empty_variant(HLAoctet(3)).unwrap();
    assert_eq!(record.octet_boundary(), 8);
    assert_eq!(record.variant_count(), 3);
    assert_eq!(record.to_bytes().as_deref(), Ok(&[3u8][..]));
    assert_eq!(record.value().err(), Some(EncoderError::NoVariantForDiscriminant));

    record.set_discriminant(HLAoctet(1)).unwrap();
    assert_eq!(record.to_bytes().as_deref(), Ok(&small[..]));
    assert_eq!(record.value_as::<HLAinteger16BE>(), Some(&HLAinteger16BE(0x0102)));

    record.decode_slice_strict(&big).unwrap();
    assert_eq!(record.discriminant_as::<HLAoctet>(), Some(&HLAoctet(2)));
    assert_eq!(record.value_as::<HLAfloat64BE>(), Some(&HLAfloat64BE(1.0)));
    assert_eq!(record.encoded_length(), Ok(16));

    record.decode_slice_strict(&[3]).unwrap();
    assert_eq!(record.discriminant_as::<HLAoctet>(), Some(&HLAoctet(3)));
    assert!(record.value().is_err());
    assert!(record.value_mut().is_err());
}

#[test]
fn restaurant_server_value() {
    assert_eq!(ServerValue::OCTET_BOUNDARY, 4);
    check(ServerValue::CoursePassed(HLAboolean(true)), &[0, 0, 0, 0, 0, 0, 0, 1]);
    check(ServerValue::TempAgency("Ab".into()), &[0, 0, 0, 4, 0, 0, 0, 2, 0, 0x41, 0, 0x62]);
    check(ServerValue::SeniorRating(HLAinteger32BE(2)), &[0, 0, 0, 3, 0, 0, 0, 2]);
    check(ExperienceLevel::Master, &[0, 0, 0, 5]);
    assert_eq!(ExperienceLevel::ALL.len(), 6);
    assert_eq!(ExperienceLevel::from_value(4), Some(ExperienceLevel::Temporary));
    assert_eq!(ExperienceLevel::Senior.to_representation(), HLAinteger32BE(3));

    // Dynamic form with the HLAother alternative.
    let mut record = HLAvariantRecord::new(ExperienceLevel::Trainee);
    record.set_variant(ExperienceLevel::Trainee, HLAboolean(false)).unwrap();
    record.set_variant(ExperienceLevel::Temporary, HLAunicodeString::default()).unwrap();
    record.set_other_variant(HLAinteger32BE(0));
    assert!(record.has_variant(&ExperienceLevel::Temporary));
    assert!(!record.has_variant(&ExperienceLevel::Senior));

    record.decode_slice_strict(&[0, 0, 0, 3, 0, 0, 0, 2]).unwrap();
    assert_eq!(record.discriminant_as::<ExperienceLevel>(), Some(&ExperienceLevel::Senior));
    assert_eq!(record.value_as::<HLAinteger32BE>(), Some(&HLAinteger32BE(2)));
    assert_eq!(record.to_bytes().as_deref(), Ok(&[0u8, 0, 0, 3, 0, 0, 0, 2][..]));

    record.decode_slice_strict(&[0, 0, 0, 4, 0, 0, 0, 2, 0, 0x41, 0, 0x62]).unwrap();
    assert_eq!(record.value_as::<HLAunicodeString>(), Some(&HLAunicodeString::new("Ab")));

    record.set_discriminant(ExperienceLevel::Master).unwrap();
    record.value_mut().unwrap().downcast_mut::<HLAinteger32BE>().unwrap().0 = 4;
    assert_eq!(record.to_bytes().as_deref(), Ok(&[0u8, 0, 0, 5, 0, 0, 0, 4][..]));
}

#[test]
fn variant_record_without_variant_cannot_be_encoded() {
    let mut record = HLAvariantRecord::new(HLAinteger32BE(0));
    assert_eq!(record.to_bytes(), Err(EncoderError::NoVariantForDiscriminant));
    assert_eq!(record.encoded_length(), Err(EncoderError::NoVariantForDiscriminant));
    record.set_variant(HLAinteger32BE(1), HLAoctet(5)).unwrap();
    assert_eq!(record.to_bytes().as_deref(), Ok(&[0u8, 0, 0, 1, 5][..]));
    record.set_discriminant(HLAinteger32BE(2)).unwrap();
    assert_eq!(record.to_bytes(), Err(EncoderError::NoVariantForDiscriminant));
    assert_eq!(record.value().err(), Some(EncoderError::NoVariantForDiscriminant));
    assert!(record.value_mut().is_err());

    // A failed append leaves the buffer as it was, also when the failure is deep inside.
    let outer = HLAfixedRecord::new().with(HLAinteger32BE(7)).with(record);
    let mut buffer = vec![1, 2, 3];
    assert_eq!(outer.append_to(&mut buffer), Err(EncoderError::NoVariantForDiscriminant));
    assert_eq!(buffer, [1, 2, 3]);
    // An element without an encoding equals nothing, not even itself.
    assert_ne!(outer, outer.clone());
}

#[test]
fn containers_check_datatypes_and_indices() {
    let mut array = HLAvariableArray::new(HLAinteger32BE(0));
    assert_eq!(
        array.push(HLAinteger32LE(1)).err(),
        Some(EncoderError::TypeMismatch { context: "element does not match the prototype of the array" })
    );
    array.push(HLAinteger32BE(1)).unwrap().push(HLAinteger32BE(2)).unwrap();
    assert_eq!(array.len(), 2);
    assert!(array.set(0, HLAoctet(1)).is_err());
    assert_eq!(array.set(2, HLAinteger32BE(3)), Err(EncoderError::IndexOutOfRange { index: 2, size: 2 }));
    array.set(1, HLAinteger32BE(3)).unwrap();
    assert_eq!(array.get_as::<HLAinteger32BE>(1), Some(&HLAinteger32BE(3)));
    assert_eq!(array.get_as::<HLAoctet>(1), None);
    assert!(array.get(2).is_none());
    assert!(array.prototype().is::<HLAinteger32BE>());
    assert_eq!(array.iter().count(), 2);

    array.resize(3);
    assert_eq!(array.to_bytes().as_deref(), Ok(&[0u8, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0][..]));
    array.resize(1);
    array.get_mut(0).unwrap().downcast_mut::<HLAinteger32BE>().unwrap().0 = 9;
    assert_eq!(array.to_bytes().as_deref(), Ok(&[0u8, 0, 0, 1, 0, 0, 0, 9][..]));
    array.clear();
    assert!(array.is_empty());

    assert!(HLAvariableArray::from_elements(HLAoctet(0), [HLAbyte(1)]).is_err());
    assert!(HLAfixedArray::from_elements(HLAoctet(0), [HLAbyte(1)]).is_err());
    let fixed = HLAfixedArray::from_elements(HLAoctet(0), [HLAoctet(1), HLAoctet(2)]).unwrap();
    assert_eq!(fixed.len(), 2);
    assert_eq!(fixed.to_bytes().as_deref(), Ok(&[1u8, 2][..]));

    let mut record = HLAfixedRecord::new();
    record.push(HLAoctet(1)).push_boxed(Box::new(HLAinteger16BE(2)));
    assert_eq!(record.len(), 2);
    assert!(!record.is_empty());
    assert!(record.set(0, HLAbyte(1)).is_err());
    assert_eq!(record.set(5, HLAoctet(1)), Err(EncoderError::IndexOutOfRange { index: 5, size: 2 }));
    record.set(0, HLAoctet(7)).unwrap();
    record.get_mut(1).unwrap().downcast_mut::<HLAinteger16BE>().unwrap().0 = 3;
    assert_eq!(record.to_bytes().as_deref(), Ok(&[7u8, 0, 0, 3][..]));
    assert_eq!(record.iter().map(|field| field.octet_boundary()).collect::<Vec<_>>(), [1, 2]);

    let mut variant = HLAvariantRecord::new(HLAoctet(0));
    assert!(variant.set_variant(HLAbyte(1), HLAoctet(1)).is_err());
    assert!(variant.set_empty_variant(HLAinteger16BE(1)).is_err());
    assert!(variant.set_discriminant(HLAinteger16BE(1)).is_err());
    assert_eq!(variant.variant_count(), 0);
}

#[test]
fn datatype_identity_is_structural() {
    let record = |a: u8| HLAfixedRecord::new().with(HLAoctet(a)).with(HLAinteger32BE(0));
    assert!(record(1).is_same_type_as(&record(2)));
    assert!(!record(1).is_same_type_as(&HLAfixedRecord::new().with(HLAoctet(1))));
    assert!(!record(1).is_same_type_as(&HLAfixedRecord::new().with(HLAbyte(1)).with(HLAinteger32BE(0))));
    assert!(!record(1).is_same_type_as(&HLAoctet(1)));
    assert!(HLAoctet(1).is_same_type_as(&HLAoctet(2)));
    assert!(!HLAoctet(1).is_same_type_as(&HLAbyte(1)));

    assert!(HLAvariableArray::new(record(0)).is_same_type_as(&HLAvariableArray::new(record(9))));
    assert!(!HLAvariableArray::new(record(0)).is_same_type_as(&HLAvariableArray::new(HLAoctet(0))));
    assert!(!HLAvariableArray::new(HLAoctet(0)).is_same_type_as(&HLAfixedArray::new(HLAoctet(0), 0)));
    assert!(HLAfixedArray::new(HLAoctet(0), 2).is_same_type_as(&HLAfixedArray::new(HLAoctet(1), 2)));
    assert!(!HLAfixedArray::new(HLAoctet(0), 2).is_same_type_as(&HLAfixedArray::new(HLAoctet(0), 3)));

    let variant = |with_second: bool| {
        let mut record = HLAvariantRecord::new(HLAoctet(0));
        record.set_variant(HLAoctet(1), HLAinteger16BE(0)).unwrap();
        if with_second {
            record.set_empty_variant(HLAoctet(2)).unwrap();
        }
        record
    };
    assert!(variant(true).is_same_type_as(&variant(true)));
    assert!(!variant(true).is_same_type_as(&variant(false)));
    assert!(!variant(true).is_same_type_as(&HLAextendableVariantRecord::new(HLAoctet(0))));

    // Equality needs the same datatype and the same encoding.
    assert_eq!(record(1), record(1));
    assert_ne!(record(1), record(2));
    let same_octets = HLAfixedRecord::new().with(HLAbyte(1)).with(HLAinteger32BE(0));
    assert_eq!(same_octets.to_bytes(), record(1).to_bytes());
    assert_ne!(same_octets, record(1));
}

#[test]
fn appended_values_are_aligned_from_their_own_start() {
    let record = HLAfixedRecord::new().with(HLAoctet(0xaa)).with(HLAinteger32BE(5));
    let mut buffer = vec![0xff];
    record.append_to(&mut buffer).unwrap();
    assert_eq!(buffer, [0xff, 0xaa, 0, 0, 0, 0, 0, 0, 5]);

    encode_into(&OctetThenInt { a: HLAoctet(1), b: HLAinteger32BE(2) }, &mut buffer).unwrap();
    assert_eq!(buffer[9..], [1, 0, 0, 0, 0, 0, 0, 2]);
}

#[test]
fn typed_values_are_data_elements() {
    // A struct declared with the macro is usable inside dynamic containers.
    let typed = IntThenOctet { a: HLAinteger32BE(5), b: HLAoctet(0xaa) };
    let mut array = HLAvariableArray::new(IntThenOctet { a: HLAinteger32BE(0), b: HLAoctet(0) });
    array.push(typed.clone()).unwrap().push(typed.clone()).unwrap();
    let bytes = array.to_bytes().unwrap();
    assert_eq!(bytes, encode_to_vec(&vec![typed.clone(), typed.clone()]));

    let mut decoded = HLAvariableArray::new(IntThenOctet { a: HLAinteger32BE(0), b: HLAoctet(0) });
    decoded.decode_slice_strict(&bytes).unwrap();
    assert_eq!(decoded.get_as::<IntThenOctet>(1), Some(&typed));

    let mut element: Box<DynElement> = Box::new(HLAinteger16BE(0));
    element.decode_slice(&[0, 9, 0xff]).unwrap();
    assert_eq!(element.downcast_ref::<HLAinteger16BE>(), Some(&HLAinteger16BE(9)));
    assert_eq!(element.decode_slice_strict(&[0, 9, 0xff]), Err(DecoderError::TrailingBytes { count: 1 }));
    let copy = element.clone();
    assert!(*copy == *element);
    assert!(copy.is::<HLAinteger16BE>());
}
