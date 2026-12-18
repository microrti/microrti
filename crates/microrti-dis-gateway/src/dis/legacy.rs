//! The tolerance for older and unusual simulators, kept apart from the translation.
//!
//! What this layer absorbs, so that the rest of the gateway sees one clean form:
//!
//! * protocol versions 4 to 6 (and 1 to 3 when accepted): their header has padding where DIS 7 has the
//!   PDU status, whatever the padding holds ([`super::frame::PduHeader::read`]); the layouts of the
//!   translated PDUs are those of DIS 6, which the decoder follows;
//! * length fields that are 0, too short or too long, PDUs padded inside a bundle, datagrams padded at the
//!   end ([`super::frame::SplitOptions`], switches `lenient_length` and `realign_bundles`);
//! * markings with octets after the terminating NUL or unprintable characters (`clean_marking`);
//! * dead reckoning algorithms the RPR FOM 2.0 cannot carry (0 "other", and numbers above 9): carried as
//!   constant velocity in world axes (2), which keeps location and velocity;
//! * per simulator ([`SenderProfile`], chosen by site and application): an appearance layout to use
//!   whatever the entity type (old simulators that fill every appearance as a land platform), a dead
//!   reckoning algorithm to assume, a marking character set to assume.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::pdu::Marking;
use super::wire::{EntityType, SimulationAddress};

/// Which appearance bit layout (SISO-REF-010) an entity's 32-bit appearance follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AppearanceLayout {
    /// Kind 1, domain 1.
    LandPlatform,
    /// Kind 1, domain 2.
    AirPlatform,
    /// Kind 1, domain 3.
    SurfacePlatform,
    /// Kind 1, domain 4.
    SubsurfacePlatform,
    /// Kind 1, domain 5.
    SpacePlatform,
    /// Kind 2.
    Munition,
    /// Kind 3.
    LifeForm,
    /// Kind 5.
    CulturalFeature,
    /// Kind 6.
    Supply,
    /// Kind 8.
    Expendable,
    /// Kind 9.
    SensorEmitter,
    /// Anything else: only the bits every layout shares (frozen, state).
    Other,
}

impl AppearanceLayout {
    /// The layout of an entity type.
    pub fn of(entity_type: &EntityType) -> Self {
        match (entity_type.kind, entity_type.domain) {
            (1, 1) => Self::LandPlatform,
            (1, 2) => Self::AirPlatform,
            (1, 3) => Self::SurfacePlatform,
            (1, 4) => Self::SubsurfacePlatform,
            (1, 5) => Self::SpacePlatform,
            (2, _) => Self::Munition,
            (3, _) => Self::LifeForm,
            (5, _) => Self::CulturalFeature,
            (6, _) => Self::Supply,
            (8, _) => Self::Expendable,
            (9, _) => Self::SensorEmitter,
            _ => Self::Other,
        }
    }
}

/// What to assume of one simulator, chosen by its site and application numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SenderProfile {
    /// The site of the simulator.
    pub site: u16,
    /// The application; absent: every application of the site.
    pub application: Option<u16>,
    /// The appearance layout of all its entities, whatever their type.
    pub appearance_layout: Option<AppearanceLayout>,
    /// The dead reckoning algorithm of all its entities, whatever their PDUs say.
    pub dead_reckoning: Option<u8>,
    /// The marking character set of all its entities, whatever their PDUs say (1: ASCII).
    pub marking_character_set: Option<u8>,
}

/// The legacy settings in force.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Legacy {
    /// Clean up markings.
    pub clean_marking: bool,
    profiles: BTreeMap<(u16, Option<u16>), SenderProfile>,
}

/// The profile of a sender with nothing special.
static PLAIN: SenderProfile = SenderProfile {
    site: 0,
    application: None,
    appearance_layout: None,
    dead_reckoning: None,
    marking_character_set: None,
};

