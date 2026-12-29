//! Federate side of HLA 4 (IEEE Std 1516.1-2025): the RTI ambassador and the federate ambassador in Rust.
//!
//! * [`RtiAmbassador`] offers every federate-initiated service of clauses 4 to 10 as a typed, blocking
//!   method. The methods are named after the `CallRequest` alternatives of the Federate Protocol
//!   (12.13.3): `UpdateAttributeValuesWithTimeRequest` is [`RtiAmbassador::update_attribute_values_with_time`].
//! * [`FederateAmbassador`] is the trait a federate implements to receive the RTI-initiated services, one
//!   method per `CallbackRequest` alternative, all with empty default bodies. Federates that prefer a
//!   `match` handle the [`Callback`] enum instead, through [`CallbackFn`].
//! * [`RtiLink`] is the seam to the RTI: anything that can exchange the service messages, such as a
//!   Federate Protocol session or an in-process RTI ([`local`]). [`Connectors`] opens links by RTI address.
//!
//! # Links
//!
//! | Cargo feature | Module | Link |
//! | --- | --- | --- |
//! | `fedpro` (default) | `fedpro` | a Federate Protocol session (12.13) to any HLA 4 RTI; [`RtiAmbassador::new`] uses it for the RTI addresses `tcp://host:port`, `tls://`, `ws://host:port/path`, `wss://` and bare `host[:port]` |
//! | `embedded` | `embedded` | an RTI inside the federate's process, shared by any number of ambassadors |
//! | `test-util` | `testing` | a scripted in-memory link for tests |
//!
//! Handles are opaque byte strings ([`ObjectClassHandle`] and friends, with the common trait [`Handle`]),
//! sets and maps are standard collections, logical times are [`LogicalTime`] / [`LogicalTimeInterval`]
//! values in the representation of the joined federation execution ([`RtiAmbassador::time_kind`]). Every
//! service returns [`RtiResult`]; the error names the standard exception ([`ExceptionKind`]). The
//! enumerations ([`ResignAction`], [`OrderType`] and the others) convert to and from the numbers the
//! Federate Protocol carries (`to_i32`, `TryFrom<i32>`), for bindings to other languages and for values
//! read from files.
//!
//! Both callback models are implemented here, as 12.13.3.2 requires of a Federate Protocol client:
//! with [`CallbackModel::Evoked`] callbacks wait for [`RtiAmbassador::evoke_callback`] or
//! [`RtiAmbassador::evoke_multiple_callbacks`], with [`CallbackModel::Immediate`] a thread of the
//! ambassador delivers them as they arrive. Callbacks of one federate never run concurrently, and they may
//! invoke any service except the six listed in 12.8.
//!
//! # Exceptions raised by the library itself
//!
//! Seen from the federate, the library is part of the RTI. No RTI can raise these exceptions of clause 4
//! through the Federate Protocol, so the library raises them:
//!
//! * `ConnectionFailed` (4.2): any alternative of Connect when the RTI cannot be reached: no connector for
//!   the address, a transport or a session that cannot be established, a link lost during the exchange.
//! * `CallNotAllowedFromWithinCallback` (12.8 and the API mappings): Connect, Disconnect, Join Federation
//!   Execution, Resign Federation Execution, Evoke Callback and Evoke Multiple Callbacks invoked by a
//!   callback of the same ambassador, any alternative. They are refused before their arguments are
//!   encoded, so a FOM module file is not read and nothing reaches the RTI. The RTI cannot tell: calls and
//!   callbacks travel independently on a session.
//! * `CouldNotCreateLogicalTimeFactory` (4.11): any alternative of Join when the RTI names a logical time
//!   implementation other than `HLAinteger64Time` and `HLAfloat64Time` ([`TimeKind`]); the federate is
//!   resigned again at once. The `microrti` RTI never does: its Create refuses other names. Another RTI
//!   may let the federate that creates a federation execution supply its own implementation (4.1.5):
//!   [`RtiAmbassador::join_raw`] joins it for a federate that decodes logical times itself.
//! * `UnsupportedCallbackModel` (4.2): never at Connect, which takes a [`CallbackModel`] with only the two
//!   standard values (the model is not part of the Connect messages, 12.13.3.2). `CallbackModel::try_from`
//!   raises it for any other value taken from outside, such as a configuration file.
//!
//! The library raises no exception of its own for a logical time or a lookahead the federation execution
//! cannot use (of the other standard representation, or any typed one in a federation execution of an
//! implementation of the federate's own): it sends it without bytes, which no implementation reads as a
//! time, and the RTI raises `InvalidLogicalTime` or `InvalidLookahead`, or an exception that has
//! precedence over them (1.6), such as `SaveInProgress`.
//!
//! A service needs a connection before its arguments are encoded: without one, `NotConnected` comes
//! before the `CouldNotOpenFOM` or `CouldNotOpenMIM` of a module file that cannot be read (1.6). Of a
//! MIM and a FOM module that both cannot be read, the MIM is reported (4.5.5).
//!
//! # Extensions of the library
//!
//! These are not services of the standard; the documentation of each says so.
//!
//! * [`RtiAmbassador::close`] ends the connection without Disconnect, whatever the state of the federate,
//!   also from inside a callback: the RTI resigns a federate still joined as a lost one (4.1.6).
//! * [`RtiAmbassador::with_call_timeout`] gives a handle whose services wait at most a given time for the
//!   RTI; [`is_call_timeout`] recognizes the error of a service given up.
//! * [`RtiAmbassador::evoke_callback_counted`] and [`RtiAmbassador::evoke_multiple_callbacks_counted`]
//!   tell how many callbacks they delivered ([`EvokeOutcome`]).
//! * The trait [`Handle`] gathers what the ten handle types have in common.
//! * [`RtiAmbassador::is_joined`] tells whether the federate is joined, [`RtiAmbassador::is_within_callback`]
//!   whether the calling thread is executing one of its callbacks.
//! * [`Callback::encode`] makes the callback request message of a [`Callback`], the inverse of
//!   [`Callback::decode`].
//! * [`RtiAmbassador::call_raw`] exchanges a `CallRequest` the caller has encoded and returns the
//!   `CallResponse` as it came; [`RtiAmbassador::connect_raw`] connects a [`RawFederateAmbassador`],
//!   which receives each `CallbackRequest` as the RTI sent it.
//! * [`RtiAmbassador::join_raw`] joins a federation execution whatever its logical time implementation,
//!   for a raw federate ambassador: with one of the federate's own (4.1.5), logical times stay bytes
//!   ([`RawJoinResult`]). [`RtiAmbassador::callback_time_implementation_name`] tells which
//!   implementation the logical times of a callback are in, also after a resignation.
//! * [`unregister_connector`] and [`Connectors::unregister`] remove the connector of an address scheme;
//!   [`LinkFactory::open_selected`] lets a connector that delegates to others tell that the RTI address
//!   chose the link.
//!
//! ## For bindings to other languages
//!
//! A binding that encodes and decodes the Federate Protocol messages (Annex D) itself still lets
//! [`RtiAmbassador`] keep the state of the connection: Connect, Disconnect, Join and Resign Federation
//! Execution, the callback models, Evoke Callback, Evoke Multiple Callbacks, Enable and Disable Callbacks
//! go through its typed methods, Connect through `connect_raw` so that callbacks reach the binding as the
//! messages the RTI sent, without being decoded and encoded again, Join through `join_raw` so that the
//! federation execution may use a logical time implementation the binding provides (the time factories
//! of a federate, found by name in the standard APIs). Every other service goes through
//! [`RtiAmbassador::call_raw`], with the same handling of the connection as a typed method (no
//! connection, call timeout, lost link). The binding decodes the logical times of a callback in the
//! implementation `callback_time_implementation_name` gives, asked from within that callback: the one of
//! the membership current when the library received the callback, also after a resignation, with the
//! limits its documentation states (a callback received during a Join is taken to belong to it). Besides
//! those, `is_within_callback` refuses the services of 12.8 before the binding does work of its own (such
//! as reading a FOM module file), `is_joined` answers its state queries, and a connector of the binding
//! that prepares something before delegating to the process-wide connectors keeps the `address_used` of
//! the configuration result right (`open_selected`). `Callback::encode` serves a binding that takes
//! decoded callbacks.
//!
//! # Generated code
//!
//! `src/services.rs`, `src/callback.rs`, `src/testing/replies.rs` and the two `tests/generated_*.rs` files
//! are written by `tools/gen_client.py` from the protobuf files in `proto/`. Everything with behaviour of
//! its own (connection handling, callback delivery, conversions) is written by hand.
//!
//! # Example
//!
//! The example runs against the scripted link of the `test-util` feature, which answers every call with
//! an empty success response; with a real link the same code talks to an RTI.
//!
//! ```
//! use std::time::Duration;
//!
//! use microrti_client::testing::MockLink;
//! use microrti_client::{
//!     AttributeHandleSet, AttributeHandleValueMap, Bytes, Callback, CallbackFn, CallbackModel, FomModule,
//!     ResignAction, RtiAmbassador, RtiResult,
//! };
//!
//! fn main() -> RtiResult<()> {
//!     let link = MockLink::new();
//!     let rti = RtiAmbassador::with_link(link.clone());
//!
//!     // The federate ambassador: here a closure matching on the callbacks it cares about.
//!     let federate = CallbackFn::new(|callback: Callback| {
//!         if let Callback::DiscoverObjectInstance { object_instance_name, .. } = callback {
//!             println!("discovered {object_instance_name}");
//!         }
//!         Ok(())
//!     });
//!     rti.connect(federate, CallbackModel::Evoked)?;
//!
//!     let fom = FomModule::content("Restaurant.xml", "<objectModel/>");
//!     rti.create_federation_execution("Lunch", &fom)?;
//!     let joined = rti.join_federation_execution("Chef", "Lunch")?;
//!     println!("joined as {} using {}", joined.federate_handle, rti.time_kind()?);
//!
//!     let food = rti.get_object_class_handle("HLAobjectRoot.Food")?;
//!     let name = rti.get_attribute_handle(&food, "Name")?;
//!     let attributes = AttributeHandleSet::from([name.clone()]);
//!     rti.publish_object_class_attributes(&food, &attributes)?;
//!     rti.subscribe_object_class_attributes(&food, &attributes)?;
//!
//!     let soup = rti.register_object_instance(&food)?;
//!     let values = AttributeHandleValueMap::from([(name, Bytes::from_static(b"soup"))]);
//!     rti.update_attribute_values(&soup, &values, b"lunch time")?;
//!
//!     // EVOKED model: callbacks are delivered here, on this thread.
//!     rti.evoke_multiple_callbacks(Duration::ZERO, Duration::from_millis(10))?;
//!
//!     rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest)?;
//!     rti.destroy_federation_execution("Lunch")?;
//!     rti.disconnect()?;
//!     assert!(link.is_closed());
//!     Ok(())
//! }
//! ```
#![warn(missing_docs)]

