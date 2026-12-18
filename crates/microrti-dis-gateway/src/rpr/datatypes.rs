//! The datatypes of the RPR FOM 2.0 the gateway reads and writes, as Rust types with their HLA encoding.
//!
//! Records whose fields are all of one size are written with the record macros of `microrti-encoding`;
//! the variant records whose discriminant may take values without an alternative (the dead reckoning
//! algorithm of `Spatial`, the parameter type of an articulated parameter) are written by hand so that
//! such values decode instead of failing. Enumerated datatypes are kept as their integer value: a value
//! the FOM does not list (a newer DIS enumeration) crosses the gateway unchanged.
//!
//! Records made of nested records with the same field sizes are flattened when the octets are the same
//! (`EntityIdentifierStruct` holds a `FederateIdentifierStruct`: three 16-bit numbers either way).

use microrti_encoding::{
    ByteReader, ByteWriter, Decode, DecoderError, Encode, FixedArrayOf, HLAfloat32BE, HLAfloat64BE,
    HLAinteger16BE, HLAinteger32BE, HLAoctet, HLAunsignedInteger16BE, HLAunsignedInteger32BE,
    HLAunsignedInteger64BE, hla_fixed_record,
};

use super::encoding::RtiObjectId;

hla_fixed_record! {
    /// `EntityIdentifierStruct`: site, application (the `FederateIdentifierStruct`) and entity number.
    #[derive(Copy, Default, Eq, PartialOrd, Ord, Hash)]
    pub struct EntityIdentifier {
        /// `SiteID`.
        pub site: u16 as HLAunsignedInteger16BE,
        /// `ApplicationID`.
        pub application: u16 as HLAunsignedInteger16BE,
        /// `EntityNumber`.
        pub number: u16 as HLAunsignedInteger16BE,
    }
}

hla_fixed_record! {
    /// `EntityTypeStruct`.
    #[derive(Copy, Default, Eq, PartialOrd, Ord, Hash)]
    pub struct EntityTypeStruct {
        /// `EntityKind`.
        pub kind: u8 as HLAoctet,
        /// `Domain`.
        pub domain: u8 as HLAoctet,
        /// `CountryCode`.
        pub country: u16 as HLAunsignedInteger16BE,
        /// `Category`.
        pub category: u8 as HLAoctet,
        /// `Subcategory`.
        pub subcategory: u8 as HLAoctet,
        /// `Specific`.
        pub specific: u8 as HLAoctet,
        /// `Extra`.
        pub extra: u8 as HLAoctet,
    }
}

hla_fixed_record! {
    /// `WorldLocationStruct`: ECEF metres.
    #[derive(Copy, Default)]
    pub struct WorldLocation {
        /// `X`.
        pub x: f64 as HLAfloat64BE,
        /// `Y`.
        pub y: f64 as HLAfloat64BE,
        /// `Z`.
        pub z: f64 as HLAfloat64BE,
    }
}

hla_fixed_record! {
    /// Three 32-bit floats: `OrientationStruct` (psi, theta, phi), `VelocityVectorStruct`,
    /// `AccelerationVectorStruct`, `AngularVelocityVectorStruct` and `RelativePositionStruct` all have
    /// this layout.
    #[derive(Copy, Default)]
    pub struct Vector32 {
        /// First component.
        pub x: f32 as HLAfloat32BE,
        /// Second component.
        pub y: f32 as HLAfloat32BE,
        /// Third component.
        pub z: f32 as HLAfloat32BE,
    }
}

hla_fixed_record! {
    /// `MarkingStruct`: the encoding (`MarkingEncodingEnum8`, 1 ASCII) and 11 octets.
    #[derive(Copy, Default, Eq)]
    pub struct MarkingStruct {
        /// `MarkingEncodingType`.
        pub encoding: u8 as HLAoctet,
        /// `MarkingData`.
        pub data: [u8; 11] as FixedArrayOf<HLAoctet>,
    }
}

