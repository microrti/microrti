//! Radios: the objects `RadioTransmitter` and `RadioReceiver` (embedded systems of a host entity) and
//! the interactions of `RadioSignal`.
//!
//! An `EncodedAudioRadioSignal` names its transmitter by the transmitter's `StreamTag`; the other signals
//! by the transmitter's object instance name (`HostRadioIndex`).

use microrti_encoding::{
    HLAfloat32BE, HLAoctet, HLAunsignedInteger16BE, HLAunsignedInteger32BE, HLAunsignedInteger64BE,
};

use super::datatypes::{
    AntennaPattern, AudioData, EntityIdentifier, LengthlessOctets, RadioTypeStruct, RfModulationType,
    SpreadSpectrum, Vector32, WorldLocation,
};
use super::encoding::{Lengthless, RtiObjectId};
use super::entity::{AttributeIssue, AttributeValues};
use super::names::{InteractionClass, ObjectClass, attr};
use super::warfare::{ParameterIssue, ParameterReader, ParameterValues, put};
use crate::rpr::encoding::{from_bytes, to_bytes};

/// The attributes of a `RadioTransmitter`, each present or not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransmitterAttributes {
    /// `EntityIdentifier` of the host entity.
    pub host_entity: Option<EntityIdentifier>,
    /// `HostObjectIdentifier`.
    pub host_object: Option<RtiObjectId>,
    /// `RelativePosition` on the host, body axes.
    pub relative_position: Option<Vector32>,
    /// `AntennaPatternData`.
    pub antenna_patterns: Option<Vec<AntennaPattern>>,
    /// `CryptographicMode` (0 baseband, 1 diphase).
    pub cryptographic_mode: Option<u32>,
    /// `CryptoSystem`.
    pub crypto_system: Option<u16>,
    /// `EncryptionKeyIdentifier`.
    pub encryption_key: Option<u16>,
    /// `Frequency`, hertz.
    pub frequency: Option<u64>,
    /// `FrequencyBandwidth`, hertz.
    pub bandwidth: Option<f32>,
    /// `RadioIndex`.
    pub radio_index: Option<u16>,
    /// `RadioInputSource`.
    pub input_source: Option<u8>,
    /// `RadioSystemType`.
    pub radio_type: Option<RadioTypeStruct>,
    /// `RFModulationSystemType`.
    pub modulation_system: Option<u16>,
    /// `RFModulationType`.
    pub modulation: Option<RfModulationType>,
    /// `SpreadSpectrum`.
    pub spread_spectrum: Option<SpreadSpectrum>,
    /// `StreamTag`.
    pub stream_tag: Option<u64>,
    /// `TimeHopInUse`.
    pub time_hop: Option<bool>,
    /// `TransmittedPower`, decibel-milliwatts.
    pub power: Option<f32>,
    /// `TransmitterOperationalStatus` (0 off, 1 on, 2 transmitting).
    pub status: Option<u8>,
    /// `WorldLocation` of the antenna.
    pub world_location: Option<WorldLocation>,
}

/// The attributes of a `RadioReceiver`, each present or not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReceiverAttributes {
    /// `EntityIdentifier` of the host entity.
    pub host_entity: Option<EntityIdentifier>,
    /// `HostObjectIdentifier`.
    pub host_object: Option<RtiObjectId>,
    /// `RelativePosition` on the host.
    pub relative_position: Option<Vector32>,
    /// `RadioIndex`.
    pub radio_index: Option<u16>,
    /// `ReceivedPower`, decibel-milliwatts.
    pub received_power: Option<f32>,
    /// `ReceivedTransmitterIdentifier`: the transmitter heard.
    pub transmitter: Option<RtiObjectId>,
    /// `ReceiverOperationalStatus` (0 off, 1 on, 2 receiving).
    pub status: Option<u16>,
}

fn set<T: microrti_encoding::Encode>(
    values: &mut AttributeValues,
    attribute: super::names::AttributeName,
    value: Option<T>,
) {
    if let Some(value) = value {
        values.insert(attribute, to_bytes(&value));
    }
}

