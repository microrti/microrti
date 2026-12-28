//! What is said of a datatype, as far as it decides where the parts of a value are placed (IEEE 1516.2
//! 4.14.10).
//!
//! The octet boundary of an `HLAvariantRecord` is the largest of all its alternatives (4.14.10.2), and a
//! record only knows those that were registered with it: the prototype of an array may have none, and an
//! element that is changed in place may have more than the prototype. The elements of an array are of one
//! datatype, so an array puts together what its elements and its prototype say ([`Layout::with`]), at any
//! depth, and places every element by the result. Where nobody said enough a layout has a [`Problem`]: the
//! place is not known, and what depends on it is refused rather than given octets that are not those of its
//! datatype.
//!
//! The outermost container makes its layout once, before it is encoded or decoded, and hands each part its
//! own ([`write_part`], [`read_part`]). An element that is not a container of this crate is taken at its
//! word: its octet boundary is all there is to say.

use std::any::{Any, TypeId};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use crate::buffer::{ByteReader, ByteWriter};
use crate::dynamic::{
    HLAextendableVariantRecord, HLAfixedArray, HLAfixedRecord, HLAvariableArray, HLAvariantRecord,
};
use crate::element::DynElement;
use crate::error::{DecoderError, EncoderError};
use crate::extendable;

/// A container of this crate: its parts can be placed by what other elements of its datatype say.
pub(crate) trait Constructed {
    /// The octet boundary, if nothing said elsewhere can move the container or a part of it, and the elements
    /// of its arrays have that of their prototype: `None` with a variant record in it.
    fn settled(&self) -> Option<usize>;

    /// The same for a container that is known to be settled: by its prototypes alone.
    fn settled_boundary(&self) -> usize;

    /// All the container says of its datatype.
    fn describe(&self) -> Layout;

    /// True if the container says nothing that `layout` does not. May be false when it does not.
    fn covered(&self, layout: &Layout) -> bool;

