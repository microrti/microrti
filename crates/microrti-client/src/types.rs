//! Value types of the federate API: sets and maps of handles, enumerations and the small records that
//! services take or return. They mirror `datatypes.proto` with Rust types; the conversions to and from the
//! protobuf messages live in `wire.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;

use bytes::Bytes;
use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult, TimeKind};
use microrti_proto as proto;

use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, MessageRetractionHandle,
    ParameterHandle, RegionHandle,
};
use crate::wire::{FromWire, ToWire, WireCx, malformed};

/// Set of federate handles.
pub type FederateHandleSet = BTreeSet<FederateHandle>;
/// Set of attribute handles.
pub type AttributeHandleSet = BTreeSet<AttributeHandle>;
/// Set of interaction class handles.
pub type InteractionClassHandleSet = BTreeSet<InteractionClassHandle>;
/// Set of dimension handles.
pub type DimensionHandleSet = BTreeSet<DimensionHandle>;
/// Set of region handles.
pub type RegionHandleSet = BTreeSet<RegionHandle>;
/// Attribute values keyed by attribute handle. A value is the encoded bytes of the attribute's datatype.
pub type AttributeHandleValueMap = BTreeMap<AttributeHandle, Bytes>;
/// Parameter values keyed by parameter handle. A value is the encoded bytes of the parameter's datatype.
pub type ParameterHandleValueMap = BTreeMap<ParameterHandle, Bytes>;
/// Collection of attribute set / region set pairs used by the DDM services of clause 9.
pub type AttributeSetRegionSetPairList = Vec<AttributeSetRegionSetPair>;
/// The ranges of one region as conveyed with a reflected update or a received interaction (9.1.7).
pub type ConveyedRegion = BTreeMap<DimensionHandle, RangeBounds>;
/// The regions conveyed with a reflected update or a received interaction.
pub type ConveyedRegionSet = BTreeSet<ConveyedRegion>;

