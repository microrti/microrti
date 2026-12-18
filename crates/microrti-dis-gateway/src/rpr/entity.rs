//! The attributes of entities (`BaseEntity` and its subclasses) as one typed view.
//!
//! [`EntityAttributes`] holds the attributes a gateway knows, each optional: an update carries only some
//! of them. [`EntityAttributes::encode`] gives the octets of those the object class has;
//! [`EntityAttributes::decode`] reads what a reflection brings and reports what it cannot read.

use std::collections::BTreeMap;

use microrti_client::Bytes;
use microrti_encoding::{Decode, DecoderError, Encode, HLAoctet, HLAunsignedInteger32BE};

use super::datatypes::{ArticulatedParameter, EntityIdentifier, EntityTypeStruct, MarkingStruct, Spatial};
use super::encoding::{Lengthless, from_bytes, to_bytes};
use super::names::{AttributeName, Flag, ObjectClass, attr};

/// Attribute values by attribute.
pub type AttributeValues = BTreeMap<AttributeName, Bytes>;

/// An attribute value that could not be read.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeIssue {
    /// The attribute.
    pub attribute: AttributeName,
    /// Why.
    pub error: DecoderError,
}

/// The attributes of an entity, each present or not.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityAttributes {
    /// `EntityType`.
    pub entity_type: Option<EntityTypeStruct>,
    /// `EntityIdentifier`.
    pub entity_identifier: Option<EntityIdentifier>,
    /// `Spatial`.
    pub spatial: Option<Spatial>,
    /// `AlternateEntityType`.
    pub alternate_entity_type: Option<EntityTypeStruct>,
    /// `ForceIdentifier` (`ForceIdentifierEnum8`).
    pub force_identifier: Option<u8>,
    /// `Marking`.
    pub marking: Option<MarkingStruct>,
    /// `DamageState` (`DamageStatusEnum32`).
    pub damage_state: Option<u32>,
    /// `CamouflageType` (`CamouflageEnum32`).
    pub camouflage_type: Option<u32>,
    /// `TrailingEffectsCode` (`TrailingEffectsCodeEnum32`).
    pub trailing_effects_code: Option<u32>,
    /// `HatchState` (`HatchStateEnum32`), platforms.
    pub hatch_state: Option<u32>,
    /// `StanceCode` (`StanceCodeEnum32`), life forms.
    pub stance_code: Option<u32>,
    /// `PrimaryWeaponState` (`WeaponStateEnum32`), life forms.
    pub primary_weapon_state: Option<u32>,
    /// `SecondaryWeaponState` (`WeaponStateEnum32`), life forms.
    pub secondary_weapon_state: Option<u32>,
    /// `ComplianceState` (`ComplianceStateEnum32`), life forms.
    pub compliance_state: Option<u32>,
    /// `ArticulatedParametersArray`.
    pub articulated_parameters: Option<Vec<ArticulatedParameter>>,
    /// The `RPRboolean` attributes.
    pub flags: BTreeMap<Flag, bool>,
}

fn put<T: Encode>(
    values: &mut AttributeValues,
    class: ObjectClass,
    attribute: AttributeName,
    value: Option<&T>,
) {
    if let Some(value) = value
        && class.is_a(attribute.class)
    {
        values.insert(attribute, to_bytes(value));
    }
}

fn take<T: Decode>(
    values: &AttributeValues,
    attribute: AttributeName,
    issues: &mut Vec<AttributeIssue>,
) -> Option<T> {
    let octets = values.get(&attribute)?;
    match from_bytes(octets) {
        Ok(value) => Some(value),
        Err(error) => {
            issues.push(AttributeIssue { attribute, error });
            None
        }
    }
}

