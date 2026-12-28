//! Where the parts of a container are placed when not all of them describe their datatype.
//!
//! The octet boundary of an `HLAvariantRecord` is the largest of all its alternatives (IEEE 1516.2 4.14.10.2),
//! so a record that lacks some does not tell it: the prototype of an array may be such a record, and an element
//! that is changed in place may know more than the prototype. The octets are those of the datatype or the
//! element is refused: never others without an error.
//!
//! The datatype of most tests is a reading: an `HLAinteger32BE` discriminant, 1 for a text (octet boundary 4),
//! 2 for a number (8), 3 without data. Its octet boundary is 8. It is put between two octets, where a wrong
//! boundary moves everything.

use microrti_encoding::{
    ByteReader, ByteWriter, DataElement, Decode, DecoderError, DynElement, Encode, EncoderError,
    HLAextendableVariantRecord, HLAfixedArray, HLAfixedRecord, HLAfloat64BE, HLAinteger32BE, HLAinteger64BE,
    HLAoctet, HLAunicodeString, HLAvariableArray, HLAvariantRecord,
};

use crate::common::XorShift;
use crate::common::values::{Told, element_of, octets_of, random_type, random_value};

const TEXT: i32 = 1;
const NUMBER: i32 = 2;
const NOTHING: i32 = 3;

fn bare() -> HLAvariantRecord {
    HLAvariantRecord::new(HLAinteger32BE(0))
}

/// Only the text.
fn text_alone(text: &str) -> HLAvariantRecord {
    let mut reading = bare();
    reading.set_variant(HLAinteger32BE(TEXT), HLAunicodeString::new(text)).unwrap();
    reading
}

fn number_alone(number: f64) -> HLAvariantRecord {
    let mut reading = bare();
    reading.set_variant(HLAinteger32BE(NUMBER), HLAfloat64BE(number)).unwrap();
    reading
}

/// Every variant of the datatype.
fn reading(discriminant: i32, text: &str, number: f64) -> HLAvariantRecord {
    let mut reading = text_alone(text);
    reading.set_variant(HLAinteger32BE(NUMBER), HLAfloat64BE(number)).unwrap();
    reading.set_empty_variant(HLAinteger32BE(NOTHING)).unwrap();
    reading.set_discriminant(HLAinteger32BE(discriminant)).unwrap();
    reading
}

fn text(text: &str) -> HLAvariantRecord {
    reading(TEXT, text, 0.0)
}

fn number(number: f64) -> HLAvariantRecord {
    reading(NUMBER, "", number)
}

fn framed(element: impl DataElement) -> HLAfixedRecord {
    HLAfixedRecord::new().with(HLAoctet(7)).with(element).with(HLAoctet(9))
}

/// An array whose elements are written over copies of its prototype, in place: the array does not see them.
fn in_place<T: DataElement + Clone>(prototype: T, elements: &[T]) -> HLAvariableArray {
    let mut array = HLAvariableArray::new(prototype);
    array.resize(elements.len());
    for (index, element) in elements.iter().enumerate() {
        put(array.get_mut(index), element);
    }
    array
}

fn put<T: DataElement + Clone>(place: Option<&mut DynElement>, element: &T) {
    *place.unwrap().downcast_mut::<T>().unwrap() = element.clone();
}

fn array<T: DataElement>(prototype: T, elements: impl IntoIterator<Item = T>) -> HLAvariableArray {
    HLAvariableArray::from_elements(prototype, elements).unwrap()
}

fn octets(element: &dyn DataElement) -> Vec<u8> {
    let octets = element.to_bytes().unwrap();
    assert_eq!(element.encoded_length(), Ok(octets.len()));
    octets
}

#[track_caller]
fn not_encoded(element: &dyn DataElement) -> String {
    let error = element.to_bytes().unwrap_err();
    assert_eq!(element.encoded_length(), Err(error.clone()));
    error.to_string()
}

#[track_caller]
fn not_decoded(mut element: impl DataElement, from: &[u8]) -> String {
    element.decode_slice(from).unwrap_err().to_string()
}

const UNKNOWN_PLACE: &str = "the octet boundary of an HLAvariantRecord without variants is not known";
const NOT_ONE_DATATYPE: &str = "are not of one datatype any more";

