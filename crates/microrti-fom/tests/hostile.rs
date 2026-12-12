//! Hostile FOM modules generated in mass: mutations of the modules of the repository (octets, elements,
//! values, type references that make cycles, deep nesting, entities, huge tables) and documents built
//! from the OMT grammar with names that collide. Reading fails with a typed error (`ErrorReadingFOM`,
//! `InvalidFOM`, `InconsistentFOM`), never panics; a merge that fails leaves the FDD as it was; what is
//! merged can be written as XML and read again; and no input takes long.
//!
//! The campaigns use the harness of `tests/fuzz/mod.rs` (`MICRORTI_FUZZ_ITERATIONS`,
//! `MICRORTI_FUZZ_SEED`, `MICRORTI_FUZZ_CASE`); the slowest input of each campaign is reported.

use crate::fuzz;

use std::time::{Duration, Instant};

use fuzz::{Campaign, Rng, mutate};
use microrti_core::ExceptionKind;
use microrti_fom::{Fdd, FomError, parse_mim, parse_module};

fn repository_file(relative: &str) -> Vec<u8> {
    let path = format!("{}/../../{relative}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// The modules of the repository, seeds of the mutations.
fn seeds() -> Vec<(&'static str, String)> {
    [
        "fom/RestaurantFOMmodule-2025.xml",
        "fom/RestaurantExtensionFOMmodule-2025.xml",
        "fom/RestaurantSOMmodule-2025.xml",
        "fom/HLAstandardMIM-2025.xml",
        "crates/microrti-examples/fom/Chat.xml",
        "crates/microrti-examples/fom/Interop.xml",
        "crates/microrti-examples/fom/Interop-2010.xml",
    ]
    .into_iter()
    .map(|path| (path, String::from_utf8(repository_file(path)).expect("UTF-8 seeds")))
    .collect()
}

/// Values that make a column wrong in many ways.
const HOSTILE_VALUES: [&str; 24] = [
    "",
    "NA",
    "na",
    "HLAobjectRoot",
    "HLAinteractionRoot",
    "HLAinteger32BE",
    "HLAfloat64BE",
    "HLAoctet",
    "HLAother",
    "Dynamic",
    "[0..3]",
    "[3..0]",
    "[0..",
    "0x",
    "0xFFFFFFFFFFFFFFFFFF",
    "-1",
    "4294967296",
    "99999999999999999999999",
    "1e309",
    "a.b",
    "a:b",
    "&amp;&lt;",
    "PublishSubscribe",
    "Receive",
];

/// The element ranges `<tag>...</tag>` of `text` for one tag name, in document order of their start, as
/// found by a shallow scan (good enough to cut and paste pieces of OMT documents). One pass with a stack:
/// the documents the mutations make can be deep.
fn elements(text: &str, tag: &str) -> Vec<(usize, usize)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let opens: Vec<usize> = text.match_indices(&open).map(|(at, _)| at).collect();
    let closes: Vec<usize> = text.match_indices(&close).map(|(at, _)| at).collect();
    let (mut o, mut c) = (0, 0);
    let mut stack = Vec::new();
    let mut found = Vec::new();
    while c < closes.len() {
        if o < opens.len() && opens[o] < closes[c] {
            stack.push(opens[o]);
            o += 1;
        } else {
            if let Some(start) = stack.pop() {
                found.push((start, closes[c] + close.len()));
            }
            c += 1;
        }
    }
    found.sort_unstable();
    found
}

const TAGS: [&str; 22] = [
    "objectClass",
    "attribute",
    "interactionClass",
    "parameter",
    "dimension",
    "dimensions",
    "transportation",
    "simpleData",
    "enumeratedData",
    "enumerator",
    "arrayData",
    "fixedRecordData",
    "field",
    "variantRecordData",
    "alternative",
    "basicData",
    "name",
    "dataType",
    "cardinality",
    "encoding",
    "sharing",
    "value",
];

/// One structural mutation of an OMT document.
fn mutate_structure(rng: &mut Rng, text: &mut String) {
    let tag = *rng.pick(&TAGS);
    let found = elements(text, tag);
    if found.is_empty() {
        return;
    }
    let (start, end) = *rng.pick(&found);
    let element = text[start..end].to_owned();
    match rng.below(7) {
        // Remove the element.
        0 => text.replace_range(start..end, ""),
        // Repeat it, possibly many times (repeated names, huge tables).
        1 => {
            // Up to a few megabytes: a huge table, not a test of the generator's patience.
            let times = if rng.one_in(8) {
                (4_000_000 / element.len().max(1)).clamp(1, 2000)
            } else {
                rng.below(3) + 1
            };
            text.insert_str(end, &element.repeat(times));
        }
        // Give it a hostile or a borrowed value.
        2 | 3 => {
            let open = tag.len() + 2;
            let value = if rng.one_in(2) {
                rng.pick(&HOSTILE_VALUES).to_string()
            } else {
                // The value of another element of the same kind: type cycles, references to the wrong kind.
                let (other_start, other_end) = *rng.pick(&found);
                text[other_start + open..other_end - open - 1].to_owned()
            };
            if end - start > 2 * open && !value.contains('<') {
                text.replace_range(start + open..end - open - 1, &value);
            }
        }
        // Move it somewhere else in the document.
        4 => {
            let other_tag = *rng.pick(&TAGS);
            let targets = elements(text, other_tag);
            if targets.is_empty() {
                return;
            }
            let target = *rng.pick(&targets);
            text.replace_range(start..end, "");
            let at = target.0.min(text.len());
            if text.is_char_boundary(at) {
                text.insert_str(at, &element);
            }
        }
        // Nest it in itself, deeply.
        5 => {
            let depth = *rng.pick(&[2usize, 50, 200, 3000]);
            let open = format!("<{tag}><name>N</name>");
            let close = format!("</{tag}>");
            let nested = format!("{}{element}{}", open.repeat(depth), close.repeat(depth));
            text.replace_range(start..end, &nested);
        }
        // Wrap it in unknown elements.
        _ => {
            let depth = *rng.pick(&[1usize, 100, 5000]);
            let nested =
                format!("{}{element}{}", "<x:u xmlns:x=\"urn:x\">".repeat(depth), "</x:u>".repeat(depth));
            text.replace_range(start..end, &nested);
        }
    }
}

/// Prologues and constructs that XML readers have trouble with.
fn mutate_prologue(rng: &mut Rng, text: &mut String) {
    let body_start = text.find("<objectModel").unwrap_or(0);
    let body = text[body_start..].to_owned();
    let prologue = match rng.below(8) {
        0 => "<?xml version=\"1.0\"?><!DOCTYPE objectModel [<!ENTITY a \"aaaaaaaaaa\"><!ENTITY b \"&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;\"><!ENTITY c \"&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;\">]>".to_owned(),
        1 => "<?xml version=\"1.0\"?><!DOCTYPE objectModel SYSTEM \"file:///etc/passwd\">".to_owned(),
        2 => "<?xml version=\"1.0\" encoding=\"UTF-16\"?>".to_owned(),
        3 => "<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>".to_owned(),
        4 => "<?xml version=\"1.1\"?>".to_owned(),
        5 => "\u{feff}<?xml version=\"1.0\"?>".to_owned(),
        6 => "<?xml version=\"1.0\"?><!-- ".to_owned() + &"-".repeat(rng.below(3)) + " -->",
        _ => "<?xml version=\"1.0\" encoding=\"EBCDIC\"?>".to_owned(),
    };
    *text = prologue + &body;
    if rng.one_in(3) {
        // A character reference somewhere: valid, out of range or forbidden.
        let reference =
            *rng.pick(&["&#x10FFFF;", "&#0;", "&#xD800;", "&#65;", "&unknown;", "&#99999999999;"]);
        let names = elements(text, "name");
        if let Some((start, _)) = names.get(rng.below(names.len().max(1))) {
            text.insert_str(start + 6, reference);
        }
    }
}

/// A hostile variant of one of the seeds.
fn mutated_module(rng: &mut Rng, seeds: &[(&str, String)]) -> Vec<u8> {
    let (_, seed) = rng.pick(seeds);
    let mut text = seed.clone();
    for _ in 0..rng.below(3) + 1 {
        if text.len() > 8_000_000 {
            break;
        }
        match rng.below(10) {
            0 => mutate_prologue(rng, &mut text),
            1 | 2 => {
                let mut bytes = text.into_bytes();
                mutate(rng, &mut bytes);
                return bytes;
            }
            _ => mutate_structure(rng, &mut text),
        }
    }
    text.into_bytes()
}

// --- documents from the OMT grammar ----------------------------------------------------------------------

const NAMES: [&str; 8] = ["A", "B", "C", "HLAobjectRoot", "HLAinteractionRoot", "NA", "a.b", "D"];
const TYPES: [&str; 10] =
    ["A", "B", "C", "HLAinteger32BE", "HLAunicodeString", "HLAoctet", "HLAboolean", "NA", "HLAtoken", "X"];

struct Writer<'a> {
    rng: &'a mut Rng,
    out: String,
}

