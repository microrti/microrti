//! The two encodings the RPR FOM 2.0 defines for itself, beyond those of IEEE 1516.2, and helpers to go
//! between typed values and attribute or parameter octets.
//!
//! * `RPRnullTerminatedArray` (the datatype `RTIobjectId`, an object instance name): the ASCII characters
//!   followed by one NUL, no count, octet boundary 1;
//! * `RPRlengthlessArray`: the elements one after the other with the padding of their boundary, no count:
//!   the array takes every octet left in the value, so it can only end a value.

use microrti_client::Bytes;
use microrti_encoding::{
    ByteReader, ByteWriter, Decode, DecoderError, Encode, decode_from_slice_strict, encode_to_vec,
};

/// An object instance name as the RPR FOM 2.0 carries it (`RTIobjectId`): ASCII, NUL-terminated. The
/// empty name means "no object".
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RtiObjectId(pub String);

impl RtiObjectId {
    /// A name; characters that are not ASCII become `?` (the datatype cannot carry them).
    pub fn new(name: &str) -> Self {
        RtiObjectId(name.chars().map(|c| if c.is_ascii() && c != '\0' { c } else { '?' }).collect())
    }

    /// The name.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is the empty name.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Encode for RtiObjectId {
    const OCTET_BOUNDARY: usize = 1;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        for character in self.0.chars() {
            writer.put_u8(if character.is_ascii() && character != '\0' { character as u8 } else { b'?' });
        }
        writer.put_u8(0);
    }
}

impl Decode for RtiObjectId {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        let mut name = String::new();
        loop {
            match reader.read_u8()? {
                0 => return Ok(RtiObjectId(name)),
                octet if octet.is_ascii() => name.push(octet as char),
                // Tolerated: a sender that put Latin-1 in a name.
                octet => name.push(char::from(octet)),
            }
        }
    }
}

/// An `RPRlengthlessArray`: every remaining octet of the value holds elements.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lengthless<T>(pub Vec<T>);

impl<T: Encode> Encode for Lengthless<T> {
    const OCTET_BOUNDARY: usize = T::OCTET_BOUNDARY;

    fn encode(&self, writer: &mut ByteWriter<'_>) {
        for element in &self.0 {
            element.encode(writer);
        }
    }
}

impl<T: Decode> Decode for Lengthless<T> {
    fn decode(reader: &mut ByteReader<'_>) -> Result<Self, DecoderError> {
        let mut elements = Vec::new();
        while !reader.is_empty() {
            let before = reader.remaining();
            elements.push(T::decode(reader)?);
            if reader.remaining() == before {
                // An element of no octets would loop forever.
                return Err(DecoderError::InvalidValue {
                    type_name: "RPRlengthlessArray",
                    detail: "an element took no octets".to_owned(),
                });
            }
        }
        Ok(Lengthless(elements))
    }
}

/// The octets of a typed value.
pub fn to_bytes<T: Encode + ?Sized>(value: &T) -> Bytes {
    Bytes::from(encode_to_vec(value))
}

/// A typed value from all the octets of an attribute or parameter value.
pub fn from_bytes<T: Decode>(octets: &[u8]) -> Result<T, DecoderError> {
    decode_from_slice_strict(octets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use microrti_encoding::HLAoctetPairBE;

    #[test]
    fn object_names_are_nul_terminated_ascii() {
        let name = RtiObjectId::new("dis.1.2.3");
        let octets = to_bytes(&name);
        assert_eq!(&octets[..], b"dis.1.2.3\0");
        assert_eq!(from_bytes::<RtiObjectId>(&octets).unwrap(), name);
        assert_eq!(&to_bytes(&RtiObjectId::default())[..], b"\0");
        assert_eq!(to_bytes(&RtiObjectId::new("é")).as_ref(), b"?\0");
        assert!(from_bytes::<RtiObjectId>(b"no end").is_err());
        assert!(from_bytes::<RtiObjectId>(b"two\0names\0").is_err(), "octets after the NUL");
    }

    #[test]
    fn lengthless_arrays_take_every_remaining_octet() {
        let array = Lengthless(vec![HLAoctetPairBE(1), HLAoctetPairBE(0x0203)]);
        let octets = to_bytes(&array);
        assert_eq!(&octets[..], [0, 1, 2, 3]);
        assert_eq!(from_bytes::<Lengthless<HLAoctetPairBE>>(&octets).unwrap(), array);
        assert_eq!(from_bytes::<Lengthless<HLAoctetPairBE>>(&[]).unwrap(), Lengthless(vec![]));
        assert!(from_bytes::<Lengthless<HLAoctetPairBE>>(&[1, 2, 3]).is_err());
    }
}
