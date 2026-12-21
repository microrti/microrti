//! The dynamic containers: constructed datatypes assembled at run time from boxed data elements, like
//! the complex encoding helpers of the Java and C++ APIs (12.11.4.2, 12.12.4.2).

use crate::buffer::{ByteReader, ByteWriter, COUNT_BOUNDARY};
use crate::element::{DataElement, DynElement};
use crate::error::{DecoderError, EncoderError};
use crate::extendable;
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

impl DataElement for HLAfixedRecord {
    fn octet_boundary(&self) -> usize {
        self.fields.iter().map(|field| field.octet_boundary()).max().unwrap_or(1)
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        writer.align(self.octet_boundary());
        for field in &self.fields {
            field.encode_into(writer)?;
        }
        writer.status()
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        reader.align(self.octet_boundary())?;
        for field in &mut self.fields {
            field.decode_from(reader)?;
        }
        Ok(())
    }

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

            /// The element at `index`, mutable. Its value may change, its datatype stays.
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
                *slot = Box::new(element);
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
                let mut array = Self { prototype, elements: Vec::new() };
                for element in elements {
                    if !array.prototype.is_same_type_as(&element) {
                        return Err(mismatch("element does not match the prototype of the array"));
                    }
                    array.elements.push(Box::new(element));
                }
                Ok(array)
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
}

array_accessors!(HLAfixedArray);

impl HLAfixedArray {
    /// An array of `size` copies of `prototype`.
    pub fn new(prototype: impl DataElement, size: usize) -> Self {
        let prototype: Box<DynElement> = Box::new(prototype);
        let elements = (0..size).map(|_| prototype.clone()).collect();
        Self { prototype, elements }
    }

    /// An array holding `elements`, each of which must match `prototype`.
    pub fn from_elements<E: DataElement>(
        prototype: impl DataElement,
        elements: impl IntoIterator<Item = E>,
    ) -> Result<Self, EncoderError> {
        Self::checked(Box::new(prototype), elements)
    }
}

impl DataElement for HLAfixedArray {
    fn octet_boundary(&self) -> usize {
        self.prototype.octet_boundary()
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        writer.align(self.octet_boundary());
        for element in &self.elements {
            element.encode_into(writer)?;
        }
        writer.status()
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        reader.align(self.octet_boundary())?;
        for element in &mut self.elements {
            let start = reader.position();
            element.decode_from(reader)?;
            reader.count_element(start)?;
        }
        Ok(())
    }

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
}

array_accessors!(HLAvariableArray);

impl HLAvariableArray {
    /// An empty array whose elements will match `prototype`.
    pub fn new(prototype: impl DataElement) -> Self {
        Self { prototype: Box::new(prototype), elements: Vec::new() }
    }

    /// An array holding `elements`, each of which must match `prototype`.
    pub fn from_elements<E: DataElement>(
        prototype: impl DataElement,
        elements: impl IntoIterator<Item = E>,
    ) -> Result<Self, EncoderError> {
        Self::checked(Box::new(prototype), elements)
    }

    /// An array of statically typed elements; the prototype is `T::default()`.
    pub fn of<T: DataElement + Default>(elements: impl IntoIterator<Item = T>) -> Self {
        let elements = elements.into_iter().map(|element| Box::new(element) as Box<DynElement>).collect();
        Self { prototype: Box::new(T::default()), elements }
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
        let prototype = &self.prototype;
        self.elements.resize_with(size, || prototype.clone());
    }

    /// Removes every element.
    pub fn clear(&mut self) {
        self.elements.clear();
    }
}