fn get<T: microrti_encoding::Decode>(
    values: &AttributeValues,
    attribute: super::names::AttributeName,
    issues: &mut Vec<AttributeIssue>,
) -> Option<T> {
    let octets = values.get(&attribute)?;
    from_bytes(octets).map_err(|error| issues.push(AttributeIssue { attribute, error })).ok()
}

impl TransmitterAttributes {
    /// The octets of the attributes present.
    pub fn encode(&self) -> AttributeValues {
        let mut v = AttributeValues::new();
        set(&mut v, attr::HOST_ENTITY_IDENTIFIER, self.host_entity);
        set(&mut v, attr::HOST_OBJECT_IDENTIFIER, self.host_object.clone());
        set(&mut v, attr::RELATIVE_POSITION, self.relative_position);
        set(&mut v, attr::ANTENNA_PATTERN_DATA, self.antenna_patterns.clone().map(Lengthless));
        set(&mut v, attr::CRYPTOGRAPHIC_MODE, self.cryptographic_mode.map(HLAunsignedInteger32BE));
        set(&mut v, attr::CRYPTO_SYSTEM, self.crypto_system.map(HLAunsignedInteger16BE));
        set(&mut v, attr::ENCRYPTION_KEY_IDENTIFIER, self.encryption_key.map(HLAunsignedInteger16BE));
        set(&mut v, attr::FREQUENCY, self.frequency.map(HLAunsignedInteger64BE));
        set(&mut v, attr::FREQUENCY_BANDWIDTH, self.bandwidth.map(HLAfloat32BE));
        set(&mut v, attr::TRANSMITTER_RADIO_INDEX, self.radio_index.map(HLAunsignedInteger16BE));
        set(&mut v, attr::RADIO_INPUT_SOURCE, self.input_source.map(HLAoctet));
        set(&mut v, attr::RADIO_SYSTEM_TYPE, self.radio_type);
        set(&mut v, attr::RF_MODULATION_SYSTEM_TYPE, self.modulation_system.map(HLAunsignedInteger16BE));
        set(&mut v, attr::RF_MODULATION_TYPE, self.modulation);
        set(&mut v, attr::SPREAD_SPECTRUM, self.spread_spectrum);
        set(&mut v, attr::STREAM_TAG, self.stream_tag.map(HLAunsignedInteger64BE));
        set(&mut v, attr::TIME_HOP_IN_USE, self.time_hop.map(|on| HLAoctet(u8::from(on))));
        set(&mut v, attr::TRANSMITTED_POWER, self.power.map(HLAfloat32BE));
        set(&mut v, attr::TRANSMITTER_OPERATIONAL_STATUS, self.status.map(HLAoctet));
        set(&mut v, attr::TRANSMITTER_WORLD_LOCATION, self.world_location);
        v
    }

