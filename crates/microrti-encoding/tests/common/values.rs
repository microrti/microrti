//! Random datatypes with variant records in them, their values, and an encoder that shares nothing with the
//! crate: it is written from IEEE 1516.2 4.14.10 on a description of the datatype, not on data elements.
//!
//! The elements made of a value describe their datatype in part: [`Told::Together`] leaves variants out of a
//! prototype or of an element of an array as long as another one has them all.

use microrti_encoding::{
    DataElement, DynElement, HLAextendableVariantRecord, HLAfixedArray, HLAfixedRecord, HLAfloat64BE,
    HLAinteger16BE, HLAinteger32BE, HLAoctet, HLAunicodeString, HLAvariableArray, HLAvariantRecord,
};

use super::XorShift;

#[derive(Debug, Clone)]
pub enum Type {
    Octet,
    Short,
    Integer,
    Double,
    Text,
    Record(Vec<Type>),
    Fixed(usize, Box<Type>),
    Variable(Box<Type>),
    /// The discriminant is an `HLAoctet`, or an `HLAinteger32BE` if `wide`.
    Variants {
        extendable: bool,
        wide: bool,
        /// By discriminant, from 1; `None` for one without data.
        alternatives: Vec<Option<Type>>,
        /// Of the discriminants from 100, for a record that is not extendable.
        other: Option<Box<Type>>,
    },
}

#[derive(Debug, Clone)]
pub enum Value {
    Number(u8),
    Text(String),
    Parts(Vec<Value>),
    Choice(usize, Option<Box<Value>>),
}

const OTHER: usize = 100;

pub fn random_type(random: &mut XorShift, depth: usize) -> Type {
    if depth == 0 || random.below(4) == 0 {
        return match random.below(5) {
            0 => Type::Octet,
            1 => Type::Short,
            2 => Type::Integer,
            3 => Type::Double,
            _ => Type::Text,
        };
    }
    let part = |random: &mut XorShift| random_type(random, depth - 1);
    match random.below(8) {
        0..=2 => Type::Record((0..1 + random.below(3)).map(|_| part(random)).collect()),
        3 => Type::Fixed(random.below(4), Box::new(part(random))),
        4 | 5 => Type::Variable(Box::new(part(random))),
        kind => {
            let extendable = kind == 7;
            let mut alternatives: Vec<_> = (0..1 + random.below(3)).map(|_| Some(part(random))).collect();
            if random.below(3) == 0 {
                alternatives.push(None);
            }
            let other = (!extendable && random.below(4) == 0).then(|| Box::new(part(random)));
            Type::Variants { extendable, wide: random.below(2) == 0, alternatives, other }
        }
    }
}

pub fn random_value(random: &mut XorShift, datatype: &Type) -> Value {
    match datatype {
        Type::Octet | Type::Short | Type::Integer | Type::Double => Value::Number(random.next() as u8),
        Type::Text => Value::Text("abc"[..random.below(4)].to_owned()),
        Type::Record(fields) => {
            Value::Parts(fields.iter().map(|field| random_value(random, field)).collect())
        }
        Type::Fixed(size, element) => {
            Value::Parts((0..*size).map(|_| random_value(random, element)).collect())
        }
        Type::Variable(element) => {
            Value::Parts((0..random.below(4)).map(|_| random_value(random, element)).collect())
        }
        Type::Variants { alternatives, other, .. } => {
            let index = random.below(alternatives.len() + usize::from(other.is_some()));
            match alternatives.get(index) {
                Some(alternative) => {
                    let value = alternative.as_ref().map(|datatype| Box::new(random_value(random, datatype)));
                    Value::Choice(index + 1, value)
                }
                None => {
                    let value = other.as_ref().map(|datatype| Box::new(random_value(random, datatype)));
                    Value::Choice(OTHER + random.below(3), value)
                }
            }
        }
    }
}

// ---- The encoder

fn boundary(datatype: &Type) -> usize {
    match datatype {
        Type::Octet => 1,
        Type::Short => 2,
        Type::Integer | Type::Text => 4,
        Type::Double => 8,
        Type::Record(fields) => fields.iter().map(boundary).max().unwrap_or(1),
        Type::Fixed(_, element) => boundary(element),
        Type::Variable(element) => boundary(element).max(4),
        Type::Variants { extendable: true, .. } => 8,
        Type::Variants { wide, .. } => alternative_boundary(datatype).max(if *wide { 4 } else { 1 }),
    }
}

fn alternative_boundary(datatype: &Type) -> usize {
    let Type::Variants { alternatives, other, .. } = datatype else { return 1 };
    alternatives.iter().flatten().chain(other.as_deref()).map(boundary).max().unwrap_or(1)
}

fn pad(octets: &mut Vec<u8>, boundary: usize) {
    while !octets.len().is_multiple_of(boundary) {
        octets.push(0);
    }
}