hla_fixed_record! {
    /// `EventIdentifierStruct`: an event count and the object that issued the event.
    #[derive(Default, Eq)]
    pub struct EventIdentifier {
        /// `EventCount`.
        pub count: u16 as HLAunsignedInteger16BE,
        /// `IssuingObjectIdentifier`.
        pub issuing_object: RtiObjectId,
    }
}

hla_fixed_record! {
    /// `RadioTypeStruct`.
    #[derive(Copy, Default, Eq)]
    pub struct RadioTypeStruct {
        /// `EntityKind`.
        pub kind: u8 as HLAoctet,
        /// `Domain`.
        pub domain: u8 as HLAoctet,
        /// `CountryCode`.
        pub country: u16 as HLAunsignedInteger16BE,
        /// `Category`.
        pub category: u8 as HLAoctet,
        /// `NomenclatureVersion`.
        pub nomenclature_version: u8 as HLAoctet,
        /// `Nomenclature`.
        pub nomenclature: u16 as HLAunsignedInteger16BE,
    }
}

hla_fixed_record! {
    /// `BeamAntennaStruct`.
    #[derive(Copy, Default)]
    pub struct BeamAntenna {
        /// `BeamOrientation`.
        pub orientation: Vector32,
        /// `BeamAzimuthBeamwidth`, radians.
        pub azimuth_beamwidth: f32 as HLAfloat32BE,
        /// `BeamElevationBeamwidth`, radians.
        pub elevation_beamwidth: f32 as HLAfloat32BE,
        /// `ReferenceSystem`: 1 world, 2 entity coordinates.
        pub reference_system: u8 as HLAoctet,
        /// `Ez`.
        pub ez: f32 as HLAfloat32BE,
        /// `Ex`.
        pub ex: f32 as HLAfloat32BE,
        /// `BeamPhaseAngle`.
        pub phase: f32 as HLAfloat32BE,
    }
}

hla_fixed_record! {
    /// `SINCGARSModulationStruct`.
    #[derive(Copy, Default, Eq)]
    pub struct SincgarsModulation {
        /// `FHNetID`.
        pub net_id: i16 as HLAinteger16BE,
        /// `HopSetID`.
        pub hop_set_id: i16 as HLAinteger16BE,
        /// `LockoutSetID`.
        pub lockout_set_id: i16 as HLAinteger16BE,
        /// `TransmissionSecurityKey`.
        pub transmission_security_key: i16 as HLAinteger16BE,
        /// `FHSynchronizationTimeOffset`, seconds.
        pub synchronization_time_offset: i32 as HLAinteger32BE,
    }
}

/// Octets that end a value with no count (`RPRlengthlessArray` of `Octet`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LengthlessOctets(pub Vec<u8>);

impl Encode for LengthlessOctets {
    const OCTET_BOUNDARY: usize = 1;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        writer.put_slice(&self.0);
    }
}

impl Decode for LengthlessOctets {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        Ok(LengthlessOctets(reader.take(reader.remaining())?.to_vec()))
    }
}

hla_fixed_record! {
    /// `AudioDataTypeStruct`: the content of an `EncodedAudioRadioSignal`.
    #[derive(Default)]
    pub struct AudioData {
        /// `StreamTag`: ties the audio to its `RadioTransmitter`.
        pub stream_tag: u64 as HLAunsignedInteger64BE,
        /// `EncodingType` (`EncodingTypeEnum32`): the DIS encoding type.
        pub encoding_type: u32 as HLAunsignedInteger32BE,
        /// `SampleRate`, samples per second.
        pub sample_rate: u32 as HLAunsignedInteger32BE,
        /// `DataLength`, bits.
        pub data_length: u16 as HLAunsignedInteger16BE,
        /// `SampleCount`.
        pub sample_count: u32 as HLAunsignedInteger32BE,
        /// `Data`.
        pub data: LengthlessOctets,
    }
}