mod ambassador;
mod callback;
#[cfg(feature = "embedded")]
pub mod embedded;
mod encode;
mod federate;
#[cfg(feature = "fedpro")]
pub mod fedpro;
mod handles;
mod link;
pub mod local;
mod services;
#[cfg(feature = "test-util")]
pub mod testing;
mod types;
mod waiting;
mod wire;

pub use ambassador::{EvokeOutcome, RtiAmbassador, WeakRtiAmbassador, is_call_timeout};
pub use bytes::Bytes;
pub use callback::{Callback, FederateAmbassador};
pub use federate::{
    CallbackFn, CallbackResult, FederateInternalError, NullFederateAmbassador, RawFederateAmbassador,
};
pub use handles::{
    AttributeHandle, DimensionHandle, FederateHandle, Handle, InteractionClassHandle,
    MessageRetractionHandle, ObjectClassHandle, ObjectInstanceHandle, ParameterHandle, RegionHandle,
    TransportationTypeHandle,
};
pub use link::{
    ConfigurationUsage, Connectors, LinkCallback, LinkError, LinkFactory, LinkState, RtiLink,
    global_connectors, register_connector, register_default_connector, unregister_connector,
};
pub use microrti_core::{
    ExceptionKind, HLA_VERSION, LogicalTime, LogicalTimeInterval, RtiError, RtiResult, TimeKind,
};
/// The Federate Protocol message types (Annex D), as exchanged over an [`RtiLink`].
pub use microrti_proto as proto;
pub use services::request_name;
pub use types::{
    AdditionalSettingsResultCode, AttributeHandleSet, AttributeHandleValueMap, AttributeSetRegionSetPair,
    AttributeSetRegionSetPairList, CallbackModel, ConfigurationResult, ConveyedRegion, ConveyedRegionSet,
    Credentials, DimensionHandleSet, FederateHandleSaveStatusPair, FederateHandleSet, FederateRestoreStatus,
    FederationExecutionInformation, FederationExecutionMemberInformation, FomModule,
    InteractionClassHandleSet, JoinResult, MessageRetractionReturn, OrderType, ParameterHandleValueMap,
    RangeBounds, RawJoinResult, RegionHandleSet, ResignAction, RestoreFailureReason, RestoreStatus,
    RtiConfiguration, SaveFailureReason, SaveStatus, ServiceGroup, SupplementalReceiveInfo,
    SupplementalReflectInfo, SynchronizationPointFailureReason, TimeQueryReturn, decode_hla_unicode_string,
    encode_hla_unicode_string,
};
