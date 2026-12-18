//! The interactions `WeaponFire` and `MunitionDetonation`.
//!
//! Entities are named by `RTIobjectId`, the name of their object instance; the empty name stands for an
//! entity that has no object (an unknown target, a munition that is not an entity).

use std::collections::BTreeMap;

use microrti_client::Bytes;
use microrti_encoding::{
    Decode, DecoderError, Encode, HLAfloat32BE, HLAoctet, HLAunsignedInteger16BE, HLAunsignedInteger32BE,
};

use super::datatypes::{ArticulatedParameter, EntityTypeStruct, EventIdentifier, Vector32, WorldLocation};
use super::encoding::{Lengthless, RtiObjectId, from_bytes, to_bytes};

/// Parameter values by parameter name, for one interaction class.
pub type ParameterValues = BTreeMap<&'static str, Bytes>;

/// A parameter value that could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct ParameterIssue {
    /// The parameter.
    pub parameter: &'static str,
    /// Why.
    pub error: DecoderError,
}

/// Reads parameters, collecting what cannot be read; absent parameters take their default.
pub(crate) struct ParameterReader<'a> {
    values: &'a ParameterValues,
    /// What could not be read.
    pub issues: Vec<ParameterIssue>,
}

impl<'a> ParameterReader<'a> {
    pub(crate) fn new(values: &'a ParameterValues) -> Self {
        ParameterReader { values, issues: Vec::new() }
    }

    /// The parameter, if present and readable.
    pub(crate) fn get<T: Decode>(&mut self, parameter: &'static str) -> Option<T> {
        let octets = self.values.get(parameter)?;
        match from_bytes(octets) {
            Ok(value) => Some(value),
            Err(error) => {
                self.issues.push(ParameterIssue { parameter, error });
                None
            }
        }
    }

    /// The parameter, or the default value.
    pub(crate) fn or_default<T: Decode + Default>(&mut self, parameter: &'static str) -> T {
        self.get(parameter).unwrap_or_default()
    }

    pub(crate) fn u16(&mut self, parameter: &'static str) -> u16 {
        self.get::<HLAunsignedInteger16BE>(parameter).map(|v| v.0).unwrap_or_default()
    }

    pub(crate) fn u32(&mut self, parameter: &'static str) -> u32 {
        self.get::<HLAunsignedInteger32BE>(parameter).map(|v| v.0).unwrap_or_default()
    }
}

pub(crate) fn put<T: Encode>(values: &mut ParameterValues, parameter: &'static str, value: &T) {
    values.insert(parameter, to_bytes(value));
}

/// `WeaponFire`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeaponFire {
    /// `EventIdentifier`: shared with the `MunitionDetonation` that follows.
    pub event_identifier: EventIdentifier,
    /// `FireControlSolutionRange`, metres.
    pub fire_control_solution_range: f32,
    /// `FireMissionIndex`.
    pub fire_mission_index: u32,
    /// `FiringLocation`.
    pub firing_location: WorldLocation,
    /// `FiringObjectIdentifier`.
    pub firing_object: RtiObjectId,
    /// `FuseType` (`FuseTypeEnum16`).
    pub fuse_type: u16,
    /// `InitialVelocityVector`.
    pub initial_velocity: Vector32,
    /// `MunitionObjectIdentifier`.
    pub munition_object: RtiObjectId,
    /// `MunitionType`.
    pub munition_type: EntityTypeStruct,
    /// `QuantityFired`.
    pub quantity_fired: u16,
    /// `RateOfFire`, rounds per minute.
    pub rate_of_fire: u16,
    /// `TargetObjectIdentifier`.
    pub target_object: RtiObjectId,
    /// `WarheadType` (`WarheadTypeEnum16`).
    pub warhead_type: u16,
}

