//! What decoding hostile octets costs in memory. An element count or a length comes from the sender and
//! may announce up to 2^31 - 1 elements (IEEE 1516.2 4.14.10.5); a decoder must not reserve what the
//! input cannot hold. The allocations of this test binary are counted (`stats_alloc`, a wrapper of the
//! system allocator: no `unsafe` here), and every decoder (typed, dynamic and FOM-driven) is run on
//! hostile counts and on random and mutated octets: the octets allocated while one input is decoded stay
//! within a constant plus a multiple of its length.
//!
//! One test only in this file, so that nothing else allocates while a decoder is measured. The random
//! part uses the harness of `tests/fuzz/mod.rs` (`MICRORTI_FUZZ_ITERATIONS`, `MICRORTI_FUZZ_SEED`,
//! `MICRORTI_FUZZ_CASE`).

mod fuzz;

use std::alloc::System;

use fuzz::{Campaign, Rng, mutate};
use microrti_encoding::*;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// Octets allocated while `run` executes.
fn allocated(run: impl FnOnce()) -> usize {
    let region = Region::new(GLOBAL);
    run();
    region.change().bytes_allocated
}

/// A function that decodes octets and drops the result.
type Decode = Box<dyn Fn(&[u8])>;

/// A decoder under test: its name and its function.
type Decoder = (&'static str, Decode);

/// A decoding of the codec driven by the FOM that tells what it allocated, what its budget counted, and
/// whether it failed.
#[cfg(feature = "fom")]
type Exact = Box<dyn Fn(&[u8]) -> (usize, usize, bool)>;

#[cfg(feature = "fom")]
thread_local! {
    /// The data types of every codec the decoders below are built on, each with its exact check.
    static EXACT: std::cell::RefCell<Vec<(String, Exact)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Registers the data types `names` of `codec` for the exact check: one decoding within a budget, which
/// must allocate for its value no octet that the budget did not count.
#[cfg(feature = "fom")]
fn exact(codec: &std::sync::Arc<microrti_encoding::fom::FomCodec>, names: &[&str]) {
    use microrti_encoding::fom::DecodeBudget;
    EXACT.with(|exact| {
        for name in names {
            let (codec, data_type) = (codec.clone(), (*name).to_owned());
            let check: Exact = Box::new(move |bytes: &[u8]| {
                let mut budget = DecodeBudget::for_input(bytes.len());
                let start = budget.left();
                let mut failed = false;
                let used =
                    allocated(|| failed = codec.decode_within(&data_type, bytes, &mut budget).is_err());
                (used, start - budget.left(), failed)
            });
            exact.borrow_mut().push(((*name).to_owned(), check));
        }
    });
}

/// The description of a failure: 32 KiB at most, the only allocation a budget does not count.
#[cfg(feature = "fom")]
const FAILURE: usize = 32 * 1024;

macro_rules! typed {
    ($($t:ty),+ $(,)?) => {
        vec![$((stringify!($t), Box::new(|bytes: &[u8]| {
            let _ = decode_prefix::<$t>(bytes);
            let _ = decode_from_slice_strict::<$t>(bytes);
        }) as Decode)),+]
    };
}

fn typed_decoders() -> Vec<Decoder> {
    typed![
        HLAoctet,
        HLAbyte,
        HLAboolean,
        HLAASCIIchar,
        HLAunicodeChar,
        HLAoctetPairBE,
        HLAoctetPairLE,
        HLAinteger16BE,
        HLAinteger16LE,
        HLAinteger32BE,
        HLAinteger32LE,
        HLAinteger64BE,
        HLAinteger64LE,
        HLAunsignedInteger8,
        HLAunsignedInteger16BE,
        HLAunsignedInteger16LE,
        HLAunsignedInteger32BE,
        HLAunsignedInteger32LE,
        HLAunsignedInteger64BE,
        HLAunsignedInteger64LE,
        HLAfloat32BE,
        HLAfloat32LE,
        HLAfloat64BE,
        HLAfloat64LE,
        HLAASCIIstring,
        HLAunicodeString,
        String,
        HLAopaqueData,
        HLAfederateHandle,
        HLAobjectClassHandle,
        HLAattributeHandle,
        HLAinteractionClassHandle,
        HLAparameterHandle,
        HLAobjectInstanceHandle,
        HLAdimensionHandle,
        HLAregionHandle,
        HLAtransportationTypeHandle,
        HLAmessageRetractionHandle,
        HLAlogicalTime,
        HLAlogicalTimeInterval,
        HLAtoken,
        Vec<HLAtoken>,
        Vec<HLAoctet>,
        Vec<HLAinteger64BE>,
        Vec<HLAfloat32LE>,
        Vec<String>,
        Vec<Vec<HLAinteger32BE>>,
        Vec<Vec<Vec<HLAunicodeString>>>,
        Vec<HLAopaqueData>,
        [HLAinteger16BE; 3],
        [Vec<HLAoctet>; 2],
        [[HLAfloat64BE; 2]; 2],
        Box<Vec<HLAASCIIstring>>,
    ]
}

fn dynamic_decoders() -> Vec<Decoder> {
    let mut variant = HLAvariantRecord::new(HLAoctet(0));
    variant.set_variant(HLAoctet(1), HLAvariableArray::new(HLAinteger64BE(0))).expect("a variant");
    variant.set_variant(HLAoctet(2), HLAunicodeString::new("")).expect("a variant");
    let mut extendable = HLAextendableVariantRecord::new(HLAinteger32BE(0));
    extendable
        .set_variant(HLAinteger32BE(1), HLAvariableArray::new(HLAopaqueData::default()))
        .expect("a variant");
    let record = HLAfixedRecord::new()
        .with(HLAoctet(0))
        .with(HLAvariableArray::new(HLAvariableArray::new(HLAinteger16BE(0))))
        .with(variant.clone())
        .with(extendable.clone());
    let decoders: Vec<(&'static str, Box<dyn DataElement>)> = vec![
        ("HLAvariableArray of HLAinteger64BE", Box::new(HLAvariableArray::new(HLAinteger64BE(0)))),
        ("HLAvariableArray of HLAunicodeString", Box::new(HLAvariableArray::new(HLAunicodeString::new("")))),
        (
            "HLAfixedArray of HLAvariableArray",
            Box::new(HLAfixedArray::new(HLAvariableArray::new(HLAbyte(0)), 3)),
        ),
        ("HLAvariantRecord", Box::new(variant)),
        ("HLAextendableVariantRecord", Box::new(extendable)),
        ("HLAfixedRecord", Box::new(record)),
    ];
    decoders
        .into_iter()
        .map(|(name, prototype)| {
            let decode: Decode = Box::new(move |bytes: &[u8]| {
                let mut element = prototype.clone();
                let _ = element.decode_slice(bytes);
            });
            (name, decode)
        })
        .collect()
}

#[cfg(feature = "fom")]
fn fom_decoders() -> Vec<Decoder> {
    use microrti_encoding::fom::FomCodec;
    use microrti_fom::{Fdd, parse_module};
    let restaurant =
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
            .expect("the Restaurant FOM");
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[parse_module("Restaurant.xml", &restaurant).expect("parses")]).expect("merges");
    let codec = std::sync::Arc::new(FomCodec::new(&fdd).expect("a codec"));
    let names: Vec<String> = codec.data_type_names().map(str::to_owned).collect();
    exact(&codec, &names.iter().map(String::as_str).collect::<Vec<_>>());
    names
        .into_iter()
        .map(|name| {
            let codec = codec.clone();
            let label: &'static str = Box::leak(name.clone().into_boxed_str());
            let decode: Decode = Box::new(move |bytes: &[u8]| {
                let _ = codec.decode_prefix(&name, bytes);
                let _ = codec.decode(&name, bytes);
            });
            (label, decode)
        })
        .collect()
}

#[cfg(not(feature = "fom"))]
fn fom_decoders() -> Vec<Decoder> {
    Vec::new()
}

/// Decoders of arrays whose elements take no octets: an array of them is legal on its count alone
/// (IEEE 1516.2 4.14.10.5), and what one decoding produces of them is bounded by [`MAX_EMPTY_ELEMENTS`]
/// instead of by the input. Nested arrays, records and the alternatives of extendable variant records
/// share the bound.
fn empty_element_decoders() -> Vec<Decoder> {
    let mut decoders = typed![Vec<HLAtoken>, Vec<[HLAtoken; 3]>, Vec<Vec<HLAtoken>>];
    let mut bag = HLAextendableVariantRecord::new(HLAoctet(0));
    bag.set_variant(HLAoctet(1), HLAvariableArray::new(HLAfixedRecord::new())).expect("a variant");
    let prototypes: Vec<(&'static str, Box<dyn DataElement>)> = vec![
        ("HLAvariableArray of empty HLAfixedRecord", Box::new(HLAvariableArray::new(HLAfixedRecord::new()))),
        (
            "HLAvariableArray of HLAfixedArray of empty HLAfixedRecord",
            Box::new(HLAvariableArray::new(HLAfixedArray::new(HLAfixedRecord::new(), 3))),
        ),
        ("HLAvariableArray of HLAextendableVariantRecord", Box::new(HLAvariableArray::new(bag))),
    ];
    decoders.extend(prototypes.into_iter().map(|(name, prototype)| {
        let decode: Decode = Box::new(move |bytes: &[u8]| {
            let mut element = prototype.clone();
            let _ = element.decode_slice(bytes);
        });
        (name, decode)
    }));
    decoders.extend(fom_empty_element_decoders());
    decoders
}

#[cfg(feature = "fom")]
fn fom_empty_element_decoders() -> Vec<Decoder> {
    use microrti_encoding::fom::FomCodec;
    use microrti_fom::{Fdd, parse_module};
    let module = concat!(
        r#"<?xml version="1.0" encoding="UTF-8"?><objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">"#,
        "<dataTypes><enumeratedDataTypes><enumeratedData><name>BagKind</name>",
        "<representation>HLAoctet</representation><enumerator><name>Full</name><value>1</value></enumerator>",
        "</enumeratedData></enumeratedDataTypes><arrayDataTypes>",
        "<arrayData><name>Tokens</name><dataType>HLAtoken</dataType><cardinality>Dynamic</cardinality>",
        "<encoding>HLAvariableArray</encoding></arrayData>",
        "<arrayData><name>ThreeTokens</name><dataType>HLAtoken</dataType><cardinality>3</cardinality>",
        "<encoding>HLAfixedArray</encoding></arrayData>",
        "<arrayData><name>TokenTriples</name><dataType>ThreeTokens</dataType><cardinality>Dynamic</cardinality>",
        "<encoding>HLAvariableArray</encoding></arrayData>",
        "<arrayData><name>Bundles</name><dataType>Bundle</dataType><cardinality>Dynamic</cardinality>",
        "<encoding>HLAvariableArray</encoding></arrayData>",
        "<arrayData><name>Bags</name><dataType>Bag</dataType><cardinality>Dynamic</cardinality>",
        "<encoding>HLAvariableArray</encoding></arrayData>",
        "</arrayDataTypes><fixedRecordDataTypes><fixedRecordData><name>Bundle</name>",
        "<encoding>HLAfixedRecord</encoding><field><name>A</name><dataType>HLAtoken</dataType></field>",
        "<field><name>B</name><dataType>Tokens</dataType></field></fixedRecordData></fixedRecordDataTypes>",
        "<variantRecordDataTypes><variantRecordData><name>Bag</name><discriminant>Kind</discriminant>",
        "<dataType>BagKind</dataType><alternative><enumerator>Full</enumerator><name>Content</name>",
        "<dataType>Tokens</dataType></alternative><encoding>HLAextendableVariantRecord</encoding>",
        "</variantRecordData></variantRecordDataTypes></dataTypes></objectModel>"
    );
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[parse_module("Empty.xml", module.as_bytes()).expect("parses")]).expect("merges");
    let codec = std::sync::Arc::new(FomCodec::new(&fdd).expect("a codec"));
    exact(&codec, &["Tokens", "TokenTriples", "Bundles", "Bags"]);
    ["Tokens", "TokenTriples", "Bundles", "Bags"]
        .into_iter()
        .map(|name| {
            let codec = codec.clone();
            let decode: Decode = Box::new(move |bytes: &[u8]| {
                let _ = codec.decode_prefix(name, bytes);
                let _ = codec.decode(name, bytes);
            });
            (name, decode)
        })
        .collect()
}

