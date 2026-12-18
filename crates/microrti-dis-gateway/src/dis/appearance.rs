//! The DIS appearance and capabilities bit fields, split into the attributes of the RPR FOM and joined
//! back.
//!
//! Bit positions are those of the SISO-REF-010 enumerations, by appearance layout. Bits that the RPR FOM
//! 2.0 has no attribute for (an aircraft's landing gear, a life form's clothing signature...) do not
//! cross the gateway. Two bits every layout shares are handled by the caller: 21 "frozen" (the
//! `IsFrozen` field of `Spatial`) and 23 "state" (deactivated: the entity leaves).

use crate::rpr::{EntityAttributes, Flag};

use super::legacy::AppearanceLayout;

/// Bit 21: the entity is frozen.
pub const FROZEN: u32 = 1 << 21;
/// Bit 23: the entity is deactivated.
pub const DEACTIVATED: u32 = 1 << 23;

/// Where a field of the appearance goes.
#[derive(Clone, Copy, Debug)]
enum Target {
    Flag(Flag),
    DamageState,
    TrailingEffects,
    HatchState,
    StanceCode,
    ComplianceState,
    PrimaryWeapon,
    SecondaryWeapon,
}

/// A field of a layout: where it goes, its lowest bit and its width.
#[derive(Clone, Copy, Debug)]
struct Field(Target, u8, u8);

/// The paint scheme bit (0) and the camouflage type field of a layout, which together give
/// `CamouflageType` (uniform, or one of the camouflages).
#[derive(Clone, Copy, Debug)]
enum Camouflage {
    /// No paint scheme bit.
    None,
    /// Paint scheme only: camouflaged means generic camouflage.
    PaintOnly,
    /// Paint scheme and a 2-bit camouflage type at this bit (desert, winter, forest, other).
    PaintAndType(u8),
}

const fn flag(flag: Flag, bit: u8) -> Field {
    Field(Target::Flag(flag), bit, 1)
}

const LAND: &[Field] = &[
    flag(Flag::Immobilized, 1),
    flag(Flag::FirePowerDisabled, 2),
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    Field(Target::TrailingEffects, 7, 2),
    Field(Target::HatchState, 9, 3),
    flag(Flag::HeadLightsOn, 12),
    flag(Flag::TailLightsOn, 13),
    flag(Flag::BrakeLightsOn, 14),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::LauncherRaised, 16),
    flag(Flag::IsConcealed, 19),
    flag(Flag::PowerPlantOn, 22),
    flag(Flag::TentDeployed, 24),
    flag(Flag::RampDeployed, 25),
    flag(Flag::BlackOutLightsOn, 26),
    flag(Flag::BlackOutBrakeLightsOn, 27),
    flag(Flag::SpotLightsOn, 28),
    flag(Flag::InteriorLightsOn, 29),
];

const AIR: &[Field] = &[
    flag(Flag::Immobilized, 1),
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    Field(Target::TrailingEffects, 7, 2),
    flag(Flag::LandingLightsOn, 12),
    flag(Flag::NavigationLightsOn, 13),
    flag(Flag::AntiCollisionLightsOn, 14),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::AfterburnerOn, 16),
    flag(Flag::PowerPlantOn, 22),
    flag(Flag::FormationLightsOn, 24),
    flag(Flag::SpotLightsOn, 28),
    flag(Flag::InteriorLightsOn, 29),
];

const SURFACE: &[Field] = &[
    flag(Flag::Immobilized, 1),
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    Field(Target::TrailingEffects, 7, 2),
    flag(Flag::RunningLightsOn, 12),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::PowerPlantOn, 22),
    flag(Flag::SpotLightsOn, 28),
    flag(Flag::InteriorLightsOn, 29),
];

const SUBSURFACE: &[Field] = &[
    flag(Flag::Immobilized, 1),
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    Field(Target::HatchState, 9, 3),
    flag(Flag::RunningLightsOn, 12),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::PowerPlantOn, 22),
];

const SPACE: &[Field] = &[
    flag(Flag::Immobilized, 1),
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::PowerPlantOn, 22),
];

