//! Rules of the OMT tables (IEEE 1516.2-2025 3.3.1, 4.7, 4.14, 6.2) that are not structure: names,
//! value forms, and the rules that relate one data type to another or to a class.
//!
//! The lexical rules hold for a module on its own and are applied by the reader. The rules between data
//! types are applied twice: by the reader with the types the module defines itself (a defect there makes
//! the module invalid on its own), and after a merge with the complete current FDD (a defect there makes
//! the call inconsistent), because a module may use or extend types that another module defines.

use std::collections::BTreeMap;

use crate::fdd::Fdd;
use crate::model::*;

/// The value the reader also uses for "none" in name and reference columns.
const NOT_APPLICABLE: &str = "NA";
/// Selector of a variant record alternative that stands for all enumerators not listed elsewhere.
const OTHER: &str = "HLAother";
/// Referenced attribute names of 4.14.9 that identify an instance without being an attribute.
const INSTANCE_NAME: &str = "HLAobjectInstanceName";
const INSTANCE_HANDLE: &str = "HLAobjectInstanceHandle";

// ---------------------------------------------------------------------------------------------------
// Names (3.3.1)
// ---------------------------------------------------------------------------------------------------

/// Checks a user-defined name against 3.3.1: an XML name (no digit or punctuation first; letters, digits,
/// hyphens and underscores) without period (a) and colon (b). `allow_na` tolerates the reserved name
/// "NA" (e), which the official Restaurant sample uses as an enumerator.
///
/// The reservation of names that begin with "hla" (c) is not checked here: a module legitimately repeats
/// the standard names of the MIM, and only the current FDD tells a new name from a repeated one.
pub(crate) fn name(name: &str, allow_na: bool) -> Result<(), String> {
    let Some(first) = name.chars().next() else {
        return Err("the name is empty".to_owned());
    };
    if let Some(space) = name.chars().find(|c| c.is_whitespace()) {
        return Err(format!(
            "the name '{name}' contains white space ({:?}), which no name may (3.3.1)",
            space
        ));
    }
    if name.contains('.') {
        return Err(format!(
            "the name '{name}' contains a period, which only separates the names of a class path (3.3.1 a)"
        ));
    }
    if name.contains(':') {
        return Err(format!("the name '{name}' contains a colon, which no name may (3.3.1 b)"));
    }
    if !(first.is_alphabetic() || first == '_') {
        return Err(format!("the name '{name}' does not begin with a letter or an underscore (3.3.1)"));
    }
    if let Some(bad) = name.chars().find(|&c| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '\u{B7}'))
    {
        return Err(format!(
            "the name '{name}' contains '{bad}', which is not allowed in an XML name (3.3.1)"
        ));
    }
    if !allow_na && name.eq_ignore_ascii_case(NOT_APPLICABLE) {
        return Err(format!("the name '{name}' is reserved for \"not applicable\" (3.3.1 e)"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// Value forms
// ---------------------------------------------------------------------------------------------------

/// Checks the cardinality of an array data type (4.14.6, 6.2.18(3)): a comma-separated list, one entry per
/// array dimension, of `Dynamic`, a number of elements, or a range `[lower..upper]` with lower ≤ upper.
pub(crate) fn cardinality(text: &str) -> Result<(), String> {
    for part in text.split(',') {
        let part = part.trim();
        if part == "Dynamic" || is_digits(part) {
            continue;
        }
        let range = part
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|inner| inner.split_once(".."))
            .map(|(lower, upper)| (lower.trim(), upper.trim()));
        match range {
            Some((lower, upper)) if is_digits(lower) && is_digits(upper) => {
                let (lower, upper) = (big(lower), big(upper));
                if lower > upper {
                    return Err(format!(
                        "the cardinality '{text}' has the range '{part}' whose lower bound exceeds its upper bound \
                         (4.14.6)"
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "the cardinality '{text}' is not a comma-separated list of 'Dynamic', numbers and ranges \
                     '[lower..upper]' (4.14.6, 6.2.18)"
                ));
            }
        }
    }
    Ok(())
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A decimal number of digits only, saturated (only compared).
fn big(digits: &str) -> u128 {
    digits.parse().unwrap_or(u128::MAX)
}

/// Integer written as an enumerator value: optional sign, then decimal digits or `0x` and hexadecimal
/// digits (4.14.5 does not fix the spelling; this is the one the codec of `microrti-encoding` reads).
pub(crate) fn integer(text: &str) -> Option<i128> {
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let magnitude = match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            i128::from(u64::from_str_radix(hex, 16).ok()?)
        }
        Some(_) => return None,
        None if is_digits(digits) => i128::from(digits.parse::<u64>().ok()?),
        None => return None,
    };
    Some(if negative { -magnitude } else { magnitude })
}

/// What 4.14.3 says about a predefined basic data representation: its size in bits and how the bits are
/// read. `None` for other names.
fn predefined_basic(name: &str) -> Option<(u32, Interpretation)> {
    use Interpretation::*;
    Some(match name {
        "HLAinteger16BE" | "HLAinteger16LE" => (16, Signed),
        "HLAinteger32BE" | "HLAinteger32LE" => (32, Signed),
        "HLAinteger64BE" | "HLAinteger64LE" => (64, Signed),
        "HLAunsignedInteger8" | "HLAoctet" => (8, Unsigned),
        "HLAunsignedInteger16BE" | "HLAunsignedInteger16LE" | "HLAoctetPairBE" | "HLAoctetPairLE" => {
            (16, Unsigned)
        }
        "HLAunsignedInteger32BE" | "HLAunsignedInteger32LE" => (32, Unsigned),
        "HLAunsignedInteger64BE" | "HLAunsignedInteger64LE" => (64, Unsigned),
        "HLAfloat32BE" | "HLAfloat32LE" => (32, Float),
        "HLAfloat64BE" | "HLAfloat64LE" => (64, Float),
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Interpretation {
    Signed,
    Unsigned,
    Float,
}

/// Checks the values of an enumerated data type (4.14.5, 6.2.16): integers, within the range of a
/// predefined representation (which must hold discrete values), and no value for two enumerators.
/// `basic` is the basic data representation the type rests on, through simple types if need be (see
/// [`base_representation`]); `None` when it is not known yet.
pub(crate) fn enumerator_values(data: &EnumeratedData, basic: Option<&str>) -> Result<(), String> {
    let range = match basic.and_then(predefined_basic) {
        Some((_, Interpretation::Float)) => {
            return Err(format!(
                "the representation '{}' rests on '{}', which holds floating point numbers, not discrete values \
                 (4.14.5, 6.2.16)",
                data.representation.as_deref().unwrap_or_default(),
                basic.unwrap_or_default()
            ));
        }
        Some((bits, Interpretation::Signed)) => Some((-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)),
        Some((bits, Interpretation::Unsigned)) => Some((0, (1i128 << bits) - 1)),
        None => None,
    };
    let mut owners: BTreeMap<i128, &str> = BTreeMap::new();
    for enumerator in &data.enumerators {
        for text in &enumerator.values {
            let Some(value) = integer(text) else {
                return Err(format!(
                    "the enumerator '{}' has the value '{text}', which is not an integer (4.14.5)",
                    enumerator.name
                ));
            };
            if let Some((low, high)) = range
                && !(low..=high).contains(&value)
            {
                return Err(format!(
                    "the enumerator '{}' has the value {value}, outside the range [{low}, {high}] of its \
                     representation '{}' (4.14.5)",
                    enumerator.name,
                    basic.unwrap_or_default()
                ));
            }
            if let Some(other) = owners.insert(value, &enumerator.name)
                && other != enumerator.name
            {
                return Err(format!(
                    "the value '{}' is given to the enumerators '{other}' and '{}': a value maps to one \
                     enumerator (4.14.5)",
                    text.trim(),
                    enumerator.name
                ));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// Variant record selectors (4.14.8)
// ---------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selector<'s> {
    Enumerator(&'s str),
    Range(&'s str, &'s str),
    Other,
}

fn selectors(text: &str) -> Result<Vec<Selector<'_>>, String> {
    let malformed = |part: &str| {
        Err(format!(
            "the discriminant enumerator set '{text}' has the entry '{part}': expected an enumerator, a range \
             '[first..last]' or HLAother, separated by commas (4.14.8, 6.2.20)"
        ))
    };
    let mut result = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part == OTHER {
            result.push(Selector::Other);
            continue;
        }
        if let Some(inner) = part.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            match inner.split_once("..").map(|(first, last)| (first.trim(), last.trim())) {
                Some((first, last)) if plain(first) && plain(last) => {
                    result.push(Selector::Range(first, last))
                }
                _ => return malformed(part),
            }
            continue;
        }
        if !plain(part) {
            return malformed(part);
        }
        result.push(Selector::Enumerator(part));
    }
    Ok(result)
}

/// An enumerator name as it may appear in a selector set.
fn plain(text: &str) -> bool {
    !text.is_empty() && !text.contains(['[', ']', ' ', '\t', '\n', '\r']) && !text.contains("..")
}

/// The label of an alternative in messages: its name, or its enumerator set when it has none.
fn label(alternative: &Alternative) -> &str {
    alternative.name.as_deref().or(alternative.enumerator.as_deref()).unwrap_or("?")
}

/// The rules on the selector sets of one variant record definition that need no other definition: the
/// form of each set (6.2.20(4), (5)), HLAother at most once (6.2.20(6)), and no enumerator named by two
/// alternatives, whatever their names (4.14.8: an enumerator selects one alternative).
pub(crate) fn variant_selectors(variant: &VariantRecordData) -> Result<(), String> {
    let mut others = 0;
    let mut named: BTreeMap<&str, usize> = BTreeMap::new();
    for (entry, alternative) in variant.alternatives.iter().enumerate() {
        let Some(text) = alternative.enumerator.as_deref() else { continue };
        for selector in selectors(text)? {
            match selector {
                Selector::Other => others += 1,
                Selector::Enumerator(name) => {
                    if let Some(previous) = named.insert(name, entry)
                        && previous != entry
                    {
                        return Err(format!(
                            "the enumerator '{name}' selects two alternatives, '{}' and '{}': each enumerator \
                             selects one alternative (4.14.8, 6.2.20)",
                            label(&variant.alternatives[previous]),
                            label(alternative)
                        ));
                    }
                }
                Selector::Range(..) => {}
            }
        }
    }
    if others > 1 {
        return Err(
            "HLAother selects more than one alternative; it may occur once per record (6.2.20)".to_owned()
        );
    }
    Ok(())
}

/// 4.14.8 and C.3: HLAother is not allowed with the encoding HLAextendableVariantRecord. Checked on the
/// merged definition only: C.3 makes it a merge failure, and an extension may omit the encoding.
fn extendable_without_other(variant: &VariantRecordData) -> Result<(), String> {
    let with_other = variant.alternatives.iter().find(|alternative| {
        alternative.enumerator.as_deref().is_some_and(|text| text.split(',').any(|part| part.trim() == OTHER))
    });
    if let Some(alternative) = with_other
        && variant.is_extendable()
    {
        return Err(format!(
            "HLAother (alternative '{}') is not allowed with the encoding {EXTENDABLE_VARIANT_RECORD}, whose \
             enumerators other modules may extend (4.14.8, C.3)",
            label(alternative)
        ));
    }
    Ok(())
}

/// The rules on the selector sets that need the discriminant type: every enumerator and range bound is
/// an enumerator of that type, a range names its first bound before its last in the order of definition
/// (as a cardinality `[lower..upper]` does), and each enumerator, single or in a range, selects at most
/// one alternative (4.14.8; HLAother takes only what no other entry names).
///
/// `complete` says whether `discriminant` is the complete type. The reader passes the definition of its own
/// module, which other modules may extend: it then skips names it does not know.
///
/// The ranges are compared as intervals of positions, never expanded: the cost grows with the number of
/// entries times its logarithm, not with the number of enumerators a range covers.
fn variant_against_discriminant(
    variant: &VariantRecordData,
    discriminant: &EnumeratedData,
    complete: bool,
) -> Result<(), String> {
    selections(variant, discriminant, complete).map(|_| ())
}

/// The work of [`variant_against_discriminant`]; gives the number of interval steps it took, which the
/// tests bound by the number of entries (and not by the enumerators a range covers).
fn selections(
    variant: &VariantRecordData,
    discriminant: &EnumeratedData,
    complete: bool,
) -> Result<usize, String> {
    let mut steps = 0;
    let position: BTreeMap<&str, usize> = discriminant
        .enumerators
        .iter()
        .enumerate()
        .map(|(index, enumerator)| (enumerator.name.as_str(), index))
        .collect();
    let find = |name: &str| -> Result<Option<usize>, String> {
        match position.get(name) {
            Some(&index) => Ok(Some(index)),
            None if !complete => Ok(None),
            None => Err(format!(
                "'{name}' is not an enumerator of the discriminant type '{}' (4.14.8, 6.2.20)",
                discriminant.name
            )),
        }
    };
    // Disjoint intervals of positions already selected: first position -> (last position, entry).
    let mut taken: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    for (entry, alternative) in variant.alternatives.iter().enumerate() {
        let Some(text) = alternative.enumerator.as_deref() else { continue };
        for selector in selectors(text)? {
            let (first, last) = match selector {
                // HLAother takes what no other entry names: it cannot select an enumerator twice.
                Selector::Other => continue,
                Selector::Enumerator(name) => match find(name)? {
                    Some(index) => (index, index),
                    None => continue,
                },
                Selector::Range(low, high) => match (find(low)?, find(high)?) {
                    (Some(first), Some(last)) if first <= last => (first, last),
                    (Some(_), Some(_)) => {
                        return Err(format!(
                            "the range '[{low}..{high}]' names its bounds against the order in which the enumerators \
                             of '{}' are defined: '{high}' comes first (4.14.8, 6.2.20)",
                            discriminant.name
                        ));
                    }
                    _ => continue,
                },
            };
            if let Err((at, other)) = claim(&mut taken, first, last, entry, &mut steps) {
                return Err(format!(
                    "the enumerator '{}' selects two alternatives, '{}' and '{}': each enumerator selects one \
                     alternative (4.14.8, 6.2.20)",
                    discriminant.enumerators[at].name,
                    label(&variant.alternatives[other]),
                    label(alternative)
                ));
            }
        }
    }
    Ok(steps)
}

/// Adds the positions `first..=last` of `entry` to the disjoint intervals `taken`, merging it with the
/// intervals of the same entry it touches. Fails with the first position that another entry holds.
fn claim(
    taken: &mut BTreeMap<usize, (usize, usize)>,
    first: usize,
    last: usize,
    entry: usize,
    steps: &mut usize,
) -> Result<(), (usize, usize)> {
    *steps += 1;
    let (mut from, mut to) = (first, last);
    // The interval that starts at or before `first` is the only earlier one that can contain it.
    if let Some((&start, &(end, owner))) = taken.range(..=first).next_back()
        && end >= first
    {
        if owner != entry {
            return Err((first, owner));
        }
        taken.remove(&start);
        from = start;
        to = to.max(end);
    }
    // Intervals that start inside `first..=last`.
    while let Some((&start, &(end, owner))) = taken.range(first..=last).next() {
        *steps += 1;
        if owner != entry {
            return Err((start, owner));
        }
        taken.remove(&start);
        to = to.max(end);
    }
    taken.insert(from, (to, entry));
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// Kinds of the data types a data type refers to
// ---------------------------------------------------------------------------------------------------

/// The rules on the kind of the data types that a data type names (6.2.15(2), 6.2.16(2), 6.2.17(2),
/// 6.2.20(3)). Names that `lookup` does not know are left to the reference checks of the merge.
///
/// Tolerated: a basic data representation as element, field, alternative or representation of a
/// reference type, and a simple or enumerated data type as the representation of a simple or enumerated
/// data type (the official Restaurant FOM bases the simple type `Preparation` on `HLAboolean`); refused
/// are constructed and reference types there.
pub(crate) fn kinds<'a>(
    data_type: &DataType,
    lookup: impl Fn(&str) -> Option<&'a DataType>,
) -> Result<(), String> {
    let kind_of = |name: Option<&str>| -> Option<(String, DataTypeKind)> {
        let name = name.filter(|name| *name != NOT_APPLICABLE)?;
        lookup(name).map(|found| (name.to_owned(), found.kind()))
    };
    match data_type {
        DataType::Simple(simple) => {
            if let Some((name, kind)) = kind_of(simple.representation.as_deref())
                && !is_scalar(kind)
            {
                return Err(format!(
                    "the representation '{name}' is a {kind}; a simple data type is a scalar based on a basic \
                     data representation (4.14.4, 6.2.15)"
                ));
            }
            base_representation(Some(&simple.name), &lookup)?;
        }
        DataType::Enumerated(enumerated) => {
            if let Some((name, kind)) = kind_of(enumerated.representation.as_deref())
                && !is_scalar(kind)
            {
                return Err(format!(
                    "the representation '{name}' is a {kind}; an enumerated data type is based on a basic data \
                     representation with discrete values (4.14.5, 6.2.16)"
                ));
            }
            base_representation(Some(&enumerated.name), &lookup)?;
        }
        DataType::VariantRecord(variant) => {
            if let Some((name, kind)) = kind_of(variant.data_type.as_deref())
                && kind != DataTypeKind::Enumerated
            {
                return Err(format!(
                    "the discriminant type '{name}' is a {kind}; it must be an enumerated data type (4.14.8, 6.2.20)"
                ));
            }
        }
        DataType::Reference(reference) => {
            if let Some((name, DataTypeKind::Reference)) = kind_of(Some(&reference.representation)) {
                return Err(format!(
                    "the representation '{name}' is itself a reference data type (4.14.9, 6.2.17)"
                ));
            }
        }
        DataType::Basic(_) | DataType::Array(_) | DataType::FixedRecord(_) => {}
    }
    Ok(())
}

/// Follows the representation of a simple or enumerated data type through other simple and enumerated
/// types to the basic data representation it rests on. Gives the last name reached: a basic data
/// representation, or a name `lookup` does not know (a predefined one is still recognized by name).
/// Refuses a cycle (a type that rests on itself has no representation, 4.14.4, 4.14.5).
pub(crate) fn base_representation<'a>(
    start: Option<&str>,
    lookup: impl Fn(&str) -> Option<&'a DataType>,
) -> Result<Option<String>, String> {
    let mut seen: Vec<String> = Vec::new();
    let mut current = start.filter(|name| *name != NOT_APPLICABLE).map(str::to_owned);
    while let Some(name) = current {
        if seen.contains(&name) {
            seen.push(name);
            return Err(format!(
                "the representations form a cycle ({}): no basic data representation is reached (4.14.4, 4.14.5)",
                seen.join(" -> ")
            ));
        }
        let next = match lookup(&name) {
            Some(DataType::Simple(simple)) => simple.representation.clone(),
            Some(DataType::Enumerated(enumerated)) => enumerated.representation.clone(),
            _ => return Ok(Some(name)),
        };
        seen.push(name);
        current = next.filter(|next| next != NOT_APPLICABLE);
    }
    Ok(None)
}

/// Basic data representations and the data types that stand for one value of one of them.
fn is_scalar(kind: DataTypeKind) -> bool {
    matches!(kind, DataTypeKind::Basic | DataTypeKind::Simple | DataTypeKind::Enumerated)
}

/// The rule on the kind of the logical time types (4.8.2, 6.2.8(2)): no reference data type.
pub(crate) fn time_kinds<'a>(
    time: &TimeTypes,
    lookup: impl Fn(&str) -> Option<&'a DataType>,
) -> Result<(), (String, String)> {
    for (element, name) in
        [("time/logicalTime", &time.logical_time), ("time/logicalTimeInterval", &time.logical_time_interval)]
    {
        if let Some(name) = name
            && let Some(DataType::Reference(_)) = lookup(name)
        {
            return Err((
                element.to_owned(),
                format!(
                    "the data type '{name}' is a reference data type, which cannot represent time (4.8.2, 6.2.8)"
                ),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------
// After a merge
// ---------------------------------------------------------------------------------------------------

/// The rules between the data types one module defines, checked by the reader with the types of that
/// module only (`lookup`): kinds and cycles of representations, enumerator values, and the order of the
/// range bounds and the single enumerators of a variant record whose discriminant the module defines.
/// What the module does not define is left to [`merged`].
pub(crate) fn local<'a>(
    data_type: &DataType,
    lookup: impl Fn(&str) -> Option<&'a DataType>,
) -> Result<(), String> {
    kinds(data_type, &lookup)?;
    match data_type {
        DataType::Enumerated(enumerated) => {
            let basic = base_representation(Some(&enumerated.name), &lookup)?;
            enumerator_values(enumerated, basic.as_deref())
        }
        DataType::VariantRecord(variant) => match variant.data_type.as_deref().and_then(&lookup) {
            Some(DataType::Enumerated(discriminant)) => {
                variant_against_discriminant(variant, discriminant, false)
            }
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}

/// The rules that hold for the current FDD, checked for everything the modules of one call define: the
/// kinds of named data types, the enumerators of enumerated types after union, the selectors of variant
/// records against their complete discriminant type, the referenced attribute of reference data types
/// (4.14.9, 6.2.17(4), (5)) and the logical time types. Gives the index of the module to blame, the
/// path and the reason. A data type that several modules of the call define is blamed on the last of
/// them: the union is complete only with it (a Join of that module alone gives the same answer).
pub(crate) fn merged(fdd: &Fdd, modules: &[FomModule]) -> Result<(), (usize, String, String)> {
    let lookup = |name: &str| fdd.data_type(name);
    for (index, module) in modules.iter().enumerate() {
        time_kinds(module.time(), lookup).map_err(|(path, reason)| (index, path, reason))?;
    }
    // Each data type of the call once, with the last module that defines it, in order of first appearance.
    let mut last_definer: BTreeMap<&str, usize> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        for defined in module.data_types() {
            if last_definer.insert(defined.name(), index).is_none() {
                order.push(defined.name());
            }
        }
    }
    // The variant records of the FDD by discriminant type, built once (a module may extend the discriminant
    // of a variant record of an earlier call).
    let mut by_discriminant: BTreeMap<&str, Vec<&VariantRecordData>> = BTreeMap::new();
    for data_type in fdd.data_types() {
        if let DataType::VariantRecord(variant) = data_type
            && let Some(discriminant) = variant.data_type.as_deref()
        {
            by_discriminant.entry(discriminant).or_default().push(variant);
        }
    }
    for name in order {
        let index = last_definer.get(name).copied().unwrap_or(0);
        let path = format!("dataType {name}");
        let blame = |reason: String| (index, path.clone(), reason);
        // The merged definition: a module may only have extended it.
        let Some(current) = fdd.data_type(name) else { continue };
        kinds(current, lookup).map_err(blame)?;
        match current {
            DataType::Enumerated(enumerated) => {
                let basic = base_representation(Some(name), lookup).map_err(blame)?;
                enumerator_values(enumerated, basic.as_deref()).map_err(blame)?;
                // A variant record of an earlier call may use this type as its discriminant. A conflict is
                // blamed on the module that completes it: the later of the last definers of the two types.
                for variant in by_discriminant.get(name).into_iter().flatten() {
                    let index =
                        last_definer.get(variant.name.as_str()).map_or(index, |&other| other.max(index));
                    variant_against_discriminant(variant, enumerated, true)
                        .map_err(|reason| (index, format!("dataType {}", variant.name), reason))?;
                }
            }
            DataType::VariantRecord(variant) => {
                variant_selectors(variant).map_err(blame)?;
                extendable_without_other(variant).map_err(blame)?;
                if let Some(DataType::Enumerated(discriminant)) =
                    variant.data_type.as_deref().and_then(lookup)
                {
                    variant_against_discriminant(variant, discriminant, true).map_err(blame)?;
                }
            }
            DataType::Reference(reference) => referenced_attribute(fdd, reference).map_err(blame)?,
            _ => {}
        }
    }
    Ok(())
}

/// 4.14.9, 6.2.17(4), (5): the referenced attribute is HLAobjectInstanceName, HLAobjectInstanceHandle, or
/// an available attribute of the referenced class whose data type is the representation.
fn referenced_attribute(fdd: &Fdd, reference: &ReferenceData) -> Result<(), String> {
    let attribute = reference.referenced_attribute.as_str();
    if attribute == INSTANCE_NAME || attribute == INSTANCE_HANDLE {
        return Ok(());
    }
    // The class is named as the OMT tables name classes (see `Fdd::object_class_by_partial_name`); an
    // unknown or ambiguous name is reported by the reference checks of the merge, which run first.
    let Ok(Some(class)) = fdd.object_class_by_partial_name(&reference.reference_class) else { return Ok(()) };
    let Some(id) = fdd.attribute_by_name(class, attribute) else {
        return Err(format!(
            "the referenced attribute '{attribute}' is not an attribute of '{}' (and not {INSTANCE_NAME} or \
             {INSTANCE_HANDLE}) (4.14.9, 6.2.17)",
            reference.reference_class
        ));
    };
    let data_type = fdd.attribute(id).and_then(|attribute| attribute.data_type.as_deref());
    if data_type != Some(reference.representation.as_str()) {
        return Err(format!(
            "the referenced attribute '{attribute}' has the data type '{}', not the representation '{}' (6.2.17)",
            data_type.unwrap_or("unspecified"),
            reference.representation
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_3_3_1() {
        for good in ["A", "_a", "Ünïcode", "a-b_c9", "x\u{B7}y", "HLAobjectRoot"] {
            assert_eq!(name(good, false), Ok(()), "{good}");
        }
        for bad in ["", "9a", "-a", "a.b", "a:b", "a b", "a\tb", "a/b", "a#", "NA", "na", "nA"] {
            assert!(name(bad, false).is_err(), "{bad}");
        }
        assert_eq!(name("NA", true), Ok(()));
        assert!(name("N.A", true).is_err());
    }

    #[test]
    fn cardinalities_follow_4_14_6() {
        for good in ["Dynamic", "0", "10", "2,3", "[1..3]", "[0..0]", "Dynamic, [2..5], 7", " 4 "] {
            assert_eq!(cardinality(good), Ok(()), "{good}");
        }
        for bad in
            ["", "lots", "-1", "1+", "[3..1]", "[1..Dynamic]", "(1..3)", "[1..3)", "1,,2", "dynamic", "1.5"]
        {
            assert!(cardinality(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn selector_sets_follow_4_14_8() {
        assert_eq!(selectors("A"), Ok(vec![Selector::Enumerator("A")]));
        assert_eq!(
            selectors("A, [B..C],HLAother"),
            Ok(vec![Selector::Enumerator("A"), Selector::Range("B", "C"), Selector::Other])
        );
        for bad in ["", "A,", "[A..]", "[..B]", "[A-B]", "A B", "[A..B", "A..B", "[A..B..C]"] {
            assert!(selectors(bad).is_err(), "{bad}");
        }
    }

    fn discriminant(count: usize) -> EnumeratedData {
        EnumeratedData {
            name: "K".to_owned(),
            representation: Some("HLAinteger32BE".to_owned()),
            semantics: None,
            enumerators: (0..count)
                .map(|i| Enumerator { name: format!("E{i}"), values: vec![i.to_string()] })
                .collect(),
        }
    }

    fn variant_of(sets: &[(&str, String)]) -> VariantRecordData {
        VariantRecordData {
            name: "V".to_owned(),
            discriminant: Some("D".to_owned()),
            data_type: Some("K".to_owned()),
            alternatives: sets
                .iter()
                .map(|(name, set)| Alternative {
                    enumerator: Some(set.clone()),
                    name: Some((*name).to_owned()),
                    data_type: Some("HLAboolean".to_owned()),
                    semantics: None,
                })
                .collect(),
            encoding: Some("HLAvariantRecord".to_owned()),
            semantics: None,
        }
    }

    #[test]
    fn selector_work_does_not_grow_with_the_width_of_ranges() {
        // 100 000 enumerators; one alternative names the whole range 2 000 times, 2 000 others cannot
        // fit and are refused at once. Expanding the ranges would take 200 million steps.
        const WIDTH: usize = 100_000;
        const REPEATS: usize = 2_000;
        let whole = format!("[E0..E{}]", WIDTH - 1);
        let discriminant = discriminant(WIDTH);
        let repeated = vec![whole.as_str(); REPEATS].join(", ");
        let steps = selections(&variant_of(&[("All", repeated)]), &discriminant, true).unwrap();
        assert!(steps <= 2 * REPEATS, "{steps} steps");
        // Disjoint ranges, one per alternative, and a single enumerator each: still one step or two per entry.
        let sets: Vec<(&str, String)> =
            (0..REPEATS).map(|i| ("A", format!("[E{}..E{}]", i * 50, i * 50 + 49))).collect();
        let steps = selections(&variant_of(&sets), &discriminant, true).unwrap();
        assert!(steps <= 2 * REPEATS, "{steps} steps");
        // Alternatives of the same name are still different alternatives: the second one is refused.
        let sets: Vec<(&str, String)> = (0..REPEATS).map(|_| ("A", whole.clone())).collect();
        let error = selections(&variant_of(&sets), &discriminant, true).unwrap_err();
        assert!(error.contains("'E0' selects two alternatives"), "{error}");
    }

    #[test]
    fn claimed_intervals_merge_per_entry_and_clash_between_entries() {
        let mut taken = BTreeMap::new();
        let mut steps = 0;
        assert_eq!(claim(&mut taken, 2, 4, 0, &mut steps), Ok(()));
        assert_eq!(claim(&mut taken, 8, 9, 0, &mut steps), Ok(()));
        assert_eq!(claim(&mut taken, 3, 8, 0, &mut steps), Ok(()));
        assert_eq!(taken.into_iter().collect::<Vec<_>>(), [(2, (9, 0))]);
        let mut taken = BTreeMap::new();
        assert_eq!(claim(&mut taken, 5, 6, 0, &mut steps), Ok(()));
        assert_eq!(claim(&mut taken, 0, 1, 1, &mut steps), Ok(()));
        assert_eq!(claim(&mut taken, 1, 5, 2, &mut steps), Err((1, 1)));
        assert_eq!(claim(&mut taken, 2, 9, 2, &mut steps), Err((5, 0)));
        assert_eq!(claim(&mut taken, 6, 6, 1, &mut steps), Err((6, 0)));
        assert_eq!(claim(&mut taken, 2, 4, 1, &mut steps), Ok(()));
    }

    #[test]
    fn integers_of_enumerators() {
        assert_eq!(integer("42"), Some(42));
        assert_eq!(integer("-7"), Some(-7));
        assert_eq!(integer("+7"), Some(7));
        assert_eq!(integer("0x10"), Some(16));
        assert_eq!(integer("-0XfF"), Some(-255));
        for bad in ["", "-", "1.0", "0x", "0xg", "1e3", "one", "+-1", "99999999999999999999"] {
            assert_eq!(integer(bad), None, "{bad}");
        }
    }
}
