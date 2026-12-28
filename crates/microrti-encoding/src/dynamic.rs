//! The dynamic containers: constructed datatypes assembled at run time from boxed data elements, like
//! the complex encoding helpers of the Java and C++ APIs (12.11.4.2, 12.12.4.2).

use std::borrow::Cow;

use crate::buffer::{ByteReader, ByteWriter, COUNT_BOUNDARY};
use crate::element::{DataElement, DynElement};
use crate::error::{DecoderError, EncoderError};
use crate::extendable;
use crate::layout::{self, Alternatives, Constructed, Layout, Missing, Problem};
use crate::typed::dishonest_count;

fn mismatch(context: &'static str) -> EncoderError {
    EncoderError::TypeMismatch { context }
}

fn out_of_range(index: usize, size: usize) -> EncoderError {
    EncoderError::IndexOutOfRange { index, size }
}

/// Implements `PartialEq` through element equality: same datatype and same encoding.
macro_rules! element_equality {
    ($($name:ident),+) => {$(
        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                let (left, right): (&DynElement, &DynElement) = (self, other);
                left == right
            }
        }
    )+};
}

element_equality!(
    HLAfixedRecord,
    HLAfixedArray,
    HLAvariableArray,
    HLAvariantRecord,
    HLAextendableVariantRecord
);

/// `HLAfixedRecord` (IEEE 1516.2 4.14.10.1): fields of any datatypes, encoded in order, each at its own
/// octet boundary. Nothing follows the last field. The octet boundary of the record is the largest
/// boundary of its fields.
#[derive(Debug, Clone, Default)]
pub struct HLAfixedRecord {
    fields: Vec<Box<DynElement>>,
}

impl HLAfixedRecord {
    /// A record without fields.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a field, builder style.
    pub fn with(mut self, element: impl DataElement) -> Self {
        self.fields.push(Box::new(element));
        self
    }

    /// Appends a field.
    pub fn push(&mut self, element: impl DataElement) -> &mut Self {
        self.fields.push(Box::new(element));
        self
    }

    /// Appends an already boxed field.
    pub fn push_boxed(&mut self, element: Box<DynElement>) -> &mut Self {
        self.fields.push(element);
        self
    }

    /// Number of fields.
    pub fn len(&self) -> usize {
        self.fields.len()
    }

    /// True for a record without fields.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The field at `index`.
    pub fn get(&self, index: usize) -> Option<&DynElement> {
        self.fields.get(index).map(|field| &**field)
    }

    /// The field at `index`, mutable. Its value may change, its datatype stays.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut DynElement> {
        self.fields.get_mut(index).map(|field| &mut **field)
    }

    /// The field at `index` as a `T`, if it is one.
    pub fn get_as<T: DataElement>(&self, index: usize) -> Option<&T> {
        self.get(index)?.downcast_ref::<T>()
    }

    /// Replaces the field at `index` by an element of the same datatype.
    pub fn set(&mut self, index: usize, element: impl DataElement) -> Result<(), EncoderError> {
        let size = self.fields.len();
        let field = self.fields.get_mut(index).ok_or_else(|| out_of_range(index, size))?;
        if !field.is_same_type_as(&element) {
            return Err(mismatch("element does not have the datatype of the field it replaces"));
        }
        *field = Box::new(element);
        Ok(())
    }

    /// The fields in order.
    pub fn iter(&self) -> impl Iterator<Item = &DynElement> {
        self.fields.iter().map(|field| &**field)
    }
}

/// The layout `known` of a part, or what the part says itself.
fn known_or_said<'a>(known: Option<&'a Layout>, part: &DynElement) -> Cow<'a, Layout> {
    known.map_or_else(|| Cow::Owned(Layout::of(part)), Cow::Borrowed)
}

impl Constructed for HLAfixedRecord {
    fn settled(&self) -> Option<usize> {
        self.iter().try_fold(1, |boundary, field| Some(layout::settled(field)?.max(boundary)))
    }

    fn settled_boundary(&self) -> usize {
        self.iter().map(layout::settled_boundary).max().unwrap_or(1)
    }

    fn describe(&self) -> Layout {
        Layout::record(self.iter())
    }

    fn covered(&self, layout: &Layout) -> bool {
        layout.covers_record(&self.fields)
    }

