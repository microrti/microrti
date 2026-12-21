# microrti-encoding

HLA data encoding (IEEE 1516.2): basic types, strings, arrays, fixed and variant records, and with the feature `fom` a codec driven by the datatypes of a FOM.

The encodings follow IEEE Std 1516.2-2025 4.14: the basic data representations of table 29 (and, in the
FOM-driven codec, user-defined ones of any size up to 1024 bits), the octet boundaries and zero padding of
4.14.10, and the predefined encodings `HLAfixedRecord`, `HLAvariantRecord`, `HLAextendableVariantRecord`,
`HLAfixedArray` and `HLAvariableArray` of 4.14.10.1 to 4.14.10.5. Encoding writes zero padding; the
standard asks it of the sender only, and decoding ignores what padding holds. Where the standard does not
say what a receiver does with octets that make the layout unreadable (a negative count or length, an
alternative that does not fill its announced length), decoding refuses them without panicking.

The count of an `HLAvariableArray` has no bound in the standard, and an array of elements without octets
(`HLAtoken`, empty records or arrays) encodes as its count alone. Such an array decodes on its count, but
one decoding produces at most `MAX_EMPTY_ELEMENTS` (65 536) elements without octets, those of nested arrays
and of the alternatives of extendable variant records together (in the FOM-driven codec, fields of records
too): a value with more is refused, and a count larger than the octets left plus what remains of that bound
is refused before anything is allocated. Every other element takes at least one octet of the input, so
what a hostile count can make a decoder allocate stays within a constant plus a share of the input, in the
typed and the dynamic layers and in the FOM-driven codec. In that codec the shapes and the names come
from FOM modules, so every part of a decoded value (elements, fields with a copy of their name,
enumerators, alternatives, texts, octets) is counted at its size in memory before it is allocated: one
value takes at most 4 MiB plus 512 octets per octet of input (`fom::DecodeBudget`), past which the
decoding fails with `Reason::TooLarge`; values decoded together (one update, one response) may share one
budget (`FomCodec::decode_attribute_within`).

Part of [MicroRTI](https://microrti.org), an open-source implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.
