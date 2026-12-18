//! The PDU header, and the cutting of a UDP datagram into PDUs.
//!
//! A datagram may carry several PDUs one after the other (bundling, DIS 7), each starting with the
//! 12-octet header whose length field says where the next one starts. The cutting relies on that field
//! only, never on the layout of the bodies, so that a PDU of a type this gateway does not know is passed
//! over without disturbing the ones after it. What older simulators get wrong in the length field is
//! tolerated here, under the switches of [`SplitOptions`] (see [`super::legacy`]).

use super::wire::{Reader, WireError, Writer};

/// Length of the PDU header, all versions.
pub const HEADER_LEN: usize = 12;

/// The PDU header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PduHeader {
    /// The protocol version: 5 = IEEE 1278.1-1995, 6 = IEEE 1278.1a-1998, 7 = IEEE 1278.1-2012.
    pub version: u8,
    /// The exercise.
    pub exercise: u8,
    /// The PDU type.
    pub pdu_type: u8,
    /// The protocol family.
    pub family: u8,
    /// The timestamp (see [`super::timestamp`]).
    pub timestamp: u32,
    /// The length of the whole PDU in octets, header included, as the sender wrote it.
    pub length: u16,
    /// The PDU status octet of DIS 7; 0 for earlier versions, where the octet is padding.
    pub status: u8,
}

impl PduHeader {
    /// Reads the header at the start of `octets`. The status is read only for version 7 and later.
    pub fn read(octets: &[u8]) -> Result<Self, WireError> {
        let mut reader = Reader::new(octets);
        let version = reader.u8()?;
        let exercise = reader.u8()?;
        let pdu_type = reader.u8()?;
        let family = reader.u8()?;
        let timestamp = reader.u32()?;
        let length = reader.u16()?;
        let status = reader.u8()?;
        reader.skip(1)?;
        let status = if version >= 7 { status } else { 0 };
        Ok(PduHeader { version, exercise, pdu_type, family, timestamp, length, status })
    }

    /// Writes the header with the length field as it is; [`finish_length`] corrects it at the end.
    pub fn write(&self, writer: &mut Writer) {
        writer.u8(self.version);
        writer.u8(self.exercise);
        writer.u8(self.pdu_type);
        writer.u8(self.family);
        writer.u32(self.timestamp);
        writer.u16(self.length);
        writer.u8(if self.version >= 7 { self.status } else { 0 });
        writer.u8(0);
    }
}

/// Writes the real length of a finished PDU into its header.
pub fn finish_length(octets: &mut [u8]) {
    let length = u16::try_from(octets.len()).unwrap_or(u16::MAX);
    if octets.len() >= HEADER_LEN {
        octets[8..10].copy_from_slice(&length.to_be_bytes());
    }
}

/// One PDU cut out of a datagram.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    /// Its header.
    pub header: PduHeader,
    /// Its octets, header included.
    pub octets: &'a [u8],
    /// Where it starts in the datagram.
    pub offset: usize,
    /// Whether its length field was wrong and the datagram decided instead (a tolerated legacy fault).
    pub length_repaired: bool,
}

/// Something in a datagram that is not a PDU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameIssue {
    /// Octets that cannot start a PDU header: too few, or a protocol version this gateway does not
    /// accept. The rest of the datagram is dropped.
    Garbage {
        /// Where they start.
        offset: usize,
        /// How many octets are dropped.
        len: usize,
        /// Why.
        reason: String,
    },
    /// A length field that points outside the datagram, or below the header length, in a bundle where
    /// the datagram cannot decide instead. The rest of the datagram is dropped.
    BadLength {
        /// Where the PDU starts.
        offset: usize,
        /// The length field.
        length: u16,
        /// The octets left in the datagram.
        available: usize,
    },
}

/// The tolerance of the cutting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitOptions {
    /// The protocol versions accepted.
    pub accept_versions: Vec<u8>,
    /// A PDU alone in its datagram whose length field disagrees is cut to the datagram.
    pub lenient_length: bool,
    /// Zero padding between bundled PDUs, up to the next 8-octet boundary, is skipped.
    pub realign_bundles: bool,
}

