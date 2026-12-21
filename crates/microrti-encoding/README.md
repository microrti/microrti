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
typed and the dynamic layers and in the FOM-driven codec. That codec also copies into a decoded value the
names of its fields, alternatives and enumerators, which FOM modules may make long: one decoding copies at
most 1 MiB of names plus 64 octets per octet of input (`fom::MAX_NAME_OCTETS`), past which it fails
with `Reason::NamesTooLong`.

Part of [MicroRTI](https://microrti.org), an open-source implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.