macro_rules! wire_enums {
    ($(
        $(#[$doc:meta])*
        $name:ident ($invalid:ident) { $( $(#[$vdoc:meta])* $variant:ident ),+ $(,)? }
    )+) => {$(
        $(#[$doc])*
        ///
        #[doc = concat!(
            "[`", stringify!($name), "::to_i32`] and `", stringify!($name), "::try_from(i32)` convert to and ",
            "from the number of the value in `datatypes.proto` (Annex D), which is its position in [`",
            stringify!($name), "::ALL`]. A number that names no value is refused with `", stringify!($invalid),
            "`."
        )]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $( $(#[$vdoc])* $variant, )+
        }

        impl $name {
            /// Every value, in the order of the standard's enumeration.
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The number of the value in `datatypes.proto` (Annex D), as the Federate Protocol carries it.
            pub const fn to_i32(self) -> i32 {
                match self {
                    $($name::$variant => proto::$name::$variant as i32,)+
                }
            }

            /// Decodes a value of a message from the RTI: an unknown number is a malformed message.
            pub(crate) fn from_i32(value: i32) -> RtiResult<Self> {
                Self::try_from(value).map_err(|error| malformed(error.message))
            }
        }

        #[doc = concat!(
            "The value with this number in `datatypes.proto`; any other number is refused with `",
            stringify!($invalid), "`."
        )]
        impl TryFrom<i32> for $name {
            type Error = RtiError;

            fn try_from(value: i32) -> RtiResult<Self> {
                match proto::$name::try_from(value) {
                    $(Ok(proto::$name::$variant) => Ok($name::$variant),)+
                    Err(_) => Err(RtiError::new(
                        ExceptionKind::$invalid,
                        format!(concat!("no value of ", stringify!($name), " has the number {}"), value),
                    )),
                }
            }
        }

        impl ToWire<i32> for $name {
            fn to_wire(self, _: &WireCx) -> RtiResult<i32> {
                Ok(self.to_i32())
            }
        }

        impl FromWire<i32> for $name {
            fn from_wire(wire: i32, _: &WireCx) -> RtiResult<Self> {
                Self::from_i32(wire)
            }
        }
    )+};
}

wire_enums! {
    /// How callbacks reach the federate ambassador (4.2, 10.57 to 10.60).
    CallbackModel (UnsupportedCallbackModel) {
        /// Callbacks wait until the federate calls Evoke Callback or Evoke Multiple Callbacks.
        Evoked,
        /// Callbacks are delivered as they arrive, on a thread owned by the RTI ambassador.
        Immediate,
    }

    /// Outcome of the additional settings passed to Connect (4.2).
    AdditionalSettingsResultCode (CouldNotDecode) {
        /// The RTI used none of the settings.
        SettingsIgnored,
        /// The RTI could not parse a setting; the connection was made anyway.
        SettingsFailedToParse,
        /// The RTI applied settings; the message names any it ignored.
        SettingsApplied,
    }

    /// What the RTI does with a federate's objects and attributes when it resigns (4.12).
    ResignAction (InvalidResignAction) {
        /// Give up ownership of every owned instance attribute.
        UnconditionallyDivestAttributes,
        /// Delete every object instance whose deletion privilege the federate holds.
        DeleteObjects,
        /// Cancel the ownership acquisitions the federate has pending.
        CancelPendingOwnershipAcquisitions,
        /// Delete the objects, then divest what remains.
        DeleteObjectsThenDivest,
        /// Cancel pending acquisitions, delete the objects, then divest what remains.
        CancelThenDeleteThenDivest,
        /// Do none of the above.
        NoAction,
    }

    /// Why a synchronization point could not be registered (4.15).
    SynchronizationPointFailureReason (CouldNotDecode) {
        /// The label is already in use in the federation execution.
        SynchronizationPointLabelNotUnique,
        /// A federate of the synchronization set is not joined.
        SynchronizationSetMemberNotJoined,
    }

    /// Why a federation save did not complete (4.23).
    SaveFailureReason (CouldNotDecode) {
        /// The RTI could not save its own state.
        RtiUnableToSave,
        /// A federate reported that its save failed.
        FederateReportedFailureDuringSave,
        /// A federate resigned while the save was in progress.
        FederateResignedDuringSave,
        /// The RTI detected a failure of a federate.
        RtiDetectedFailureDuringSave,
        /// The requested save time could not be honored.
        SaveTimeCannotBeHonored,
        /// The save was aborted on request.
        SaveAborted,
    }

    /// Why a federation restore did not complete (4.32).
    RestoreFailureReason (CouldNotDecode) {
        /// The RTI could not restore its own state.
        RtiUnableToRestore,
        /// A federate reported that its restore failed.
        FederateReportedFailureDuringRestore,
        /// A federate resigned while the restore was in progress.
        FederateResignedDuringRestore,
        /// The RTI detected a failure of a federate.
        RtiDetectedFailureDuringRestore,
        /// The restore was aborted on request.
        RestoreAborted,
    }

    /// Progress of a federate in a federation save (4.26).
    SaveStatus (CouldNotDecode) {
        /// No save is in progress.
        NoSaveInProgress,
        /// The federate was told to save and has not started.
        FederateInstructedToSave,
        /// The federate is saving.
        FederateSaving,
        /// The federate is done and waits for the rest of the federation.
        FederateWaitingForFederationToSave,
    }

    /// Progress of a federate in a federation restore (4.35).
    RestoreStatus (CouldNotDecode) {
        /// No restore is in progress.
        NoRestoreInProgress,
        /// A restore was requested and is not confirmed yet.
        FederateRestoreRequestPending,
        /// The federate waits for the restore to begin.
        FederateWaitingForRestoreToBegin,
        /// The federate is ready to restore.
        FederatePreparedToRestore,
        /// The federate is restoring.
        FederateRestoring,
        /// The federate is done and waits for the rest of the federation.
        FederateWaitingForFederationToRestore,
    }

    /// Message ordering (8.1).
    OrderType (InvalidOrderType) {
        /// Receive order.
        Receive,
        /// Timestamp order.
        Timestamp,
    }

    /// The service groups of clauses 4 to 10, as used by Normalize Service Group (10.29).
    ServiceGroup (InvalidServiceGroup) {
        /// Clause 4.
        FederationManagement,
        /// Clause 5.
        DeclarationManagement,
        /// Clause 6.
        ObjectManagement,
        /// Clause 7.
        OwnershipManagement,
        /// Clause 8.
        TimeManagement,
        /// Clause 9.
        DataDistributionManagement,
        /// Clause 10.
        SupportServices,
    }
}

/// Lower and upper bound of a range on one dimension (9.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RangeBounds {
    /// Lower bound.
    pub lower: u32,
    /// Upper bound.
    pub upper: u32,
}

impl RangeBounds {
    /// Creates range bounds.
    pub const fn new(lower: u32, upper: u32) -> Self {
        Self { lower, upper }
    }
}

/// A set of attributes together with the set of regions used for them.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AttributeSetRegionSetPair {
    /// The attributes.
    pub attributes: AttributeHandleSet,
    /// The regions associated with each of these attributes.
    pub regions: RegionHandleSet,
}