/// Framed: no reading, then the text "ab" and the number 1.5.
fn no_reading() -> Vec<u8> {
    let mut octets = vec![7, 0, 0, 0, 0, 0, 0, 0];
    octets.extend([0, 0, 0, 0, 9]);
    octets
}

fn text_and_number() -> Vec<u8> {
    let mut octets = vec![7, 0, 0, 0, 0, 0, 0, 0];
    octets.extend([0, 0, 0, 2, 0, 0, 0, 0]);
    octets.extend([0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0x61, 0, 0x62]);
    octets.extend([0, 0, 0, 2, 0, 0, 0, 0, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]);
    octets.push(9);
    octets
}

// ---- Nobody describes the datatype

#[test]
fn a_variant_record_nobody_describes_has_no_place_behind_other_octets() {
    let blank = framed(HLAvariableArray::new(text("")));
    assert_eq!(octets(&blank), no_reading());
    assert_eq!(octets(&framed(array(text(""), [text("ab"), number(1.5)]))), text_and_number());

    let undescribed = framed(HLAvariableArray::new(bare()));
    assert!(not_encoded(&undescribed).contains(UNKNOWN_PLACE));
    for received in [no_reading(), text_and_number()] {
        assert!(not_decoded(undescribed.clone(), &received).contains(UNKNOWN_PLACE));
        let mut described = blank.clone();
        described.decode_slice_strict(&received).unwrap();
        assert_eq!(octets(&described), received);
    }

    // In whatever holds it.
    let holders: Vec<Box<DynElement>> = vec![
        Box::new(framed(HLAfixedArray::new(bare(), 0))),
        Box::new(framed(HLAfixedRecord::new().with(HLAvariableArray::new(bare())))),
        Box::new(HLAfixedArray::new(HLAvariableArray::new(bare()), 2)),
        Box::new(array(HLAvariableArray::new(bare()), [HLAvariableArray::new(bare())])),
        {
            let mut choice = HLAvariantRecord::new(HLAoctet(0));
            choice.set_variant(HLAoctet(1), HLAvariableArray::new(bare())).unwrap();
            Box::new(choice)
        },
    ];
    for (index, holder) in holders.iter().enumerate() {
        assert!(not_encoded(&**holder).contains(UNKNOWN_PLACE), "{holder:?}");
        let mut decoded = holder.clone();
        let mut received = [0; 32];
        // One element in the array of arrays, the discriminant of the variant record.
        received[[0, 0, 0, 3, 0][index]] = [7, 7, 0, 1, 1][index];
        let error = decoded.decode_slice(&received).unwrap_err();
        assert!(error.to_string().contains(UNKNOWN_PLACE), "{holder:?}: {error}");
    }
}

#[test]
fn it_has_its_place_where_no_other_octet_comes_before_it() {
    let none = [0, 0, 0, 0];
    let mut alone = HLAvariableArray::new(bare());
    assert_eq!(octets(&alone), none);
    alone.decode_slice_strict(&none).unwrap();
    assert!(alone.is_empty());
    let received = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
    assert!(not_decoded(alone.clone(), &received).contains(UNKNOWN_PLACE));

    let mut first = HLAfixedRecord::new().with(alone.clone()).with(HLAoctet(9));
    assert_eq!(octets(&first), [0, 0, 0, 0, 9]);
    first.decode_slice_strict(&[0, 0, 0, 0, 8]).unwrap();
    assert_eq!(first.get_as::<HLAoctet>(1), Some(&HLAoctet(8)));

    let mut single = HLAfixedArray::new(alone.clone(), 1);
    assert_eq!(octets(&single), none);
    single.decode_slice_strict(&none).unwrap();

    // An extendable record is placed the same whatever is in it, and so are its alternatives.
    let mut extendable = HLAextendableVariantRecord::new(HLAoctet(0));
    extendable.set_variant(HLAoctet(1), alone).unwrap();
    let expected = [7, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 9];
    let mut around = framed(extendable);
    assert_eq!(octets(&around), expected);
    around.decode_slice_strict(&expected).unwrap();
    assert_eq!(octets(&around), expected);
}