const MUNITION: &[Field] = &[
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    Field(Target::TrailingEffects, 7, 2),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::PowerPlantOn, 22),
];

const LIFE_FORM: &[Field] = &[
    Field(Target::DamageState, 3, 2),
    Field(Target::ComplianceState, 5, 4),
    flag(Flag::FlashLightsOn, 12),
    Field(Target::StanceCode, 16, 4),
    Field(Target::PrimaryWeapon, 24, 2),
    Field(Target::SecondaryWeapon, 26, 2),
    flag(Flag::IsConcealed, 30),
];

const CULTURAL_FEATURE: &[Field] =
    &[Field(Target::DamageState, 3, 2), flag(Flag::SmokePlumePresent, 5), flag(Flag::FlamesPresent, 15)];

const SUPPLY: &[Field] = &[Field(Target::DamageState, 3, 2), flag(Flag::FlamesPresent, 15)];

const EXPENDABLE: &[Field] = &[
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::PowerPlantOn, 22),
];

const SENSOR_EMITTER: &[Field] = &[
    flag(Flag::Immobilized, 1),
    Field(Target::DamageState, 3, 2),
    flag(Flag::SmokePlumePresent, 5),
    flag(Flag::EngineSmokeOn, 6),
    Field(Target::TrailingEffects, 7, 2),
    flag(Flag::FlamesPresent, 15),
    flag(Flag::IsConcealed, 19),
    flag(Flag::PowerPlantOn, 22),
    flag(Flag::TentDeployed, 24),
];

fn layout_fields(layout: AppearanceLayout) -> (&'static [Field], Camouflage) {
    match layout {
        AppearanceLayout::LandPlatform => (LAND, Camouflage::PaintAndType(17)),
        AppearanceLayout::AirPlatform => (AIR, Camouflage::PaintOnly),
        AppearanceLayout::SurfacePlatform => (SURFACE, Camouflage::PaintOnly),
        AppearanceLayout::SubsurfacePlatform => (SUBSURFACE, Camouflage::PaintOnly),
        AppearanceLayout::SpacePlatform => (SPACE, Camouflage::PaintOnly),
        AppearanceLayout::Munition => (MUNITION, Camouflage::None),
        AppearanceLayout::LifeForm => (LIFE_FORM, Camouflage::None),
        AppearanceLayout::CulturalFeature => (CULTURAL_FEATURE, Camouflage::None),
        AppearanceLayout::Supply => (SUPPLY, Camouflage::PaintOnly),
        AppearanceLayout::Expendable => (EXPENDABLE, Camouflage::None),
        AppearanceLayout::SensorEmitter => (SENSOR_EMITTER, Camouflage::PaintAndType(17)),
        AppearanceLayout::Other => (&[], Camouflage::None),
    }
}

fn bits(appearance: u32, low: u8, width: u8) -> u32 {
    (appearance >> low) & ((1u32 << width) - 1)
}

/// `CamouflageEnum32`: uniform paint, then desert, winter, forest, generic.
const GENERIC_CAMOUFLAGE: u32 = 4;

/// Sets the attributes an appearance carries in a layout.
pub fn split(layout: AppearanceLayout, appearance: u32, attributes: &mut EntityAttributes) {
    let (fields, camouflage) = layout_fields(layout);
    for &Field(target, low, width) in fields {
        let value = bits(appearance, low, width);
        match target {
            Target::Flag(flag) => {
                attributes.flags.insert(flag, value != 0);
            }
            Target::DamageState => attributes.damage_state = Some(value),
            Target::TrailingEffects => attributes.trailing_effects_code = Some(value),
            Target::HatchState => attributes.hatch_state = Some(value),
            Target::StanceCode => attributes.stance_code = Some(value),
            Target::ComplianceState => attributes.compliance_state = Some(value),
            Target::PrimaryWeapon => attributes.primary_weapon_state = Some(value),
            Target::SecondaryWeapon => attributes.secondary_weapon_state = Some(value),
        }
    }
    let painted = appearance & 1 != 0;
    attributes.camouflage_type = match camouflage {
        Camouflage::None => None,
        Camouflage::PaintOnly => Some(if painted { GENERIC_CAMOUFLAGE } else { 0 }),
        Camouflage::PaintAndType(low) => Some(if painted { bits(appearance, low, 2) + 1 } else { 0 }),
    };
}