impl WeaponFire {
    /// The parameter values.
    pub fn encode(&self) -> ParameterValues {
        let mut values = ParameterValues::new();
        put(&mut values, "EventIdentifier", &self.event_identifier);
        put(&mut values, "FireControlSolutionRange", &HLAfloat32BE(self.fire_control_solution_range));
        put(&mut values, "FireMissionIndex", &HLAunsignedInteger32BE(self.fire_mission_index));
        put(&mut values, "FiringLocation", &self.firing_location);
        put(&mut values, "FiringObjectIdentifier", &self.firing_object);
        put(&mut values, "FuseType", &HLAunsignedInteger16BE(self.fuse_type));
        put(&mut values, "InitialVelocityVector", &self.initial_velocity);
        put(&mut values, "MunitionObjectIdentifier", &self.munition_object);
        put(&mut values, "MunitionType", &self.munition_type);
        put(&mut values, "QuantityFired", &HLAunsignedInteger16BE(self.quantity_fired));
        put(&mut values, "RateOfFire", &HLAunsignedInteger16BE(self.rate_of_fire));
        put(&mut values, "TargetObjectIdentifier", &self.target_object);
        put(&mut values, "WarheadType", &HLAunsignedInteger16BE(self.warhead_type));
        values
    }

    /// The interaction, absent parameters taking their default value, and the values that could not be
    /// read.
    pub fn decode(values: &ParameterValues) -> (WeaponFire, Vec<ParameterIssue>) {
        let mut r = ParameterReader::new(values);
        let fire = WeaponFire {
            event_identifier: r.or_default("EventIdentifier"),
            fire_control_solution_range: r
                .get::<HLAfloat32BE>("FireControlSolutionRange")
                .map(|v| v.0)
                .unwrap_or(0.0),
            fire_mission_index: r.u32("FireMissionIndex"),
            firing_location: r.or_default("FiringLocation"),
            firing_object: r.or_default("FiringObjectIdentifier"),
            fuse_type: r.u16("FuseType"),
            initial_velocity: r.or_default("InitialVelocityVector"),
            munition_object: r.or_default("MunitionObjectIdentifier"),
            munition_type: r.or_default("MunitionType"),
            quantity_fired: r.u16("QuantityFired"),
            rate_of_fire: r.u16("RateOfFire"),
            target_object: r.or_default("TargetObjectIdentifier"),
            warhead_type: r.u16("WarheadType"),
        };
        (fire, r.issues)
    }
}

/// `MunitionDetonation`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MunitionDetonation {
    /// `ArticulatedPartData`: the target's parts.
    pub articulated_part_data: Vec<ArticulatedParameter>,
    /// `DetonationLocation`.
    pub detonation_location: WorldLocation,
    /// `DetonationResultCode` (`DetonationResultCodeEnum8`).
    pub detonation_result_code: u8,
    /// `EventIdentifier`.
    pub event_identifier: EventIdentifier,
    /// `FiringObjectIdentifier`.
    pub firing_object: RtiObjectId,
    /// `FinalVelocityVector`.
    pub final_velocity: Vector32,
    /// `FuseType`.
    pub fuse_type: u16,
    /// `MunitionObjectIdentifier`.
    pub munition_object: RtiObjectId,
    /// `MunitionType`.
    pub munition_type: EntityTypeStruct,
    /// `QuantityFired`.
    pub quantity_fired: u16,
    /// `RateOfFire`.
    pub rate_of_fire: u16,
    /// `RelativeDetonationLocation`: relative to the target, in its body axes.
    pub relative_detonation_location: Vector32,
    /// `TargetObjectIdentifier`.
    pub target_object: RtiObjectId,
    /// `WarheadType`.
    pub warhead_type: u16,
}

impl MunitionDetonation {
    /// The parameter values.
    pub fn encode(&self) -> ParameterValues {
        let mut values = ParameterValues::new();
        put(&mut values, "ArticulatedPartData", &Lengthless(self.articulated_part_data.clone()));
        put(&mut values, "DetonationLocation", &self.detonation_location);
        put(&mut values, "DetonationResultCode", &HLAoctet(self.detonation_result_code));
        put(&mut values, "EventIdentifier", &self.event_identifier);
        put(&mut values, "FiringObjectIdentifier", &self.firing_object);
        put(&mut values, "FinalVelocityVector", &self.final_velocity);
        put(&mut values, "FuseType", &HLAunsignedInteger16BE(self.fuse_type));
        put(&mut values, "MunitionObjectIdentifier", &self.munition_object);
        put(&mut values, "MunitionType", &self.munition_type);
        put(&mut values, "QuantityFired", &HLAunsignedInteger16BE(self.quantity_fired));
        put(&mut values, "RateOfFire", &HLAunsignedInteger16BE(self.rate_of_fire));
        put(&mut values, "RelativeDetonationLocation", &self.relative_detonation_location);
        put(&mut values, "TargetObjectIdentifier", &self.target_object);
        put(&mut values, "WarheadType", &HLAunsignedInteger16BE(self.warhead_type));
        values
    }