#[test]
fn a_record_without_a_value_is_refused_for_that_first() {
    let error = EncoderError::NoVariantForDiscriminant;
    assert_eq!(framed(bare()).to_bytes(), Err(error.clone()));
    assert_eq!(HLAfixedArray::new(bare(), 2).to_bytes(), Err(error.clone()));
    assert_eq!(array(bare(), [bare()]).to_bytes(), Err(error.clone()));
    let mut unknown = text("");
    unknown.set_discriminant(HLAinteger32BE(8)).unwrap();
    assert_eq!(framed(unknown).to_bytes(), Err(error));
    let mut blank = text("");
    let received = [0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0];
    assert!(matches!(blank.decode_slice(&received), Err(DecoderError::UnknownDiscriminant { .. })));
}

/// The datatype is what is registered: discriminants without data alone are a datatype, unless a record that
/// has nothing registered, as a prototype, says that there is more.
#[test]
fn records_of_discriminants_without_data_are_described() {
    let mut nothing = bare();
    nothing.set_empty_variant(HLAinteger32BE(NOTHING)).unwrap();
    let expected = [7, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 3, 9];
    let mut described = framed(array(nothing.clone(), [nothing.clone()]));
    assert_eq!(octets(&described), expected);
    described.decode_slice_strict(&expected).unwrap();
    assert_eq!(octets(&described), expected);

    let undescribed = in_place(bare(), &[nothing.clone(), nothing.clone()]);
    assert!(not_encoded(&undescribed).contains(UNKNOWN_PLACE));
    let empty = [HLAvariableArray::new(bare())];
    let undescribed = in_place(HLAvariableArray::new(nothing.clone()), &empty);
    assert!(not_encoded(&framed(undescribed)).contains(UNKNOWN_PLACE));
    let told = in_place(bare(), &[nothing, number(1.5)]);
    assert_eq!(octets(&told), octets(&array(text(""), [reading(NOTHING, "", 0.0), number(1.5)])));
}

// ---- An element is described in place

#[test]
fn an_element_that_is_given_a_variant_in_place_describes_the_others() {
    let mut readings = array(text_alone(""), [text_alone("ab"), text_alone("")]);
    assert_eq!(readings.octet_boundary(), 4);
    let second = readings.get_mut(1).unwrap().downcast_mut::<HLAvariantRecord>().unwrap();
    second.set_variant(HLAinteger32BE(NUMBER), HLAfloat64BE(1.5)).unwrap();
    assert_eq!(readings.octet_boundary(), 8);
    assert_eq!(octets(&framed(readings.clone())), text_and_number());
    assert_eq!(octets(&framed(readings.clone()).clone()), text_and_number());

    let fixed = |elements: [HLAvariantRecord; 2]| {
        let mut array = HLAfixedArray::new(text_alone(""), 2);
        elements.iter().enumerate().for_each(|(index, element)| put(array.get_mut(index), element));
        array
    };
    let whole = HLAfixedArray::from_elements(text(""), [text("ab"), number(1.5)]).unwrap();
    let mut partly = fixed([text_alone("ab"), number(1.5)]);
    assert_eq!(partly.octet_boundary(), 8);
    assert_eq!(octets(&framed(partly.clone())), octets(&framed(whole.clone())));
    partly.decode_slice_strict(&octets(&whole)).unwrap();
    assert_eq!(octets(&partly), octets(&whole));
    // It has its place, and not the variant.
    let numbers = HLAfixedArray::from_elements(text(""), [number(1.0), number(1.5)]).unwrap();
    let refused = partly.decode_slice(&octets(&numbers));
    assert!(matches!(refused, Err(DecoderError::UnknownDiscriminant { .. })), "{refused:?}");
}