/// The appearance the attributes give in a layout (bits 21 and 23 left to the caller). Values too wide
/// for their field are cut to it.
pub fn join(layout: AppearanceLayout, attributes: &EntityAttributes) -> u32 {
    let (fields, camouflage) = layout_fields(layout);
    let mut appearance = 0u32;
    for &Field(target, low, width) in fields {
        let value = match target {
            Target::Flag(flag) => u32::from(attributes.flag(flag)),
            Target::DamageState => attributes.damage_state.unwrap_or(0),
            Target::TrailingEffects => attributes.trailing_effects_code.unwrap_or(0),
            Target::HatchState => attributes.hatch_state.unwrap_or(0),
            Target::StanceCode => attributes.stance_code.unwrap_or(0),
            Target::ComplianceState => attributes.compliance_state.unwrap_or(0),
            Target::PrimaryWeapon => attributes.primary_weapon_state.unwrap_or(0),
            Target::SecondaryWeapon => attributes.secondary_weapon_state.unwrap_or(0),
        };
        appearance |= (value & ((1u32 << width) - 1)) << low;
    }
    let camouflage_type = attributes.camouflage_type.unwrap_or(0);
    match camouflage {
        Camouflage::None => {}
        Camouflage::PaintOnly => appearance |= u32::from(camouflage_type != 0),
        Camouflage::PaintAndType(low) if camouflage_type != 0 => {
            appearance |= 1 | (((camouflage_type - 1).min(3)) << low);
        }
        Camouflage::PaintAndType(_) => {}
    }
    appearance
}

/// The capability flags of the RPR FOM, bits 0 to 3 of the capabilities of platforms and life forms.
const CAPABILITIES: [Flag; 4] =
    [Flag::HasAmmunitionSupplyCap, Flag::HasFuelSupplyCap, Flag::HasRecoveryCap, Flag::HasRepairCap];

/// Whether entities of this kind have the four supply and repair capabilities.
fn has_capabilities(kind: u8) -> bool {
    matches!(kind, 1 | 3)
}

/// Sets the capability flags of an entity of `kind`.
pub fn split_capabilities(kind: u8, capabilities: u32, attributes: &mut EntityAttributes) {
    if has_capabilities(kind) {
        for (bit, flag) in CAPABILITIES.into_iter().enumerate() {
            attributes.flags.insert(flag, capabilities & (1 << bit) != 0);
        }
    }
}