    /// Encodes the container, whose place the writer has reached. `layout` is `None` for one that is settled:
    /// so are its parts, and each has its place by itself.
    fn write(&self, layout: Option<&Layout>, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError>;

    /// Decodes the container, whose place the reader has reached.
    fn read(&mut self, layout: Option<&Layout>, reader: &mut ByteReader<'_>) -> Result<(), DecoderError>;
}

macro_rules! containers {
    ($($name:ident),+) => {
        fn constructed(element: &DynElement) -> Option<&dyn Constructed> {
            let id = Any::type_id(element);
            $(if id == TypeId::of::<$name>() {
                return element.downcast_ref::<$name>().map(|container| container as &dyn Constructed);
            })+
            None
        }

        fn constructed_mut(element: &mut DynElement) -> Option<&mut dyn Constructed> {
            let id = Any::type_id(element);
            $(if id == TypeId::of::<$name>() {
                return element.downcast_mut::<$name>().map(|container| container as &mut dyn Constructed);
            })+
            None
        }
    };
}

containers!(HLAfixedRecord, HLAfixedArray, HLAvariableArray, HLAvariantRecord, HLAextendableVariantRecord);

/// Encodes a container as the outermost one, or in an element of the federate: by what it says itself.
pub(crate) fn write_outermost(
    container: &impl Constructed,
    writer: &mut ByteWriter<'_>,
) -> Result<(), EncoderError> {
    if let Some(boundary) = container.settled() {
        writer.align(boundary);
        return container.write(None, writer);
    }
    let layout = container.describe();
    writer.align(layout.boundary);
    container.write(Some(&layout), writer)
}

/// Decodes a container as [`write_outermost`] encodes it.
pub(crate) fn read_outermost(
    container: &mut impl Constructed,
    reader: &mut ByteReader<'_>,
) -> Result<(), DecoderError> {
    if let Some(boundary) = container.settled() {
        reader.align(boundary)?;
        return container.read(None, reader);
    }
    let layout = container.describe();
    reader.align(layout.boundary)?;
    container.read(Some(&layout), reader)
}

/// Encodes one part of a container at its place. `layout` may say more than the part does.
pub(crate) fn write_part(
    part: &DynElement,
    layout: &Layout,
    writer: &mut ByteWriter<'_>,
) -> Result<(), EncoderError> {
    match constructed(part) {
        Some(container) => {
            writer.align(layout.boundary);
            let settled = layout.is_value() && container.settled().is_some();
            container.write((!settled).then_some(layout), writer)
        }
        None => part.encode_into(writer),
    }
}

/// Decodes one part of a container from its place.
pub(crate) fn read_part(
    part: &mut DynElement,
    layout: &Layout,
    reader: &mut ByteReader<'_>,
) -> Result<(), DecoderError> {
    if let Some(container) = constructed_mut(part) {
        reader.align(layout.boundary)?;
        let settled = layout.is_value() && container.settled().is_some();
        return container.read((!settled).then_some(layout), reader);
    }
    part.decode_from(reader)
}

/// Encodes one part of a settled container.
pub(crate) fn write_settled(part: &DynElement, writer: &mut ByteWriter<'_>) -> Result<(), EncoderError> {
    match constructed(part) {
        Some(container) => {
            writer.align(container.settled_boundary());
            container.write(None, writer)
        }
        None => part.encode_into(writer),
    }
}

/// Encodes the elements of a settled array.
pub(crate) fn write_settled_elements(
    prototype: &DynElement,
    elements: &[Box<DynElement>],
    writer: &mut ByteWriter<'_>,
) -> Result<(), EncoderError> {
    // Most arrays are of one class without parts: it is looked up once.
    if constructed(prototype).is_none() {
        return elements.iter().try_for_each(|element| element.encode_into(writer));
    }
    elements.iter().try_for_each(|element| write_settled(&**element, writer))
}

/// Decodes one part of a settled container.
pub(crate) fn read_settled(part: &mut DynElement, reader: &mut ByteReader<'_>) -> Result<(), DecoderError> {
    if let Some(container) = constructed_mut(part) {
        reader.align(container.settled_boundary())?;
        return container.read(None, reader);
    }
    part.decode_from(reader)
}

/// The octet boundary of an element, if nothing said elsewhere can move it or a part of it.
pub(crate) fn settled(element: &DynElement) -> Option<usize> {
    match constructed(element) {
        Some(container) => container.settled(),
        None => Some(element.octet_boundary().max(1)),
    }
}

/// The octet boundary of a part of a settled container.
pub(crate) fn settled_boundary(part: &DynElement) -> usize {
    constructed(part).map_or_else(|| part.octet_boundary().max(1), |container| container.settled_boundary())
}

/// The octet boundary of the elements of an array, if they and the prototype settle it.
pub(crate) fn settled_alike(prototype: &DynElement, elements: &[Box<DynElement>]) -> Option<usize> {
    let boundary = settled(prototype)?;
    let plain = constructed(prototype).is_none().then(|| Any::type_id(prototype));
    let alike = |element: &DynElement| {
        if plain == Some(Any::type_id(element)) {
            element.octet_boundary().max(1) == boundary
        } else {
            settled(element) == Some(boundary)
        }
    };
    elements.iter().all(|element| alike(&**element)).then_some(boundary)
}

/// Why the place of an element is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    /// A variant record nobody registered an alternative with.
    Undescribed,
    /// The elements of an array say different things of one datatype.
    Conflict,
}

impl Problem {
    fn context(self) -> &'static str {
        match self {
            Self::Undescribed => {
                "the octet boundary of an HLAvariantRecord without variants is not known: give the record, or \
                 the prototype of its array, every variant of the datatype"
            }
            Self::Conflict => {
                "elements of an array that were changed in place are not of one datatype any more, or not of \
                 that of its prototype"
            }
        }
    }
}

impl From<Problem> for EncoderError {
    fn from(problem: Problem) -> Self {
        EncoderError::TypeMismatch { context: problem.context() }
    }
}

impl From<Problem> for DecoderError {
    fn from(problem: Problem) -> Self {
        let type_name = match problem {
            Problem::Undescribed => "HLAvariantRecord",
            Problem::Conflict => "an HLA array",
        };
        DecoderError::InvalidValue { type_name, detail: problem.context().to_owned() }
    }
}

/// A record has no alternative for a discriminant that has one in another element of the same datatype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Missing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// An element without variant records in it.
    Value,
    Record,
    Array,
    /// `bare` if one of the elements that say this had nothing registered.
    Variants {
        bare: bool,
    },
    Extendable,
    /// Of the elements of an array that are not of one datatype.
    Conflict,
}

/// The alternatives of a variant record.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Alternatives {
    /// By the octets of the discriminant; `None` for one that carries no data.
    pub(crate) registered: BTreeMap<Vec<u8>, Option<Layout>>,
    /// That of every other discriminant.
    pub(crate) other: Option<Box<Layout>>,
}

impl Alternatives {
    fn layouts(&self) -> impl Iterator<Item = &Layout> {
        self.registered.values().flatten().chain(self.other.as_deref())
    }

