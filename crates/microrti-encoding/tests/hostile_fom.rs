//! The FOM-driven codec under hostile input generated in mass: every data type of the MIM and of the
//! modules of the repository decoded from random and mutated octets, attribute and parameter values of
//! every class, and codecs built from FDDs whose data type tables were damaged (cycles, unknown or
//! wrong kinds of types, huge cardinalities and sizes). Nothing panics; a decoding fails with a decoding
//! error at an offset inside the input; what decodes has a stable encoding; a codec that cannot be built
//! says why.
//!
//! The campaigns use the harness of `tests/fuzz/mod.rs` (`MICRORTI_FUZZ_ITERATIONS`, `MICRORTI_FUZZ_SEED`,
//! `MICRORTI_FUZZ_CASE`).
#![cfg(feature = "fom")]

use crate::fuzz;

use fuzz::{Campaign, Rng, mutate};
use microrti_encoding::DecoderError;
use microrti_encoding::fom::{CodecError, FomCodec, Reason};
use microrti_fom::{AttributeId, Fdd, FomModule, ParameterId, parse_module};

fn module(relative: &str) -> FomModule {
    let path = format!("{}/../../{relative}", env!("CARGO_MANIFEST_DIR"));
    let content = std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"));
    parse_module(relative, &content).unwrap_or_else(|error| panic!("{error}"))
}

/// The FDDs of the repository: the MIM alone and with each set of modules. (The Restaurant SOM does not
/// merge with the FOM, whose dimensions it defines otherwise, and needs it for its data types.)
fn fdds() -> Vec<(&'static str, Fdd)> {
    let sets: [(&str, &[&str]); 5] = [
        ("MIM", &[]),
        ("Restaurant", &["fom/RestaurantFOMmodule-2025.xml", "fom/RestaurantExtensionFOMmodule-2025.xml"]),
        ("Chat", &["crates/microrti-examples/fom/Chat.xml"]),
        ("Interop", &["crates/microrti-examples/fom/Interop.xml"]),
        ("Interop 2010", &["crates/microrti-examples/fom/Interop-2010.xml"]),
    ];
    sets.into_iter()
        .map(|(name, files)| {
            let mut fdd = Fdd::with_standard_mim();
            let modules: Vec<FomModule> = files.iter().map(|file| module(file)).collect();
            fdd.merge(&modules).unwrap_or_else(|error| panic!("{name}: {error}"));
            (name, fdd)
        })
        .collect()
}

/// Random octets whose 32-bit words are small numbers often enough for counts, lengths and
/// discriminants to be believed.
fn octets(rng: &mut Rng) -> Vec<u8> {
    let len = rng.size(160);
    let mut bytes = rng.bytes(len);
    for at in (0..bytes.len()).step_by(4) {
        if rng.one_in(2) && at + 3 < bytes.len() {
            bytes[at..at + 3].fill(0);
            bytes[at + 3] = rng.below(4) as u8;
        }
    }
    bytes
}

/// Decodes `bytes` as `data_type` and checks the outcome; returns whether it decoded.
fn decode_one(codec: &FomCodec, data_type: &str, bytes: &[u8]) -> bool {
    let outcome = match codec.decode_prefix(data_type, bytes) {
        Ok((value, used)) => {
            assert!(used <= bytes.len(), "{data_type}");
            let _ = value.to_string();
            if let Ok(canonical) = codec.encode(data_type, &value) {
                match codec.decode(data_type, &canonical) {
                    Ok(again) => {
                        assert_eq!(codec.encode(data_type, &again).as_ref(), Ok(&canonical), "{data_type}")
                    }
                    // The one known exception (`ByteReader::read_count`): elements without content are
                    // decoded only while their count does not exceed the octets that follow it, which
                    // the input had and the canonical encoding has not.
                    Err(error) => assert!(
                        matches!(
                            error.reason(),
                            Some(Reason::Decoder(DecoderError::CountExceedsInput { .. }))
                        ),
                        "{data_type}: {error}"
                    ),
                }
            }
            true
        }
        Err(error) => {
            assert!(matches!(error, CodecError::Decode(_)), "{data_type}: {error}");
            assert!(error.offset().is_some_and(|offset| offset <= bytes.len()), "{data_type}: {error}");
            assert!(!error.to_string().is_empty());
            false
        }
    };
    let _ = codec.decode(data_type, bytes);
    outcome
}

