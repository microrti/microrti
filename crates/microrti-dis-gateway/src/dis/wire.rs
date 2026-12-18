//! Reading and writing the big-endian fields of DIS, and the records several PDUs share.
//!
//! Reading never panics: every read checks what is left and fails with [`WireError`].

use std::fmt;

/// A PDU that cannot be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    /// The octets end before the field.
    #[error("truncated: {needed} octets needed at offset {offset}, {available} available")]
    Truncated {
        /// Where the field starts.
        offset: usize,
        /// How many octets it needs.
        needed: usize,
        /// How many are left.
        available: usize,
    },
    /// A field holds a value the layout cannot follow.
    #[error("invalid {field}: {detail}")]
    Invalid {
        /// The field.
        field: &'static str,
        /// What is wrong.
        detail: String,
    },
}

/// A cursor over the octets of one PDU.
#[derive(Debug)]
pub struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    /// A reader at the start of `data`.
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, offset: 0 }
    }

    /// The offset of the next read.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// The octets not read yet.
    pub fn remaining(&self) -> usize {
        self.data.len() - self.offset
    }

    /// The next `len` octets.
    pub fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        if self.remaining() < len {
            return Err(WireError::Truncated {
                offset: self.offset,
                needed: len,
                available: self.remaining(),
            });
        }
        let slice = &self.data[self.offset..self.offset + len];
        self.offset += len;
        Ok(slice)
    }

    /// The next `N` octets as an array.
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut array = [0; N];
        array.copy_from_slice(self.take(N)?);
        Ok(array)
    }

    /// Skips `len` octets of padding (whatever they hold).
    pub fn skip(&mut self, len: usize) -> Result<(), WireError> {
        self.take(len).map(|_| ())
    }

    /// One octet.
    pub fn u8(&mut self) -> Result<u8, WireError> {
        Ok(self.array::<1>()?[0])
    }

    /// A big-endian u16.
    pub fn u16(&mut self) -> Result<u16, WireError> {
        Ok(u16::from_be_bytes(self.array()?))
    }

    /// A big-endian u32.
    pub fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    /// A big-endian u64.
    pub fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    /// A big-endian IEEE 754 single.
    pub fn f32(&mut self) -> Result<f32, WireError> {
        Ok(f32::from_be_bytes(self.array()?))
    }

    /// A big-endian IEEE 754 double.
    pub fn f64(&mut self) -> Result<f64, WireError> {
        Ok(f64::from_be_bytes(self.array()?))
    }
}

/// The octets of a PDU being written.
#[derive(Debug, Default)]
pub struct Writer {
    data: Vec<u8>,
}

impl Writer {
    /// An empty writer with room for `capacity` octets.
    pub fn with_capacity(capacity: usize) -> Self {
        Writer { data: Vec::with_capacity(capacity) }
    }

    /// Octets written so far.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    /// Whether nothing is written.
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The octets.
    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }

    /// Mutable access to what is written, for fields known only at the end (the length).
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Octets as they are.
    pub fn put(&mut self, octets: &[u8]) {
        self.data.extend_from_slice(octets);
    }

    /// `len` zero octets.
    pub fn zeros(&mut self, len: usize) {
        self.data.resize(self.data.len() + len, 0);
    }

    /// One octet.
    pub fn u8(&mut self, value: u8) {
        self.data.push(value);
    }

    /// A big-endian u16.
    pub fn u16(&mut self, value: u16) {
        self.put(&value.to_be_bytes());
    }

    /// A big-endian u32.
    pub fn u32(&mut self, value: u32) {
        self.put(&value.to_be_bytes());
    }

    /// A big-endian u64.
    pub fn u64(&mut self, value: u64) {
        self.put(&value.to_be_bytes());
    }

    /// A big-endian IEEE 754 single.
    pub fn f32(&mut self, value: f32) {
        self.put(&value.to_be_bytes());
    }

    /// A big-endian IEEE 754 double.
    pub fn f64(&mut self, value: f64) {
        self.put(&value.to_be_bytes());
    }
}

/// The identifier of a simulation application: site and application numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimulationAddress {
    /// The site.
    pub site: u16,
    /// The application at the site.
    pub application: u16,
}

/// The identifier of an entity (or of an event: the same three numbers).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId {
    /// The simulation application.
    pub address: SimulationAddress,
    /// The entity (or event) number within the application.
    pub number: u16,
}

impl EntityId {
    /// An identifier from its three numbers.
    pub const fn new(site: u16, application: u16, number: u16) -> Self {
        EntityId { address: SimulationAddress { site, application }, number }
    }

