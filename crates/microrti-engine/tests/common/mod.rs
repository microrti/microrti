//! Test harness of the engine, shared by all integration tests (`mod common;`).
//!
//! ```ignore
//! mod common;
//! use common::*;
//!
//! let rti = TestRti::new();
//! let a = rti.connect();                       // a session after a successful Connect
//! let b = rti.connect();
//! let r = a.call_ok(proto::GetObjectClassHandleRequest { object_class_name: "HLAobjectRoot".into() });
//! a.expect_exception(proto::DisconnectRequest {}, ExceptionKind::FederateIsExecutionMember);
//! let callbacks = b.callbacks();               // drains the outbox of b
//! b.expect_no_callbacks();
//! ```
//!
//! * [`TestRti`] owns the engine; [`TestConn`] is one connection and can be cloned and used while other
//!   connections are alive.
//! * `call_ok` / `call_err` / `expect_exception` are typed: the request message decides the response
//!   message. They panic with the location of the test line (`#[track_caller]`).
//! * The free functions build protobuf arguments from plain numbers (`object_class(3)`,
//!   `attributes([1, 2])`, `attribute_values([(1, "x")])`, `time_f64(1.5)`...) and read results back
//!   (`handle_of`, `set_of`, `attribute_values_of`...).
//!
//! Every test file uses another part of the harness, hence the two `allow`s.
#![allow(dead_code, unused_imports)]

use std::cell::RefCell;
pub use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::rc::Rc;
use std::time::Instant;

pub use bytes::Bytes;
pub use microrti_core::{ExceptionKind, LogicalTime, LogicalTimeInterval, RtiError, TimeKind};
pub use microrti_engine::auth::{self, Authorizer};
pub use microrti_engine::convert::{self, HandleSet};
pub use microrti_engine::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, Handle, InteractionClassHandle,
    MessageRetractionHandle, ObjectClassHandle, ObjectInstanceHandle, ParameterHandle, RegionHandle,
    TransportationTypeHandle,
};
pub use microrti_engine::meta::{self, ServiceGroup, ServiceMeta, ServiceRequest};
pub use microrti_engine::{AuthorizationConfig, ConnId, FomUrlContents, FomUrlError, Rti, RtiConfig};
pub use microrti_proto as proto;
pub use microrti_proto::call_request::CallRequest as Req;
pub use microrti_proto::call_response::CallResponse as Resp;
pub use microrti_proto::callback_request::CallbackRequest as Callback;

// ---------------------------------------------------------------------------------------------------
// the RTI and its connections

/// An engine under test.
pub struct TestRti {
    rti: Rc<RefCell<Rti>>,
}

impl Default for TestRti {
    fn default() -> Self {
        Self::new()
    }
}

impl TestRti {
    /// An RTI with the default configuration (no authorization).
    pub fn new() -> Self {
        Self::with_config(RtiConfig::default())
    }

    /// An RTI with the given configuration.
    pub fn with_config(config: RtiConfig) -> Self {
        Self { rti: Rc::new(RefCell::new(Rti::new(config))) }
    }

    /// An RTI that requires the global plain text password of the predefined `HLAauthorizer`.
    pub fn with_password(password: &str) -> Self {
        Self::with_config(RtiConfig::with_password(password))
    }

    /// An RTI that performs authorization with the given authorization service.
    pub fn with_authorizer(authorizer: Box<dyn Authorizer>) -> Self {
        Self { rti: Rc::new(RefCell::new(Rti::with_authorizer(RtiConfig::default(), authorizer))) }
    }

    /// A new session on which the Connect service has not been called yet.
    pub fn open(&self) -> TestConn {
        let id = self.rti.borrow_mut().open_connection();
        TestConn { rti: Rc::clone(&self.rti), id }
    }

    /// [`TestRti::open`] for a session whose federate executes on `host`.
    pub fn open_from(&self, host: &str) -> TestConn {
        let id = self.rti.borrow_mut().open_connection_from(host);
        TestConn { rti: Rc::clone(&self.rti), id }
    }

    /// A new session after a successful Connect without credentials.
    #[track_caller]
    pub fn connect(&self) -> TestConn {
        let conn = self.open();
        conn.call_ok(proto::ConnectRequest {});
        conn
    }

    /// A new session after a successful Connect with the given credentials.
    #[track_caller]
    pub fn connect_with(&self, credentials: proto::Credentials) -> TestConn {
        let conn = self.open();
        conn.call_ok(proto::ConnectWithCredentialsRequest { credentials: Some(credentials) });
        conn
    }

    /// `Rti::take_ready`: the connections with callbacks waiting, ascending.
    pub fn ready(&self) -> Vec<ConnId> {
        self.rti.borrow_mut().take_ready()
    }

    /// `Rti::tick` with the current time.
    pub fn tick(&self) {
        self.rti.borrow_mut().tick(Instant::now());
    }

    /// Direct access to the engine for what the harness does not wrap.
    pub fn with_rti<T>(&self, f: impl FnOnce(&mut Rti) -> T) -> T {
        f(&mut self.rti.borrow_mut())
    }
}