    /// The attributes `values` holds, and the values that could not be read.
    pub fn decode(values: &AttributeValues) -> (TransmitterAttributes, Vec<AttributeIssue>) {
        let mut i = Vec::new();
        let attributes = TransmitterAttributes {
            host_entity: get(values, attr::HOST_ENTITY_IDENTIFIER, &mut i),
            host_object: get(values, attr::HOST_OBJECT_IDENTIFIER, &mut i),
            relative_position: get(values, attr::RELATIVE_POSITION, &mut i),
            antenna_patterns: get::<Lengthless<AntennaPattern>>(values, attr::ANTENNA_PATTERN_DATA, &mut i)
                .map(|a| a.0),
            cryptographic_mode: get::<HLAunsignedInteger32BE>(values, attr::CRYPTOGRAPHIC_MODE, &mut i)
                .map(|v| v.0),
            crypto_system: get::<HLAunsignedInteger16BE>(values, attr::CRYPTO_SYSTEM, &mut i).map(|v| v.0),
            encryption_key: get::<HLAunsignedInteger16BE>(values, attr::ENCRYPTION_KEY_IDENTIFIER, &mut i)
                .map(|v| v.0),
            frequency: get::<HLAunsignedInteger64BE>(values, attr::FREQUENCY, &mut i).map(|v| v.0),
            bandwidth: get::<HLAfloat32BE>(values, attr::FREQUENCY_BANDWIDTH, &mut i).map(|v| v.0),
            radio_index: get::<HLAunsignedInteger16BE>(values, attr::TRANSMITTER_RADIO_INDEX, &mut i)
                .map(|v| v.0),
            input_source: get::<HLAoctet>(values, attr::RADIO_INPUT_SOURCE, &mut i).map(|v| v.0),
            radio_type: get(values, attr::RADIO_SYSTEM_TYPE, &mut i),
            modulation_system: get::<HLAunsignedInteger16BE>(values, attr::RF_MODULATION_SYSTEM_TYPE, &mut i)
                .map(|v| v.0),
            modulation: get(values, attr::RF_MODULATION_TYPE, &mut i),
            spread_spectrum: get(values, attr::SPREAD_SPECTRUM, &mut i),
            stream_tag: get::<HLAunsignedInteger64BE>(values, attr::STREAM_TAG, &mut i).map(|v| v.0),
            time_hop: get::<HLAoctet>(values, attr::TIME_HOP_IN_USE, &mut i).map(|v| v.0 != 0),
            power: get::<HLAfloat32BE>(values, attr::TRANSMITTED_POWER, &mut i).map(|v| v.0),
            status: get::<HLAoctet>(values, attr::TRANSMITTER_OPERATIONAL_STATUS, &mut i).map(|v| v.0),
            world_location: get(values, attr::TRANSMITTER_WORLD_LOCATION, &mut i),
        };
        (attributes, i)
    }
}

impl ReceiverAttributes {
    /// The octets of the attributes present.
    pub fn encode(&self) -> AttributeValues {
        let mut v = AttributeValues::new();
        set(&mut v, attr::HOST_ENTITY_IDENTIFIER, self.host_entity);
        set(&mut v, attr::HOST_OBJECT_IDENTIFIER, self.host_object.clone());
        set(&mut v, attr::RELATIVE_POSITION, self.relative_position);
        set(&mut v, attr::RECEIVER_RADIO_INDEX, self.radio_index.map(HLAunsignedInteger16BE));
        set(&mut v, attr::RECEIVED_POWER, self.received_power.map(HLAfloat32BE));
        set(&mut v, attr::RECEIVED_TRANSMITTER_IDENTIFIER, self.transmitter.clone());
        set(&mut v, attr::RECEIVER_OPERATIONAL_STATUS, self.status.map(HLAunsignedInteger16BE));
        v
    }

    /// The attributes `values` holds, and the values that could not be read.
    pub fn decode(values: &AttributeValues) -> (ReceiverAttributes, Vec<AttributeIssue>) {
        let mut i = Vec::new();
        let attributes = ReceiverAttributes {
            host_entity: get(values, attr::HOST_ENTITY_IDENTIFIER, &mut i),
            host_object: get(values, attr::HOST_OBJECT_IDENTIFIER, &mut i),
            relative_position: get(values, attr::RELATIVE_POSITION, &mut i),
            radio_index: get::<HLAunsignedInteger16BE>(values, attr::RECEIVER_RADIO_INDEX, &mut i)
                .map(|v| v.0),
            received_power: get::<HLAfloat32BE>(values, attr::RECEIVED_POWER, &mut i).map(|v| v.0),
            transmitter: get(values, attr::RECEIVED_TRANSMITTER_IDENTIFIER, &mut i),
            status: get::<HLAunsignedInteger16BE>(values, attr::RECEIVER_OPERATIONAL_STATUS, &mut i)
                .map(|v| v.0),
        };
        (attributes, i)
    }
}

/// The object class of radios of each kind.
pub fn radio_class(transmitter: bool) -> ObjectClass {
    if transmitter { ObjectClass::RadioTransmitter } else { ObjectClass::RadioReceiver }
}

/// A radio signal: one of the four subclasses of `RadioSignal`.
#[derive(Clone, Debug, PartialEq)]
pub enum RadioSignal {
    /// `EncodedAudioRadioSignal`.
    EncodedAudio(AudioData),
    /// `RawBinaryRadioSignal`.
    RawBinary(BinarySignal),
    /// `ApplicationSpecificRadioSignal`: a binary signal and its `UserProtocolID`.
    ApplicationSpecific(BinarySignal, u32),
    /// `DatabaseIndexRadioSignal`.
    DatabaseIndex(DatabaseIndexSignal),
}