impl Writer<'_> {
    fn name(&mut self) -> &'static str {
        NAMES[self.rng.below(NAMES.len())]
    }

    fn data_type(&mut self) -> &'static str {
        TYPES[self.rng.below(TYPES.len())]
    }

    fn element(&mut self, tag: &str, value: &str) {
        if !self.rng.one_in(10) {
            self.out.push_str(&format!("<{tag}>{value}</{tag}>"));
        }
    }

    fn class(&mut self, tag: &str, member: &str, depth: usize) {
        self.out.push_str(&format!("<{tag}>"));
        let name = self.name();
        self.element("name", name);
        if self.rng.one_in(2) {
            let sharing = *self.rng.pick(&["PublishSubscribe", "Publish", "Subscribe", "Neither", "x"]);
            self.element("sharing", sharing);
        }
        if tag == "interactionClass" && self.rng.one_in(2) {
            self.element("transportation", "HLAreliable");
            self.element("order", "TimeStamp");
        }
        for _ in 0..self.rng.below(3) {
            self.out.push_str(&format!("<{member}>"));
            let name = self.name();
            self.element("name", name);
            let data_type = self.data_type();
            self.element("dataType", data_type);
            let transportation = *self.rng.pick(&["HLAreliable", "HLAbestEffort", "Other", ""]);
            self.element("transportation", transportation);
            let order = *self.rng.pick(&["Receive", "TimeStamp", "x"]);
            self.element("order", order);
            self.out.push_str(&format!("</{member}>"));
        }
        if depth < 4 {
            for _ in 0..self.rng.below(3) {
                self.class(tag, member, depth + 1);
            }
        }
        self.out.push_str(&format!("</{tag}>"));
    }

    fn data_types(&mut self) {
        self.out.push_str("<dataTypes>");
        let kinds = ["simpleData", "enumeratedData", "arrayData", "fixedRecordData", "variantRecordData"];
        self.out.push_str("<basicDataRepresentations><basicData><name>X</name><size>");
        let size = *self.rng.pick(&["32", "0", "4294967295", "-8", "x"]);
        self.out.push_str(size);
        self.out.push_str("</size><endian>Big</endian></basicData></basicDataRepresentations>");
        for kind in kinds {
            if self.rng.one_in(3) {
                continue;
            }
            let plural = match kind {
                "simpleData" => "simpleDataTypes",
                "enumeratedData" => "enumeratedDataTypes",
                "arrayData" => "arrayDataTypes",
                "fixedRecordData" => "fixedRecordDataTypes",
                _ => "variantRecordDataTypes",
            };
            self.out.push_str(&format!("<{plural}>"));
            for _ in 0..self.rng.below(3) + 1 {
                self.out.push_str(&format!("<{kind}>"));
                let name = self.data_type();
                self.element("name", name);
                let representation = self.data_type();
                match kind {
                    "simpleData" => self.element("representation", representation),
                    "enumeratedData" => {
                        self.element("representation", representation);
                        for value in 0..self.rng.below(4) {
                            let name = self.name();
                            let number = (*self.rng.pick(&["0", "1", "-1", "0x10", "x"])).to_owned();
                            let number = if number == "0" { value.to_string() } else { number };
                            self.out.push_str(&format!(
                                "<enumerator><name>{name}</name><value>{number}</value></enumerator>"
                            ));
                        }
                    }
                    "arrayData" => {
                        let element = self.data_type();
                        self.element("dataType", element);
                        let cardinality = *self.rng.pick(&["Dynamic", "3", "[1..2]", "0", "4000000000", "x"]);
                        self.element("cardinality", cardinality);
                        let encoding = *self.rng.pick(&["HLAvariableArray", "HLAfixedArray", "x"]);
                        self.element("encoding", encoding);
                    }
                    "fixedRecordData" => {
                        self.element("encoding", "HLAfixedRecord");
                        for _ in 0..self.rng.below(3) {
                            let name = self.name();
                            let field_type = self.data_type();
                            self.out.push_str(&format!(
                                "<field><name>{name}</name><dataType>{field_type}</dataType></field>"
                            ));
                        }
                    }
                    _ => {
                        let discriminant = self.data_type();
                        self.element("discriminant", "D");
                        self.element("dataType", discriminant);
                        let encoding = *self.rng.pick(&["HLAvariantRecord", "HLAextendableVariantRecord"]);
                        self.element("encoding", encoding);
                        for _ in 0..self.rng.below(3) {
                            let enumerator = *self.rng.pick(&["A", "B", "HLAother", "[A..B]", "x"]);
                            let name = self.name();
                            let alternative_type = self.data_type();
                            self.out.push_str(&format!(
                                "<alternative><enumerator>{enumerator}</enumerator><name>{name}</name><dataType>{alternative_type}</dataType></alternative>"
                            ));
                        }
                    }
                }
                self.out.push_str(&format!("</{kind}>"));
            }
            self.out.push_str(&format!("</{plural}>"));
        }
        self.out.push_str("</dataTypes>");
    }

    fn document(mut self) -> Vec<u8> {
        self.out.push_str(
            "<?xml version=\"1.0\"?><objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\">",
        );
        if self.rng.one_in(2) {
            self.out.push_str("<objects>");
            self.class("objectClass", "attribute", 0);
            self.out.push_str("</objects>");
        }
        if self.rng.one_in(2) {
            self.out.push_str("<interactions>");
            self.class("interactionClass", "parameter", 0);
            self.out.push_str("</interactions>");
        }
        if self.rng.one_in(2) {
            self.out.push_str("<dimensions>");
            for _ in 0..self.rng.below(3) {
                let name = self.name();
                let upper = *self.rng.pick(&["10", "0", "-1", "4294967296", "x"]);
                let value = *self.rng.pick(&["[0..1)", "5", "[3)", "[9..2)", "x"]);
                self.out.push_str(&format!(
                    "<dimension><name>{name}</name><dataType>HLAinteger32BE</dataType><upperBound>{upper}</upperBound><normalization>linear</normalization><value>{value}</value></dimension>"
                ));
            }
            self.out.push_str("</dimensions>");
        }
        if self.rng.one_in(2) {
            self.out.push_str("<transportations><transportation><name>");
            let name = self.name();
            self.out.push_str(name);
            let reliable = *self.rng.pick(&["Yes", "No", "x"]);
            self.out.push_str(&format!(
                "</name><reliable>{reliable}</reliable></transportation></transportations>"
            ));
        }
        if self.rng.one_in(2) {
            self.data_types();
        }
        self.out.push_str("</objectModel>");
        self.out.into_bytes()
    }
}