    fn write(&self, layout: Option<&Layout>, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        let Some(layout) = layout else {
            return self.iter().try_for_each(|field| layout::write_settled(field, writer));
        };
        for (index, field) in self.fields.iter().enumerate() {
            let known = known_or_said(layout.part(index), &**field);
            // The first field is where the record is, whatever its octet boundary.
            if let Some(problem) = known.problem().filter(|_| index > 0) {
                return Err(refused([&**field], &known, problem));
            }
            layout::write_part(&**field, &known, writer)?;
        }
        Ok(())
    }

    fn read(&mut self, layout: Option<&Layout>, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        let Some(layout) = layout else {
            return self.fields.iter_mut().try_for_each(|field| layout::read_settled(&mut **field, reader));
        };
        for (index, field) in self.fields.iter_mut().enumerate() {
            let known = known_or_said(layout.part(index), &**field);
            if let Some(problem) = known.problem().filter(|_| index > 0) {
                return Err(problem.into());
            }
            layout::read_part(&mut **field, &known, reader)?;
        }
        Ok(())
    }
}

/// Why `parts` cannot be encoded: what is wrong with one of them, or else that their place is not known.
fn refused<'a>(
    parts: impl IntoIterator<Item = &'a DynElement>,
    layout: &Layout,
    problem: Problem,
) -> EncoderError {
    let mut counter = ByteWriter::counter();
    let encoded = parts.into_iter().try_for_each(|part| layout::write_part(part, layout, &mut counter));
    encoded.err().unwrap_or(problem.into())
}

/// The methods of `DataElement` that place a container: as the outermost one, by what it says itself.
macro_rules! placed_by_itself {
    () => {
        fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
            layout::write_outermost(self, writer)?;
            writer.status()
        }

        fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
            layout::read_outermost(self, reader)
        }
    };
}

impl DataElement for HLAfixedRecord {
    fn octet_boundary(&self) -> usize {
        self.fields.iter().map(|field| field.octet_boundary()).max().unwrap_or(1)
    }

    placed_by_itself!();

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.downcast_ref::<Self>().is_some_and(|other| {
            self.fields.len() == other.fields.len()
                && self.fields.iter().zip(&other.fields).all(|(left, right)| left.is_same_type_as(&**right))
        })
    }
}

/// Accessors shared by the two array containers.
macro_rules! array_accessors {
    ($name:ident) => {
        impl $name {
            /// The element every member of the array must match.
            pub fn prototype(&self) -> &DynElement {
                &*self.prototype
            }

            /// Number of elements.
            pub fn len(&self) -> usize {
                self.elements.len()
            }

            /// True for an array without elements.
            pub fn is_empty(&self) -> bool {
                self.elements.is_empty()
            }

            /// The element at `index`.
            pub fn get(&self, index: usize) -> Option<&DynElement> {
                self.elements.get(index).map(|element| &**element)
            }

            /// The element at `index`, mutable. Its value may change, its datatype stays. A variant record in
            /// it may be given variants of its datatype that it lacks: they tell the array the octet boundary
            /// of its elements, and an array whose elements contradict each other is not encoded.
            pub fn get_mut(&mut self, index: usize) -> Option<&mut DynElement> {
                self.elements.get_mut(index).map(|element| &mut **element)
            }

            /// The element at `index` as a `T`, if it is one.
            pub fn get_as<T: DataElement>(&self, index: usize) -> Option<&T> {
                self.get(index)?.downcast_ref::<T>()
            }

            /// Replaces the element at `index` by an element matching the prototype.
            pub fn set(&mut self, index: usize, element: impl DataElement) -> Result<(), EncoderError> {
                let size = self.elements.len();
                if !self.prototype.is_same_type_as(&element) {
                    return Err(mismatch("element does not match the prototype of the array"));
                }
                let slot = self.elements.get_mut(index).ok_or_else(|| out_of_range(index, size))?;
                let gone = std::mem::replace(slot, Box::new(element));
                self.keep_said(&[gone]);
                Ok(())
            }

            /// The elements in order.
            pub fn iter(&self) -> impl Iterator<Item = &DynElement> {
                self.elements.iter().map(|element| &**element)
            }

            fn checked<E: DataElement>(
                prototype: Box<DynElement>,
                elements: impl IntoIterator<Item = E>,
            ) -> Result<Self, EncoderError> {
                let mut array = Self { prototype, elements: Vec::new(), dropped: None };
                for element in elements {
                    if !array.prototype.is_same_type_as(&element) {
                        return Err(mismatch("element does not match the prototype of the array"));
                    }
                    array.elements.push(Box::new(element));
                }
                Ok(array)
            }

            /// How the elements are placed, by the layout of the array.
            fn element_layout<'a>(&self, layout: &'a Layout) -> Cow<'a, Layout> {
                layout.part(0).map_or_else(|| Cow::Owned(self.said()), Cow::Borrowed)
            }

            /// All that is said of the datatype of the elements.
            fn said(&self) -> Layout {
                let known = self.dropped.clone().unwrap_or_else(|| Layout::of(&*self.prototype));
                Layout::together(&self.elements, known)
            }

            /// Keeps what elements that leave the array said and the prototype does not.
            fn keep_said(&mut self, gone: &[Box<DynElement>]) {
                if gone.is_empty() || layout::settled(&*self.prototype).is_some() {
                    return;
                }
                let more = match &self.dropped {
                    Some(known) => known.completed(gone),
                    None => Layout::of(&*self.prototype).completed(gone),
                };
                if more.is_some() {
                    self.dropped = more;
                }
            }
        }
    };
}