impl EntityAttributes {
    /// The octets of the attributes that are present and that objects of `class` have.
    pub fn encode(&self, class: ObjectClass) -> AttributeValues {
        let mut values = AttributeValues::new();
        let enum32 = |value: Option<u32>| value.map(HLAunsignedInteger32BE);
        put(&mut values, class, attr::ENTITY_TYPE, self.entity_type.as_ref());
        put(&mut values, class, attr::ENTITY_IDENTIFIER, self.entity_identifier.as_ref());
        put(&mut values, class, attr::SPATIAL, self.spatial.as_ref());
        put(&mut values, class, attr::ALTERNATE_ENTITY_TYPE, self.alternate_entity_type.as_ref());
        put(&mut values, class, attr::FORCE_IDENTIFIER, self.force_identifier.map(HLAoctet).as_ref());
        put(&mut values, class, attr::MARKING, self.marking.as_ref());
        put(&mut values, class, attr::DAMAGE_STATE, enum32(self.damage_state).as_ref());
        put(&mut values, class, attr::CAMOUFLAGE_TYPE, enum32(self.camouflage_type).as_ref());
        put(&mut values, class, attr::TRAILING_EFFECTS_CODE, enum32(self.trailing_effects_code).as_ref());
        put(&mut values, class, attr::HATCH_STATE, enum32(self.hatch_state).as_ref());
        put(&mut values, class, attr::STANCE_CODE, enum32(self.stance_code).as_ref());
        put(&mut values, class, attr::PRIMARY_WEAPON_STATE, enum32(self.primary_weapon_state).as_ref());
        put(&mut values, class, attr::SECONDARY_WEAPON_STATE, enum32(self.secondary_weapon_state).as_ref());
        put(&mut values, class, attr::COMPLIANCE_STATE, enum32(self.compliance_state).as_ref());
        let parts = self.articulated_parameters.clone().map(Lengthless);
        put(&mut values, class, attr::ARTICULATED_PARAMETERS, parts.as_ref());
        for (flag, on) in &self.flags {
            put(&mut values, class, flag.attribute(), Some(&HLAoctet(u8::from(*on))));
        }
        values
    }

    /// The attributes `values` holds, and the values that could not be read.
    pub fn decode(values: &AttributeValues) -> (EntityAttributes, Vec<AttributeIssue>) {
        let mut issues = Vec::new();
        let issues = &mut issues;
        let enum32 = |attribute, issues: &mut Vec<AttributeIssue>| {
            take::<HLAunsignedInteger32BE>(values, attribute, issues).map(|value| value.0)
        };
        let mut flags = BTreeMap::new();
        for flag in Flag::ALL {
            if let Some(HLAoctet(value)) = take(values, flag.attribute(), issues) {
                flags.insert(flag, value != 0);
            }
        }
        let attributes = EntityAttributes {
            entity_type: take(values, attr::ENTITY_TYPE, issues),
            entity_identifier: take(values, attr::ENTITY_IDENTIFIER, issues),
            spatial: take(values, attr::SPATIAL, issues),
            alternate_entity_type: take(values, attr::ALTERNATE_ENTITY_TYPE, issues),
            force_identifier: take::<HLAoctet>(values, attr::FORCE_IDENTIFIER, issues).map(|value| value.0),
            marking: take(values, attr::MARKING, issues),
            damage_state: enum32(attr::DAMAGE_STATE, issues),
            camouflage_type: enum32(attr::CAMOUFLAGE_TYPE, issues),
            trailing_effects_code: enum32(attr::TRAILING_EFFECTS_CODE, issues),
            hatch_state: enum32(attr::HATCH_STATE, issues),
            stance_code: enum32(attr::STANCE_CODE, issues),
            primary_weapon_state: enum32(attr::PRIMARY_WEAPON_STATE, issues),
            secondary_weapon_state: enum32(attr::SECONDARY_WEAPON_STATE, issues),
            compliance_state: enum32(attr::COMPLIANCE_STATE, issues),
            articulated_parameters: take::<Lengthless<ArticulatedParameter>>(
                values,
                attr::ARTICULATED_PARAMETERS,
                issues,
            )
            .map(|parts| parts.0),
            flags,
        };
        (attributes, std::mem::take(issues))
    }

    /// A flag, false when absent (the default the RPR FOM gives these attributes).
    pub fn flag(&self, flag: Flag) -> bool {
        self.flags.get(&flag).copied().unwrap_or(false)
    }
}