/// The response message of the service `R`, or the exception. Panics on the alternative of another
/// service.
#[track_caller]
fn typed<R: ServiceRequest>(response: Resp) -> Result<R::Response, RtiError> {
    match response {
        Resp::ExceptionData(exception) => Err(exception.into()),
        response => match R::response_from(response) {
            Ok(response) => Ok(response),
            Err(other) => panic!("{}: response of another service: {other:?}", R::meta().request),
        },
    }
}

/// One connection of a [`TestRti`].
#[derive(Clone)]
pub struct TestConn {
    rti: Rc<RefCell<Rti>>,
    id: ConnId,
}

impl TestConn {
    /// The connection identifier.
    pub fn id(&self) -> ConnId {
        self.id
    }

    /// Calls a service with a complete `CallRequest` message (possibly without alternative).
    pub fn call_message(&self, message: proto::CallRequest) -> proto::CallResponse {
        self.rti.borrow_mut().call(self.id, message)
    }

    /// Calls a service given as a `CallRequest` alternative; panics when the response has no alternative.
    #[track_caller]
    pub fn call_raw(&self, request: Req) -> Resp {
        let response = self.call_message(proto::CallRequest { call_request: Some(request) });
        response.call_response.expect("the engine always sets a response alternative")
    }

    /// Calls a service: the response message of the service, or the exception. Panics when the response
    /// is the alternative of another service.
    #[track_caller]
    pub fn call<R: ServiceRequest>(&self, request: R) -> Result<R::Response, RtiError> {
        typed::<R>(self.call_raw(request.into_call_request()))
    }

    /// `Rti::fom_urls_to_read`: the URLs the host is to read before it executes `request`.
    pub fn urls_to_read<R: ServiceRequest>(&self, request: R) -> Vec<String> {
        let message = proto::CallRequest { call_request: Some(request.into_call_request()) };
        self.rti.borrow().fom_urls_to_read(self.id, &message)
    }

    /// Calls a service with what the host read for the FOM modules and MIMs it names by URL
    /// (`Rti::call_with_fom_urls`), as [`TestConn::call`] does without.
    #[track_caller]
    pub fn call_with_urls<R: ServiceRequest>(
        &self,
        request: R,
        contents: FomUrlContents,
    ) -> Result<R::Response, RtiError> {
        let message = proto::CallRequest { call_request: Some(request.into_call_request()) };
        let response = self.rti.borrow_mut().call_with_fom_urls(self.id, message, contents);
        typed::<R>(response.call_response.expect("the engine always sets a response alternative"))
    }

    /// Calls a service that must succeed and returns its response message.
    #[track_caller]
    pub fn call_ok<R: ServiceRequest>(&self, request: R) -> R::Response {
        match self.call(request) {
            Ok(response) => response,
            Err(e) => panic!("{} ({}) failed: {e}", R::meta().name, R::meta().clause),
        }
    }

    /// Calls a service that must raise an exception and returns it.
    #[track_caller]
    pub fn call_err<R: ServiceRequest>(&self, request: R) -> RtiError
    where
        R::Response: Debug,
    {
        match self.call(request) {
            Err(e) => e,
            Ok(response) => {
                panic!(
                    "{} ({}) succeeded, expected an exception: {response:?}",
                    R::meta().name,
                    R::meta().clause
                )
            }
        }
    }

    /// Calls a service that must raise exactly this exception; returns it for checks on the message.
    /// The exception must be one the service has in the API (its row of the service table).
    #[track_caller]
    pub fn expect_exception<R: ServiceRequest>(&self, request: R, kind: ExceptionKind) -> RtiError
    where
        R::Response: Debug,
    {
        let e = self.call_err(request);
        assert_eq!(
            e.kind,
            kind,
            "{} ({}): wrong exception, details: {}",
            R::meta().name,
            R::meta().clause,
            e.message
        );
        assert!(
            R::meta().raises(kind),
            "{} ({}) does not have the exception {kind}",
            R::meta().name,
            R::meta().clause
        );
        e
    }

    /// Asserts that exactly one callback is queued for this connection, of the alternative `T`, and
    /// returns its message: `let discovery: proto::DiscoverObjectInstance = b.expect();`.
    #[track_caller]
    pub fn expect<T: CallbackAlternative>(&self) -> T {
        match T::from_callback(self.expect_callback()) {
            Ok(message) => message,
            Err(other) => panic!("expected the callback {}, got {other:#?}", T::NAME),
        }
    }

    /// Drains the callbacks of this connection; every one must be of the alternative `T`.
    #[track_caller]
    pub fn take<T: CallbackAlternative>(&self) -> Vec<T> {
        self.callbacks()
            .into_iter()
            .map(|callback| match T::from_callback(callback) {
                Ok(message) => message,
                Err(other) => panic!("expected only {} callbacks, got {other:#?}", T::NAME),
            })
            .collect()
    }

    /// Drains the callbacks queued for this connection, in delivery order, without the advisories the
    /// test did not ask to see ([`show_advisories`], [`show_object_advisories`]).
    #[track_caller]
    pub fn callbacks(&self) -> Vec<Callback> {
        let messages = self.rti.borrow_mut().take_callbacks(self.id);
        messages
            .into_iter()
            .map(|m| m.callback_request.expect("a callback without alternative was queued"))
            .filter(|callback| !is_hidden_advisory(callback))
            .collect()
    }