/// The parameters `RawBinaryRadioSignal` and `ApplicationSpecificRadioSignal` share.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BinarySignal {
    /// `HostRadioIndex`: the transmitter's object instance name.
    pub transmitter: RtiObjectId,
    /// `DataRate`, bits per second.
    pub data_rate: u32,
    /// `SignalDataLength`, bits.
    pub data_length: u16,
    /// `SignalData`.
    pub data: Vec<u8>,
    /// `TacticalDataLinkType`.
    pub tdl_type: u16,
    /// `TDLMessageCount`.
    pub tdl_message_count: u16,
}

/// `DatabaseIndexRadioSignal`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DatabaseIndexSignal {
    /// `HostRadioIndex`: the transmitter's object instance name.
    pub transmitter: RtiObjectId,
    /// `DatabaseIndex`.
    pub index: u32,
    /// `Duration`, milliseconds.
    pub duration: u32,
    /// `StartOffset`, milliseconds.
    pub start_offset: u32,
    /// `TacticalDataLinkType`.
    pub tdl_type: u16,
    /// `TDLMessageCount`.
    pub tdl_message_count: u16,
}

impl RadioSignal {
    /// The interaction class.
    pub fn class(&self) -> InteractionClass {
        match self {
            RadioSignal::EncodedAudio(_) => InteractionClass::EncodedAudioRadioSignal,
            RadioSignal::RawBinary(_) => InteractionClass::RawBinaryRadioSignal,
            RadioSignal::ApplicationSpecific(..) => InteractionClass::ApplicationSpecificRadioSignal,
            RadioSignal::DatabaseIndex(_) => InteractionClass::DatabaseIndexRadioSignal,
        }
    }

    /// The parameter values.
    pub fn encode(&self) -> ParameterValues {
        let mut v = ParameterValues::new();
        let binary = |v: &mut ParameterValues, signal: &BinarySignal| {
            put(v, "HostRadioIndex", &signal.transmitter);
            put(v, "DataRate", &HLAunsignedInteger32BE(signal.data_rate));
            put(v, "SignalDataLength", &HLAunsignedInteger16BE(signal.data_length));
            put(v, "SignalData", &LengthlessOctets(signal.data.clone()));
            put(v, "TacticalDataLinkType", &HLAunsignedInteger16BE(signal.tdl_type));
            put(v, "TDLMessageCount", &HLAunsignedInteger16BE(signal.tdl_message_count));
        };
        match self {
            RadioSignal::EncodedAudio(audio) => put(&mut v, "AudioData", audio),
            RadioSignal::RawBinary(signal) => binary(&mut v, signal),
            RadioSignal::ApplicationSpecific(signal, protocol) => {
                binary(&mut v, signal);
                put(&mut v, "UserProtocolID", &HLAunsignedInteger32BE(*protocol));
            }
            RadioSignal::DatabaseIndex(signal) => {
                put(&mut v, "HostRadioIndex", &signal.transmitter);
                put(&mut v, "DatabaseIndex", &HLAunsignedInteger32BE(signal.index));
                put(&mut v, "Duration", &HLAunsignedInteger32BE(signal.duration));
                put(&mut v, "StartOffset", &HLAunsignedInteger32BE(signal.start_offset));
                put(&mut v, "TacticalDataLinkType", &HLAunsignedInteger16BE(signal.tdl_type));
                put(&mut v, "TDLMessageCount", &HLAunsignedInteger16BE(signal.tdl_message_count));
            }
        }
        v
    }