// --- the checks ------------------------------------------------------------------------------------------

/// Reads one hostile document as a FOM module and, when it is one, merges it on top of `base`. Returns
/// whether the merge succeeded.
fn read_and_merge(bytes: &[u8], base: &Fdd) -> bool {
    let module = match parse_module("hostile.xml", bytes) {
        Ok(module) => module,
        Err(error) => {
            assert!(
                matches!(error.kind(), ExceptionKind::ErrorReadingFOM | ExceptionKind::InvalidFOM),
                "{error}"
            );
            assert!(matches!(error, FomError::ErrorReading { .. } | FomError::Invalid { .. }), "{error:?}");
            return false;
        }
    };
    let mut fdd = base.clone();
    match fdd.merge(&[module]) {
        Ok(_) => {
            // What was merged is written as one document and read again (MOM HLAcurrentFDD, 4.1.4.2).
            let written = fdd.to_xml();
            if let Err(error) = parse_module("written.xml", written.as_bytes()) {
                panic!("the FDD that was merged cannot be read back: {error}\n{written}");
            }
            true
        }
        Err(error) => {
            assert!(
                matches!(
                    error.kind(),
                    ExceptionKind::InconsistentFOM
                        | ExceptionKind::InvalidFOM
                        | ExceptionKind::ErrorReadingFOM
                ),
                "{error}"
            );
            assert!(fdd == *base, "a merge that failed changed the FDD: {error}");
            false
        }
    }
}