    /// Asserts that no callback is queued for this connection.
    #[track_caller]
    pub fn expect_no_callbacks(&self) {
        let callbacks = self.callbacks();
        assert!(callbacks.is_empty(), "unexpected callbacks: {callbacks:#?}");
    }

    /// Asserts that exactly one callback is queued for this connection and returns it.
    #[track_caller]
    pub fn expect_callback(&self) -> Callback {
        let mut callbacks = self.callbacks();
        assert_eq!(callbacks.len(), 1, "expected exactly one callback: {callbacks:#?}");
        callbacks.remove(0)
    }

    /// The session died without Disconnect (`Rti::connection_lost`).
    pub fn lose(&self, reason: &str) {
        self.rti.borrow_mut().connection_lost(self.id, reason);
    }

    /// Releases the connection (`Rti::close_connection`).
    pub fn close(&self) {
        self.rti.borrow_mut().close_connection(self.id);
    }
}

/// The exception inside a response, if it is one.
pub fn exception_of(response: &Resp) -> Option<RtiError> {
    match response {
        Resp::ExceptionData(exception) => Some(RtiError::from_exception_data(exception)),
        _ => None,
    }
}

/// Asserts that an untyped response is this exception and returns it.
#[track_caller]
pub fn assert_exception(response: &Resp, kind: ExceptionKind) -> RtiError {
    let Some(e) = exception_of(response) else { panic!("expected {kind}, got {response:?}") };
    assert_eq!(e.kind, kind, "wrong exception, details: {}", e.message);
    e
}

// ---------------------------------------------------------------------------------------------------
// building arguments

/// A federate handle as a federate sends it.
pub fn federate(n: u32) -> proto::FederateHandle {
    FederateHandle(n).to_proto()
}

/// An object class handle as a federate sends it.
pub fn object_class(n: u32) -> proto::ObjectClassHandle {
    ObjectClassHandle(n).to_proto()
}

/// An attribute handle as a federate sends it.
pub fn attribute(n: u32) -> proto::AttributeHandle {
    AttributeHandle(n).to_proto()
}

/// An interaction class handle as a federate sends it.
pub fn interaction_class(n: u32) -> proto::InteractionClassHandle {
    InteractionClassHandle(n).to_proto()
}

/// A parameter handle as a federate sends it.
pub fn parameter(n: u32) -> proto::ParameterHandle {
    ParameterHandle(n).to_proto()
}

/// A dimension handle as a federate sends it.
pub fn dimension(n: u32) -> proto::DimensionHandle {
    DimensionHandle(n).to_proto()
}

/// A transportation type handle as a federate sends it.
pub fn transportation_type(n: u32) -> proto::TransportationTypeHandle {
    TransportationTypeHandle(n).to_proto()
}

/// An object instance handle as a federate sends it.
pub fn object_instance(n: u64) -> proto::ObjectInstanceHandle {
    ObjectInstanceHandle(n).to_proto()
}

/// A region handle as a federate sends it.
pub fn region(n: u64) -> proto::RegionHandle {
    RegionHandle(n).to_proto()
}

/// A message retraction handle as a federate sends it.
pub fn retraction(n: u64) -> proto::MessageRetractionHandle {
    MessageRetractionHandle(n).to_proto()
}

/// A set of attribute handles.
pub fn attributes(ids: impl IntoIterator<Item = u32>) -> proto::AttributeHandleSet {
    convert::encode_handle_set(ids.into_iter().map(AttributeHandle))
}

/// A set of federate handles.
pub fn federates(ids: impl IntoIterator<Item = u32>) -> proto::FederateHandleSet {
    convert::encode_handle_set(ids.into_iter().map(FederateHandle))
}

/// A set of interaction class handles.
pub fn interaction_classes(ids: impl IntoIterator<Item = u32>) -> proto::InteractionClassHandleSet {
    convert::encode_handle_set(ids.into_iter().map(InteractionClassHandle))
}

/// A set of dimension handles.
pub fn dimensions(ids: impl IntoIterator<Item = u32>) -> proto::DimensionHandleSet {
    convert::encode_handle_set(ids.into_iter().map(DimensionHandle))
}

/// A set of region handles.
pub fn regions(ids: impl IntoIterator<Item = u64>) -> proto::RegionHandleSet {
    convert::encode_handle_set(ids.into_iter().map(RegionHandle))
}

/// An attribute handle-value map, for example `attribute_values([(1, "a"), (2, "b")])`.
pub fn attribute_values<V: AsRef<[u8]>>(
    values: impl IntoIterator<Item = (u32, V)>,
) -> proto::AttributeHandleValueMap {
    convert::encode_attribute_values(values.into_iter().map(|(id, v)| (AttributeHandle(id), bytes(v))))
}

/// A parameter handle-value map, for example `parameter_values([(1, "a"), (2, "b")])`.
pub fn parameter_values<V: AsRef<[u8]>>(
    values: impl IntoIterator<Item = (u32, V)>,
) -> proto::ParameterHandleValueMap {
    convert::encode_parameter_values(values.into_iter().map(|(id, v)| (ParameterHandle(id), bytes(v))))
}