fn append(octets: &mut Vec<u8>, datatype: &Type, value: &Value) {
    pad(octets, boundary(datatype));
    match (datatype, value) {
        (Type::Octet, Value::Number(number)) => octets.push(*number),
        (Type::Short, Value::Number(number)) => octets.extend([0, *number]),
        (Type::Integer, Value::Number(number)) => octets.extend([0, 0, 0, *number]),
        (Type::Double, Value::Number(number)) => octets.extend(f64::from(*number).to_be_bytes()),
        (Type::Text, Value::Text(text)) => {
            octets.extend([0, 0, 0, text.len() as u8]);
            text.bytes().for_each(|letter| octets.extend([0, letter]));
        }
        (Type::Record(fields), Value::Parts(values)) => {
            fields.iter().zip(values).for_each(|(field, value)| append(octets, field, value));
        }
        (Type::Fixed(_, element), Value::Parts(values)) => {
            values.iter().for_each(|value| append(octets, element, value));
        }
        (Type::Variable(element), Value::Parts(values)) => {
            octets.extend([0, 0, 0, values.len() as u8]);
            values.iter().for_each(|value| append(octets, element, value));
        }
        (Type::Variants { extendable, wide, alternatives, other }, Value::Choice(discriminant, value)) => {
            octets.extend(if *wide { &[0, 0, 0][..] } else { &[] });
            octets.push(*discriminant as u8);
            let of_value = alternatives.get(discriminant - 1).map_or(other.as_deref(), |one| one.as_ref());
            let mut alternative = Vec::new();
            if let (Some(datatype), Some(value)) = (of_value, value) {
                append(&mut alternative, datatype, value);
            }
            if *extendable {
                pad(octets, 4);
                octets.extend((alternative.len() as u32).to_be_bytes());
                pad(octets, 8);
            } else if of_value.is_some() {
                pad(octets, alternative_boundary(datatype));
            }
            // The alternative begins at a multiple of its own octet boundary: its padding is the same there.
            octets.extend(alternative);
        }
        _ => panic!("{value:?} is not a value of {datatype:?}"),
    }
}

/// The octets of a value, by the standard.
pub fn octets_of(datatype: &Type, value: &Value) -> Vec<u8> {
    let mut octets = Vec::new();
    append(&mut octets, datatype, value);
    octets
}

// ---- The elements

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Told {
    /// Every element has every variant.
    All,
    /// For each array, the prototype or an element has every variant, and the others what chance gives them.
    Together,
    /// The variant it holds, and others by chance.
    Partly,
}

macro_rules! elements {
    ($($name:ident($element:ty)),+) => {
        #[derive(Debug, Clone)]
        pub enum Element {
            $($name($element)),+
        }

        impl Element {
            pub fn view(&self) -> &DynElement {
                match self {
                    $(Self::$name(element) => element),+
                }
            }

            pub fn view_mut(&mut self) -> &mut DynElement {
                match self {
                    $(Self::$name(element) => element),+
                }
            }

            /// Writes this over an element of the same class, in place.
            fn put(self, place: &mut DynElement) {
                match self {
                    $(Self::$name(element) => {
                        *place.downcast_mut::<$element>().expect("an element of the same class") = element;
                    }),+
                }
            }

            fn variable_array(self) -> HLAvariableArray {
                match self {
                    $(Self::$name(element) => HLAvariableArray::new(element)),+
                }
            }

            fn fixed_array(self, size: usize) -> HLAfixedArray {
                match self {
                    $(Self::$name(element) => HLAfixedArray::new(element, size)),+
                }
            }

            fn field_of(self, record: &mut HLAfixedRecord) {
                match self {
                    $(Self::$name(element) => record.push(element)),+
                };
            }

            fn variant_of(self, record: &mut HLAvariantRecord, discriminant: impl DataElement) {
                match self {
                    $(Self::$name(element) => record.set_variant(discriminant, element)),+
                }
                .expect("a discriminant of the same class");
            }

            fn other_of(self, record: &mut HLAvariantRecord) {
                match self {
                    $(Self::$name(element) => record.set_other_variant(element)),+
                };
            }

            fn extendable_of(self, record: &mut HLAextendableVariantRecord, discriminant: impl DataElement) {
                match self {
                    $(Self::$name(element) => record.set_variant(discriminant, element)),+
                }
                .expect("a discriminant of the same class");
            }
        }
    };
}

elements!(
    Octet(HLAoctet),
    Short(HLAinteger16BE),
    Integer(HLAinteger32BE),
    Double(HLAfloat64BE),
    Text(HLAunicodeString),
    Record(HLAfixedRecord),
    Fixed(HLAfixedArray),
    Variable(HLAvariableArray),
    Variants(HLAvariantRecord),
    Extendable(HLAextendableVariantRecord)
);