impl Default for SplitOptions {
    fn default() -> Self {
        SplitOptions { accept_versions: vec![4, 5, 6, 7], lenient_length: true, realign_bundles: true }
    }
}

/// The PDUs of a datagram and what could not be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Split<'a> {
    /// The PDUs, in order.
    pub frames: Vec<Frame<'a>>,
    /// The faults, in order.
    pub issues: Vec<FrameIssue>,
}

/// Cuts a datagram into PDUs.
pub fn split<'a>(datagram: &'a [u8], options: &SplitOptions) -> Split<'a> {
    let mut split = Split::default();
    let mut offset = 0;
    while offset < datagram.len() {
        let rest = &datagram[offset..];
        let header = match PduHeader::read(rest) {
            Ok(header) => header,
            Err(_) => {
                split.issues.push(FrameIssue::Garbage {
                    offset,
                    len: rest.len(),
                    reason: format!("{} octets, fewer than a PDU header", rest.len()),
                });
                break;
            }
        };
        if !options.accept_versions.contains(&header.version) {
            split.issues.push(FrameIssue::Garbage {
                offset,
                len: rest.len(),
                reason: format!("protocol version {} is not accepted", header.version),
            });
            break;
        }
        let length = usize::from(header.length);
        let first = offset == 0;
        if length < HEADER_LEN || length > rest.len() {
            if first && options.lenient_length {
                // A lone PDU whose length field is 0, too small or too large: old senders. The datagram
                // decides, and the decoder of the body checks its structure.
                split.frames.push(Frame { header, octets: datagram, offset, length_repaired: true });
            } else {
                split.issues.push(FrameIssue::BadLength {
                    offset,
                    length: header.length,
                    available: rest.len(),
                });
            }
            break;
        }
        split.frames.push(Frame { header, octets: &rest[..length], offset, length_repaired: false });
        let next = offset + length;
        if next == datagram.len() {
            break;
        }
        if looks_like_header(datagram, next, options) {
            offset = next;
            continue;
        }
        if options.realign_bundles {
            let aligned = next.next_multiple_of(8);
            if aligned > next
                && aligned < datagram.len()
                && datagram[next..aligned].iter().all(|&octet| octet == 0)
                && looks_like_header(datagram, aligned, options)
            {
                offset = aligned;
                continue;
            }
        }
        let trailing = &datagram[next..];
        if trailing.iter().all(|&octet| octet == 0) {
            // The sender padded the datagram.
            break;
        }
        if first && options.lenient_length {
            // A lone PDU followed by octets that are no PDU: its length field was too short. The datagram
            // decides.
            split.frames.pop();
            split.frames.push(Frame { header, octets: datagram, offset, length_repaired: true });
        } else {
            split.issues.push(FrameIssue::Garbage {
                offset: next,
                len: trailing.len(),
                reason: "octets after the last PDU that are no PDU".to_owned(),
            });
        }
        break;
    }
    split
}

