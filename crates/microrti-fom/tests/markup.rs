//! What the XML parser reserves before it reads a document: memory for as many elements as the document
//! holds `<`, and as many attributes as `=`. `MAX_MARKUP` bounds both, so a document sent by content (up to
//! 64 MiB) cannot make the RTI ask for gigabytes at once. The allocations of this test binary are counted
//! (`stats_alloc`); one test only, since the counts are those of the whole process.

use std::alloc::System;

use microrti_core::ExceptionKind;
use microrti_fom::{MAX_MARKUP, parse_mim, parse_module};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

const MIB: usize = 1024 * 1024;

/// The bytes allocated while `parse` runs, and its result.
fn allocated<T>(parse: impl FnOnce() -> T) -> (usize, T) {
    let region = Region::new(GLOBAL);
    let result = parse();
    (region.change().bytes_allocated, result)
}

#[test]
fn the_markup_of_a_document_is_bounded_before_it_is_parsed() {
    let refusal =
        format!("the document holds more than {MAX_MARKUP} '<' or '=': more markup than the RTI reads");
    // At the bound: parsed (and refused for what it is), with a reservation of about 70 MiB for each kind.
    for document in [
        "<".repeat(MAX_MARKUP),
        format!("<a{}/>", " b=".repeat(MAX_MARKUP)),
        format!("{}{}", "<".repeat(MAX_MARKUP), "=".repeat(MAX_MARKUP)),
    ] {
        let (bytes, result) = allocated(|| parse_module("bound.xml", document.as_bytes()));
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ExceptionKind::ErrorReadingFOM, "{error}");
        assert!(!error.to_string().contains("more markup"), "parsed, not refused: {error}");
        assert!(bytes < 160 * MIB, "{} MiB reserved at the bound", bytes / MIB);
        eprintln!("at the bound ({} bytes): {} MiB allocated", document.len(), bytes / MIB);
    }
    // Beyond: refused before the parser, which reserves nothing; the reason quotes nothing.
    for document in [
        "<".repeat(MAX_MARKUP + 1),
        "=".repeat(MAX_MARKUP + 1),
        format!("<a>{}</a>", "<b/>".repeat(MAX_MARKUP)),
        "<".repeat(60 * 1000 * 1000),
        "=".repeat(60 * 1000 * 1000),
    ] {
        let (bytes, result) = allocated(|| parse_module("beyond.xml", document.as_bytes()));
        let error = result.unwrap_err();
        assert_eq!(error.kind(), ExceptionKind::ErrorReadingFOM);
        assert_eq!(error.to_string(), format!("error reading FOM module 'beyond.xml': {refusal}"));
        // The decoded copy of the document, and nothing for the parser.
        assert!(bytes <= document.len() + MIB, "{} MiB for {} bytes", bytes / MIB, document.len());
    }
    let error = parse_mim("Mim.xml", "<".repeat(MAX_MARKUP + 1).as_bytes()).unwrap_err();
    assert_eq!(error.kind(), ExceptionKind::ErrorReadingMIM);
    // Real modules are far from the bound.
    let restaurant = include_str!("../../../fom/RestaurantFOMmodule-2025.xml");
    let mim = include_str!("../../../fom/HLAstandardMIM-2025.xml");
    for module in [restaurant, mim] {
        assert!(
            module.matches('<').count() * 20 < MAX_MARKUP && module.matches('=').count() * 20 < MAX_MARKUP
        );
    }
    parse_module("Restaurant.xml", restaurant.as_bytes()).expect("a real module");
}