/// A list of attribute set / region set pairs, for example `attribute_region_pairs([(vec![1, 2], vec![7])])`.
pub fn attribute_region_pairs(
    pairs: impl IntoIterator<Item = (Vec<u32>, Vec<u64>)>,
) -> proto::AttributeSetRegionSetPairList {
    convert::encode_attribute_region_pairs(pairs.into_iter().map(|(attributes, regions)| {
        (
            attributes.into_iter().map(AttributeHandle).collect(),
            regions.into_iter().map(RegionHandle).collect(),
        )
    }))
}

/// Bytes of a value or a user-supplied tag.
pub fn bytes(value: impl AsRef<[u8]>) -> Bytes {
    Bytes::copy_from_slice(value.as_ref())
}

/// An `HLAfloat64Time` logical time.
pub fn time_f64(value: f64) -> proto::LogicalTime {
    convert::encode_time(LogicalTime::Float64(value))
}

/// An `HLAinteger64Time` logical time.
pub fn time_i64(value: i64) -> proto::LogicalTime {
    convert::encode_time(LogicalTime::Integer64(value))
}

/// An `HLAfloat64Time` interval (lookahead).
pub fn interval_f64(value: f64) -> proto::LogicalTimeInterval {
    convert::encode_interval(LogicalTimeInterval::Float64(value))
}

/// An `HLAinteger64Time` interval (lookahead).
pub fn interval_i64(value: i64) -> proto::LogicalTimeInterval {
    convert::encode_interval(LogicalTimeInterval::Integer64(value))
}

/// Range bounds; not validated, so that tests can send invalid ones.
pub fn range(lower: u32, upper: u32) -> proto::RangeBounds {
    proto::RangeBounds { lower, upper }
}