/// Behind a field of the octet boundary 8, the record is at the same place whatever its variant says.
#[test]
fn a_description_serves_the_variants_inside_the_elements() {
    let row = |reading: HLAvariantRecord| HLAfixedRecord::new().with(HLAfloat64BE(1.5)).with(reading);
    let expected = octets(&array(row(text("")), [row(text("a")), row(text("b")), row(number(2.5))]));
    let partial = [row(text_alone("a")), row(text_alone("b")), row(number(2.5))];
    assert_eq!(octets(&in_place(row(text_alone("")), &partial)), expected);
    assert_eq!(octets(&in_place(row(bare()), &partial)), expected);
    assert_eq!(octets(&in_place(row(text("")), &partial)), expected);

    // In an array, in a variant and in an extendable record.
    let several = |elements: &[HLAvariantRecord]| in_place(text_alone(""), elements);
    let whole = array(array(text(""), []), [array(text(""), [text("a")]), array(text(""), [number(1.0)])]);
    let arrays = in_place(several(&[]), &[several(&[text_alone("a")]), several(&[number(1.0)])]);
    assert_eq!(octets(&framed(arrays)), octets(&framed(whole)));

    let choice = |reading: HLAvariantRecord| {
        let mut choice = HLAvariantRecord::new(HLAoctet(0));
        choice.set_variant(HLAoctet(1), row(reading)).unwrap();
        choice
    };
    let whole = array(choice(text("")), [choice(text("a")), choice(number(2.5))]);
    let choices = in_place(choice(text_alone("")), &[choice(text_alone("a")), choice(number(2.5))]);
    assert_eq!(octets(&framed(choices)), octets(&framed(whole)));

    let extendable = |reading: HLAvariantRecord| {
        let mut extendable = HLAextendableVariantRecord::new(HLAoctet(0));
        extendable.set_variant(HLAoctet(1), row(reading)).unwrap();
        extendable
    };
    let whole = array(extendable(text("")), [extendable(text("a")), extendable(number(2.5))]);
    let mut extendables =
        in_place(extendable(text("")), &[extendable(text_alone("a")), extendable(number(2.5))]);
    assert_eq!(octets(&framed(extendables.clone())), octets(&framed(whole.clone())));
    extendables.decode_slice_strict(&octets(&whole)).unwrap();
    assert_eq!(octets(&extendables), octets(&whole));
}

#[test]
fn the_alternative_of_the_other_discriminants_describes_too() {
    let with_other = |mut reading: HLAvariantRecord| {
        reading.set_other_variant(HLAfloat64BE(2.5));
        reading.set_discriminant(HLAinteger32BE(50)).unwrap();
        reading
    };
    let other = with_other(text_alone(""));
    let whole = |text: &str| {
        let mut reading = other.clone();
        reading.set_variant(HLAinteger32BE(TEXT), HLAunicodeString::new(text)).unwrap();
        reading
    };
    let expected = octets(&framed(array(other.clone(), [whole("a"), other.clone()])));
    assert_eq!(expected.len(), 8 + 8 + 16 + 16 + 1);
    assert_eq!(octets(&framed(in_place(text_alone(""), &[text_alone("a"), other.clone()]))), expected);
    assert_eq!(octets(&framed(in_place(bare(), &[text_alone("a"), other.clone()]))), expected);
    // It is not for a discriminant that an element says has no data.
    let mut without = other.clone();
    without.set_empty_variant(HLAinteger32BE(NOTHING)).unwrap();
    without.set_discriminant(HLAinteger32BE(NOTHING)).unwrap();
    let nothing = octets(&framed(array(without.clone(), [without.clone()])));
    assert_eq!(nothing.len(), 8 + 8 + 4 + 1);
    assert_eq!(octets(&framed(in_place(other.clone(), &[without.clone()]))), nothing);
    // Nor for one that has its own in another element.
    let mut wrong = with_other(bare());
    wrong.set_discriminant(HLAinteger32BE(TEXT)).unwrap();
    let error = Err(EncoderError::NoVariantForDiscriminant);
    assert_eq!(in_place(other.clone(), &[wrong.clone(), whole("a")]).to_bytes(), error);
    // Nor for one that another element says has no data.
    wrong.set_discriminant(HLAinteger32BE(NOTHING)).unwrap();
    assert_eq!(octets(&wrong).len(), 16);
    assert_eq!(in_place(other.clone(), &[wrong, without]).to_bytes(), error);
    let mut fixed = HLAfixedArray::new(with_other(bare()), 2);
    put(fixed.get_mut(1), &whole("a"));
    let texts = HLAfixedArray::from_elements(other.clone(), [whole("a"), whole("b")]).unwrap();
    let refused = fixed.decode_slice(&octets(&texts));
    assert!(matches!(refused, Err(DecoderError::UnknownDiscriminant { .. })), "{refused:?}");
}

