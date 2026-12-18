//! Names of PDU types and protocol families, for the log and the statistics.

/// The name of a PDU type (DIS 7 numbering; DIS 6 uses the same numbers up to 67).
pub fn pdu_type_name(pdu_type: u8) -> &'static str {
    const NAMES: [&str; 73] = [
        "Other",
        "Entity State",
        "Fire",
        "Detonation",
        "Collision",
        "Service Request",
        "Resupply Offer",
        "Resupply Received",
        "Resupply Cancel",
        "Repair Complete",
        "Repair Response",
        "Create Entity",
        "Remove Entity",
        "Start/Resume",
        "Stop/Freeze",
        "Acknowledge",
        "Action Request",
        "Action Response",
        "Data Query",
        "Set Data",
        "Data",
        "Event Report",
        "Comment",
        "Electromagnetic Emission",
        "Designator",
        "Transmitter",
        "Signal",
        "Receiver",
        "IFF",
        "Underwater Acoustic",
        "Supplemental Emission / Entity State",
        "Intercom Signal",
        "Intercom Control",
        "Aggregate State",
        "IsGroupOf",
        "Transfer Ownership",
        "IsPartOf",
        "Minefield State",
        "Minefield Query",
        "Minefield Data",
        "Minefield Response NACK",
        "Environmental Process",
        "Gridded Data",
        "Point Object State",
        "Linear Object State",
        "Areal Object State",
        "TSPI",
        "Appearance",
        "Articulated Parts",
        "LE Fire",
        "LE Detonation",
        "Create Entity-R",
        "Remove Entity-R",
        "Start/Resume-R",
        "Stop/Freeze-R",
        "Acknowledge-R",
        "Action Request-R",
        "Action Response-R",
        "Data Query-R",
        "Set Data-R",
        "Data-R",
        "Event Report-R",
        "Comment-R",
        "Record-R",
        "Set Record-R",
        "Record Query-R",
        "Collision-Elastic",
        "Entity State Update",
        "Directed Energy Fire",
        "Entity Damage Status",
        "Information Operations Action",
        "Information Operations Report",
        "Attribute",
    ];
    NAMES.get(usize::from(pdu_type)).copied().unwrap_or("unknown")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown_types_have_a_name() {
        assert_eq!(pdu_type_name(1), "Entity State");
        assert_eq!(pdu_type_name(26), "Signal");
        assert_eq!(pdu_type_name(67), "Entity State Update");
        assert_eq!(pdu_type_name(72), "Attribute");
        assert_eq!(pdu_type_name(200), "unknown");
    }
}