#[cfg(not(feature = "fom"))]
fn fom_empty_element_decoders() -> Vec<Decoder> {
    Vec::new()
}

/// Decoders of the codec driven by the FOM whose fields, alternatives and enumerators have names of
/// 4 096 octets: every one of them in a decoded value holds a copy of its name.
#[cfg(feature = "fom")]
fn long_name_decoders() -> Vec<Decoder> {
    use microrti_encoding::fom::FomCodec;
    use microrti_fom::{Fdd, parse_module};
    let long = "N".repeat(4096);
    let module = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?><objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">"#,
            "<dataTypes><enumeratedDataTypes><enumeratedData><name>Long</name>",
            "<representation>HLAoctet</representation><enumerator><name>{long}</name><value>1</value></enumerator>",
            "</enumeratedData></enumeratedDataTypes><arrayDataTypes>",
            "<arrayData><name>Wides</name><dataType>Wide</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Fulls</name><dataType>Full</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Longs</name><dataType>Long</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Choices</name><dataType>Choice</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "</arrayDataTypes><fixedRecordDataTypes>",
            "<fixedRecordData><name>Wide</name><encoding>HLAfixedRecord</encoding>",
            "<field><name>{long}</name><dataType>HLAtoken</dataType></field></fixedRecordData>",
            "<fixedRecordData><name>Full</name><encoding>HLAfixedRecord</encoding>",
            "<field><name>{long}</name><dataType>HLAoctet</dataType></field></fixedRecordData>",
            "</fixedRecordDataTypes><variantRecordDataTypes><variantRecordData><name>Choice</name>",
            "<discriminant>Kind</discriminant><dataType>Long</dataType><alternative><enumerator>{long}</enumerator>",
            "<name>{long}</name><dataType>HLAoctet</dataType></alternative><encoding>HLAvariantRecord</encoding>",
            "</variantRecordData></variantRecordDataTypes></dataTypes></objectModel>"
        ),
        long = long
    );
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[parse_module("Long.xml", module.as_bytes()).expect("parses")]).expect("merges");
    let codec = std::sync::Arc::new(FomCodec::new(&fdd).expect("a codec"));
    exact(&codec, &["Wides", "Fulls", "Longs", "Choices"]);
    ["Wides", "Fulls", "Longs", "Choices"]
        .into_iter()
        .map(|name| {
            let codec = codec.clone();
            let decode: Decode = Box::new(move |bytes: &[u8]| {
                let _ = codec.decode_prefix(name, bytes);
                let _ = codec.decode(name, bytes);
            });
            (name, decode)
        })
        .collect()
}