/// Credentials of any type with raw data.
pub fn credentials(type_name: &str, data: impl AsRef<[u8]>) -> proto::Credentials {
    proto::Credentials { r#type: type_name.to_owned(), data: bytes(data) }
}

/// `HLAplainTextPassword` credentials.
pub fn password(text: &str) -> proto::Credentials {
    auth::plain_text_password(text)
}

// ---------------------------------------------------------------------------------------------------
// reading results

/// Decodes a handle the RTI returned; panics when it is missing or malformed.
#[track_caller]
pub fn handle_of<H: Handle>(value: Option<&H::Proto>) -> H {
    H::from_proto(value).unwrap_or_else(|| panic!("missing or malformed {} handle", H::KIND))
}

/// Decodes a set of handles the RTI returned; panics on a malformed or duplicated element.
#[track_caller]
pub fn set_of<S: HandleSet>(set: &S) -> BTreeSet<S::Handle> {
    let handles: Vec<S::Handle> = set.handles().iter().map(|h| handle_of(Some(h))).collect();
    let unique: BTreeSet<S::Handle> = handles.iter().copied().collect();
    assert_eq!(unique.len(), handles.len(), "the RTI sent a set with duplicates: {handles:?}");
    unique
}

/// Decodes an attribute handle-value map the RTI sent; panics on a malformed or duplicated key.
#[track_caller]
pub fn attribute_values_of(map: &proto::AttributeHandleValueMap) -> BTreeMap<AttributeHandle, Bytes> {
    let values = convert::decode_attribute_values(Some(map), ExceptionKind::RTIinternalError)
        .expect("well formed map");
    assert_eq!(values.len(), map.attribute_handle_value.len(), "the RTI sent a map with duplicate keys");
    values
}

/// Decodes a parameter handle-value map the RTI sent; panics on a malformed or duplicated key.
#[track_caller]
pub fn parameter_values_of(map: &proto::ParameterHandleValueMap) -> BTreeMap<ParameterHandle, Bytes> {
    let values = convert::decode_parameter_values(Some(map), ExceptionKind::RTIinternalError)
        .expect("well formed map");
    assert_eq!(values.len(), map.parameter_handle_value.len(), "the RTI sent a map with duplicate keys");
    values
}

/// Decodes a logical time the RTI sent; panics when it is missing or malformed.
#[track_caller]
pub fn time_of(kind: TimeKind, time: Option<&proto::LogicalTime>) -> LogicalTime {
    convert::decode_time(kind, time).expect("a logical time")
}

/// The federate handle in a callback or response field.
#[track_caller]
pub fn federate_of(value: &Option<proto::FederateHandle>) -> FederateHandle {
    handle_of(value.as_ref())
}

/// The object class handle in a callback or response field.
#[track_caller]
pub fn class_of(value: &Option<proto::ObjectClassHandle>) -> ObjectClassHandle {
    handle_of(value.as_ref())
}

/// The object instance handle in a callback or response field.
#[track_caller]
pub fn instance_of(value: &Option<proto::ObjectInstanceHandle>) -> ObjectInstanceHandle {
    handle_of(value.as_ref())
}

/// The interaction class handle in a callback or response field.
#[track_caller]
pub fn interaction_of(value: &Option<proto::InteractionClassHandle>) -> InteractionClassHandle {
    handle_of(value.as_ref())
}

/// The transportation type handle in a callback or response field.
#[track_caller]
pub fn transportation_of(value: &Option<proto::TransportationTypeHandle>) -> TransportationTypeHandle {
    handle_of(value.as_ref())
}

/// The attribute values of a reflect callback as text, by attribute handle.
#[track_caller]
pub fn values_of(map: &Option<proto::AttributeHandleValueMap>) -> BTreeMap<AttributeHandle, String> {
    let values = attribute_values_of(map.as_ref().expect("attribute values"));
    values.into_iter().map(|(handle, value)| (handle, String::from_utf8_lossy(&value).into_owned())).collect()
}

/// The parameter values of a receive callback as text, by parameter handle.
#[track_caller]
pub fn parameters_of(map: &Option<proto::ParameterHandleValueMap>) -> BTreeMap<ParameterHandle, String> {
    let values = parameter_values_of(map.as_ref().expect("parameter values"));
    values.into_iter().map(|(handle, value)| (handle, String::from_utf8_lossy(&value).into_owned())).collect()
}

/// A callback alternative as a type, for [`TestConn::expect`] and [`TestConn::take`].
pub trait CallbackAlternative: Sized {
    /// Name of the alternative.
    const NAME: &'static str;

    /// The message of the callback when it is this alternative; else the callback is given back.
    fn from_callback(callback: Callback) -> Result<Self, Box<Callback>>;
}

macro_rules! callback_alternatives {
    ($($name:ident)+) => {$(
        impl CallbackAlternative for proto::$name {
            const NAME: &'static str = stringify!($name);

            fn from_callback(callback: Callback) -> Result<Self, Box<Callback>> {
                match callback {
                    Callback::$name(message) => Ok(message),
                    other => Err(Box::new(other)),
                }
            }
        }
    )+};
}

callback_alternatives! {
    ConnectionLost ReportFederationExecutions ReportFederationExecutionMembers
    ReportFederationExecutionDoesNotExist FederateResigned SynchronizationPointRegistrationSucceeded
    SynchronizationPointRegistrationFailed AnnounceSynchronizationPoint FederationSynchronized
    InitiateFederateSave InitiateFederateSaveWithTime FederationSaved FederationNotSaved
    FederationSaveStatusResponse RequestFederationRestoreSucceeded RequestFederationRestoreFailed
    FederationRestoreBegun InitiateFederateRestore FederationRestored FederationNotRestored
    FederationRestoreStatusResponse StartRegistrationForObjectClass StopRegistrationForObjectClass
    TurnInteractionsOn TurnInteractionsOff ObjectInstanceNameReservationSucceeded
    ObjectInstanceNameReservationFailed MultipleObjectInstanceNameReservationSucceeded
    MultipleObjectInstanceNameReservationFailed DiscoverObjectInstance ReflectAttributeValues
    ReflectAttributeValuesWithTime ReceiveInteraction ReceiveInteractionWithTime ReceiveDirectedInteraction
    ReceiveDirectedInteractionWithTime RemoveObjectInstance RemoveObjectInstanceWithTime AttributesInScope
    AttributesOutOfScope ProvideAttributeValueUpdate TurnUpdatesOnForObjectInstance
    TurnUpdatesOnForObjectInstanceWithRate TurnUpdatesOffForObjectInstance
    ConfirmAttributeTransportationTypeChange ReportAttributeTransportationType
    ConfirmInteractionTransportationTypeChange ReportInteractionTransportationType
    RequestAttributeOwnershipAssumption RequestDivestitureConfirmation
    AttributeOwnershipAcquisitionNotification AttributeOwnershipUnavailable RequestAttributeOwnershipRelease
    ConfirmAttributeOwnershipAcquisitionCancellation InformAttributeOwnership AttributeIsNotOwned
    AttributeIsOwnedByRti TimeRegulationEnabled TimeConstrainedEnabled FlushQueueGrant TimeAdvanceGrant
    RequestRetraction
}

// ---------------------------------------------------------------------------------------------------
// federation executions and joined federates

/// The Restaurant sample FOM module.
pub const RESTAURANT_FOM: &[u8] = include_bytes!("../../../../fom/RestaurantFOMmodule-2025.xml");

/// The extension module of the Restaurant sample FOM; it needs [`RESTAURANT_FOM`].
pub const RESTAURANT_EXTENSION_FOM: &[u8] =
    include_bytes!("../../../../fom/RestaurantExtensionFOMmodule-2025.xml");

/// The standard MIM document.
pub const STANDARD_MIM: &[u8] = include_bytes!("../../../../fom/HLAstandardMIM-2025.xml");

/// A FOM module argument given as file name and content.
pub fn file_module(name: &str, content: impl AsRef<[u8]>) -> proto::FomModule {
    let file = proto::FileFomModule { name: name.to_owned(), content: bytes(content) };
    proto::FomModule { fom_module: Some(proto::fom_module::FomModule::File(file)) }
}

/// A FOM module argument given as URL.
pub fn url_module(url: &str) -> proto::FomModule {
    proto::FomModule { fom_module: Some(proto::fom_module::FomModule::Url(url.to_owned())) }
}

/// A FOM module argument given as a Zip archive that holds the module file `name`.
pub fn zip_module(name: &str, content: impl AsRef<[u8]>) -> proto::FomModule {
    use std::io::Write;
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    archive.start_file(name, zip::write::SimpleFileOptions::default()).expect("start the Zip entry");
    archive.write_all(content.as_ref()).expect("write the Zip entry");
    let archive = archive.finish().expect("finish the Zip archive").into_inner();
    proto::FomModule {
        fom_module: Some(proto::fom_module::FomModule::CompressedModule(Bytes::from(archive))),
    }
}

/// The checksum that ends a federation save (snapshot format 8: the CRC-32 of every byte before it,
/// little-endian) computed again over `body`, a save without its last four bytes, as a deliberate edit
/// of a save would do: what follows the checksum check then decides whether the save is restored.
pub fn resealed_save(body: &[u8]) -> Vec<u8> {
    let mut bytes = body.to_vec();
    bytes.extend_from_slice(&crc32fast::hash(body).to_le_bytes());
    bytes
}

/// A set of FOM module arguments.
pub fn module_set(modules: impl IntoIterator<Item = proto::FomModule>) -> proto::FomModuleSet {
    proto::FomModuleSet { fom_module: modules.into_iter().collect() }
}

/// The Restaurant FOM module as file name and content.
pub fn restaurant_module() -> proto::FomModule {
    file_module("RestaurantFOMmodule.xml", RESTAURANT_FOM)
}

/// The Restaurant extension FOM module as file name and content.
pub fn restaurant_extension_module() -> proto::FomModule {
    file_module("RestaurantExtensionFOMmodule.xml", RESTAURANT_EXTENSION_FOM)
}

impl TestRti {
    /// Creates a federation execution from FOM modules, with the standard MIM and `HLAfloat64Time`, on
    /// a new connection, which is returned connected and not joined.
    #[track_caller]
    pub fn create_federation(
        &self,
        federation: &str,
        modules: impl IntoIterator<Item = proto::FomModule>,
    ) -> TestConn {
        let creator = self.connect();
        creator.call_ok(proto::CreateFederationExecutionWithModulesRequest {
            federation_name: federation.to_owned(),
            fom_modules: Some(module_set(modules)),
        });
        creator
    }

    /// Joins a new connection to a federation execution as the federate `name` of type `test`.
    #[track_caller]
    pub fn join(&self, federation: &str, name: &str) -> TestFederate {
        self.join_connected(self.connect(), federation, name)
    }

    /// Joins a connection that is connected (in whatever way the test chose) to a federation execution
    /// as the federate `name` of type `test`.
    #[track_caller]
    pub fn join_connected(&self, conn: TestConn, federation: &str, name: &str) -> TestFederate {
        let response = conn.call_ok(proto::JoinFederationExecutionWithNameRequest {
            federate_name: name.to_owned(),
            federate_type: "test".to_owned(),
            federation_name: federation.to_owned(),
        });
        let result = response.result.expect("a join result");
        let handle = federate_of(&result.federate_handle);
        TestFederate { conn, handle, name: name.to_owned(), federation: federation.to_owned() }
    }

    /// Joins a new connection to a federation execution as the federate `name` of the given federate
    /// type (the type decides who can restore whose saved state, 4.1.2).
    #[track_caller]
    pub fn join_as(&self, federation: &str, name: &str, federate_type: &str) -> TestFederate {
        let conn = self.connect();
        let response = conn.call_ok(proto::JoinFederationExecutionWithNameRequest {
            federate_name: name.to_owned(),
            federate_type: federate_type.to_owned(),
            federation_name: federation.to_owned(),
        });
        let handle = federate_of(&response.result.expect("a join result").federate_handle);
        TestFederate { conn, handle, name: name.to_owned(), federation: federation.to_owned() }
    }

    /// Creates a federation execution with the Restaurant FOM and joins `N` federates named `A`, `B`,
    /// `C`... to it: `let [a, b, c] = rti.restaurant("F");`.
    #[track_caller]
    pub fn restaurant<const N: usize>(&self, federation: &str) -> [TestFederate; N] {
        self.create_federation(federation, [restaurant_module()]);
        std::array::from_fn(|index| {
            let letter = char::from(b'A' + u8::try_from(index).expect("at most 26 federates"));
            self.join(federation, &letter.to_string())
        })
    }
}

/// A joined federate: a [`TestConn`] (all its methods are available) with the handle and the name of
/// the federate, and shortcuts that take names of the FDD instead of handles.
#[derive(Clone)]
pub struct TestFederate {
    conn: TestConn,
    /// Handle of the federate.
    pub handle: FederateHandle,
    /// Name of the federate.
    pub name: String,
    /// Name of the federation execution.
    pub federation: String,
}

impl std::ops::Deref for TestFederate {
    type Target = TestConn;

    fn deref(&self) -> &TestConn {
        &self.conn
    }
}

impl TestFederate {
    /// Get Object Class Handle (10.4).
    #[track_caller]
    pub fn object_class(&self, name: &str) -> ObjectClassHandle {
        let response =
            self.call_ok(proto::GetObjectClassHandleRequest { object_class_name: name.to_owned() });
        class_of(&response.result)
    }

    /// Get Attribute Handle (10.9).
    #[track_caller]
    pub fn attribute(&self, class: ObjectClassHandle, name: &str) -> AttributeHandle {
        let request = proto::GetAttributeHandleRequest {
            object_class: Some(class.to_proto()),
            attribute_name: name.to_owned(),
        };
        handle_of(self.call_ok(request).result.as_ref())
    }

    /// The handles of several attributes of an object class, as a set argument.
    #[track_caller]
    pub fn attribute_set(&self, class: ObjectClassHandle, names: &[&str]) -> proto::AttributeHandleSet {
        convert::encode_handle_set(names.iter().map(|name| self.attribute(class, name)))
    }

    /// Get Interaction Class Handle (10.13).
    #[track_caller]
    pub fn interaction_class(&self, name: &str) -> InteractionClassHandle {
        let request = proto::GetInteractionClassHandleRequest { interaction_class_name: name.to_owned() };
        interaction_of(&self.call_ok(request).result)
    }

    /// Get Parameter Handle (10.15).
    #[track_caller]
    pub fn parameter(&self, class: InteractionClassHandle, name: &str) -> ParameterHandle {
        let request = proto::GetParameterHandleRequest {
            interaction_class: Some(class.to_proto()),
            parameter_name: name.to_owned(),
        };
        handle_of(self.call_ok(request).result.as_ref())
    }

    /// Publish Object Class Attributes (5.2) by names; returns the class handle.
    #[track_caller]
    pub fn publish(&self, class_name: &str, attributes: &[&str]) -> ObjectClassHandle {
        let class = self.object_class(class_name);
        self.call_ok(proto::PublishObjectClassAttributesRequest {
            object_class: Some(class.to_proto()),
            attributes: Some(self.attribute_set(class, attributes)),
        });
        class
    }

    /// Subscribe Object Class Attributes (5.8), actively, by names; returns the class handle.
    #[track_caller]
    pub fn subscribe(&self, class_name: &str, attributes: &[&str]) -> ObjectClassHandle {
        let class = self.object_class(class_name);
        self.call_ok(proto::SubscribeObjectClassAttributesRequest {
            object_class: Some(class.to_proto()),
            attributes: Some(self.attribute_set(class, attributes)),
        });
        class
    }

    /// Publish Interaction Class (5.4) by name; returns the class handle.
    #[track_caller]
    pub fn publish_interaction(&self, class_name: &str) -> InteractionClassHandle {
        let class = self.interaction_class(class_name);
        self.call_ok(proto::PublishInteractionClassRequest { interaction_class: Some(class.to_proto()) });
        class
    }

    /// Subscribe Interaction Class (5.10), actively, by name; returns the class handle.
    #[track_caller]
    pub fn subscribe_interaction(&self, class_name: &str) -> InteractionClassHandle {
        let class = self.interaction_class(class_name);
        self.call_ok(proto::SubscribeInteractionClassRequest { interaction_class: Some(class.to_proto()) });
        class
    }

    /// Register Object Instance (6.8) of a class given by name, with a name the RTI creates.
    #[track_caller]
    pub fn register(&self, class_name: &str) -> ObjectInstanceHandle {
        let class = self.object_class(class_name);
        let response =
            self.call_ok(proto::RegisterObjectInstanceRequest { object_class: Some(class.to_proto()) });
        instance_of(&response.result)
    }

    /// Reserves `instance_name` (6.2, expecting the success callback) and registers an object instance
    /// with it (6.8).
    #[track_caller]
    pub fn register_named(&self, class_name: &str, instance_name: &str) -> ObjectInstanceHandle {
        let class = self.object_class(class_name);
        self.call_ok(proto::ReserveObjectInstanceNameRequest {
            object_instance_name: instance_name.to_owned(),
        });
        let reserved: proto::ObjectInstanceNameReservationSucceeded = self.expect();
        assert_eq!(reserved.object_instance_name, instance_name);
        let response = self.call_ok(proto::RegisterObjectInstanceWithNameRequest {
            object_class: Some(class.to_proto()),
            object_instance_name: instance_name.to_owned(),
        });
        instance_of(&response.result)
    }

    /// Update Attribute Values (6.10) without timestamp.
    #[track_caller]
    pub fn update(&self, instance: ObjectInstanceHandle, values: &[(AttributeHandle, &str)], tag: &str) {
        self.call_ok(proto::UpdateAttributeValuesRequest {
            object_instance: Some(instance.to_proto()),
            attribute_values: Some(attribute_values(values.iter().map(|(handle, value)| (handle.0, *value)))),
            user_supplied_tag: bytes(tag),
        });
    }

    /// Send Interaction (6.12) without timestamp.
    #[track_caller]
    pub fn send(&self, class: InteractionClassHandle, values: &[(ParameterHandle, &str)], tag: &str) {
        self.call_ok(proto::SendInteractionRequest {
            interaction_class: Some(class.to_proto()),
            parameter_values: Some(parameter_values(values.iter().map(|(handle, value)| (handle.0, *value)))),
            user_supplied_tag: bytes(tag),
        });
    }

    /// Delete Object Instance (6.16) without timestamp.
    #[track_caller]
    pub fn delete(&self, instance: ObjectInstanceHandle, tag: &str) {
        self.call_ok(proto::DeleteObjectInstanceRequest {
            object_instance: Some(instance.to_proto()),
            user_supplied_tag: bytes(tag),
        });
    }

    /// Resign Federation Execution (4.12).
    #[track_caller]
    pub fn resign(&self, action: proto::ResignAction) {
        self.call_ok(proto::ResignFederationExecutionRequest { resign_action: action as i32 });
    }
}

// ---------------------------------------------------------------------------------------------------
// advisories: the relevance advisories of declaration management (5.14 to 5.17) and the advisories
// about object instances of object management (6.19, 6.20, 6.23, 6.24, auto provide)

/// The two families of advisory callbacks. The Restaurant FOM enables the Object Class, the
/// Interaction and the Attribute Relevance Advisory Switch and the Auto-Provide Switch, so almost
/// every pair of a publishing and a subscribing federate gets callbacks of both families. The harness
/// hides both unless the test asks for them, so that the tests about something else stay free of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvisoryFamily {
    /// About classes: Start / Stop Registration For Object Class † (5.14, 5.15) and Turn Interactions
    /// On / Off † (5.16, 5.17). Shown by [`show_advisories`].
    Class,
    /// About object instances: Attributes In Scope † / Out Of Scope † (6.19, 6.20), Turn Updates On /
    /// Off For Object Instance † (6.23, 6.24) and the Provide Attribute Value Update † (6.22) the RTI
    /// solicits by itself (auto provide, 6.1.9). Shown by [`show_object_advisories`].
    Instance,
}