#[test]
fn a_discriminant_without_the_variant_another_element_has_is_refused() {
    let mut without = text_alone("");
    without.set_empty_variant(HLAinteger32BE(NUMBER)).unwrap();
    assert_eq!(octets(&without), [0, 0, 0, 2]);
    let refused = in_place(without.clone(), &[without.clone(), number(1.5)]);
    assert_eq!(refused.to_bytes(), Err(EncoderError::NoVariantForDiscriminant));
    let mut fixed = HLAfixedArray::new(without.clone(), 2);
    put(fixed.get_mut(1), &number(1.5));
    let numbers = HLAfixedArray::from_elements(text(""), [number(1.0), number(2.0)]).unwrap();
    let error = fixed.decode_slice(&octets(&numbers));
    assert!(matches!(error, Err(DecoderError::UnknownDiscriminant { .. })), "{error:?}");
    // With another discriminant it says nothing wrong.
    without.set_discriminant(HLAinteger32BE(TEXT)).unwrap();
    let expected = octets(&array(text(""), [text(""), number(1.5)]));
    assert_eq!(octets(&in_place(without.clone(), &[without.clone(), number(1.5)])), expected);
    assert_eq!(octets(&in_place(number(0.0), &[without, number(1.5)])), expected);
}

// ---- Elements that leave the array

#[test]
fn an_array_keeps_what_the_elements_that_leave_it_said() {
    let readings = in_place(text_alone(""), &[text_alone("ab"), number(1.5)]);
    let empties: [fn(&mut HLAvariableArray); 3] = [
        |array| array.clear(),
        |array| array.resize(0),
        |array| array.decode_slice_strict(&[0, 0, 0, 0]).unwrap(),
    ];
    for (index, empty) in empties.iter().enumerate() {
        let mut array = readings.clone();
        empty(&mut array);
        assert!(array.is_empty());
        assert_eq!(array.octet_boundary(), 8, "{index}");
        assert_eq!(octets(&framed(array.clone())), no_reading(), "{index}");
        let mut around = framed(array);
        around.decode_slice_strict(&no_reading()).unwrap();
        assert_eq!(octets(&around), no_reading());
    }
    let texts = octets(&framed(array(text(""), [text("ab"), text("c")])));
    let mut resized = readings.clone();
    resized.resize(1);
    resized.push(text_alone("c")).unwrap();
    assert_eq!(octets(&framed(resized)), texts);
    let mut set = readings.clone();
    set.set(1, text_alone("c")).unwrap();
    assert_eq!(octets(&framed(set.clone())), texts);
    // What it kept serves the array that holds it.
    let outer =
        in_place(HLAvariableArray::new(text_alone("")), &[set, array(text_alone(""), [text_alone("d")])]);
    let whole = [array(text(""), [text("ab"), text("c")]), array(text(""), [text("d")])];
    assert_eq!(octets(&framed(outer)), octets(&framed(array(array(text(""), []), whole))));

    let mut fixed = HLAfixedArray::new(text_alone("a"), 2);
    put(fixed.get_mut(0), &number(1.5));
    fixed.set(0, text_alone("a")).unwrap();
    assert_eq!(octets(&framed(fixed.clone())), octets(&framed(HLAfixedArray::new(text("a"), 2))));

    let outer = in_place(HLAfixedArray::new(text_alone("a"), 2), &[fixed.clone()]);
    let whole = HLAfixedArray::new(text("a"), 2);
    assert_eq!(octets(&framed(outer)), octets(&framed(array(whole.clone(), [whole]))));

    // One after the other, each says a part; one that contradicts them is forgotten.
    let mut third = bare();
    third.set_variant(HLAinteger32BE(4), HLAunicodeString::new("")).unwrap();
    let mut other = bare();
    other.set_variant(HLAinteger32BE(TEXT), HLAfloat64BE(1.0)).unwrap();
    let mut together = in_place(text_alone(""), &[number_alone(1.0), other.clone()]);
    together.clear();
    assert_eq!(together.octet_boundary(), 8);
    let mut array = HLAvariableArray::new(text_alone(""));
    for element in [number_alone(1.0), third, other] {
        array.resize(1);
        put(array.get_mut(0), &element);
        array.clear();
        assert_eq!(array.octet_boundary(), 8);
    }
    assert_eq!(octets(&framed(array)), no_reading());
}