/// `HLAfixedArray` (IEEE 1516.2 4.14.10.4): a fixed number of elements of one datatype, encoded in order
/// without a count. The octet boundary is the boundary of the element datatype.
#[derive(Debug, Clone)]
pub struct HLAfixedArray {
    prototype: Box<DynElement>,
    elements: Vec<Box<DynElement>>,
    /// What the prototype and the elements that left said together, if that is more than the prototype says.
    dropped: Option<Layout>,
}

array_accessors!(HLAfixedArray);

impl HLAfixedArray {
    /// An array of `size` copies of `prototype`.
    pub fn new(prototype: impl DataElement, size: usize) -> Self {
        let prototype: Box<DynElement> = Box::new(prototype);
        let elements = (0..size).map(|_| prototype.clone()).collect();
        Self { prototype, elements, dropped: None }
    }

    /// An array holding `elements`, each of which must match `prototype`.
    pub fn from_elements<E: DataElement>(
        prototype: impl DataElement,
        elements: impl IntoIterator<Item = E>,
    ) -> Result<Self, EncoderError> {
        Self::checked(Box::new(prototype), elements)
    }
}

impl Constructed for HLAfixedArray {
    fn settled(&self) -> Option<usize> {
        layout::settled_alike(&*self.prototype, &self.elements)
    }

    fn settled_boundary(&self) -> usize {
        layout::settled_boundary(&*self.prototype)
    }

    fn describe(&self) -> Layout {
        Layout::array(1, self.said())
    }

    fn covered(&self, layout: &Layout) -> bool {
        self.dropped.is_none() && layout.covers_array(1, &*self.prototype, &self.elements)
    }

    fn write(&self, layout: Option<&Layout>, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        let Some(layout) = layout else {
            return layout::write_settled_elements(&*self.prototype, &self.elements, writer);
        };
        let element = self.element_layout(layout);
        // The first element is where the array is, whatever its octet boundary.
        if let Some(problem) = element.problem().filter(|_| self.len() > 1) {
            return Err(refused(self.iter(), &element, problem));
        }
        self.iter().try_for_each(|member| layout::write_part(member, &element, writer))
    }

    fn read(&mut self, layout: Option<&Layout>, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        let element = layout.map(|layout| self.element_layout(layout));
        if let Some(problem) = element.as_ref().and_then(|known| known.problem()).filter(|_| self.len() > 1) {
            return Err(problem.into());
        }
        for member in &mut self.elements {
            let start = reader.position();
            match &element {
                Some(known) => layout::read_part(&mut **member, known, reader)?,
                None => layout::read_settled(&mut **member, reader)?,
            }
            reader.count_element(start)?;
        }
        Ok(())
    }
}

impl DataElement for HLAfixedArray {
    fn octet_boundary(&self) -> usize {
        Layout::of(self).boundary()
    }

    placed_by_itself!();

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.downcast_ref::<Self>().is_some_and(|other| {
            self.elements.len() == other.elements.len() && self.prototype.is_same_type_as(&*other.prototype)
        })
    }
}

