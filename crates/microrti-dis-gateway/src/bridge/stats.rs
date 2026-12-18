//! What the gateway counts, for the log and for tests.

use std::collections::BTreeMap;
use std::fmt;

use crate::dis::names::pdu_type_name;

/// Counters since the gateway started.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Datagrams received.
    pub datagrams_in: u64,
    /// PDUs received, by type.
    pub pdus_in: BTreeMap<u8, u64>,
    /// PDUs of other exercises, ignored.
    pub other_exercise: u64,
    /// PDUs this gateway had sent, recognized when they came back.
    pub echoes: u64,
    /// DIS PDUs about objects that belong to the federation, dropped (late echoes or identifier clashes).
    pub owned_by_federation: u64,
    /// Objects of the federation whose DIS identifier is already used on DIS, not sent.
    pub conflicts: u64,
    /// Objects and interactions a gateway brought from DIS into the federation, not sent back to DIS.
    pub from_other_gateways: u64,
    /// Translated PDUs that could not be decoded.
    pub malformed: u64,
    /// Faults in datagrams (garbage, bad length fields).
    pub frame_issues: u64,
    /// PDUs whose length field was wrong and tolerated.
    pub length_repaired: u64,
    /// PDUs of types the gateway does not translate, by type.
    pub not_translated: BTreeMap<u8, u64>,
    /// PDUs of domains or directions switched off.
    pub switched_off: u64,
    /// PDUs sent, by type.
    pub pdus_out: BTreeMap<u8, u64>,
    /// PDUs that could not be encoded.
    pub encode_errors: u64,
    /// Objects registered in the federation for DIS.
    pub registered: u64,
    /// DIS objects deleted from the federation after their timeout.
    pub timed_out: u64,
    /// DIS entities deleted from the federation because they said they leave.
    pub deactivated: u64,
    /// Attribute updates sent to the federation.
    pub updates: u64,
    /// Interactions sent to the federation.
    pub interactions_out: u64,
    /// Objects of the federation discovered.
    pub discovered: u64,
    /// Objects of the federation removed.
    pub removed: u64,
    /// Interactions received from the federation.
    pub interactions_in: u64,
    /// Attribute or parameter values of the federation that could not be read.
    pub unreadable_values: u64,
    /// Heartbeats sent to DIS for objects of the federation.
    pub heartbeats: u64,
}

impl Stats {
    /// Total of a counter by type.
    pub fn total(counts: &BTreeMap<u8, u64>) -> u64 {
        counts.values().sum()
    }

    fn by_type(counts: &BTreeMap<u8, u64>) -> String {
        let parts: Vec<String> =
            counts.iter().map(|(kind, count)| format!("{} {count}", pdu_type_name(*kind))).collect();
        if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
    }
}

impl fmt::Display for Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "DIS in: {} datagrams, {} PDUs ({}); echoes {}, owned by the federation {}, other exercises {}, \
             malformed {}, datagram faults {}, lengths repaired {}, not translated {} ({}), switched off {}; \
             DIS out: {} PDUs ({}), heartbeats {}, encode errors {}; federation out: registered {}, updates {}, \
             interactions {}, timed out {}, deactivated {}; federation in: discovered {}, removed {}, \
             interactions {}, conflicts {}, from DIS through a gateway {}, unreadable values {}",
            self.datagrams_in,
            Self::total(&self.pdus_in),
            Self::by_type(&self.pdus_in),
            self.echoes,
            self.owned_by_federation,
            self.other_exercise,
            self.malformed,
            self.frame_issues,
            self.length_repaired,
            Self::total(&self.not_translated),
            Self::by_type(&self.not_translated),
            self.switched_off,
            Self::total(&self.pdus_out),
            Self::by_type(&self.pdus_out),
            self.heartbeats,
            self.encode_errors,
            self.registered,
            self.updates,
            self.interactions_out,
            self.timed_out,
            self.deactivated,
            self.discovered,
            self.removed,
            self.interactions_in,
            self.conflicts,
            self.from_other_gateways,
            self.unreadable_values,
        )
    }
}