/// `SpatialVariantStruct`: where an entity is and how it moves, by dead reckoning algorithm.
///
/// The alternative carried depends on the algorithm: static (location, frozen, orientation), then
/// velocity for the others, acceleration for the constant-acceleration ones, angular velocity for the
/// rotating ones. An algorithm without an alternative (0 Other, and numbers the FOM does not list) is the
/// discriminant alone: [`Spatial::has_location`] is then false.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spatial {
    /// `DeadReckoningAlgorithm`, the DIS number.
    pub algorithm: u8,
    /// `WorldLocation`.
    pub world_location: WorldLocation,
    /// `IsFrozen`.
    pub is_frozen: bool,
    /// `Orientation`: psi, theta, phi.
    pub orientation: Vector32,
    /// `VelocityVector`.
    pub velocity: Vector32,
    /// `AccelerationVector`.
    pub acceleration: Vector32,
    /// `AngularVelocity`.
    pub angular_velocity: Vector32,
}

/// What an alternative of `SpatialVariantStruct` holds after location, frozen and orientation.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SpatialShape {
    velocity: bool,
    acceleration: bool,
    angular_velocity: bool,
}

impl Spatial {
    /// Every alternative has the octet boundary of `WorldLocationStruct`.
    const ALTERNATIVE_BOUNDARY: usize = 8;

    fn shape(algorithm: u8) -> Option<SpatialShape> {
        let shape = |velocity, acceleration, angular_velocity| SpatialShape {
            velocity,
            acceleration,
            angular_velocity,
        };
        match algorithm {
            1 => Some(shape(false, false, false)),
            2 | 6 => Some(shape(true, false, false)),
            3 | 7 => Some(shape(true, false, true)),
            4 | 8 => Some(shape(true, true, true)),
            5 | 9 => Some(shape(true, true, false)),
            _ => None,
        }
    }

    /// Whether the algorithm has an alternative in the RPR FOM 2.0 (1 to 9), so that the location is
    /// carried.
    pub fn has_location(&self) -> bool {
        Self::shape(self.algorithm).is_some()
    }
}

impl Encode for Spatial {
    const OCTET_BOUNDARY: usize = Self::ALTERNATIVE_BOUNDARY;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        writer.align(Self::OCTET_BOUNDARY);
        writer.put_u8(self.algorithm);
        let Some(shape) = Self::shape(self.algorithm) else { return };
        writer.align(Self::ALTERNATIVE_BOUNDARY);
        self.world_location.encode(writer);
        HLAoctet(u8::from(self.is_frozen)).encode(writer);
        self.orientation.encode(writer);
        if shape.velocity {
            self.velocity.encode(writer);
        }
        if shape.acceleration {
            self.acceleration.encode(writer);
        }
        if shape.angular_velocity {
            self.angular_velocity.encode(writer);
        }
    }
}

impl Decode for Spatial {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        reader.align(Self::OCTET_BOUNDARY)?;
        let algorithm = reader.read_u8()?;
        let mut spatial = Spatial { algorithm, ..Spatial::default() };
        let Some(shape) = Self::shape(algorithm) else { return Ok(spatial) };
        reader.align(Self::ALTERNATIVE_BOUNDARY)?;
        spatial.world_location = WorldLocation::decode(reader)?;
        spatial.is_frozen = HLAoctet::decode(reader)?.0 != 0;
        spatial.orientation = Vector32::decode(reader)?;
        if shape.velocity {
            spatial.velocity = Vector32::decode(reader)?;
        }
        if shape.acceleration {
            spatial.acceleration = Vector32::decode(reader)?;
        }
        if shape.angular_velocity {
            spatial.angular_velocity = Vector32::decode(reader)?;
        }
        Ok(spatial)
    }
}

/// The value of an `ArticulatedParameterStruct` (`ParameterValueVariantStruct`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ParameterValue {
    /// Type 0, `ArticulatedPartsStruct`.
    ArticulatedPart {
        /// `Class`: the DIS type class (a multiple of 32).
        class: u32,
        /// `TypeMetric`: the DIS type metric (0 to 31).
        metric: u32,
        /// `Value`.
        value: f32,
    },
    /// Type 1, `AttachedPartsStruct`.
    AttachedPart {
        /// `Station`.
        station: u32,
        /// `StoreType`.
        store_type: EntityTypeStruct,
    },
    /// Any other type: the discriminant alone (the RPR FOM 2.0 has no alternative for it).
    Other(u32),
}