impl Legacy {
    /// The settings, with the profiles of particular simulators.
    pub fn new(clean_marking: bool, profiles: &[SenderProfile]) -> Self {
        let profiles =
            profiles.iter().map(|profile| ((profile.site, profile.application), profile.clone())).collect();
        Legacy { clean_marking, profiles }
    }

    /// The profile of a simulator: its own, else its site's, else none.
    pub fn profile(&self, sender: SimulationAddress) -> &SenderProfile {
        self.profiles
            .get(&(sender.site, Some(sender.application)))
            .or_else(|| self.profiles.get(&(sender.site, None)))
            .unwrap_or(&PLAIN)
    }

    /// The appearance layout of an entity of this sender.
    pub fn layout(&self, sender: SimulationAddress, entity_type: &EntityType) -> AppearanceLayout {
        self.profile(sender).appearance_layout.unwrap_or_else(|| AppearanceLayout::of(entity_type))
    }

    /// The dead reckoning algorithm to carry in the RPR FOM: the profile's if it sets one, the PDU's if
    /// the RPR FOM 2.0 has it (1 to 9), else constant velocity in world axes.
    pub fn dead_reckoning(&self, sender: SimulationAddress, algorithm: u8) -> u8 {
        let algorithm = self.profile(sender).dead_reckoning.unwrap_or(algorithm);
        if (1..=9).contains(&algorithm) { algorithm } else { 2 }
    }

    /// The marking as the federation sees it.
    pub fn marking(&self, sender: SimulationAddress, marking: &Marking) -> Marking {
        let mut marking = *marking;
        if let Some(set) = self.profile(sender).marking_character_set {
            marking.character_set = set;
        }
        if self.clean_marking {
            if let Some(end) = marking.octets.iter().position(|&octet| octet == 0) {
                marking.octets[end..].fill(0);
            }
            if marking.character_set == Marking::ASCII {
                for octet in marking.octets.iter_mut().filter(|octet| **octet != 0) {
                    if !(octet.is_ascii_graphic() || *octet == b' ') {
                        *octet = b'?';
                    }
                }
            }
        }
        marking
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(site: u16, application: u16) -> SimulationAddress {
        SimulationAddress { site, application }
    }

    #[test]
    fn profiles_are_chosen_by_application_then_by_site() {
        let legacy = Legacy::new(
            true,
            &[
                SenderProfile {
                    site: 10,
                    appearance_layout: Some(AppearanceLayout::LandPlatform),
                    ..Default::default()
                },
                SenderProfile {
                    site: 10,
                    application: Some(2),
                    dead_reckoning: Some(4),
                    ..Default::default()
                },
            ],
        );
        let air = EntityType { kind: 1, domain: 2, ..EntityType::default() };
        assert_eq!(legacy.layout(address(10, 1), &air), AppearanceLayout::LandPlatform);
        assert_eq!(legacy.layout(address(11, 1), &air), AppearanceLayout::AirPlatform);
        assert_eq!(legacy.dead_reckoning(address(10, 2), 2), 4);
        assert_eq!(
            legacy.layout(address(10, 2), &air),
            AppearanceLayout::AirPlatform,
            "the application's own profile"
        );
    }

    #[test]
    fn algorithms_the_rpr_fom_lacks_become_constant_velocity() {
        let legacy = Legacy::default();
        assert_eq!(legacy.dead_reckoning(address(1, 1), 0), 2);
        assert_eq!(legacy.dead_reckoning(address(1, 1), 10), 2);
        assert_eq!(legacy.dead_reckoning(address(1, 1), 4), 4);
    }

    #[test]
    fn markings_are_cleaned_after_the_nul() {
        let legacy = Legacy::new(true, &[]);
        let marking = Marking { character_set: 1, octets: *b"AB\x01C\0junk!!" };
        let clean = legacy.marking(address(1, 1), &marking);
        assert_eq!(&clean.octets, b"AB?C\0\0\0\0\0\0\0");
        let raw = Legacy::new(false, &[]).marking(address(1, 1), &marking);
        assert_eq!(raw, marking);
    }
}