impl AttributeSetRegionSetPair {
    /// Creates a pair.
    pub fn new(attributes: AttributeHandleSet, regions: RegionHandleSet) -> Self {
        Self { attributes, regions }
    }
}

/// The optional arguments of Connect that select and tune the RTI (4.2). Built with the `with_*` methods.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct RtiConfiguration {
    configuration_name: String,
    rti_address: String,
    additional_settings: String,
}

impl RtiConfiguration {
    /// A configuration with every part empty, which selects the defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the name of a configuration known to the RTI.
    pub fn with_configuration_name(mut self, configuration_name: impl Into<String>) -> Self {
        self.configuration_name = configuration_name.into();
        self
    }

    /// Sets the address used to locate the RTI. Its scheme selects the connector (see
    /// [`Connectors`](crate::Connectors)).
    pub fn with_rti_address(mut self, rti_address: impl Into<String>) -> Self {
        self.rti_address = rti_address.into();
        self
    }

    /// Sets implementation specific settings; the RTI reports what it did with them in the
    /// [`ConfigurationResult`].
    pub fn with_additional_settings(mut self, additional_settings: impl Into<String>) -> Self {
        self.additional_settings = additional_settings.into();
        self
    }

    /// Name of the configuration, empty for the default.
    pub fn configuration_name(&self) -> &str {
        &self.configuration_name
    }

    /// Address of the RTI, empty for the default.
    pub fn rti_address(&self) -> &str {
        &self.rti_address
    }

    /// Implementation specific settings, possibly empty.
    pub fn additional_settings(&self) -> &str {
        &self.additional_settings
    }
}

/// What the RTI did with the [`RtiConfiguration`] passed to Connect (4.2).
///
/// The RTI includes the federate side of it: the RTI ambassador completes the answer of the RTI with what
/// its link did (see [`ConfigurationUsage`](crate::ConfigurationUsage)).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ConfigurationResult {
    /// The named configuration was found and used.
    pub configuration_used: bool,
    /// The RTI address was used (rather than the default address).
    pub address_used: bool,
    /// What happened to the additional settings: `SettingsFailedToParse` when one could not be parsed,
    /// else `SettingsApplied` when one was applied, else `SettingsIgnored`. The message names them.
    pub additional_settings_result_code: AdditionalSettingsResultCode,
    /// Human readable details, possibly empty.
    pub message: String,
}

/// Credentials presented to the RTI's authorization service by Connect (12.5).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Credentials {
    credentials_type: String,
    data: Bytes,
}

impl Credentials {
    /// Type name of the predefined empty credentials.
    pub const NO_CREDENTIALS: &'static str = "HLAnoCredentials";
    /// Type name of the predefined plain text password credentials (12.6).
    pub const PLAIN_TEXT_PASSWORD: &'static str = "HLAplainTextPassword";

    /// Credentials of any type, with the data the authorization service of the RTI expects for it.
    pub fn new(credentials_type: impl Into<String>, data: impl Into<Bytes>) -> Self {
        Self { credentials_type: credentials_type.into(), data: data.into() }
    }

    /// The predefined `HLAnoCredentials`: no data.
    pub fn no_credentials() -> Self {
        Self::new(Self::NO_CREDENTIALS, Bytes::new())
    }

    /// The predefined `HLAplainTextPassword`: the data is the password encoded as an `HLAunicodeString`.
    pub fn plain_text_password(password: &str) -> Self {
        Self::new(Self::PLAIN_TEXT_PASSWORD, encode_hla_unicode_string(password))
    }

    /// Name of the credentials type.
    pub fn credentials_type(&self) -> &str {
        &self.credentials_type
    }

    /// The credentials data.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn data_bytes(&self) -> Bytes {
        self.data.clone()
    }
}

/// The data may be a secret: only its length is printed.
impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("credentials_type", &self.credentials_type)
            .field("data_length", &self.data.len())
            .finish()
    }
}