/// `ArticulatedParameterStruct`: one articulated or attached part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArticulatedParameter {
    /// `ArticulatedParameterChange` (for an attached part, the DIS detached indicator).
    pub change: u8,
    /// `PartAttachedTo`.
    pub attached_to: u16,
    /// `ParameterValue`.
    pub value: ParameterValue,
}

impl Encode for ArticulatedParameter {
    const OCTET_BOUNDARY: usize = 4;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        writer.align(Self::OCTET_BOUNDARY);
        HLAoctet(self.change).encode(writer);
        HLAunsignedInteger16BE(self.attached_to).encode(writer);
        match self.value {
            ParameterValue::ArticulatedPart { class, metric, value } => {
                HLAunsignedInteger32BE(0).encode(writer);
                HLAunsignedInteger32BE(class).encode(writer);
                HLAunsignedInteger32BE(metric).encode(writer);
                HLAfloat32BE(value).encode(writer);
            }
            ParameterValue::AttachedPart { station, store_type } => {
                HLAunsignedInteger32BE(1).encode(writer);
                HLAunsignedInteger32BE(station).encode(writer);
                store_type.encode(writer);
            }
            ParameterValue::Other(kind) => HLAunsignedInteger32BE(kind).encode(writer),
        }
    }
}

impl Decode for ArticulatedParameter {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        reader.align(Self::OCTET_BOUNDARY)?;
        let change = HLAoctet::decode(reader)?.0;
        let attached_to = HLAunsignedInteger16BE::decode(reader)?.0;
        let value = match HLAunsignedInteger32BE::decode(reader)?.0 {
            0 => ParameterValue::ArticulatedPart {
                class: HLAunsignedInteger32BE::decode(reader)?.0,
                metric: HLAunsignedInteger32BE::decode(reader)?.0,
                value: HLAfloat32BE::decode(reader)?.0,
            },
            1 => ParameterValue::AttachedPart {
                station: HLAunsignedInteger32BE::decode(reader)?.0,
                store_type: EntityTypeStruct::decode(reader)?,
            },
            other => ParameterValue::Other(other),
        };
        Ok(ArticulatedParameter { change, attached_to, value })
    }
}

/// An element of `AntennaPatternVariantStructLengthlessArray`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AntennaPattern {
    /// 0, omnidirectional: the discriminant alone.
    Omnidirectional,
    /// 1, a beam.
    Beam(BeamAntenna),
    /// Any other pattern type, its alternative not kept (spherical harmonic patterns are not carried).
    Other(u32),
}

impl Encode for AntennaPattern {
    const OCTET_BOUNDARY: usize = 4;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        writer.align(Self::OCTET_BOUNDARY);
        match self {
            AntennaPattern::Omnidirectional => HLAunsignedInteger32BE(0).encode(writer),
            AntennaPattern::Beam(beam) => {
                HLAunsignedInteger32BE(1).encode(writer);
                beam.encode(writer);
            }
            AntennaPattern::Other(kind) => HLAunsignedInteger32BE(*kind).encode(writer),
        }
    }
}

impl Decode for AntennaPattern {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        reader.align(Self::OCTET_BOUNDARY)?;
        match HLAunsignedInteger32BE::decode(reader)?.0 {
            0 => Ok(AntennaPattern::Omnidirectional),
            1 => Ok(AntennaPattern::Beam(BeamAntenna::decode(reader)?)),
            other => {
                // The alternative of a spherical harmonic pattern has a lengthless array before its last
                // fields: it cannot be skipped reliably. The rest of the value is dropped.
                reader.take(reader.remaining())?;
                Ok(AntennaPattern::Other(other))
            }
        }
    }
}