/// The capabilities field of an entity of `kind`.
pub fn join_capabilities(kind: u8, attributes: &EntityAttributes) -> u32 {
    if !has_capabilities(kind) {
        return 0;
    }
    CAPABILITIES
        .into_iter()
        .enumerate()
        .fold(0, |field, (bit, flag)| field | (u32::from(attributes.flag(flag)) << bit))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUTS: [AppearanceLayout; 12] = [
        AppearanceLayout::LandPlatform,
        AppearanceLayout::AirPlatform,
        AppearanceLayout::SurfacePlatform,
        AppearanceLayout::SubsurfacePlatform,
        AppearanceLayout::SpacePlatform,
        AppearanceLayout::Munition,
        AppearanceLayout::LifeForm,
        AppearanceLayout::CulturalFeature,
        AppearanceLayout::Supply,
        AppearanceLayout::Expendable,
        AppearanceLayout::SensorEmitter,
        AppearanceLayout::Other,
    ];

    /// The bits of a layout that the RPR FOM carries.
    fn carried(layout: AppearanceLayout) -> u32 {
        let (fields, camouflage) = layout_fields(layout);
        let mut mask =
            fields.iter().fold(0, |mask, Field(_, low, width)| mask | (((1u32 << width) - 1) << low));
        match camouflage {
            Camouflage::None => {}
            Camouflage::PaintOnly => mask |= 1,
            Camouflage::PaintAndType(low) => mask |= 1 | (3 << low),
        }
        mask
    }

    #[test]
    fn fields_of_a_layout_do_not_overlap_and_spare_the_shared_bits() {
        for layout in LAYOUTS {
            let (fields, _) = layout_fields(layout);
            let mut seen = 0u32;
            for Field(target, low, width) in fields {
                let mask = ((1u32 << width) - 1) << low;
                assert_eq!(seen & mask, 0, "{layout:?}: {target:?} overlaps");
                seen |= mask;
            }
            assert_eq!(seen & (FROZEN | DEACTIVATED), 0, "{layout:?}");
        }
    }

    #[test]
    fn every_carried_bit_survives_the_round_trip_in_every_layout() {
        for layout in LAYOUTS {
            let mask = carried(layout);
            // Every single bit, then all of them, then a pattern.
            let patterns = (0..32).map(|bit| 1u32 << bit).chain([u32::MAX, 0xA5A5_5A5A, 0]);
            for pattern in patterns {
                let mut attributes = EntityAttributes::default();
                split(layout, pattern, &mut attributes);
                let back = join(layout, &attributes);
                // A camouflage type without the paint bit means nothing: it does not come back.
                let expected = match layout_fields(layout).1 {
                    Camouflage::PaintAndType(low) if pattern & 1 == 0 => pattern & mask & !(3 << low),
                    _ => pattern & mask,
                };
                assert_eq!(back, expected, "{layout:?}, appearance {pattern:#010x}");
            }
        }
    }

    #[test]
    fn a_land_platform_appearance_gives_the_expected_attributes() {
        // Painted in winter camouflage, moderate damage, hatch open, head lights, concealed, power plant on.
        let appearance = 1 | (2 << 3) | (4 << 9) | (1 << 12) | (1 << 17) | (1 << 19) | (1 << 22);
        let mut attributes = EntityAttributes::default();
        split(AppearanceLayout::LandPlatform, appearance, &mut attributes);
        assert_eq!(attributes.damage_state, Some(2));
        assert_eq!(attributes.hatch_state, Some(4));
        assert_eq!(attributes.camouflage_type, Some(2), "winter camouflage");
        assert!(attributes.flag(Flag::HeadLightsOn));
        assert!(attributes.flag(Flag::IsConcealed));
        assert!(attributes.flag(Flag::PowerPlantOn));
        assert!(!attributes.flag(Flag::TailLightsOn));
    }

    #[test]
    fn a_life_form_appearance_gives_its_own_attributes() {
        // Kneeling (posture 4), weapon 1 deployed (2), health 1, surrendered (compliance 2).
        let appearance = (1 << 3) | (2 << 5) | (4 << 16) | (2 << 24);
        let mut attributes = EntityAttributes::default();
        split(AppearanceLayout::LifeForm, appearance, &mut attributes);
        assert_eq!(attributes.stance_code, Some(4));
        assert_eq!(attributes.primary_weapon_state, Some(2));
        assert_eq!(attributes.damage_state, Some(1));
        assert_eq!(attributes.compliance_state, Some(2));
        assert_eq!(attributes.camouflage_type, None);
    }

    #[test]
    fn capabilities_are_the_four_lowest_bits_of_platforms_and_life_forms() {
        let mut attributes = EntityAttributes::default();
        split_capabilities(1, 0b1010 | (1 << 8), &mut attributes);
        assert!(attributes.flag(Flag::HasFuelSupplyCap) && attributes.flag(Flag::HasRepairCap));
        assert!(!attributes.flag(Flag::HasAmmunitionSupplyCap));
        assert_eq!(join_capabilities(1, &attributes), 0b1010);
        let mut munition = EntityAttributes::default();
        split_capabilities(2, 0xF, &mut munition);
        assert!(munition.flags.is_empty());
        assert_eq!(join_capabilities(2, &attributes), 0);
    }
}