    /// The signal of a received interaction of `class`, and the values that could not be read.
    pub fn decode(
        class: InteractionClass,
        values: &ParameterValues,
    ) -> Option<(RadioSignal, Vec<ParameterIssue>)> {
        let mut r = ParameterReader::new(values);
        let binary = |r: &mut ParameterReader<'_>| BinarySignal {
            transmitter: r.or_default("HostRadioIndex"),
            data_rate: r.u32("DataRate"),
            data_length: r.u16("SignalDataLength"),
            data: r.get::<LengthlessOctets>("SignalData").map(|d| d.0).unwrap_or_default(),
            tdl_type: r.u16("TacticalDataLinkType"),
            tdl_message_count: r.u16("TDLMessageCount"),
        };
        let signal = match class {
            InteractionClass::EncodedAudioRadioSignal => RadioSignal::EncodedAudio(r.or_default("AudioData")),
            InteractionClass::RawBinaryRadioSignal => RadioSignal::RawBinary(binary(&mut r)),
            InteractionClass::ApplicationSpecificRadioSignal => {
                let signal = binary(&mut r);
                RadioSignal::ApplicationSpecific(signal, r.u32("UserProtocolID"))
            }
            InteractionClass::DatabaseIndexRadioSignal => RadioSignal::DatabaseIndex(DatabaseIndexSignal {
                transmitter: r.or_default("HostRadioIndex"),
                index: r.u32("DatabaseIndex"),
                duration: r.u32("Duration"),
                start_offset: r.u32("StartOffset"),
                tdl_type: r.u16("TacticalDataLinkType"),
                tdl_message_count: r.u16("TDLMessageCount"),
            }),
            InteractionClass::WeaponFire | InteractionClass::MunitionDetonation => return None,
        };
        Some((signal, r.issues))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpr::datatypes::BeamAntenna;

    #[test]
    fn transmitter_attributes_round_trip() {
        let transmitter = TransmitterAttributes {
            host_entity: Some(EntityIdentifier { site: 1, application: 2, number: 3 }),
            host_object: Some(RtiObjectId::new("dis.1.2.3")),
            antenna_patterns: Some(vec![AntennaPattern::Beam(BeamAntenna {
                reference_system: 1,
                ..Default::default()
            })]),
            frequency: Some(30_000_000),
            radio_index: Some(1),
            modulation: Some(RfModulationType { major: 3, detail: 2 }),
            spread_spectrum: Some(SpreadSpectrum::None),
            stream_tag: Some(42),
            time_hop: Some(false),
            status: Some(2),
            ..Default::default()
        };
        let values = transmitter.encode();
        assert_eq!(values.len(), 10);
        let (back, issues) = TransmitterAttributes::decode(&values);
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(back, transmitter);
    }

    #[test]
    fn receiver_attributes_round_trip() {
        let receiver = ReceiverAttributes {
            radio_index: Some(2),
            received_power: Some(-80.5),
            transmitter: Some(RtiObjectId::new("dis.1.2.3.tx.1")),
            status: Some(2),
            ..Default::default()
        };
        let (back, issues) = ReceiverAttributes::decode(&receiver.encode());
        assert!(issues.is_empty());
        assert_eq!(back, receiver);
    }

    #[test]
    fn every_signal_round_trips_with_the_parameters_of_its_class() {
        let binary = BinarySignal {
            transmitter: RtiObjectId::new("radio"),
            data_rate: 9600,
            data_length: 24,
            data: vec![1, 2, 3],
            tdl_type: 4,
            tdl_message_count: 1,
        };
        let signals = [
            RadioSignal::EncodedAudio(AudioData {
                stream_tag: 7,
                encoding_type: 4,
                sample_rate: 8000,
                data_length: 16,
                sample_count: 1,
                data: LengthlessOctets(vec![0, 1]),
            }),
            RadioSignal::RawBinary(binary.clone()),
            RadioSignal::ApplicationSpecific(binary, 99),
            RadioSignal::DatabaseIndex(DatabaseIndexSignal { index: 5, duration: 100, ..Default::default() }),
        ];
        for signal in signals {
            let values = signal.encode();
            let mut names: Vec<&str> = values.keys().copied().collect();
            let mut expected = signal.class().parameters().to_vec();
            names.sort_unstable();
            expected.sort_unstable();
            assert_eq!(names, expected, "{}", signal.class());
            let (back, issues) = RadioSignal::decode(signal.class(), &values).unwrap();
            assert!(issues.is_empty());
            assert_eq!(back, signal);
        }
    }
}