/// `RFModulationTypeVariantStruct`: the DIS major modulation and its detail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RfModulationType {
    /// `MajorModulationType`.
    pub major: u16,
    /// The detail, for the major modulations 1 to 6 (amplitude, amplitude and angle, angle, combination,
    /// pulse, unmodulated); others carry none.
    pub detail: u16,
}

impl RfModulationType {
    fn has_detail(major: u16) -> bool {
        (1..=6).contains(&major)
    }
}

impl Encode for RfModulationType {
    const OCTET_BOUNDARY: usize = 2;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        HLAunsignedInteger16BE(self.major).encode(writer);
        if Self::has_detail(self.major) {
            HLAunsignedInteger16BE(self.detail).encode(writer);
        }
    }
}

impl Decode for RfModulationType {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        let major = HLAunsignedInteger16BE::decode(reader)?.0;
        let detail = if Self::has_detail(major) { HLAunsignedInteger16BE::decode(reader)?.0 } else { 0 };
        Ok(RfModulationType { major, detail })
    }
}

/// `SpreadSpectrumVariantStruct`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpreadSpectrum {
    /// 0: none.
    #[default]
    None,
    /// 1: SINCGARS frequency hopping.
    Sincgars(SincgarsModulation),
    /// Another value: the discriminant alone.
    Other(u16),
}

impl Encode for SpreadSpectrum {
    const OCTET_BOUNDARY: usize = 4;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        writer.align(Self::OCTET_BOUNDARY);
        match self {
            SpreadSpectrum::None => HLAunsignedInteger16BE(0).encode(writer),
            SpreadSpectrum::Sincgars(modulation) => {
                HLAunsignedInteger16BE(1).encode(writer);
                modulation.encode(writer);
            }
            SpreadSpectrum::Other(kind) => HLAunsignedInteger16BE(*kind).encode(writer),
        }
    }
}