    /// No entity: all three numbers 0.
    pub const NONE: EntityId = EntityId::new(0, 0, 0);

    /// Whether this is [`EntityId::NONE`].
    pub fn is_none(&self) -> bool {
        *self == Self::NONE
    }

    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(EntityId::new(reader.u16()?, reader.u16()?, reader.u16()?))
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        writer.u16(self.address.site);
        writer.u16(self.address.application);
        writer.u16(self.number);
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.address.site, self.address.application, self.number)
    }
}

/// The type of an entity: kind, domain, country, category, subcategory, specific, extra.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityType {
    /// Kind (platform, munition, life form...).
    pub kind: u8,
    /// Domain (land, air, surface...; for munitions the target domain).
    pub domain: u8,
    /// Country.
    pub country: u16,
    /// Category.
    pub category: u8,
    /// Subcategory.
    pub subcategory: u8,
    /// Specific.
    pub specific: u8,
    /// Extra.
    pub extra: u8,
}

impl EntityType {
    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(EntityType {
            kind: reader.u8()?,
            domain: reader.u8()?,
            country: reader.u16()?,
            category: reader.u8()?,
            subcategory: reader.u8()?,
            specific: reader.u8()?,
            extra: reader.u8()?,
        })
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        writer.u8(self.kind);
        writer.u8(self.domain);
        writer.u16(self.country);
        writer.u8(self.category);
        writer.u8(self.subcategory);
        writer.u8(self.specific);
        writer.u8(self.extra);
    }
}

impl fmt::Display for EntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{}.{}.{}.{}.{}",
            self.kind, self.domain, self.country, self.category, self.subcategory, self.specific, self.extra
        )
    }
}

/// Three single-precision components (velocities, accelerations, angular velocities, offsets).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3f32 {
    /// First component.
    pub x: f32,
    /// Second component.
    pub y: f32,
    /// Third component.
    pub z: f32,
}

impl Vec3f32 {
    /// A vector from its components.
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Vec3f32 { x, y, z }
    }

    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Vec3f32 { x: reader.f32()?, y: reader.f32()?, z: reader.f32()? })
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        writer.f32(self.x);
        writer.f32(self.y);
        writer.f32(self.z);
    }
}

/// Three double-precision components: a world (ECEF) location.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3f64 {
    /// X, metres.
    pub x: f64,
    /// Y, metres.
    pub y: f64,
    /// Z, metres.
    pub z: f64,
}

impl Vec3f64 {
    /// A location from its components.
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Vec3f64 { x, y, z }
    }

    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Vec3f64 { x: reader.f64()?, y: reader.f64()?, z: reader.f64()? })
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        writer.f64(self.x);
        writer.f64(self.y);
        writer.f64(self.z);
    }
}

/// Euler angles psi, theta, phi, radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Orientation {
    /// Psi.
    pub psi: f32,
    /// Theta.
    pub theta: f32,
    /// Phi.
    pub phi: f32,
}

impl Orientation {
    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Orientation { psi: reader.f32()?, theta: reader.f32()?, phi: reader.f32()? })
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        writer.f32(self.psi);
        writer.f32(self.theta);
        writer.f32(self.phi);
    }
}

/// The munition (or expendable) descriptor of Fire and Detonation: what was fired, how much, how fast.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MunitionDescriptor {
    /// The munition type.
    pub munition_type: EntityType,
    /// Warhead.
    pub warhead: u16,
    /// Fuse.
    pub fuse: u16,
    /// Quantity fired.
    pub quantity: u16,
    /// Rounds per minute.
    pub rate: u16,
}

impl MunitionDescriptor {
    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(MunitionDescriptor {
            munition_type: EntityType::read(reader)?,
            warhead: reader.u16()?,
            fuse: reader.u16()?,
            quantity: reader.u16()?,
            rate: reader.u16()?,
        })
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        self.munition_type.write(writer);
        writer.u16(self.warhead);
        writer.u16(self.fuse);
        writer.u16(self.quantity);
        writer.u16(self.rate);
    }
}

/// A variable parameter record (16 octets): articulated or attached part, separation, and others,
/// kept as they came so that nothing is lost. [`VariableParameter::articulated`] and
/// [`VariableParameter::attached`] read the two kinds the RPR FOM carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VariableParameter {
    /// The record type: 0 articulated part, 1 attached part, 2 separation, 3 entity type, 4 entity
    /// association.
    pub record_type: u8,
    /// The 15 octets after the record type.
    pub data: [u8; 15],
}