/// The element of a value. The elements of an array are described in place, which the array does not see.
pub fn element_of(random: &mut XorShift, datatype: &Type, value: &Value, told: Told) -> Element {
    match (datatype, value) {
        (Type::Octet, Value::Number(number)) => Element::Octet(HLAoctet(*number)),
        (Type::Short, Value::Number(number)) => Element::Short(HLAinteger16BE(i16::from(*number))),
        (Type::Integer, Value::Number(number)) => Element::Integer(HLAinteger32BE(i32::from(*number))),
        (Type::Double, Value::Number(number)) => Element::Double(HLAfloat64BE(f64::from(*number))),
        (Type::Text, Value::Text(text)) => Element::Text(HLAunicodeString::new(text)),
        (Type::Record(fields), Value::Parts(values)) => {
            let mut record = HLAfixedRecord::new();
            for (field, value) in fields.iter().zip(values) {
                element_of(random, field, value, told).field_of(&mut record);
            }
            Element::Record(record)
        }
        (Type::Fixed(size, datatype), Value::Parts(values)) => {
            let (prototype, elements) = elements_of(random, datatype, values, told);
            let mut array = prototype.fixed_array(*size);
            for (index, element) in elements.into_iter().enumerate() {
                element.put(array.get_mut(index).expect("an element"));
            }
            Element::Fixed(array)
        }
        (Type::Variable(datatype), Value::Parts(values)) => {
            let (prototype, elements) = elements_of(random, datatype, values, told);
            let mut array = prototype.variable_array();
            array.resize(elements.len());
            for (index, element) in elements.into_iter().enumerate() {
                element.put(array.get_mut(index).expect("an element"));
            }
            Element::Variable(array)
        }
        (Type::Variants { wide: true, .. }, Value::Choice(discriminant, value)) => {
            let key = |discriminant| HLAinteger32BE(discriminant as i32);
            variants_of(random, datatype, *discriminant, value.as_deref(), told, key)
        }
        (Type::Variants { .. }, Value::Choice(discriminant, value)) => {
            let key = |discriminant| HLAoctet(discriminant as u8);
            variants_of(random, datatype, *discriminant, value.as_deref(), told, key)
        }
        _ => panic!("{value:?} is not a value of {datatype:?}"),
    }
}

/// The prototype of an array and its elements.
fn elements_of(
    random: &mut XorShift,
    datatype: &Type,
    values: &[Value],
    told: Told,
) -> (Element, Vec<Element>) {
    // The one that has every variant: the prototype, or an element.
    let whole = random.below(values.len() + 1);
    let told = |index| if told == Told::Together && index != whole { Told::Partly } else { told };
    let value = random_value(random, datatype);
    let prototype = element_of(random, datatype, &value, told(0));
    let mut elements = Vec::new();
    for (index, value) in values.iter().enumerate() {
        elements.push(element_of(random, datatype, value, told(index + 1)));
    }
    (prototype, elements)
}

fn variants_of<K: DataElement>(
    random: &mut XorShift,
    datatype: &Type,
    discriminant: usize,
    value: Option<&Value>,
    told: Told,
    key: impl Fn(usize) -> K,
) -> Element {
    let Type::Variants { extendable, alternatives, other, .. } = datatype else { panic!("no variants") };
    let mut plain = HLAvariantRecord::new(key(0));
    let mut open = HLAextendableVariantRecord::new(key(0));
    for (index, alternative) in alternatives.iter().enumerate() {
        let active = index + 1 == discriminant;
        // A variant may be left out, or declared without data by an element that does not hold it.
        let chance = if told == Told::Partly && !active { random.below(3) } else { 0 };
        let alternative = alternative.as_ref().filter(|_| chance != 1);
        match alternative {
            _ if chance == 2 => {}
            None if *extendable => drop(open.set_empty_variant(key(index + 1)).expect("a discriminant")),
            None => drop(plain.set_empty_variant(key(index + 1)).expect("a discriminant")),
            Some(datatype) => {
                let of_another = random_value(random, datatype);
                let value = value.filter(|_| active).unwrap_or(&of_another);
                let element = element_of(random, datatype, value, told);
                if *extendable {
                    element.extendable_of(&mut open, key(index + 1));
                } else {
                    element.variant_of(&mut plain, key(index + 1));
                }
            }
        }
    }
    if let Some(datatype) = other {
        let active = discriminant >= OTHER;
        if told != Told::Partly || active || random.below(2) == 0 {
            let of_another = random_value(random, datatype);
            let value = value.filter(|_| active).unwrap_or(&of_another);
            element_of(random, datatype, value, told).other_of(&mut plain);
        }
    }
    if *extendable {
        open.set_discriminant(key(discriminant)).expect("a discriminant");
        Element::Extendable(open)
    } else {
        plain.set_discriminant(key(discriminant)).expect("a discriminant");
        Element::Variants(plain)
    }
}