/// The longest one input may take. Generous: the largest inputs hold thousands of repeated elements,
/// and the suite may run on a loaded machine.
const SLOW: Duration = Duration::from_secs(10);

#[test]
fn mutated_modules_are_refused_with_a_typed_error_and_never_take_long() {
    let seeds = seeds();
    let base = Fdd::with_standard_mim();
    let restaurant = {
        let mut fdd = base.clone();
        fdd.merge(&[parse_module("Restaurant.xml", seeds[0].1.as_bytes()).expect("the Restaurant FOM")])
            .expect("merges");
        fdd
    };
    let mut merged = 0;
    let mut slowest = (Duration::ZERO, 0);
    let report = Campaign::new("fom-mutated", 600).run(|rng, _| {
        let bytes = mutated_module(rng, &seeds);
        let target = if rng.one_in(2) { &base } else { &restaurant };
        let started = Instant::now();
        merged += usize::from(read_and_merge(&bytes, target));
        let elapsed = started.elapsed();
        assert!(elapsed < SLOW, "{} octets took {elapsed:?}", bytes.len());
        slowest = slowest.max((elapsed, bytes.len()));
    });
    eprintln!(
        "fom-mutated: {merged} of {} merged; slowest input: {} octets read and merged in {:?}",
        report.cases, slowest.1, slowest.0
    );
    if report.cases >= 200 {
        assert!(merged > report.cases as usize / 20, "only {merged} mutated modules merged");
    }
}