/// `HLAvariableArray` (IEEE 1516.2 4.14.10.5): the element count as `HLAinteger32BE`, then the elements
/// of one datatype, each at its own octet boundary. An empty array is the count alone. The octet boundary
/// is the larger of 4 and the boundary of the element datatype.
#[derive(Debug, Clone)]
pub struct HLAvariableArray {
    prototype: Box<DynElement>,
    elements: Vec<Box<DynElement>>,
    /// What the prototype and the elements that left said together, if that is more than the prototype says.
    dropped: Option<Layout>,
}

array_accessors!(HLAvariableArray);

impl HLAvariableArray {
    /// An empty array whose elements will match `prototype`.
    pub fn new(prototype: impl DataElement) -> Self {
        Self { prototype: Box::new(prototype), elements: Vec::new(), dropped: None }
    }

    /// An array holding `elements`, each of which must match `prototype`.
    pub fn from_elements<E: DataElement>(
        prototype: impl DataElement,
        elements: impl IntoIterator<Item = E>,
    ) -> Result<Self, EncoderError> {
        Self::checked(Box::new(prototype), elements)
    }

    /// An array of statically typed elements; the prototype is `T::default()`, or a copy of the first element
    /// if that is not of the datatype of the default, as an [`HLAfixedRecord`] that has fields.
    pub fn of<T: DataElement + Default>(elements: impl IntoIterator<Item = T>) -> Self {
        let elements: Vec<_> =
            elements.into_iter().map(|element| Box::new(element) as Box<DynElement>).collect();
        let default: Box<DynElement> = Box::<T>::default();
        let prototype = match elements.first() {
            Some(first) if !default.is_same_type_as(&**first) => first.clone(),
            _ => default,
        };
        Self { prototype, elements, dropped: None }
    }

    /// Appends an element, which must match the prototype.
    pub fn push(&mut self, element: impl DataElement) -> Result<&mut Self, EncoderError> {
        if !self.prototype.is_same_type_as(&element) {
            return Err(mismatch("element does not match the prototype of the array"));
        }
        self.elements.push(Box::new(element));
        Ok(self)
    }

    /// Shrinks the array, or grows it with copies of the prototype.
    pub fn resize(&mut self, size: usize) {
        let gone = self.elements.split_off(size.min(self.elements.len()));
        self.keep_said(&gone);
        let prototype = &self.prototype;
        self.elements.resize_with(size, || prototype.clone());
    }

    /// Removes every element.
    pub fn clear(&mut self) {
        self.resize(0);
    }
}

impl Constructed for HLAvariableArray {
    fn settled(&self) -> Option<usize> {
        layout::settled_alike(&*self.prototype, &self.elements).map(|boundary| boundary.max(COUNT_BOUNDARY))
    }

    fn settled_boundary(&self) -> usize {
        layout::settled_boundary(&*self.prototype).max(COUNT_BOUNDARY)
    }

    fn describe(&self) -> Layout {
        Layout::array(COUNT_BOUNDARY, self.said())
    }

    fn covered(&self, layout: &Layout) -> bool {
        self.dropped.is_none() && layout.covers_array(COUNT_BOUNDARY, &*self.prototype, &self.elements)
    }

    fn write(&self, layout: Option<&Layout>, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        writer.put_count(self.len());
        let Some(layout) = layout else {
            return layout::write_settled_elements(&*self.prototype, &self.elements, writer);
        };
        if self.is_empty() {
            return Ok(());
        }
        let element = self.element_layout(layout);
        if let Some(problem) = element.problem() {
            return Err(refused(self.iter(), &element, problem));
        }
        self.iter().try_for_each(|member| layout::write_part(member, &element, writer))
    }

    fn read(&mut self, layout: Option<&Layout>, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        let count = reader.read_count()?;
        let remaining = reader.remaining();
        if count == 0 {
            self.clear();
            return Ok(());
        }
        let element = layout.map(|layout| self.element_layout(layout));
        self.clear();
        if let Some(known) = &element {
            if let Some(problem) = known.problem() {
                return Err(problem.into());
            }
            if !known.covers(&*self.prototype) {
                return Err(Problem::Conflict.into());
            }
        }
        for _ in 0..count {
            let mut member = self.prototype.clone();
            let start = reader.position();
            match &element {
                Some(known) => layout::read_part(&mut *member, known, reader),
                None => layout::read_settled(&mut *member, reader),
            }
            .map_err(|error| dishonest_count(error, count, remaining))?;
            reader.count_element(start)?;
            self.elements.push(member);
        }
        Ok(())
    }
}

impl DataElement for HLAvariableArray {
    fn octet_boundary(&self) -> usize {
        Layout::of(self).boundary()
    }