    fn with(mut self, more: Self) -> Option<Self> {
        for (key, theirs) in more.registered {
            match self.registered.entry(key) {
                Entry::Vacant(entry) => {
                    entry.insert(theirs);
                }
                // The one that has the alternative knows; the other is refused if it holds this discriminant.
                Entry::Occupied(mut entry) => {
                    let both = match (entry.get_mut().take(), theirs) {
                        (Some(ours), Some(theirs)) => Some(ours.with(theirs)?),
                        (ours, theirs) => ours.or(theirs),
                    };
                    entry.insert(both);
                }
            }
        }
        self.other = match (self.other, more.other) {
            (Some(ours), Some(theirs)) => Some(Box::new(ours.with(*theirs)?)),
            (ours, theirs) => ours.or(theirs),
        };
        Some(self)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Layout {
    kind: Kind,
    /// The octet boundary without the parts.
    own: usize,
    /// The fields of a record in order, or the one element of an array.
    parts: Vec<Layout>,
    alternatives: Alternatives,
    boundary: usize,
    alternative_boundary: usize,
    problem: Option<Problem>,
    /// True if this, or a part of it, is of elements that are not of one datatype.
    conflict: bool,
}

impl Layout {
    fn new(kind: Kind, own: usize, parts: Vec<Layout>, alternatives: Alternatives) -> Self {
        let alternative_boundary = alternatives.layouts().map(|layout| layout.boundary).max().unwrap_or(1);
        let largest = parts.iter().map(|part| part.boundary).fold(own.max(alternative_boundary), usize::max);
        let of_parts = parts.iter().chain(alternatives.layouts()).find_map(|part| part.problem);
        let (boundary, problem) = match kind {
            // Is placed the same whatever its alternatives are (4.14.10.3).
            Kind::Extendable => (own, None),
            Kind::Conflict => (own, Some(Problem::Conflict)),
            // Who registered nothing left it to others, and discriminants without data are not enough.
            Kind::Variants { bare: true } if alternatives.layouts().next().is_none() => {
                (largest, Some(Problem::Undescribed))
            }
            _ => (largest, of_parts),
        };
        let conflict =
            kind == Kind::Conflict || parts.iter().chain(alternatives.layouts()).any(|part| part.conflict);
        Self { kind, own, parts, alternatives, boundary, alternative_boundary, problem, conflict }
    }

    fn value(boundary: usize) -> Self {
        Self::new(Kind::Value, boundary.max(1), Vec::new(), Alternatives::default())
    }

    /// All an element says of its datatype.
    pub(crate) fn of(element: &DynElement) -> Self {
        match constructed(element) {
            Some(container) => container.settled().map_or_else(|| container.describe(), Self::value),
            None => Self::value(element.octet_boundary()),
        }
    }

    pub(crate) fn record<'a>(fields: impl Iterator<Item = &'a DynElement>) -> Self {
        Self::new(Kind::Record, 1, fields.map(Self::of).collect(), Alternatives::default())
    }

    /// `own` is the octet boundary of the array without its elements.
    pub(crate) fn array(own: usize, element: Layout) -> Self {
        if element.is_value() {
            return Self::value(own.max(element.boundary));
        }
        Self::new(Kind::Array, own, vec![element], Alternatives::default())
    }

    pub(crate) fn variants(discriminant: usize, alternatives: Alternatives) -> Self {
        let bare = alternatives.registered.is_empty() && alternatives.other.is_none();
        Self::new(Kind::Variants { bare }, discriminant.max(1), Vec::new(), alternatives)
    }

    pub(crate) fn extendable(alternatives: Alternatives) -> Self {
        Self::new(Kind::Extendable, extendable::OCTET_BOUNDARY, Vec::new(), alternatives)
    }

    fn conflict() -> Self {
        Self::new(Kind::Conflict, 1, Vec::new(), Alternatives::default())
    }

    /// What the elements of an array say together, completed by `known`, what else is known of them, unless
    /// that is of something else.
    pub(crate) fn together(elements: &[Box<DynElement>], known: Layout) -> Self {
        if elements.iter().all(|element| known.covers(&**element)) {
            return known;
        }
        let mut said: Option<Self> = None;
        for element in elements {
            said = match said {
                Some(said) if said.covers(&**element) => Some(said),
                Some(said) => match said.with(Self::of(&**element)) {
                    Some(both) => Some(both),
                    None => return Self::conflict(),
                },
                None => Some(Self::of(&**element)),
            };
        }
        match said {
            Some(said) => said.clone().with(known).unwrap_or(said),
            None => known,
        }
    }

    pub(crate) fn boundary(&self) -> usize {
        self.boundary
    }

    /// The largest octet boundary of the alternatives of a variant record, 1 without any.
    pub(crate) fn alternative_boundary(&self) -> usize {
        self.alternative_boundary
    }

    /// Why the place of an element is not known, `None` if it is.
    pub(crate) fn problem(&self) -> Option<Problem> {
        self.problem
    }

    /// True if the octet boundary is all this says: the parts tell theirs themselves.
    pub(crate) fn is_value(&self) -> bool {
        self.kind == Kind::Value
    }

    /// The layout of the field `index` of a record, or of the elements of an array (index 0).
    pub(crate) fn part(&self, index: usize) -> Option<&Layout> {
        self.parts.get(index)
    }

    /// The layout of `value`, which a variant record has for the discriminant `key`: registered with it, or as
    /// the alternative of every discriminant that is not. `None` without a value.
    pub(crate) fn alternative(
        &self,
        key: &[u8],
        registered: bool,
        value: Option<&DynElement>,
    ) -> Result<Option<Cow<'_, Layout>>, Missing> {
        let known = self.alternatives.registered.get(key);
        let said = match (known, value) {
            (Some(Some(_)), None) => return Err(Missing),
            (Some(_), Some(_)) if !registered => return Err(Missing),
            (_, None) => return Ok(None),
            (Some(known), Some(_)) => known.as_ref(),
            (None, Some(_)) if registered => None,
            (None, Some(_)) => self.alternatives.other.as_deref(),
        };
        Ok(said.map(Cow::Borrowed).or_else(|| value.map(|value| Cow::Owned(Self::of(value)))))
    }