    /// The interaction, absent parameters taking their default value, and the values that could not be
    /// read.
    pub fn decode(values: &ParameterValues) -> (MunitionDetonation, Vec<ParameterIssue>) {
        let mut r = ParameterReader::new(values);
        let detonation = MunitionDetonation {
            articulated_part_data: r
                .get::<Lengthless<ArticulatedParameter>>("ArticulatedPartData")
                .map(|parts| parts.0)
                .unwrap_or_default(),
            detonation_location: r.or_default("DetonationLocation"),
            detonation_result_code: r
                .get::<HLAoctet>("DetonationResultCode")
                .map(|v| v.0)
                .unwrap_or_default(),
            event_identifier: r.or_default("EventIdentifier"),
            firing_object: r.or_default("FiringObjectIdentifier"),
            final_velocity: r.or_default("FinalVelocityVector"),
            fuse_type: r.u16("FuseType"),
            munition_object: r.or_default("MunitionObjectIdentifier"),
            munition_type: r.or_default("MunitionType"),
            quantity_fired: r.u16("QuantityFired"),
            rate_of_fire: r.u16("RateOfFire"),
            relative_detonation_location: r.or_default("RelativeDetonationLocation"),
            target_object: r.or_default("TargetObjectIdentifier"),
            warhead_type: r.u16("WarheadType"),
        };
        (detonation, r.issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpr::datatypes::ParameterValue;
    use crate::rpr::names::InteractionClass;

    #[test]
    fn weapon_fire_round_trips_and_names_every_parameter_of_the_class() {
        let fire = WeaponFire {
            event_identifier: EventIdentifier { count: 12, issuing_object: RtiObjectId::new("dis.1.2.3") },
            firing_object: RtiObjectId::new("dis.1.2.3"),
            munition_type: EntityTypeStruct {
                kind: 2,
                domain: 2,
                country: 225,
                category: 2,
                ..Default::default()
            },
            quantity_fired: 1,
            rate_of_fire: 60,
            fuse_type: 1000,
            warhead_type: 1000,
            fire_control_solution_range: 1500.0,
            ..Default::default()
        };
        let values = fire.encode();
        let names: Vec<&str> = values.keys().copied().collect();
        let mut expected = InteractionClass::WeaponFire.parameters().to_vec();
        expected.sort_unstable();
        assert_eq!(names, expected);
        let (back, issues) = WeaponFire::decode(&values);
        assert!(issues.is_empty());
        assert_eq!(back, fire);
    }

    #[test]
    fn munition_detonation_round_trips_and_tolerates_missing_parameters() {
        let detonation = MunitionDetonation {
            articulated_part_data: vec![ArticulatedParameter {
                change: 0,
                attached_to: 0,
                value: ParameterValue::ArticulatedPart { class: 4096, metric: 1, value: 0.25 },
            }],
            detonation_result_code: 5,
            target_object: RtiObjectId::new("tank"),
            ..Default::default()
        };
        let mut values = detonation.encode();
        assert_eq!(values.len(), InteractionClass::MunitionDetonation.parameters().len());
        let (back, issues) = MunitionDetonation::decode(&values);
        assert!(issues.is_empty());
        assert_eq!(back, detonation);
        values.remove("TargetObjectIdentifier");
        values.insert("DetonationResultCode", Bytes::new());
        let (partial, issues) = MunitionDetonation::decode(&values);
        assert_eq!(partial.target_object, RtiObjectId::default());
        assert_eq!(partial.detonation_result_code, 0);
        assert_eq!(issues.len(), 1);
    }
}