    placed_by_itself!();

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.downcast_ref::<Self>().is_some_and(|other| self.prototype.is_same_type_as(&*other.prototype))
    }
}

#[derive(Debug, Clone)]
struct Variant {
    /// Encoded discriminant: discriminants are compared by their encoding.
    key: Vec<u8>,
    /// The alternative; `None` for a discriminant that carries no data.
    value: Option<Box<DynElement>>,
}

/// Discriminant bookkeeping shared by the two variant record containers.
#[derive(Debug, Clone)]
struct VariantTable {
    prototype: Box<DynElement>,
    discriminant: Box<DynElement>,
    variants: Vec<Variant>,
}

impl VariantTable {
    fn new(prototype: Box<DynElement>) -> Self {
        Self { discriminant: prototype.clone(), prototype, variants: Vec::new() }
    }

    fn key_of(&self, discriminant: &DynElement) -> Result<Vec<u8>, EncoderError> {
        if !self.prototype.is_same_type_as(discriminant) {
            return Err(mismatch("discriminant does not match the discriminant prototype"));
        }
        discriminant.to_bytes()
    }

    fn set(
        &mut self,
        discriminant: Box<DynElement>,
        value: Option<Box<DynElement>>,
    ) -> Result<(), EncoderError> {
        let key = self.key_of(&*discriminant)?;
        match self.position(&key) {
            Some(index) => self.variants[index].value = value,
            None => self.variants.push(Variant { key, value }),
        }
        self.discriminant = discriminant;
        Ok(())
    }

    fn select(&mut self, discriminant: Box<DynElement>) -> Result<(), EncoderError> {
        self.key_of(&*discriminant)?;
        self.discriminant = discriminant;
        Ok(())
    }

    fn index_of(&self, discriminant: &DynElement) -> Option<usize> {
        self.position(&discriminant.to_bytes().ok()?)
    }

    fn position(&self, key: &[u8]) -> Option<usize> {
        self.variants.iter().position(|variant| variant.key == key)
    }

    fn registered(&self) -> impl Iterator<Item = (&[u8], Option<&DynElement>)> {
        self.variants.iter().map(|variant| (&*variant.key, variant.value.as_deref()))
    }

    fn describe(&self, other: Option<&DynElement>) -> Alternatives {
        Alternatives {
            registered: self.registered().map(|(key, value)| (key.to_vec(), value.map(Layout::of))).collect(),
            other: other.map(|value| Box::new(Layout::of(value))),
        }
    }

    fn active_index(&self) -> Option<usize> {
        self.index_of(&*self.discriminant)
    }

    fn alternative_boundary(&self) -> usize {
        self.variants
            .iter()
            .filter_map(|variant| variant.value.as_deref())
            .map(|value| value.octet_boundary())
            .max()
            .unwrap_or(1)
    }

    fn same_shape(&self, other: &Self) -> bool {
        self.prototype.is_same_type_as(&*other.prototype)
            && self.variants.len() == other.variants.len()
            && self.variants.iter().all(|variant| {
                other.variants.iter().find(|candidate| candidate.key == variant.key).is_some_and(
                    |candidate| same_optional_type(variant.value.as_deref(), candidate.value.as_deref()),
                )
            })
    }
}

fn same_optional_type(left: Option<&DynElement>, right: Option<&DynElement>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.is_same_type_as(right),
        (None, None) => true,
        _ => false,
    }
}