#[test]
fn every_data_type_of_the_repository_decodes_hostile_octets_without_panicking() {
    let fdds = fdds();
    let codecs: Vec<(&str, &Fdd, FomCodec, Vec<String>)> = fdds
        .iter()
        .map(|(name, fdd)| {
            let codec = FomCodec::new(fdd).unwrap_or_else(|error| panic!("{name}: {error}"));
            let types = codec.data_type_names().map(str::to_owned).collect();
            (*name, fdd, codec, types)
        })
        .collect();
    // Inputs that decode, found before the campaign with a generator of their own, so that every case
    // depends on its number alone.
    let mut finder = Rng::new(0x0f0d_ec0d_e5ee_d500);
    let mut seeds: Vec<Vec<u8>> = Vec::new();
    for _ in 0..50_000 {
        let (_, _, codec, types) = &codecs[finder.below(codecs.len())];
        let bytes = octets(&mut finder);
        if codec.decode_prefix(finder.pick(types.as_slice()).as_str(), &bytes).is_ok() {
            seeds.push(bytes);
            if seeds.len() == 512 {
                break;
            }
        }
    }
    let mut decoded = 0usize;
    let report = Campaign::new("encoding-fom-types", 30_000).run(|rng, _| {
        let (_, fdd, codec, types) = &codecs[rng.below(codecs.len())];
        let mut bytes = if !seeds.is_empty() && rng.one_in(2) {
            let mut bytes = rng.pick(&seeds).clone();
            mutate(rng, &mut bytes);
            bytes
        } else {
            octets(rng)
        };
        if rng.one_in(10) && bytes.len() >= 4 {
            let at = rng.below(bytes.len() - 3);
            bytes[at..at + 4]
                .copy_from_slice(&rng.pick(&[0x7fff_ffffu32, 0x8000_0000, 0xffff_ffff]).to_be_bytes());
        }
        let data_type = rng.pick(types);
        if decode_one(codec, data_type, &bytes) {
            decoded += 1;
        }
        // The values of a class at once, with handles that exist and some that do not.
        if rng.one_in(4) {
            let attributes = fdd.attributes().len() as u32;
            let values: Vec<(AttributeId, Vec<u8>)> = (0..rng.below(4))
                .map(|_| (AttributeId(rng.below(attributes as usize + 3) as u32), octets(rng)))
                .collect();
            let class = fdd.object_class_by_name("HLAobjectRoot").expect("the root");
            let _ = codec.decode_attributes(class, values.iter().map(|(id, bytes)| (*id, bytes.as_slice())));
            let parameters = fdd.parameters().len() as u32;
            let values: Vec<(ParameterId, Vec<u8>)> = (0..rng.below(4))
                .map(|_| (ParameterId(rng.below(parameters as usize + 3) as u32), octets(rng)))
                .collect();
            for class in fdd.interaction_classes().iter().take(3) {
                let _ = codec
                    .decode_parameters(class.id, values.iter().map(|(id, bytes)| (*id, bytes.as_slice())));
            }
            for (id, bytes) in values {
                let _ = codec.decode_parameter(id, &bytes);
            }
        }
    });
    eprintln!("encoding-fom-types: {decoded} of {} inputs decoded", report.cases);
    if report.cases >= 5000 {
        assert!(decoded > report.cases as usize / 10, "only {decoded} inputs decoded");
    }
}

/// Values for the columns of the data type tables that make a codec hard to build.
const HOSTILE_COLUMNS: [&str; 18] = [
    "HLAinteger32BE",
    "HLAoctet",
    "HLAtoken",
    "HLAunicodeString",
    "Dynamic",
    "4000000000",
    "0",
    "[0..4294967295]",
    "1000000,1000000",
    "HLAvariableArray",
    "HLAfixedArray",
    "HLAvariantRecord",
    "HLAextendableVariantRecord",
    "HLAother",
    "4294967295",
    "Big",
    "Little",
    "64",
];

/// The data type tables of the Restaurant FOM with columns replaced: by hostile values, or by the names
/// of other data types of the module (which makes cycles and references of the wrong kind).
fn damaged_restaurant(rng: &mut Rng, text: &str, names: &[String]) -> String {
    const COLUMNS: [&str; 8] =
        ["dataType", "representation", "cardinality", "encoding", "size", "endian", "discriminant", "value"];
    let start = text.find("<dataTypes>").unwrap_or(0);
    let mut text = text.to_owned();
    for _ in 0..rng.below(6) + 1 {
        let column = *rng.pick(&COLUMNS);
        let open = format!("<{column}>");
        let close = format!("</{column}>");
        let positions: Vec<usize> = text[start..].match_indices(&open).map(|(at, _)| at + start).collect();
        if positions.is_empty() {
            continue;
        }
        let at = *rng.pick(&positions) + open.len();
        let Some(end) = text[at..].find(&close).map(|end| end + at) else { continue };
        let value =
            if rng.one_in(2) { rng.pick(&HOSTILE_COLUMNS).to_string() } else { rng.pick(names).clone() };
        text.replace_range(at..end, &value);
    }
    text
}

#[test]
fn codecs_of_damaged_data_type_tables_are_built_or_refused_without_panicking() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");
    let text = std::fs::read_to_string(path).expect("the Restaurant FOM");
    let restaurant = parse_module("Restaurant.xml", text.as_bytes()).expect("parses");
    let mut names: Vec<String> =
        restaurant.data_types().iter().map(|data_type| data_type.name().to_owned()).collect();
    names.extend(["HLAASCIIstring", "HLAboolean", "HLAinteger64BE"].map(str::to_owned));
    let (mut merged, mut built) = (0, 0);
    let report = Campaign::new("encoding-fom-codecs", 600).run(|rng, _| {
        let damaged = damaged_restaurant(rng, &text, &names);
        let Ok(module) = parse_module("Damaged.xml", damaged.as_bytes()) else { return };
        let mut fdd = Fdd::with_standard_mim();
        if fdd.merge(&[module]).is_err() {
            return;
        }
        merged += 1;
        match FomCodec::new(&fdd) {
            Ok(codec) => {
                built += 1;
                let types: Vec<String> = codec.data_type_names().map(str::to_owned).collect();
                for data_type in &types {
                    for _ in 0..3 {
                        decode_one(&codec, data_type, &octets(rng));
                    }
                }
            }
            Err(error) => assert!(!error.to_string().is_empty()),
        }
    });
    eprintln!("encoding-fom-codecs: {merged} damaged FDDs merged, {built} codecs built, of {}", report.cases);
    if report.cases >= 200 {
        assert!(built > report.cases as usize / 20, "only {built} codecs built");
    }
}