/// Whether the octets at `offset` look like a PDU header: an accepted version and a PDU type. The
/// length field is not looked at: a header with a wrong one is still the next PDU of a bundle.
fn looks_like_header(datagram: &[u8], offset: usize, options: &SplitOptions) -> bool {
    let Some(rest) = datagram.get(offset..) else { return false };
    let Ok(header) = PduHeader::read(rest) else { return false };
    options.accept_versions.contains(&header.version) && header.pdu_type != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pdu(version: u8, pdu_type: u8, body: usize) -> Vec<u8> {
        let mut writer = Writer::default();
        PduHeader { version, exercise: 1, pdu_type, family: 1, timestamp: 0, length: 0, status: 0 }
            .write(&mut writer);
        writer.zeros(body);
        let mut octets = writer.into_bytes();
        for (index, octet) in octets.iter_mut().enumerate().skip(HEADER_LEN) {
            *octet = index as u8 | 0x80;
        }
        finish_length(&mut octets);
        octets
    }

    #[test]
    fn a_bundle_is_cut_on_the_length_fields() {
        let mut datagram = pdu(7, 1, 132);
        datagram.extend(pdu(6, 26, 20));
        datagram.extend(pdu(7, 99, 4));
        let split = split(&datagram, &SplitOptions::default());
        assert!(split.issues.is_empty(), "{:?}", split.issues);
        let types: Vec<(u8, u8, usize)> =
            split.frames.iter().map(|f| (f.header.version, f.header.pdu_type, f.octets.len())).collect();
        assert_eq!(types, [(7, 1, 144), (6, 26, 32), (7, 99, 16)]);
        assert_eq!(split.frames[1].offset, 144);
    }

    #[test]
    fn zero_padding_to_the_next_eight_octet_boundary_is_skipped() {
        let mut datagram = pdu(7, 26, 21); // 33 octets
        datagram.extend([0; 7]);
        datagram.extend(pdu(7, 27, 24));
        let split = split(&datagram, &SplitOptions::default());
        assert!(split.issues.is_empty(), "{:?}", split.issues);
        assert_eq!(split.frames.len(), 2);
        assert_eq!(split.frames[1].offset, 40);
        let strict =
            SplitOptions { realign_bundles: false, lenient_length: false, ..SplitOptions::default() };
        let cut = super::split(&datagram, &strict);
        assert_eq!(cut.frames.len(), 1);
        assert!(matches!(cut.issues[..], [FrameIssue::Garbage { offset: 33, .. }]), "{:?}", cut.issues);
    }

    #[test]
    fn a_lone_pdu_with_a_wrong_length_field_is_cut_to_the_datagram() {
        for wrong in [0u16, 5, 100, 4000] {
            let mut datagram = pdu(5, 1, 132);
            datagram[8..10].copy_from_slice(&wrong.to_be_bytes());
            let split = split(&datagram, &SplitOptions::default());
            assert_eq!(split.frames.len(), 1, "length {wrong}");
            assert!(split.frames[0].length_repaired);
            assert_eq!(split.frames[0].octets.len(), 144);
            let strict = SplitOptions { lenient_length: false, ..SplitOptions::default() };
            let refused = super::split(&datagram, &strict);
            assert!(refused.frames.is_empty() || wrong == 100, "length {wrong}: {refused:?}");
        }
    }

    #[test]
    fn a_bad_length_inside_a_bundle_drops_the_rest_only() {
        let mut datagram = pdu(7, 1, 132);
        let mut second = pdu(7, 2, 84);
        second[8..10].copy_from_slice(&500u16.to_be_bytes());
        datagram.extend(second);
        let split = split(&datagram, &SplitOptions::default());
        assert_eq!(split.frames.len(), 1);
        assert!(matches!(split.issues[..], [FrameIssue::BadLength { offset: 144, length: 500, .. }]));
    }

    #[test]
    fn garbage_and_unknown_versions_are_reported() {
        let split = split(&[1, 2, 3], &SplitOptions::default());
        assert!(split.frames.is_empty());
        assert!(matches!(split.issues[..], [FrameIssue::Garbage { len: 3, .. }]));
        let datagram = pdu(9, 1, 20);
        let split = super::split(&datagram, &SplitOptions::default());
        assert!(
            matches!(&split.issues[..], [FrameIssue::Garbage { reason, .. }] if reason.contains("version 9"))
        );
    }

    #[test]
    fn the_status_octet_is_read_from_version_seven_on() {
        let mut octets = pdu(7, 2, 84);
        octets[10] = 0x15;
        assert_eq!(PduHeader::read(&octets).unwrap().status, 0x15);
        octets[0] = 6;
        assert_eq!(PduHeader::read(&octets).unwrap().status, 0, "padding in DIS 6, whatever it holds");
    }
}