/// Methods the two variant record containers have in common.
macro_rules! variant_record_api {
    ($name:ident) => {
        impl $name {
            /// Associates `value` with `discriminant` and makes that discriminant the active one.
            /// A previous association of the same discriminant is replaced.
            ///
            /// The discriminant must have the datatype of the discriminant prototype.
            pub fn set_variant(
                &mut self,
                discriminant: impl DataElement,
                value: impl DataElement,
            ) -> Result<&mut Self, EncoderError> {
                self.table.set(Box::new(discriminant), Some(Box::new(value)))?;
                self.selection_changed();
                Ok(self)
            }

            /// Registers `discriminant` as an enumerator without alternative data and makes it the
            /// active one.
            pub fn set_empty_variant(
                &mut self,
                discriminant: impl DataElement,
            ) -> Result<&mut Self, EncoderError> {
                self.table.set(Box::new(discriminant), None)?;
                self.selection_changed();
                Ok(self)
            }

            /// Makes `discriminant` the active one. It needs no association yet, but encoding fails
            /// until it has one.
            pub fn set_discriminant(
                &mut self,
                discriminant: impl DataElement,
            ) -> Result<&mut Self, EncoderError> {
                self.table.select(Box::new(discriminant))?;
                self.selection_changed();
                Ok(self)
            }

            /// The active discriminant.
            pub fn discriminant(&self) -> &DynElement {
                &*self.table.discriminant
            }

            /// The active discriminant as a `T`, if it is one.
            pub fn discriminant_as<T: DataElement>(&self) -> Option<&T> {
                self.discriminant().downcast_ref::<T>()
            }

            /// The active alternative as a `T`, if there is one and it is a `T`.
            pub fn value_as<T: DataElement>(&self) -> Option<&T> {
                self.value().ok()?.downcast_ref::<T>()
            }

            /// True if `discriminant` has been registered with [`Self::set_variant`] or
            /// [`Self::set_empty_variant`].
            pub fn has_variant(&self, discriminant: &DynElement) -> bool {
                self.table.index_of(discriminant).is_some()
            }

            /// Number of registered discriminants.
            pub fn variant_count(&self) -> usize {
                self.table.variants.len()
            }
        }
    };
}

/// `HLAvariantRecord` (IEEE 1516.2 4.14.10.2): the discriminant, padding to the largest octet boundary of
/// all alternatives, then the alternative selected by the discriminant. A discriminant without alternative
/// data is encoded alone. The octet boundary is the largest boundary of the discriminant and of all
/// alternatives.
///
/// The layout depends on every alternative, so sender and receiver must register the same ones. The
/// datatype is what is registered: an enumerator that has no alternative must be registered with
/// [`Self::set_empty_variant`], otherwise encoding fails, as the standard APIs require, and so does
/// decoding ([`DecoderError::UnknownDiscriminant`]).
///
/// The octet boundary of a record with nothing registered is not known. An array that has such a prototype
/// and no element that says more is its count alone, and has no place behind another field, in another array
/// or as an alternative of an `HLAvariantRecord`: encoding and decoding fail there. Give the prototype every
/// variant of its datatype.
#[derive(Debug, Clone)]
pub struct HLAvariantRecord {
    table: VariantTable,
    other: Option<Box<DynElement>>,
}

variant_record_api!(HLAvariantRecord);

impl HLAvariantRecord {
    /// A record whose discriminants have the datatype of `discriminant_prototype`, which is also the
    /// initial active discriminant.
    pub fn new(discriminant_prototype: impl DataElement) -> Self {
        Self { table: VariantTable::new(Box::new(discriminant_prototype)), other: None }
    }

    /// Sets the alternative used by every discriminant that has no association of its own (the
    /// `HLAother` enumerator of the OMT variant record table).
    pub fn set_other_variant(&mut self, value: impl DataElement) -> &mut Self {
        self.other = Some(Box::new(value));
        self
    }

    /// The alternative of the active discriminant.
    ///
    /// Fails with [`EncoderError::NoVariantForDiscriminant`] when the active discriminant has no
    /// alternative data.
    pub fn value(&self) -> Result<&DynElement, EncoderError> {
        self.active(self.table.active_index())?.ok_or(EncoderError::NoVariantForDiscriminant)
    }

    /// The alternative of the active discriminant, mutable.
    pub fn value_mut(&mut self) -> Result<&mut DynElement, EncoderError> {
        let value = match self.table.active_index() {
            Some(index) => self.table.variants[index].value.as_deref_mut(),
            None => self.other.as_deref_mut(),
        };
        value.ok_or(EncoderError::NoVariantForDiscriminant)
    }

    /// `Ok(None)` for a registered discriminant without data, `Err` for an unmapped discriminant.
    /// `index` is that of the active discriminant.
    fn active(&self, index: Option<usize>) -> Result<Option<&DynElement>, EncoderError> {
        match index {
            Some(index) => Ok(self.table.variants[index].value.as_deref()),
            None => self.other.as_deref().map(Some).ok_or(EncoderError::NoVariantForDiscriminant),
        }
    }

    fn alternative_boundary(&self) -> usize {
        let other = self.other.as_deref().map_or(1, |value| value.octet_boundary());
        self.table.alternative_boundary().max(other)
    }