/// The elements of an array in an element that leaves another array do not count any more either.
#[test]
fn elements_that_contradicted_each_other_are_forgotten_when_they_leave() {
    let small = || HLAfixedRecord::new().with(HLAoctet(1));
    let large = || small().with(HLAfloat64BE(1.0));
    let good = || array(small(), [small()]);
    let contradictory = || in_place(small(), &[small(), large()]);
    let row = |inner| HLAfixedRecord::new().with(text("")).with(inner);
    let mut choice = HLAvariantRecord::new(HLAoctet(0));
    choice.set_variant(HLAoctet(1), good()).unwrap();
    let mut more = choice.clone();
    more.set_variant(HLAoctet(2), contradictory()).unwrap();
    let mut rows = in_place(row(good()), &[row(contradictory())]);
    let mut choices = in_place(choice.clone(), &[more]);
    assert!(not_encoded(&framed(rows.clone())).contains(NOT_ONE_DATATYPE));
    assert!(not_encoded(&framed(choices.clone())).contains(NOT_ONE_DATATYPE));
    rows.set(0, row(good())).unwrap();
    choices.set(0, choice.clone()).unwrap();
    assert_eq!(octets(&framed(rows)), octets(&framed(array(row(good()), [row(good())]))));
    assert_eq!(octets(&framed(choices)), octets(&framed(array(choice.clone(), [choice]))));
}

// ---- Descriptions that are not of one datatype

#[test]
fn elements_that_describe_different_datatypes_are_refused() {
    let mut other = bare();
    other.set_variant(HLAinteger32BE(TEXT), HLAfloat64BE(1.0)).unwrap();
    let mut readings = in_place(text(""), &[text("ab"), other.clone()]);
    assert!(not_encoded(&readings).contains(NOT_ONE_DATATYPE));
    assert!(not_encoded(&framed(readings.clone())).contains(NOT_ONE_DATATYPE));
    let received = octets(&array(text(""), [text("a")]));
    assert!(not_decoded(readings.clone(), &received).contains(NOT_ONE_DATATYPE));
    assert!(not_decoded(framed(readings.clone()), &no_reading()).contains(NOT_ONE_DATATYPE));
    readings.set(1, text("c")).unwrap();
    assert_eq!(octets(&readings), octets(&array(text(""), [text("ab"), text("c")])));

    // The octet boundary of the whole is the same, and that of a variant is not.
    let mut swapped = other.clone();
    swapped.set_variant(HLAinteger32BE(NUMBER), HLAunicodeString::new("a")).unwrap();
    assert!(not_encoded(&in_place(text(""), &[number(1.0), swapped])).contains(NOT_ONE_DATATYPE));
    // Records that have not as many fields, and parts that are not of one class.
    let row = |reading: HLAvariantRecord| HLAfixedRecord::new().with(HLAoctet(0)).with(reading);
    let longer = row(text("")).with(HLAoctet(1));
    for pair in [[row(text("")), longer.clone()], [longer, row(text(""))]] {
        assert!(not_encoded(&in_place(row(text("")), &pair)).contains(NOT_ONE_DATATYPE));
        let mut fixed = HLAfixedArray::new(row(text("")), 2);
        pair.iter().enumerate().for_each(|(index, element)| put(fixed.get_mut(index), element));
        assert!(not_encoded(&fixed).contains(NOT_ONE_DATATYPE));
        assert!(not_decoded(fixed, &[0; 64]).contains(NOT_ONE_DATATYPE));
    }
    fn choice(alternative: impl DataElement) -> HLAvariantRecord {
        let mut choice = HLAvariantRecord::new(HLAoctet(0));
        choice.set_variant(HLAoctet(1), alternative).unwrap();
        choice
    }
    let idle = |alternative: HLAvariantRecord| {
        let mut idle = choice(HLAoctet(1));
        idle.set_variant(HLAoctet(2), alternative).unwrap();
        idle.set_discriminant(HLAoctet(1)).unwrap();
        idle
    };
    let mut wide = HLAvariantRecord::new(HLAinteger64BE(0));
    wide.set_variant(HLAinteger64BE(1), HLAoctet(1)).unwrap();
    let mut open = HLAextendableVariantRecord::new(HLAinteger64BE(0));
    open.set_variant(HLAinteger64BE(1), HLAoctet(1)).unwrap();
    let several = choice(array(text(""), [text("")]));
    let single = choice(HLAfixedArray::new(text(""), 1));
    for pair in [
        [choice(text("")), several.clone()],
        [several, single],
        [choice(wide.clone()), choice(open.clone())],
        [choice(open), choice(wide)],
        [idle(text("")), idle(HLAvariantRecord::new(HLAoctet(0)))],
        [choice(text("")), choice(HLAoctet(1))],
        [choice(HLAoctet(1)), choice(text(""))],
    ] {
        assert!(not_encoded(&in_place(pair[0].clone(), &pair)).contains(NOT_ONE_DATATYPE), "{pair:?}");
    }

    // Without variant records, by the octet boundary alone.
    let short = HLAfixedRecord::new().with(HLAoctet(1));
    let long = short.clone().with(HLAfloat64BE(1.0));
    assert!(not_encoded(&in_place(short.clone(), &[short, long])).contains(NOT_ONE_DATATYPE));
}