impl Decode for SpreadSpectrum {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        reader.align(Self::OCTET_BOUNDARY)?;
        match HLAunsignedInteger16BE::decode(reader)?.0 {
            0 => Ok(SpreadSpectrum::None),
            1 => Ok(SpreadSpectrum::Sincgars(SincgarsModulation::decode(reader)?)),
            other => Ok(SpreadSpectrum::Other(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpr::encoding::{Lengthless, from_bytes, to_bytes};

    fn spatial(algorithm: u8) -> Spatial {
        Spatial {
            algorithm,
            world_location: WorldLocation { x: 1.0, y: 2.0, z: 3.0 },
            is_frozen: true,
            orientation: Vector32 { x: 0.1, y: 0.2, z: 0.3 },
            velocity: Vector32 { x: 4.0, y: 5.0, z: 6.0 },
            acceleration: Vector32 { x: 7.0, y: 8.0, z: 9.0 },
            angular_velocity: Vector32 { x: 10.0, y: 11.0, z: 12.0 },
        }
    }

    #[test]
    fn spatial_has_the_layout_of_the_fom_for_every_algorithm() {
        // Sizes: discriminant, 7 octets of padding, 24 location, 1 frozen, 3 padding, 12 orientation, then
        // 12 per vector.
        for (algorithm, length) in
            [(1, 48), (2, 60), (3, 72), (4, 84), (5, 72), (6, 60), (7, 72), (8, 84), (9, 72)]
        {
            let value = spatial(algorithm);
            let octets = to_bytes(&value);
            assert_eq!(octets.len(), length, "algorithm {algorithm}");
            assert_eq!(octets[0], algorithm);
            assert_eq!(&octets[1..8], [0; 7]);
            assert_eq!(&octets[8..16], 1.0f64.to_be_bytes());
            assert_eq!(octets[32], 1, "IsFrozen");
            assert_eq!(&octets[36..40], 0.1f32.to_be_bytes());
            let back: Spatial = from_bytes(&octets).unwrap();
            let Some(shape) = Spatial::shape(algorithm) else { unreachable!() };
            assert_eq!(back.world_location, value.world_location);
            assert_eq!(back.velocity == value.velocity, shape.velocity);
            assert_eq!(back.acceleration == value.acceleration, shape.acceleration);
            assert_eq!(back.angular_velocity == value.angular_velocity, shape.angular_velocity);
        }
        // DRM_FPW: velocity right after the orientation, at 48.
        assert_eq!(&to_bytes(&spatial(2))[48..52], 4.0f32.to_be_bytes());
    }

    #[test]
    fn spatial_without_an_alternative_is_the_discriminant_alone() {
        for algorithm in [0, 10, 200] {
            let octets = to_bytes(&spatial(algorithm));
            assert_eq!(&octets[..], [algorithm]);
            let back: Spatial = from_bytes(&octets).unwrap();
            assert!(!back.has_location());
            assert_eq!(back.algorithm, algorithm);
        }
    }

    #[test]
    fn articulated_parameters_are_twenty_octets_each() {
        let parts = Lengthless(vec![
            ArticulatedParameter {
                change: 2,
                attached_to: 0,
                value: ParameterValue::ArticulatedPart { class: 4096, metric: 11, value: 0.5 },
            },
            ArticulatedParameter {
                change: 0,
                attached_to: 1,
                value: ParameterValue::AttachedPart {
                    station: 896,
                    store_type: EntityTypeStruct { kind: 2, domain: 9, country: 225, ..Default::default() },
                },
            },
        ]);
        let octets = to_bytes(&parts);
        assert_eq!(octets.len(), 40);
        assert_eq!(&octets[..8], [2, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&octets[8..12], 4096u32.to_be_bytes());
        assert_eq!(&octets[20..28], [0, 0, 0, 1, 0, 0, 0, 1]);
        assert_eq!(from_bytes::<Lengthless<ArticulatedParameter>>(&octets).unwrap(), parts);
    }

    #[test]
    fn records_match_the_dis_layouts_they_copy() {
        let id = EntityIdentifier { site: 1, application: 2, number: 3 };
        assert_eq!(&to_bytes(&id)[..], [0, 1, 0, 2, 0, 3]);
        let kind = EntityTypeStruct {
            kind: 1,
            domain: 2,
            country: 225,
            category: 4,
            subcategory: 5,
            specific: 6,
            extra: 7,
        };
        assert_eq!(&to_bytes(&kind)[..], [1, 2, 0, 225, 4, 5, 6, 7]);
        let marking = MarkingStruct { encoding: 1, data: *b"ALPHA\0\0\0\0\0\0" };
        assert_eq!(to_bytes(&marking).len(), 12);
        let event = EventIdentifier { count: 7, issuing_object: RtiObjectId::new("tank") };
        assert_eq!(&to_bytes(&event)[..], b"\0\x07tank\0");
        let beam = to_bytes(&BeamAntenna::default());
        assert_eq!(beam.len(), 36, "reference system, 3 octets of padding, then the floats");
    }

    #[test]
    fn radio_variants_carry_details_only_where_the_fom_has_them() {
        assert_eq!(&to_bytes(&RfModulationType { major: 1, detail: 2 })[..], [0, 1, 0, 2]);
        assert_eq!(&to_bytes(&RfModulationType { major: 0, detail: 9 })[..], [0, 0]);
        assert_eq!(to_bytes(&SpreadSpectrum::Sincgars(SincgarsModulation::default())).len(), 16);
        assert_eq!(&to_bytes(&SpreadSpectrum::None)[..], [0, 0]);
        let patterns = Lengthless(vec![AntennaPattern::Beam(BeamAntenna::default())]);
        assert_eq!(from_bytes::<Lengthless<AntennaPattern>>(&to_bytes(&patterns)).unwrap(), patterns);
        let audio = AudioData {
            stream_tag: 9,
            data_length: 16,
            data: LengthlessOctets(vec![1, 2]),
            ..Default::default()
        };
        let octets = to_bytes(&audio);
        assert_eq!(octets.len(), 26);
        assert_eq!(from_bytes::<AudioData>(&octets).unwrap(), audio);
    }
}