/// The object class of an entity type: the class of its kind and domain, as the gateway registers it.
///
/// Kind 1 (platform) by domain: land, air, surface, subsurface, space; kind 2 munition, 3 life form
/// (`NonHuman` for the animal categories from 200), 5 cultural feature, 6 supply, 7 radio, 8 expendable,
/// 9 sensor/emitter. Anything else is a plain `PhysicalEntity`. `AmphibiousVehicle` and
/// `MultiDomainPlatform` have no DIS domain and are never chosen.
pub fn class_of(entity_type: &EntityTypeStruct) -> ObjectClass {
    match (entity_type.kind, entity_type.domain) {
        (1, 1) => ObjectClass::GroundVehicle,
        (1, 2) => ObjectClass::Aircraft,
        (1, 3) => ObjectClass::SurfaceVessel,
        (1, 4) => ObjectClass::SubmersibleVessel,
        (1, 5) => ObjectClass::Spacecraft,
        (1, _) => ObjectClass::Platform,
        (2, _) => ObjectClass::Munition,
        (3, _) if entity_type.category >= 200 => ObjectClass::NonHuman,
        (3, _) => ObjectClass::Human,
        (5, _) => ObjectClass::CulturalFeature,
        (6, _) => ObjectClass::Supplies,
        (7, _) => ObjectClass::Radio,
        (8, _) => ObjectClass::Expendables,
        (9, _) => ObjectClass::Sensor,
        _ => ObjectClass::PhysicalEntity,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpr::datatypes::{ParameterValue, WorldLocation};

    fn full() -> EntityAttributes {
        EntityAttributes {
            entity_type: Some(EntityTypeStruct { kind: 1, domain: 2, country: 225, ..Default::default() }),
            entity_identifier: Some(EntityIdentifier { site: 1, application: 2, number: 3 }),
            spatial: Some(Spatial {
                algorithm: 2,
                world_location: WorldLocation { x: 4e6, y: 1e5, z: 4.7e6 },
                ..Default::default()
            }),
            force_identifier: Some(1),
            marking: Some(MarkingStruct { encoding: 1, data: *b"EAGLE01\0\0\0\0" }),
            damage_state: Some(2),
            hatch_state: Some(4),
            stance_code: Some(3),
            articulated_parameters: Some(vec![ArticulatedParameter {
                change: 1,
                attached_to: 0,
                value: ParameterValue::ArticulatedPart { class: 4096, metric: 11, value: 1.0 },
            }]),
            flags: BTreeMap::from([
                (Flag::LandingLightsOn, true),
                (Flag::FlashLightsOn, true),
                (Flag::Immobilized, false),
            ]),
            ..Default::default()
        }
    }

    #[test]
    fn encoding_keeps_the_attributes_of_the_class_only() {
        let values = full().encode(ObjectClass::Aircraft);
        assert!(values.contains_key(&attr::HATCH_STATE));
        assert!(values.contains_key(&Flag::LandingLightsOn.attribute()));
        assert!(!values.contains_key(&attr::STANCE_CODE), "a life form attribute on an aircraft");
        assert!(!values.contains_key(&Flag::FlashLightsOn.attribute()));
        assert_eq!(values[&Flag::Immobilized.attribute()].as_ref(), [0]);
        assert_eq!(values[&attr::DAMAGE_STATE].as_ref(), [0, 0, 0, 2]);
    }

    #[test]
    fn decoding_gives_back_what_was_encoded() {
        let original = full();
        let values = original.encode(ObjectClass::Human);
        let (decoded, issues) = EntityAttributes::decode(&values);
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(decoded.stance_code, Some(3));
        assert_eq!(decoded.hatch_state, None, "a platform attribute on a human");
        assert_eq!(decoded.spatial, original.spatial);
        assert_eq!(decoded.articulated_parameters, original.articulated_parameters);
        assert!(decoded.flag(Flag::FlashLightsOn));
    }

    #[test]
    fn unreadable_values_are_reported_and_skipped() {
        let mut values = full().encode(ObjectClass::Aircraft);
        values.insert(attr::MARKING, Bytes::from_static(&[1, 2]));
        let (decoded, issues) = EntityAttributes::decode(&values);
        assert_eq!(decoded.marking, None);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].attribute, attr::MARKING);
        assert!(decoded.spatial.is_some());
    }

    #[test]
    fn kinds_and_domains_choose_the_class() {
        let class = |kind, domain, category| {
            class_of(&EntityTypeStruct { kind, domain, category, ..Default::default() })
        };
        assert_eq!(class(1, 1, 1), ObjectClass::GroundVehicle);
        assert_eq!(class(1, 2, 1), ObjectClass::Aircraft);
        assert_eq!(class(1, 4, 1), ObjectClass::SubmersibleVessel);
        assert_eq!(class(1, 9, 1), ObjectClass::Platform);
        assert_eq!(class(3, 1, 1), ObjectClass::Human);
        assert_eq!(class(3, 1, 200), ObjectClass::NonHuman);
        assert_eq!(class(2, 2, 1), ObjectClass::Munition);
        assert_eq!(class(0, 0, 0), ObjectClass::PhysicalEntity);
    }
}