/// Encodes text as an `HLAunicodeString`: a 32-bit big-endian count of UTF-16 code units followed by the
/// code units, big endian.
pub fn encode_hla_unicode_string(text: &str) -> Bytes {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut encoded = Vec::with_capacity(4 + 2 * units.len());
    encoded.extend_from_slice(&u32::try_from(units.len()).unwrap_or(u32::MAX).to_be_bytes());
    for unit in units {
        encoded.extend_from_slice(&unit.to_be_bytes());
    }
    Bytes::from(encoded)
}

/// Decodes an `HLAunicodeString`. Fails with `CouldNotDecode` when the bytes are truncated, too long or
/// not valid UTF-16.
pub fn decode_hla_unicode_string(encoded: &[u8]) -> RtiResult<String> {
    let could_not_decode =
        |what: &str| RtiError::new(ExceptionKind::CouldNotDecode, format!("HLAunicodeString: {what}"));
    let (count, units) =
        encoded.split_first_chunk::<4>().ok_or_else(|| could_not_decode("missing length"))?;
    let count = u32::from_be_bytes(*count) as usize;
    if units.len() != count.saturating_mul(2) {
        return Err(could_not_decode("length does not match the data"));
    }
    let units: Vec<u16> = units.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16(&units).map_err(|_| could_not_decode("invalid UTF-16"))
}

/// One entry of the Report Federation Executions callback (4.8).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FederationExecutionInformation {
    /// Name of the federation execution.
    pub federation_execution_name: String,
    /// Name of its logical time implementation, for example `HLAfloat64Time`.
    pub logical_time_implementation_name: String,
}

/// One entry of the Report Federation Execution Members callback (4.10).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FederationExecutionMemberInformation {
    /// Name of the joined federate.
    pub federate_name: String,
    /// Type of the joined federate.
    pub federate_type: String,
}

/// Save status of one federate, from the Federation Save Status Response callback (4.26).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FederateHandleSaveStatusPair {
    /// The federate.
    pub federate: FederateHandle,
    /// Its progress in the save.
    pub save_status: SaveStatus,
}

/// Restore status of one federate, from the Federation Restore Status Response callback (4.35).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FederateRestoreStatus {
    /// Handle of the federate before the restore.
    pub pre_restore_handle: FederateHandle,
    /// Handle of the federate after the restore; `None` (the null designator of 4.35) for a federate
    /// that takes no part in a restore.
    pub post_restore_handle: Option<FederateHandle>,
    /// Its progress in the restore.
    pub restore_status: RestoreStatus,
}

/// Result of the timestamped sending services (6.10, 6.12, 6.14, 6.16): the retraction handle, if the
/// message can be retracted.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MessageRetractionReturn {
    /// The handle to pass to Retract (8.22); `None` when the message cannot be retracted.
    pub handle: Option<MessageRetractionHandle>,
}

impl MessageRetractionReturn {
    /// True when a retraction handle was returned.
    pub fn retraction_handle_is_valid(&self) -> bool {
        self.handle.is_some()
    }
}

/// Result of Query GALT and Query LITS (8.17, 8.19): a logical time, if one is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeQueryReturn {
    /// The queried time; `None` when it is not defined.
    pub time: Option<LogicalTime>,
}

impl TimeQueryReturn {
    /// True when a time was returned.
    pub fn time_is_valid(&self) -> bool {
        self.time.is_some()
    }
}

/// The producing federate and the conveyed regions of a Reflect Attribute Values callback (6.11), grouped.
///
/// The 2025 callbacks pass both parts as separate arguments; see
/// [`Callback::supplemental_reflect_info`](crate::Callback::supplemental_reflect_info).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SupplementalReflectInfo {
    /// The federate that sent the update.
    pub producing_federate: FederateHandle,
    /// The update regions, when the RTI conveys them (9.1.7).
    pub sent_regions: Option<ConveyedRegionSet>,
}

/// The producing federate and the conveyed regions of a Receive Interaction callback (6.13), grouped.
///
/// See [`Callback::supplemental_receive_info`](crate::Callback::supplemental_receive_info).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SupplementalReceiveInfo {
    /// The federate that sent the interaction.
    pub producing_federate: FederateHandle,
    /// The regions used for sending, when the RTI conveys them (9.1.7).
    pub sent_regions: Option<ConveyedRegionSet>,
}

