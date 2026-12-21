//! Hand-written companions of the generated [`Callback`] enum and [`FederateAmbassador`] trait.

use microrti_proto as proto;

use crate::callback::{Callback, FederateAmbassador};
use crate::types::{SupplementalReceiveInfo, SupplementalReflectInfo};

/// The one exception a federate ambassador may raise: something went wrong inside the federate while it
/// handled a callback.
///
/// The RTI ambassador reports it to the RTI as a failed callback response carrying the standard exception
/// name `FederateInternalError` and this message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("FederateInternalError: {message}")]
pub struct FederateInternalError {
    /// Free-form details for humans.
    pub message: String,
}

impl FederateInternalError {
    /// Standard name of the exception.
    pub const NAME: &'static str = "FederateInternalError";

    /// Creates the error.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl From<String> for FederateInternalError {
    fn from(message: String) -> Self {
        Self { message }
    }
}

impl From<&str> for FederateInternalError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

/// Result of every [`FederateAmbassador`] method.
pub type CallbackResult = Result<(), FederateInternalError>;

/// A federate ambassador that ignores every callback (the `NullFederateAmbassador` of the standard APIs).
#[derive(Clone, Copy, Debug, Default)]
pub struct NullFederateAmbassador;

impl FederateAmbassador for NullFederateAmbassador {}

/// Adapts a closure taking the [`Callback`] enum into a [`FederateAmbassador`], for federates that prefer
/// one `match` over implementing trait methods.
///
/// ```
/// use microrti_client::{Callback, CallbackFn};
///
/// let mut discovered = Vec::new();
/// let _federate = CallbackFn::new(move |callback: Callback| {
///     if let Callback::DiscoverObjectInstance { object_instance_name, .. } = callback {
///         discovered.push(object_instance_name);
///     }
///     Ok(())
/// });
/// ```
pub struct CallbackFn<F>(F);

impl<F> CallbackFn<F>
where
    F: FnMut(Callback) -> CallbackResult,
{
    /// Wraps the closure.
    pub fn new(handler: F) -> Self {
        Self(handler)
    }
}

impl<F> FederateAmbassador for CallbackFn<F>
where
    F: FnMut(Callback) -> CallbackResult,
{
    fn handle_callback(&mut self, callback: Callback) -> CallbackResult {
        (self.0)(callback)
    }
}

impl<F> std::fmt::Debug for CallbackFn<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CallbackFn")
    }
}

/// A federate ambassador that receives each RTI-initiated service as the callback request message the
/// RTI sent (12.13.3.1, Annex D), not decoded into a [`Callback`]. An extension of this library, not an
/// interface of the standard: for a binding to another language that decodes the messages itself. Connect
/// it with [`RtiAmbassador::connect_raw`](crate::RtiAmbassador::connect_raw).
///
/// The message is the one the link received, as the protobuf files of this crate read it: a field they
/// do not know is not in it, and an alternative they do not know does not reach the federate ambassador
/// (the RTI is answered `FederateInternalError`).
///
/// The rest is as for a [`FederateAmbassador`]: the callback models, callbacks never invoked
/// concurrently, every service but the six of 12.8 allowed from inside, an error (or a panic) reported to
/// the RTI as `FederateInternalError`. Closures taking the message implement the trait.
///
/// ```
/// use microrti_client::proto::callback_request::CallbackRequest as Wire;
/// use microrti_client::{CallbackResult, RawFederateAmbassador, proto};
///
/// fn handle(request: proto::CallbackRequest) -> CallbackResult {
///     if let Some(Wire::ConnectionLost(lost)) = request.callback_request {
///         println!("lost: {}", lost.fault_description);
///     }
///     Ok(())
/// }
///
/// fn takes(_: impl RawFederateAmbassador) {}
/// takes(handle);
/// ```
pub trait RawFederateAmbassador {
    /// Handles one callback request, as it came from the RTI: a logical time stays the bytes the RTI
    /// sent, in the implementation that
    /// [`RtiAmbassador::callback_time_implementation_name`](crate::RtiAmbassador::callback_time_implementation_name)
    /// names from within the callback; sets and maps keep its order (see the trait for what the protobuf
    /// files of this crate leave out). The Connection Lost of a fault the library detected itself (4.4)
    /// comes as a `ConnectionLost` message the library made.
    fn handle_callback_request(&mut self, request: proto::CallbackRequest) -> CallbackResult;
}

impl<F> RawFederateAmbassador for F
where
    F: FnMut(proto::CallbackRequest) -> CallbackResult,
{
    fn handle_callback_request(&mut self, request: proto::CallbackRequest) -> CallbackResult {
        self(request)
    }
}

impl Callback {
    /// For the two Reflect Attribute Values callbacks (6.11): the producing federate and the conveyed
    /// regions as one value. `None` for every other callback.
    pub fn supplemental_reflect_info(&self) -> Option<SupplementalReflectInfo> {
        match self {
            Callback::ReflectAttributeValues { producing_federate, sent_regions, .. }
            | Callback::ReflectAttributeValuesWithTime { producing_federate, sent_regions, .. } => {
                Some(SupplementalReflectInfo {
                    producing_federate: producing_federate.clone(),
                    sent_regions: sent_regions.clone(),
                })
            }
            _ => None,
        }
    }

    /// For the Receive Interaction and Receive Directed Interaction callbacks (6.13, 6.15): the producing
    /// federate and the conveyed regions as one value (directed interactions never convey regions). `None`
    /// for every other callback.
    pub fn supplemental_receive_info(&self) -> Option<SupplementalReceiveInfo> {
        match self {
            Callback::ReceiveInteraction { producing_federate, sent_regions, .. }
            | Callback::ReceiveInteractionWithTime { producing_federate, sent_regions, .. } => {
                Some(SupplementalReceiveInfo {
                    producing_federate: producing_federate.clone(),
                    sent_regions: sent_regions.clone(),
                })
            }
            Callback::ReceiveDirectedInteraction { producing_federate, .. }
            | Callback::ReceiveDirectedInteractionWithTime { producing_federate, .. } => {
                Some(SupplementalReceiveInfo {
                    producing_federate: producing_federate.clone(),
                    sent_regions: None,
                })
            }
            _ => None,
        }
    }
}