    /// The layout of the alternative registered with the discriminant `key`, if this has it.
    pub(crate) fn registered(&self, key: &[u8]) -> Option<&Layout> {
        self.alternatives.registered.get(key)?.as_ref()
    }

    /// This with what `elements` say besides, `None` if they add nothing. One that contradicts it is left aside.
    pub(crate) fn completed(&self, elements: &[Box<DynElement>]) -> Option<Self> {
        let mut more: Option<Self> = None;
        for element in elements {
            let known = more.as_ref().unwrap_or(self);
            if !known.covers(&**element) {
                more = known.clone().with(Self::of(&**element)).or(more);
            }
        }
        more
    }

    /// What two elements of one datatype say together; `None` if they cannot be of one datatype.
    fn with(self, other: Self) -> Option<Self> {
        if self.conflict || other.conflict {
            return None;
        }
        let kind = match (self.kind, other.kind) {
            (Kind::Value, _) => return (self.boundary == other.boundary).then_some(other),
            (_, Kind::Value) => return (self.boundary == other.boundary).then_some(self),
            (Kind::Variants { bare: ours }, Kind::Variants { bare: theirs }) => {
                Kind::Variants { bare: ours || theirs }
            }
            (ours, theirs) if ours == theirs => ours,
            _ => return None,
        };
        if self.own != other.own || self.parts.len() != other.parts.len() {
            return None;
        }
        let parts = self.parts.into_iter().zip(other.parts).map(|(ours, theirs)| ours.with(theirs));
        Some(Self::new(
            kind,
            self.own,
            parts.collect::<Option<_>>()?,
            self.alternatives.with(other.alternatives)?,
        ))
    }

    /// True if an element says nothing that this does not: [`Self::with`] what it says would be this.
    pub(crate) fn covers(&self, element: &DynElement) -> bool {
        if self.is_value() {
            return settled(element) == Some(self.boundary);
        }
        constructed(element).is_some_and(|container| container.covered(self))
    }

    pub(crate) fn covers_record(&self, fields: &[Box<DynElement>]) -> bool {
        self.kind == Kind::Record
            && self.parts.len() == fields.len()
            && self.parts.iter().zip(fields).all(|(part, field)| part.covers(&**field))
    }

    /// For an array of which nothing more is known than its prototype and its elements.
    pub(crate) fn covers_array(
        &self,
        own: usize,
        prototype: &DynElement,
        elements: &[Box<DynElement>],
    ) -> bool {
        self.kind == Kind::Array
            && self.own == own
            && self.part(0).is_some_and(|part| {
                part.covers(prototype) && elements.iter().all(|element| part.covers(&**element))
            })
    }

    /// For a variant record, extendable or not, with the octet boundary `own` without its alternatives.
    pub(crate) fn covers_variants<'a>(
        &self,
        own: usize,
        mut registered: impl Iterator<Item = (&'a [u8], Option<&'a DynElement>)>,
        other: Option<&DynElement>,
    ) -> bool {
        // One with nothing registered says that there is more, which counts where no alternative is known.
        let mut bare = other.is_none();
        matches!(self.kind, Kind::Variants { .. } | Kind::Extendable)
            && self.own == own
            && registered.all(|(key, value)| {
                bare = false;
                match (self.alternatives.registered.get(key), value) {
                    (Some(Some(known)), Some(value)) => known.covers(value),
                    (known, value) => known.is_some() && value.is_none(),
                }
            })
            && other
                .is_none_or(|value| self.alternatives.other.as_ref().is_some_and(|known| known.covers(value)))
            && !(bare
                && self.kind == Kind::Variants { bare: false }
                && self.alternatives.layouts().next().is_none())
    }
}