impl DataElement for HLAvariableArray {
    fn octet_boundary(&self) -> usize {
        self.prototype.octet_boundary().max(COUNT_BOUNDARY)
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        writer.align(self.octet_boundary());
        writer.put_count(self.elements.len());
        for element in &self.elements {
            element.encode_into(writer)?;
        }
        writer.status()
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        reader.align(self.octet_boundary())?;
        let count = reader.read_count()?;
        let remaining = reader.remaining();
        self.elements.clear();
        for _ in 0..count {
            let mut element = self.prototype.clone();
            let start = reader.position();
            element.decode_from(reader).map_err(|error| dishonest_count(error, count, remaining))?;
            reader.count_element(start)?;
            self.elements.push(element);
        }
        Ok(())
    }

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
        match self.variants.iter().position(|variant| variant.key == key) {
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
        let key = discriminant.to_bytes().ok()?;
        self.variants.iter().position(|variant| variant.key == key)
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
        self.active()?.ok_or(EncoderError::NoVariantForDiscriminant)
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
    fn active(&self) -> Result<Option<&DynElement>, EncoderError> {
        match self.table.active_index() {
            Some(index) => Ok(self.table.variants[index].value.as_deref()),
            None => self.other.as_deref().map(Some).ok_or(EncoderError::NoVariantForDiscriminant),
        }
    }

    fn alternative_boundary(&self) -> usize {
        let other = self.other.as_deref().map_or(1, |value| value.octet_boundary());
        self.table.alternative_boundary().max(other)
    }

    fn selection_changed(&mut self) {}
}

impl DataElement for HLAvariantRecord {
    fn octet_boundary(&self) -> usize {
        self.table.prototype.octet_boundary().max(self.alternative_boundary())
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        let value = self.active()?;
        writer.align(self.octet_boundary());
        self.table.discriminant.encode_into(writer)?;
        if let Some(value) = value {
            writer.align(self.alternative_boundary());
            value.encode_into(writer)?;
        }
        writer.status()
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        reader.align(self.octet_boundary())?;
        let mut discriminant = self.table.prototype.clone();
        discriminant.decode_from(reader)?;
        let alternative_boundary = self.alternative_boundary();
        let value = match self.table.index_of(&*discriminant) {
            Some(index) => self.table.variants[index].value.as_deref_mut(),
            None => match self.other.as_deref_mut() {
                Some(other) => Some(other),
                None => {
                    return Err(DecoderError::UnknownDiscriminant {
                        type_name: "HLAvariantRecord",
                        discriminant: format!("{discriminant:?}"),
                    });
                }
            },
        };
        if let Some(value) = value {
            reader.align(alternative_boundary)?;
            value.decode_from(reader)?;
        }
        self.table.discriminant = discriminant;
        Ok(())
    }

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
        self.active()?.ok_or(EncoderError::NoVariantForDiscriminant)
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
    fn active(&self) -> Result<Option<&DynElement>, EncoderError> {
        let index = self.table.active_index().ok_or(EncoderError::NoVariantForDiscriminant)?;
        Ok(self.table.variants[index].value.as_deref())
    }

    fn selection_changed(&mut self) {
        self.unknown = None;
    }
}

impl DataElement for HLAextendableVariantRecord {
    fn octet_boundary(&self) -> usize {
        extendable::OCTET_BOUNDARY
    }

    fn encode_into(&self, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
        let value = self.active()?;
        if value.is_some_and(|value| value.octet_boundary() > extendable::ALTERNATIVE_BOUNDARY) {
            return Err(mismatch("an HLAextendableVariantRecord alternative has an octet boundary above 8"));
        }
        // A discriminant registered without data passes on the octets another module's alternative
        // brought along when it was decoded.
        let passed_on = self.unknown.as_deref().filter(|_| value.is_none()).unwrap_or_default();
        let length = match value {
            Some(value) => value.encoded_length()?,
            None => passed_on.len(),
        };
        extendable::begin_encode(writer);
        self.table.discriminant.encode_into(writer)?;
        extendable::write_length(writer, length);
        match value {
            Some(value) => value.encode_into(writer)?,
            None => writer.put_slice(passed_on),
        }
        writer.status()
    }

    fn decode_from(&mut self, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
        extendable::begin_decode(reader)?;
        let mut discriminant = self.table.prototype.clone();
        discriminant.decode_from(reader)?;
        let mut alternative = extendable::read_alternative(reader)?;
        self.unknown = None;
        match self.table.index_of(&*discriminant).map(|index| self.table.variants[index].value.as_deref_mut())
        {
            Some(Some(value)) => {
                value.decode_from(alternative.reader())?;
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

    fn clone_element(&self) -> Box<DynElement> {
        Box::new(self.clone())
    }

    fn is_same_type_as(&self, other: &DynElement) -> bool {
        other.downcast_ref::<Self>().is_some_and(|other| self.table.same_shape(&other.table))
    }
}