    /// A layout that is only an octet boundary does not have the alternatives: the record says them itself.
    fn with_alternatives<'a>(&self, layout: Option<&'a Layout>) -> Cow<'a, Layout> {
        layout.filter(|known| !known.is_value()).map_or_else(|| Cow::Owned(self.describe()), Cow::Borrowed)
    }

    fn selection_changed(&mut self) {}
}

impl Constructed for HLAvariantRecord {
    fn settled(&self) -> Option<usize> {
        None
    }

    fn settled_boundary(&self) -> usize {
        self.octet_boundary()
    }

    fn describe(&self) -> Layout {
        let alternatives = self.table.describe(self.other.as_deref());
        Layout::variants(self.table.prototype.octet_boundary(), alternatives)
    }

    fn covered(&self, layout: &Layout) -> bool {
        let own = self.table.prototype.octet_boundary();
        layout.covers_variants(own, self.table.registered(), self.other.as_deref())
    }

    fn write(&self, layout: Option<&Layout>, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        let layout = self.with_alternatives(layout);
        let key = self.table.discriminant.to_bytes()?;
        let index = self.table.position(&key);
        let value = self.active(index)?;
        let known = layout
            .alternative(&key, index.is_some(), value)
            .map_err(|Missing| EncoderError::NoVariantForDiscriminant)?;
        self.table.discriminant.encode_into(writer)?;
        if let (Some(value), Some(known)) = (value, known) {
            if let Some(problem) = layout.problem() {
                return Err(refused([value], &known, problem));
            }
            writer.align(layout.alternative_boundary());
            layout::write_part(value, &known, writer)?;
        }
        Ok(())
    }

    fn read(&mut self, layout: Option<&Layout>, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        let layout = self.with_alternatives(layout);
        let mut discriminant = self.table.prototype.clone();
        discriminant.decode_from(reader)?;
        let unknown = |_| DecoderError::UnknownDiscriminant {
            type_name: "HLAvariantRecord",
            discriminant: format!("{discriminant:?}"),
        };
        let key = discriminant.to_bytes().map_err(|_| unknown(Missing))?;
        let index = self.table.position(&key);
        let value = match index {
            Some(index) => self.table.variants[index].value.as_deref_mut(),
            None => Some(self.other.as_deref_mut().ok_or(Missing).map_err(unknown)?),
        };
        let known = layout.alternative(&key, index.is_some(), value.as_deref()).map_err(unknown)?;
        if let (Some(value), Some(known)) = (value, known) {
            if let Some(problem) = layout.problem() {
                return Err(problem.into());
            }
            reader.align(layout.alternative_boundary())?;
            layout::read_part(value, &known, reader)?;
        }
        self.table.discriminant = discriminant;
        Ok(())
    }
}

impl DataElement for HLAvariantRecord {
    fn octet_boundary(&self) -> usize {
        self.table.prototype.octet_boundary().max(self.alternative_boundary())
    }

    placed_by_itself!();

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.downcast_ref::<Self>().is_some_and(|other| {
            self.table.same_shape(&other.table)
                && same_optional_type(self.other.as_deref(), other.other.as_deref())
        })
    }
}

/// `HLAextendableVariantRecord` (IEEE 1516.2 4.14.10.3): a variant record whose encoding states the length
/// of the alternative, so that a receiver skips alternatives it does not know and other FOM modules can
/// add alternatives (4.14.8, annex C).
///
/// Decoding a discriminant without association is therefore not an error: the discriminant becomes the
/// active one, the octets of its alternative are kept in [`Self::unknown_alternative`], and
/// [`Self::value`] fails as the standard APIs prescribe. The same holds for data received for a
/// discriminant registered without data; encoding passes those octets on.
///
/// The layout is described in the [`extendable`] module.
#[derive(Debug, Clone)]
pub struct HLAextendableVariantRecord {
    table: VariantTable,
    unknown: Option<Vec<u8>>,
}

variant_record_api!(HLAextendableVariantRecord);

impl HLAextendableVariantRecord {
    /// A record whose discriminants have the datatype of `discriminant_prototype`, which is also the
    /// initial active discriminant.
    pub fn new(discriminant_prototype: impl DataElement) -> Self {
        Self { table: VariantTable::new(Box::new(discriminant_prototype)), unknown: None }
    }