/// Decoders of the codec driven by the FOM for shapes that hold much per octet of input: records of a
/// one-octet enumerator, records nested eight deep around one octet, names of 20 and 30 octets on
/// one-octet values (the worst cases of the second review, beyond 128 octets per octet).
#[cfg(feature = "fom")]
fn dense_decoders() -> Vec<Decoder> {
    use microrti_encoding::fom::FomCodec;
    use microrti_fom::{Fdd, parse_module};
    let (field, enumerator) = ("f".repeat(20), "E".repeat(30));
    let mut records = String::new();
    for depth in 1..=8 {
        let inner = if depth == 1 { "HLAoctet".to_owned() } else { format!("D{}", depth - 1) };
        records.push_str(&format!(
            "<fixedRecordData><name>D{depth}</name><encoding>HLAfixedRecord</encoding>\
             <field><name>x</name><dataType>{inner}</dataType></field></fixedRecordData>"
        ));
    }
    let module = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?><objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">"#,
            "<dataTypes><basicDataRepresentations><basicData><name>W128</name><size>128</size>",
            "<interpretation>A wide number</interpretation><endian>Big</endian></basicData>",
            "</basicDataRepresentations><enumeratedDataTypes>",
            "<enumeratedData><name>K</name><representation>HLAoctet</representation>",
            "<enumerator><name>e</name><value>1</value></enumerator></enumeratedData>",
            "<enumeratedData><name>Status</name><representation>HLAoctet</representation>",
            "<enumerator><name>{enumerator}</name><value>1</value></enumerator></enumeratedData>",
            "</enumeratedDataTypes><arrayDataTypes>",
            "<arrayData><name>Holders</name><dataType>Holder</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Deeps</name><dataType>D8</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Statuses</name><dataType>Named</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Wides128</name><dataType>W128</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "<arrayData><name>Notes</name><dataType>Note</dataType><cardinality>Dynamic</cardinality>",
            "<encoding>HLAvariableArray</encoding></arrayData>",
            "</arrayDataTypes><fixedRecordDataTypes>",
            "<fixedRecordData><name>Note</name><encoding>HLAfixedRecord</encoding>",
            "<field><name>t</name><dataType>HLAASCIIstring</dataType></field></fixedRecordData>",
            "<fixedRecordData><name>Holder</name><encoding>HLAfixedRecord</encoding>",
            "<field><name>f</name><dataType>K</dataType></field></fixedRecordData>",
            "<fixedRecordData><name>Named</name><encoding>HLAfixedRecord</encoding>",
            "<field><name>{field}</name><dataType>Status</dataType></field></fixedRecordData>",
            "{records}</fixedRecordDataTypes></dataTypes></objectModel>"
        ),
        enumerator = enumerator,
        field = field,
        records = records
    );
    let mut fdd = Fdd::with_standard_mim();
    fdd.merge(&[parse_module("Dense.xml", module.as_bytes()).expect("parses")]).expect("merges");
    let codec = std::sync::Arc::new(FomCodec::new(&fdd).expect("a codec"));
    exact(&codec, &["Holders", "Deeps", "Statuses", "Wides128", "Notes"]);
    ["Holders", "Deeps", "Statuses", "Wides128", "Notes"]
        .into_iter()
        .map(|name| {
            let codec = codec.clone();
            let decode: Decode = Box::new(move |bytes: &[u8]| {
                let _ = codec.decode_prefix(name, bytes);
                let _ = codec.decode(name, bytes);
            });
            (name, decode)
        })
        .collect()
}