/// What the elements are is what is encoded, but an array cannot decode elements its prototype is not of.
#[test]
fn elements_that_are_all_changed_to_another_datatype_are_not_those_of_the_prototype() {
    let mut other = bare();
    other.set_variant(HLAinteger32BE(TEXT), HLAfloat64BE(1.0)).unwrap();
    let whole = array(other.clone(), [other.clone(), other.clone()]);
    let changed = in_place(text_alone(""), &[other.clone(), other.clone()]);
    assert_eq!(octets(&changed), octets(&whole));
    assert_eq!(octets(&framed(changed.clone())), octets(&framed(whole.clone())));
    assert!(not_decoded(changed, &octets(&whole)).contains("that of its prototype"));

    // Without variant records, in an array and in the elements of another.
    let small = || HLAfixedRecord::new().with(HLAoctet(1));
    let large = || HLAfixedRecord::new().with(HLAfloat64BE(1.5));
    let shrunk = in_place(large(), &[small(), small()]);
    assert_eq!(octets(&framed(shrunk)), octets(&framed(array(small(), [small(), small()]))));
    let mut grown = HLAfixedArray::new(small(), 1);
    put(grown.get_mut(0), &large());
    let row = |inner: HLAfixedArray| HLAfixedRecord::new().with(HLAoctet(1)).with(inner);
    let mut rows = framed(HLAfixedArray::new(row(grown), 2));
    let whole = framed(HLAfixedArray::new(row(HLAfixedArray::new(large(), 1)), 2));
    assert_eq!(octets(&rows), octets(&whole));
    rows.decode_slice_strict(&octets(&whole)).unwrap();
    assert_eq!(octets(&rows), octets(&whole));
}

// ---- Other elements

#[test]
fn an_array_of_records_takes_its_prototype_from_them_when_their_class_has_no_datatype() {
    let point = |x: f64| HLAfixedRecord::new().with(HLAoctet(1)).with(HLAfloat64BE(x));
    let whole = array(point(0.0), [point(1.5), point(2.5)]);
    let mut of = HLAvariableArray::of([point(1.5), point(2.5)]);
    let around = |array: &HLAvariableArray| HLAfixedRecord::new().with(HLAinteger32BE(1)).with(array.clone());
    assert_eq!(octets(&around(&of)), octets(&around(&whole)));
    assert_eq!(of, whole);
    let other = octets(&array(point(0.0), [point(3.5), point(4.5), point(5.5)]));
    of.decode_slice_strict(&other).unwrap();
    assert_eq!(octets(&of), other);
    of.clear();
    assert_eq!(octets(&framed(of)), octets(&framed(HLAvariableArray::new(point(0.0)))));
    assert_eq!(
        HLAvariableArray::of([HLAoctet(1)]).prototype().downcast_ref::<HLAoctet>(),
        Some(&HLAoctet(0))
    );
}

/// An element of the federate: a reading that says itself where it is placed.
#[derive(Debug, Clone)]
struct Wrapped(HLAvariantRecord);

impl DataElement for Wrapped {
    fn octet_boundary(&self) -> usize {
        self.0.octet_boundary()
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        self.0.encode_into(writer)
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        self.0.decode_from(reader)
    }

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }
}

#[test]
fn an_element_of_the_federate_is_taken_at_its_word() {
    let mut wrapped = array(Wrapped(text("")), [Wrapped(text("ab")), Wrapped(number(1.5))]);
    assert_eq!(octets(&framed(wrapped.clone())), text_and_number());
    wrapped.decode_slice_strict(&octets(&array(text(""), [number(3.0)]))).unwrap();
    assert_eq!(wrapped.len(), 1);
    // Two that say different octet boundaries are not of one datatype.
    let partly = array(Wrapped(text("")), [Wrapped(text_alone("ab")), Wrapped(number(1.5))]);
    assert!(not_encoded(&partly).contains(NOT_ONE_DATATYPE));
}