/// An articulated part (record type 0).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ArticulatedPart {
    /// Change indicator, incremented at each change of the part.
    pub change: u8,
    /// The part this one is attached to (0: the entity).
    pub attached_to: u16,
    /// The parameter type: type class plus type metric.
    pub parameter_type: u32,
    /// The value.
    pub value: f32,
}

/// An attached part (record type 1).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttachedPart {
    /// Detached indicator.
    pub detached: u8,
    /// The part this one is attached to (0: the entity).
    pub attached_to: u16,
    /// The station.
    pub station: u32,
    /// What is attached.
    pub part_type: EntityType,
}

impl VariableParameter {
    /// Length of one record.
    pub const LEN: usize = 16;

    /// Reads one.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(VariableParameter { record_type: reader.u8()?, data: reader.array()? })
    }

    /// Writes one.
    pub fn write(&self, writer: &mut Writer) {
        writer.u8(self.record_type);
        writer.put(&self.data);
    }

    /// The articulated part this record holds.
    pub fn articulated(&self) -> Option<ArticulatedPart> {
        if self.record_type != 0 {
            return None;
        }
        let d = &self.data;
        Some(ArticulatedPart {
            change: d[0],
            attached_to: u16::from_be_bytes([d[1], d[2]]),
            parameter_type: u32::from_be_bytes([d[3], d[4], d[5], d[6]]),
            value: f32::from_be_bytes([d[7], d[8], d[9], d[10]]),
        })
    }

    /// The attached part this record holds.
    pub fn attached(&self) -> Option<AttachedPart> {
        if self.record_type != 1 {
            return None;
        }
        let d = &self.data;
        Some(AttachedPart {
            detached: d[0],
            attached_to: u16::from_be_bytes([d[1], d[2]]),
            station: u32::from_be_bytes([d[3], d[4], d[5], d[6]]),
            part_type: EntityType {
                kind: d[7],
                domain: d[8],
                country: u16::from_be_bytes([d[9], d[10]]),
                category: d[11],
                subcategory: d[12],
                specific: d[13],
                extra: d[14],
            },
        })
    }

    /// The record of an articulated part (the four octets after the value are zero).
    pub fn from_articulated(part: ArticulatedPart) -> Self {
        let mut data = [0; 15];
        data[0] = part.change;
        data[1..3].copy_from_slice(&part.attached_to.to_be_bytes());
        data[3..7].copy_from_slice(&part.parameter_type.to_be_bytes());
        data[7..11].copy_from_slice(&part.value.to_be_bytes());
        VariableParameter { record_type: 0, data }
    }

    /// The record of an attached part.
    pub fn from_attached(part: AttachedPart) -> Self {
        let mut data = [0; 15];
        data[0] = part.detached;
        data[1..3].copy_from_slice(&part.attached_to.to_be_bytes());
        data[3..7].copy_from_slice(&part.station.to_be_bytes());
        let t = part.part_type;
        data[7] = t.kind;
        data[8] = t.domain;
        data[9..11].copy_from_slice(&t.country.to_be_bytes());
        data[11] = t.category;
        data[12] = t.subcategory;
        data[13] = t.specific;
        data[14] = t.extra;
        VariableParameter { record_type: 1, data }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_past_the_end_fail_instead_of_panicking() {
        let mut reader = Reader::new(&[1, 2, 3]);
        assert_eq!(reader.u16().unwrap(), 0x0102);
        assert_eq!(reader.u32(), Err(WireError::Truncated { offset: 2, needed: 4, available: 1 }));
        assert_eq!(reader.u8().unwrap(), 3);
        assert!(reader.u8().is_err());
    }

    #[test]
    fn variable_parameters_round_trip_through_their_typed_forms() {
        let part = ArticulatedPart { change: 3, attached_to: 0, parameter_type: 4096 + 11, value: 1.5 };
        let record = VariableParameter::from_articulated(part);
        assert_eq!(record.articulated(), Some(part));
        assert_eq!(record.attached(), None);
        let store = AttachedPart {
            detached: 0,
            attached_to: 0,
            station: 896,
            part_type: EntityType { kind: 2, domain: 2, country: 225, category: 1, ..EntityType::default() },
        };
        let record = VariableParameter::from_attached(store);
        assert_eq!(record.attached(), Some(store));
        let mut writer = Writer::default();
        record.write(&mut writer);
        let bytes = writer.into_bytes();
        assert_eq!(bytes.len(), VariableParameter::LEN);
        assert_eq!(VariableParameter::read(&mut Reader::new(&bytes)).unwrap(), record);
    }
}