/// Result of Join Federation Execution (4.11).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JoinResult {
    /// Handle of the joined federate.
    pub federate_handle: FederateHandle,
    /// Name of the logical time implementation of the federation execution (`HLAfloat64Time` when the RTI
    /// gives the empty name, see [`RawJoinResult::logical_time_implementation_name`]).
    pub logical_time_implementation_name: String,
    /// The same information as a [`TimeKind`]; the RTI ambassador uses it to encode and decode times.
    pub time_kind: TimeKind,
}

/// Result of Join Federation Execution (4.11) by [`RtiAmbassador::join_raw`](crate::RtiAmbassador::join_raw),
/// whose logical time implementation may be one this library does not provide. An extension of this
/// library.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RawJoinResult {
    /// Handle of the joined federate.
    pub federate_handle: FederateHandle,
    /// Name of the logical time implementation of the federation execution, as the RTI gave it;
    /// `HLAfloat64Time` for the empty name, which the Federate Protocol does not allow (12.13.3.3 b) and
    /// which is read as the default of 4.5.1 d.
    pub logical_time_implementation_name: String,
    /// The implementation as a [`TimeKind`] when it is one of the two standardized ones, which the RTI
    /// ambassador encodes and decodes; `None` for another one, whose logical times are bytes for the
    /// federate to encode and decode.
    pub time_kind: Option<TimeKind>,
}

/// Designator of a FOM module or MIM for Create and Join Federation Execution (12.13.3.3 a).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum FomModule {
    /// A local file. It is read when the service is invoked; its file name and content are sent.
    File(PathBuf),
    /// A module given by name and full content.
    Content {
        /// File name of the module.
        name: String,
        /// The OMT DIF XML document.
        content: Bytes,
    },
    /// A module compressed as a ZIP archive.
    Compressed(Bytes),
    /// A URL from which the RTI reads the module, on its own host.
    Url(String),
}

impl FomModule {
    /// A module read from a local file when the service is invoked.
    pub fn file(path: impl Into<PathBuf>) -> Self {
        FomModule::File(path.into())
    }

    /// A module given by name and full content.
    pub fn content(name: impl Into<String>, content: impl Into<Bytes>) -> Self {
        FomModule::Content { name: name.into(), content: content.into() }
    }

    /// A module compressed as a ZIP archive (ISO/IEC 21320-1).
    pub fn compressed(archive: impl Into<Bytes>) -> Self {
        FomModule::Compressed(archive.into())
    }

    /// A module the RTI reads from a URL, on its own host: the designator of the module is the URL as
    /// given. The `microrti` server and the embedded RTI read `file:` URLs (a file of the host of the RTI,
    /// `file:///srv/fom/Lunch.xml`), `http:` and `https:` URLs (downloaded by the RTI), unless their
    /// operator restricts it (`fom_urls = "none"`, `fom_url_directory`, `EmbeddedRti::set_fom_url_policy`);
    /// a path without a scheme is not a URL and is refused with `CouldNotOpenFOM` / `CouldNotOpenMIM`.
    /// Another RTI may read other URLs, or none. [`FomModule::file`] sends the content of a local file
    /// instead, which every RTI accepts.
    pub fn url(url: impl Into<String>) -> Self {
        FomModule::Url(url.into())
    }

    /// Builds the wire form. A file that cannot be read raises `unreadable` (`CouldNotOpenFOM` or
    /// `CouldNotOpenMIM`, depending on the argument the module is used for).
    pub(crate) fn to_proto(&self, unreadable: ExceptionKind) -> RtiResult<proto::FomModule> {
        use proto::fom_module::FomModule as Wire;
        let module = match self {
            FomModule::File(path) => {
                let content = std::fs::read(path)
                    .map_err(|error| RtiError::new(unreadable, format!("{}: {error}", path.display())))?;
                let name = match path.file_name() {
                    Some(name) => name.to_string_lossy().into_owned(),
                    None => path.display().to_string(),
                };
                Wire::File(proto::FileFomModule { name, content: Bytes::from(content) })
            }
            FomModule::Content { name, content } => {
                Wire::File(proto::FileFomModule { name: name.clone(), content: content.clone() })
            }
            FomModule::Compressed(archive) => Wire::CompressedModule(archive.clone()),
            FomModule::Url(url) => Wire::Url(url.clone()),
        };
        Ok(proto::FomModule { fom_module: Some(module) })
    }
}