#[test]
fn documents_from_the_omt_grammar_are_refused_with_a_typed_error() {
    let base = Fdd::with_standard_mim();
    let mut parsed = 0;
    let mut merged = 0;
    let report = Campaign::new("fom-grammar", 1500).run(|rng, _| {
        let bytes = Writer { rng, out: String::new() }.document();
        if parse_module("probe.xml", &bytes).is_ok() {
            parsed += 1;
        }
        let started = Instant::now();
        merged += usize::from(read_and_merge(&bytes, &base));
        assert!(started.elapsed() < SLOW);
    });
    eprintln!("fom-grammar: {parsed} parsed, {merged} merged of {}", report.cases);
    if report.cases >= 500 {
        assert!(parsed > report.cases as usize / 50, "only {parsed} documents parsed");
    }
}

#[test]
fn mutated_mims_are_refused_with_a_typed_error() {
    let seeds = seeds();
    let mim = seeds.iter().find(|(path, _)| path.contains("MIM")).expect("the MIM").1.clone();
    Campaign::new("fom-mim", 80).run(|rng, _| {
        let bytes = mutated_module(rng, &[("mim", mim.clone())]);
        match parse_mim("hostile-mim.xml", &bytes) {
            Ok(module) => match Fdd::with_mim(module) {
                Ok(fdd) => {
                    let written = fdd.to_xml();
                    assert!(parse_module("written.xml", written.as_bytes()).is_ok());
                }
                Err(error) => assert!(
                    matches!(error.kind(), ExceptionKind::InvalidMIM | ExceptionKind::ErrorReadingMIM),
                    "{error}"
                ),
            },
            Err(error) => assert!(
                matches!(error.kind(), ExceptionKind::InvalidMIM | ExceptionKind::ErrorReadingMIM),
                "{error}"
            ),
        }
    });
}

/// Time grows with the size of a table, not with its square: a module with `n` attributes, enumerators or
/// classes is read and merged in a time that stays within a constant factor of linear.
#[test]
fn large_tables_take_time_in_proportion_to_their_size() {
    let base = Fdd::with_standard_mim();
    let attribute = |i: usize| {
        format!(
            "<attribute><name>A{i}</name><dataType>HLAinteger32BE</dataType><transportation>HLAreliable</transportation><order>Receive</order></attribute>"
        )
    };
    let class =
        |i: usize| format!("<objectClass><name>C{i}</name><sharing>PublishSubscribe</sharing></objectClass>");
    let enumerator = |i: usize| format!("<enumerator><name>E{i}</name><value>{i}</value></enumerator>");
    let document = |kind: usize, n: usize| -> String {
        let items: String = (0..n)
            .map(|i| match kind {
                0 => attribute(i),
                1 => class(i),
                _ => enumerator(i),
            })
            .collect();
        let (objects, data_types) = match kind {
            0 => (
                format!(
                    "<objectClass><name>Big</name><sharing>PublishSubscribe</sharing>{items}</objectClass>"
                ),
                String::new(),
            ),
            1 => (items, String::new()),
            _ => (
                String::new(),
                format!(
                    "<dataTypes><enumeratedDataTypes><enumeratedData><name>Big</name><representation>HLAinteger32BE</representation>{items}</enumeratedData></enumeratedDataTypes></dataTypes>"
                ),
            ),
        };
        format!(
            "<objectModel xmlns=\"http://standards.ieee.org/IEEE1516-2025\"><objects><objectClass><name>HLAobjectRoot</name>{objects}</objectClass></objects>{data_types}</objectModel>"
        )
    };
    for kind in 0..3 {
        let time = |n: usize| {
            let text = document(kind, n);
            // The best of three, against the noise of a shared machine.
            (0..3)
                .map(|_| {
                    let started = Instant::now();
                    assert!(read_and_merge(text.as_bytes(), &base), "kind {kind}, {n} items");
                    started.elapsed()
                })
                .min()
                .expect("three runs")
        };
        let small = time(1000);
        let large = time(8000);
        // Eight times the size: linear is 8, quadratic 64.
        assert!(
            large < small * 24 + Duration::from_millis(50),
            "kind {kind}: 1000 items in {small:?}, 8000 in {large:?}"
        );
    }
}