impl AdvisoryFamily {
    /// The family of a callback, `None` for a callback that is no advisory.
    ///
    /// Provide Attribute Value Update † is also the answer to Request Attribute Value Update (6.21),
    /// which is no advisory. The callback does not say who solicited it; auto provide always has an
    /// empty user-supplied tag, so that is what counts here. A test that requests an update with an
    /// empty tag holds [`show_object_advisories`].
    pub fn of(callback: &Callback) -> Option<Self> {
        match callback {
            Callback::StartRegistrationForObjectClass(_)
            | Callback::StopRegistrationForObjectClass(_)
            | Callback::TurnInteractionsOn(_)
            | Callback::TurnInteractionsOff(_) => Some(Self::Class),
            Callback::AttributesInScope(_)
            | Callback::AttributesOutOfScope(_)
            | Callback::TurnUpdatesOnForObjectInstance(_)
            | Callback::TurnUpdatesOnForObjectInstanceWithRate(_)
            | Callback::TurnUpdatesOffForObjectInstance(_) => Some(Self::Instance),
            Callback::ProvideAttributeValueUpdate(m) if m.user_supplied_tag.is_empty() => {
                Some(Self::Instance)
            }
            _ => None,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Class => 0,
            Self::Instance => 1,
        }
    }
}

thread_local! {
    /// The families [`TestConn::callbacks`] shows in this test (each test runs on its own thread),
    /// indexed by `AdvisoryFamily::index`.
    static ADVISORIES_SHOWN: std::cell::Cell<[bool; 2]> = const { std::cell::Cell::new([false; 2]) };
}