/// One that has the octet boundary 8 whatever is in it, and takes any variant record for its datatype.
#[derive(Debug, Clone)]
struct Eight;

impl DataElement for Eight {
    fn octet_boundary(&self) -> usize {
        8
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        writer.align(8);
        writer.status()
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        reader.align(8)
    }

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.is::<HLAvariantRecord>()
    }
}

#[test]
fn a_prototype_of_the_federate_leaves_the_rest_to_the_elements() {
    let mut partial = HLAvariantRecord::new(HLAoctet(0));
    partial.set_variant(HLAoctet(1), HLAoctet(5)).unwrap();
    let mut whole = partial.clone();
    whole.set_variant(HLAoctet(2), HLAfloat64BE(0.0)).unwrap();
    whole.set_discriminant(HLAoctet(1)).unwrap();
    let row = |inner: &HLAvariantRecord| {
        let mut reading = bare();
        let row = HLAfixedRecord::new().with(HLAfloat64BE(1.0)).with(HLAoctet(2)).with(inner.clone());
        reading.set_variant(HLAinteger32BE(NUMBER), row).unwrap();
        reading
    };
    let mut elements = HLAvariableArray::from_elements(Eight, [row(&partial), row(&whole)]).unwrap();
    let both = octets(&array(row(&whole), [row(&whole), row(&whole)]));
    assert_eq!(octets(&elements), both);
    elements.set(1, row(&partial)).unwrap();
    assert_eq!(octets(&elements), both);

    // An extendable record has its place whatever its alternatives are: one of them cannot be encoded at all.
    #[derive(Debug, Clone, PartialEq)]
    struct Sixteen;
    impl Encode for Sixteen {
        const OCTET_BOUNDARY: usize = 16;
        fn encode(&self, writer: &mut ByteWriter<'_>) {
            writer.align(16);
        }
    }
    impl Decode for Sixteen {
        fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
            reader.align(16).map(|()| Self)
        }
    }
    let mut extendable = HLAextendableVariantRecord::new(HLAoctet(0));
    extendable.set_variant(HLAoctet(1), Sixteen).unwrap();
    assert!(not_encoded(&framed(extendable.clone())).contains("octet boundary above 8"));
    extendable.set_empty_variant(HLAoctet(2)).unwrap();
    assert_eq!(octets(&framed(extendable)), [7, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 9]);
}

// ---- Any datatype

#[test]
fn random_values_have_the_octets_of_their_datatype_or_are_refused() {
    let (mut decoded, mut refused) = (0, 0);
    for seed in 1..=4000u64 {
        let random = &mut XorShift(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let datatype = random_type(random, 4);
        let value = random_value(random, &datatype);
        let expected = octets_of(&datatype, &value);
        let before = random_value(random, &datatype);
        for told in [Told::All, Told::Together] {
            let element = element_of(random, &datatype, &value, told);
            let encoded = element.view().to_bytes();
            assert_eq!(encoded.as_ref(), Ok(&expected), "seed {seed}, {told:?}: {element:?}");
            assert_eq!(element.view().encoded_length(), Ok(expected.len()));

            let mut into = element_of(random, &datatype, &before, told);
            match (into.view_mut().decode_slice_strict(&expected), into.view().to_bytes()) {
                (Ok(()), Ok(encoded)) => {
                    assert_eq!(encoded, expected, "seed {seed}, {told:?}");
                    decoded += 1;
                }
                // The place is known, and an element that lacks the variant cannot take it; an extendable
                // record keeps its octets and cannot be encoded.
                (Err(DecoderError::UnknownDiscriminant { .. }), _)
                | (Ok(()), Err(EncoderError::NoVariantForDiscriminant))
                    if told == Told::Together =>
                {
                    refused += 1;
                }
                (error, _) => panic!("seed {seed}, {told:?}: {error:?} for {into:?}"),
            }
        }
    }
    assert!(decoded > 6000 && refused > 100, "{decoded} decoded, {refused} refused");
}