/// What a value of the codec driven by the FOM may take, for the two decodings of each decoder here:
/// its `DecodeBudget` (`MAX_VALUE_OCTETS` plus `MAX_VALUE_OCTETS_PER_OCTET` per octet of input) each,
/// and the description of a failure, 32 KiB at most.
#[cfg(feature = "fom")]
fn value_budget(len: usize) -> usize {
    2 * (microrti_encoding::fom::DecodeBudget::for_input(len).limit() + 32 * 1024)
}

/// Hostile counts: the largest count, counts just above what follows, a negative count, at the start
/// and after a few octets, followed by little.
fn hostile_counts() -> Vec<Vec<u8>> {
    let mut inputs = Vec::new();
    for count in [0x7fff_ffffu32, 0x7fff_fff0, 0x0100_0000, 0x0000_ffff, 0x8000_0000, 0xffff_ffff, 17] {
        for prefix in [0usize, 1, 4, 8] {
            for tail in [0usize, 3, 16, 64] {
                let mut input = vec![0u8; prefix];
                input.extend_from_slice(&count.to_be_bytes());
                input.extend(std::iter::repeat_n(0x7f, tail));
                inputs.push(input);
            }
        }
    }
    // Counts nested in counts.
    let mut nested = Vec::new();
    for _ in 0..16 {
        nested.extend_from_slice(&0x7fff_ffffu32.to_be_bytes());
    }
    inputs.push(nested);
    inputs
}