/// Keeps a family of advisories visible while it lives: see [`show_advisories`] and
/// [`show_object_advisories`].
pub struct ShownAdvisories {
    previous: [bool; 2],
}

impl Drop for ShownAdvisories {
    fn drop(&mut self) {
        ADVISORIES_SHOWN.with(|shown| shown.set(self.previous));
    }
}

fn show(family: AdvisoryFamily) -> ShownAdvisories {
    let previous = ADVISORIES_SHOWN.with(std::cell::Cell::get);
    let mut shown = previous;
    shown[family.index()] = true;
    ADVISORIES_SHOWN.with(|cell| cell.set(shown));
    ShownAdvisories { previous }
}

/// Makes Start / Stop Registration For Object Class † (5.14, 5.15) and Turn Interactions On / Off †
/// (5.16, 5.17) visible to the test, until the returned guard is dropped:
/// `let _advisories = show_advisories();`.
///
/// Without it [`TestConn::callbacks`], and with it `expect`, `take` and `expect_no_callbacks`, drop
/// these four callbacks ([`AdvisoryFamily::Class`]).
#[must_use = "the advisories are shown while the guard lives"]
pub fn show_advisories() -> ShownAdvisories {
    show(AdvisoryFamily::Class)
}

/// Makes the advisories about object instances ([`AdvisoryFamily::Instance`]) visible to the test,
/// until the returned guard is dropped: `let _advisories = show_object_advisories();`. Both guards can
/// be held together.
///
/// A test that asserts that such a callback does not come must hold the guard as well: without it the
/// assertion would hold whatever the RTI sends.
#[must_use = "the advisories are shown while the guard lives"]
pub fn show_object_advisories() -> ShownAdvisories {
    show(AdvisoryFamily::Instance)
}

/// Whether [`TestConn::callbacks`] drops this callback: an advisory of a family the test does not show.
fn is_hidden_advisory(callback: &Callback) -> bool {
    AdvisoryFamily::of(callback)
        .is_some_and(|family| !ADVISORIES_SHOWN.with(std::cell::Cell::get)[family.index()])
}