    /// The alternative of the active discriminant.
    ///
    /// Fails with [`EncoderError::NoVariantForDiscriminant`] when the active discriminant has no
    /// association or no alternative data.
    pub fn value(&self) -> Result<&DynElement, EncoderError> {
        self.active(self.table.active_index())?.ok_or(EncoderError::NoVariantForDiscriminant)
    }

    /// The alternative of the active discriminant, mutable.
    pub fn value_mut(&mut self) -> Result<&mut DynElement, EncoderError> {
        let index = self.table.active_index().ok_or(EncoderError::NoVariantForDiscriminant)?;
        self.table.variants[index].value.as_deref_mut().ok_or(EncoderError::NoVariantForDiscriminant)
    }

    /// The octets of the alternative that the last decoding skipped because its discriminant has no
    /// association, or one without data; `None` when the last decoding used the registered alternative.
    /// For a discriminant registered without data, encoding passes these octets on.
    pub fn unknown_alternative(&self) -> Option<&[u8]> {
        self.unknown.as_deref()
    }

    /// `Ok(None)` for a registered discriminant without data, `Err` for an unmapped discriminant.
    /// `index` is that of the active discriminant.
    fn active(&self, index: Option<usize>) -> Result<Option<&DynElement>, EncoderError> {
        let index = index.ok_or(EncoderError::NoVariantForDiscriminant)?;
        Ok(self.table.variants[index].value.as_deref())
    }

    fn selection_changed(&mut self) {
        self.unknown = None;
    }
}

impl Constructed for HLAextendableVariantRecord {
    fn settled(&self) -> Option<usize> {
        None
    }

    fn settled_boundary(&self) -> usize {
        self.octet_boundary()
    }

    fn describe(&self) -> Layout {
        Layout::extendable(self.table.describe(None))
    }

    fn covered(&self, layout: &Layout) -> bool {
        layout.covers_variants(extendable::OCTET_BOUNDARY, self.table.registered(), None)
    }

    fn write(&self, layout: Option<&Layout>, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        let key = self.table.discriminant.to_bytes()?;
        let value = self.active(self.table.position(&key))?;
        let value = value.map(|value| {
            let known = layout.and_then(|layout| layout.registered(&key));
            (value, known_or_said(known, value))
        });
        if value.as_ref().is_some_and(|(_, known)| known.boundary() > extendable::ALTERNATIVE_BOUNDARY) {
            return Err(mismatch("an HLAextendableVariantRecord alternative has an octet boundary above 8"));
        }
        // A discriminant registered without data passes on the octets another module's alternative
        // brought along when it was decoded.
        let passed_on = self.unknown.as_deref().filter(|_| value.is_none()).unwrap_or_default();
        let length = match &value {
            Some((value, known)) => {
                let mut counter = ByteWriter::counter();
                layout::write_part(*value, known, &mut counter)?;
                counter.status()?;
                counter.position()
            }
            None => passed_on.len(),
        };
        extendable::begin_encode(writer);
        self.table.discriminant.encode_into(writer)?;
        extendable::write_length(writer, length);
        match &value {
            Some((value, known)) => layout::write_part(*value, known, writer)?,
            None => writer.put_slice(passed_on),
        }
        Ok(())
    }

    fn read(&mut self, layout: Option<&Layout>, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        extendable::begin_decode(reader)?;
        let mut discriminant = self.table.prototype.clone();
        discriminant.decode_from(reader)?;
        let mut alternative = extendable::read_alternative(reader)?;
        self.unknown = None;
        let key = discriminant.to_bytes().unwrap_or_default();
        match self.table.position(&key).map(|index| self.table.variants[index].value.as_deref_mut()) {
            Some(Some(value)) => {
                let known = known_or_said(layout.and_then(|layout| layout.registered(&key)), value);
                layout::read_part(value, &known, alternative.reader())?;
                reader.rejoin(alternative.reader());
                alternative.finish()?;
            }
            // Without an association, or associated without data while another FOM module gives this
            // enumerator an alternative (annex C merges alternatives): the octets are kept.
            Some(None) if alternative.is_empty() => {}
            Some(None) | None => self.unknown = Some(alternative.into_bytes()),
        }
        self.table.discriminant = discriminant;
        Ok(())
    }
}

impl DataElement for HLAextendableVariantRecord {
    fn octet_boundary(&self) -> usize {
        extendable::OCTET_BOUNDARY
    }

    placed_by_itself!();

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.downcast_ref::<Self>().is_some_and(|other| self.table.same_shape(&other.table))
    }
}