/// Most a decoder may allocate for an input of `len` octets: a fixed allowance (one bounded reservation
/// made before the elements are seen is 64 KiB at most in this crate) and a share per octet for what the
/// octets really hold (an element takes at least one octet of input, and some dozens of octets of memory:
/// `Value`, `String`, the boxes of the dynamic elements).
fn allowance(len: usize) -> usize {
    64 * 1024 + 128 * len
}

/// What the elements without octets may cost on top of [`allowance`]: one decoding produces at most
/// [`MAX_EMPTY_ELEMENTS`] of them, each a few dozen octets of memory (a `Value` of 32 octets, a box of the
/// dynamic layer and its place in the array, doubled by the growth of the array that holds them), and
/// each decoder here decodes its input twice.
const EMPTY_ELEMENTS_ALLOWANCE: usize = MAX_EMPTY_ELEMENTS * 128;

/// Random octets whose 32-bit words are small numbers half of the time.
fn random_input(rng: &mut Rng) -> Vec<u8> {
    let len = rng.size(512);
    let mut input = rng.bytes(len);
    for at in (0..input.len()).step_by(4) {
        if rng.one_in(2) {
            input[at] = 0;
            if at + 3 < input.len() {
                input[at + 1] = 0;
                input[at + 2] = 0;
                input[at + 3] = rng.below(5) as u8;
            }
        }
    }
    input
}

#[test]
fn decoding_allocates_in_proportion_to_the_input_not_to_its_counts() {
    let mut decoders = typed_decoders();
    decoders.extend(dynamic_decoders());
    decoders.extend(fom_decoders());
    // A reservation of 2^31 elements of any size is far above the allowance: the witness works.
    let witness = allocated(|| drop(Vec::<u8>::with_capacity(1 << 31)));
    assert!(witness > allowance(64), "the allocations are not counted: {witness}");

    let mut most = 0;
    for input in hostile_counts() {
        for (name, decode) in &decoders {
            let used = allocated(|| decode(&input));
            assert!(
                used <= allowance(input.len()),
                "{name}: {used} octets for {} octets of input",
                input.len()
            );
            most = most.max(used);
        }
    }
    eprintln!("encoding-allocation: hostile counts cost at most {most} octets");

    // Elements without octets: a constant more, whatever the counts announce.
    let empty_decoders = empty_element_decoders();
    let mut most = 0;
    for input in hostile_counts() {
        for (name, decode) in &empty_decoders {
            let used = allocated(|| decode(&input));
            assert!(
                used <= allowance(input.len()) + EMPTY_ELEMENTS_ALLOWANCE,
                "{name}: {used} octets for {} octets of input",
                input.len()
            );
            most = most.max(used);
        }
    }
    eprintln!("encoding-allocation: elements without octets cost at most {most} octets");

    // Long names: a constant and a share of the input more, whatever the counts announce. Without the
    // bound on names, 4 octets announcing 32 768 empty records of a 4 096-octet field name cost 134 MB.
    #[cfg(feature = "fom")]
    {
        let long_decoders = long_name_decoders();
        let mut inputs = hostile_counts();
        let mut ones = 4096u32.to_be_bytes().to_vec();
        ones.extend([1; 8192]);
        inputs.push(ones);
        inputs.push(32_768u32.to_be_bytes().to_vec());
        let mut most = 0;
        for input in &inputs {
            for (name, decode) in &long_decoders {
                let used = allocated(|| decode(input));
                let bound = value_budget(input.len());
                assert!(used <= bound, "{name}: {used} octets for {} octets of input", input.len());
                most = most.max(used);
            }
        }
        eprintln!("encoding-allocation: long names cost at most {most} octets");

        // Dense shapes: 100 000 elements of one octet each, and hostile counts.
        let dense = dense_decoders();
        let mut inputs = hostile_counts();
        let mut ones = 100_000u32.to_be_bytes().to_vec();
        ones.extend([1; 100_000]);
        inputs.push(ones);
        // 20 000 numbers of 128 bits; 20 000 records of a text of one character (count, character, padding).
        let mut wides = 20_000u32.to_be_bytes().to_vec();
        wides.extend([7; 20_000 * 16]);
        inputs.push(wides);
        let mut notes = 20_000u32.to_be_bytes().to_vec();
        for _ in 0..20_000 {
            notes.extend([0, 0, 0, 1, b'a', 0, 0, 0]);
        }
        inputs.push(notes);
        let mut most = (0, 0);
        for input in &inputs {
            for (name, decode) in &dense {
                let used = allocated(|| decode(input));
                let bound = value_budget(input.len());
                assert!(used <= bound, "{name}: {used} octets for {} octets of input", input.len());
                most = most.max((used, input.len()));
            }
        }
        eprintln!("encoding-allocation: dense shapes cost at most {} octets for {} octets", most.0, most.1);

        // Exactly what the budget counts: every data type of every codec above, on all these inputs. A
        // part allocated and not counted (a wide number, a short text reserved larger than it is) shows.
        let mut all = hostile_counts();
        all.extend(inputs);
        let mut checked = 0;
        EXACT.with(|exact| {
            for (name, check) in exact.borrow().iter() {
                for input in &all {
                    let (used, counted, failed) = check(input);
                    let allowed = counted + if failed { FAILURE } else { 0 };
                    assert!(
                        used <= allowed,
                        "{name}: {used} octets allocated, {counted} counted, failed: {failed}"
                    );
                    checked += 1;
                }
            }
        });
        eprintln!("encoding-allocation: {checked} decodings allocate what their budget counts");
    }

    // Random and mutated octets: counts are small often enough for decoding to get far. The inputs to
    // mutate are drawn before the campaign, so that every case depends on its number alone.
    let mut drawer = Rng::new(0x0a11_0ca7_e5ee_d500);
    let seeds: Vec<Vec<u8>> = (0..256).map(|_| random_input(&mut drawer)).collect();
    let mut worst = (0usize, 0usize, "");
    let report = Campaign::new("encoding-allocation", 20000).run(|rng: &mut Rng, _| {
        let mut input = if rng.one_in(2) {
            let mut input = rng.pick(&seeds).clone();
            mutate(rng, &mut input);
            input
        } else {
            random_input(rng)
        };
        if rng.one_in(8) && input.len() >= 4 {
            let at = rng.below(input.len() - 3);
            input[at..at + 4].copy_from_slice(&0x7fff_ffffu32.to_be_bytes());
        }
        let (name, decode) = &decoders[rng.below(decoders.len())];
        let used = allocated(|| decode(&input));
        assert!(used <= allowance(input.len()), "{name}: {used} octets for {} octets of input", input.len());
        if used > worst.0 {
            worst = (used, input.len(), name);
        }
        // The same input for a data type of the codec driven by the FOM: what it allocates is counted.
        #[cfg(feature = "fom")]
        EXACT.with(|exact| {
            let exact = exact.borrow();
            let (name, check) = &exact[rng.below(exact.len())];
            let (used, counted, failed) = check(&input);
            let allowed = counted + if failed { FAILURE } else { 0 };
            assert!(used <= allowed, "{name}: {used} octets allocated, {counted} counted, failed: {failed}");
        });
    });
    eprintln!(
        "encoding-allocation: {} inputs over {} decoders; most allocated: {} octets for {} octets ({})",
        report.cases,
        decoders.len(),
        worst.0,
        worst.1,
        worst.2
    );
}
