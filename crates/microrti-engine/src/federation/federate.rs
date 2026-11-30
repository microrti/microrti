//! One joined federate.

use serde::{Deserialize, Serialize};

use super::declaration::Declarations;
use super::objects::KnownObjects;
use super::switches::FederateSwitches;
use crate::conn::ConnId;
use crate::handles::FederateHandle;

/// A joined federate. Each service group adds its per-federate state as one more field with its own
/// struct, defined in the file of that group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Federate {
    handle: FederateHandle,
    name: String,
    federate_type: String,
    /// The connection the federate joined on. Callbacks for the federate go to its outbox.
    conn: ConnId,
    /// Designators of the FOM modules the federate supplied to Create and Join Federation Execution
    /// (4.1.4.2 b, MOM attribute `HLAFOMmoduleDesignatorList` of the federate).
    fom_modules: Vec<String>,
    /// Publications and subscriptions (clause 5).
    pub(crate) declarations: Declarations,
    /// The object instances the federate knows, with their known class (5.1.2 o).
    pub(crate) known: KnownObjects,
    /// The per-federate switches (10.34 to 10.51).
    pub(crate) switches: FederateSwitches,
}

impl Federate {
    /// A federate that has just joined: nothing published, subscribed or known.
    pub(crate) fn new(
        handle: FederateHandle,
        name: String,
        federate_type: String,
        conn: ConnId,
        switches: FederateSwitches,
        fom_modules: Vec<String>,
    ) -> Self {
        Self {
            handle,
            name,
            federate_type,
            conn,
            fom_modules,
            declarations: Declarations::default(),
            known: KnownObjects::default(),
            switches,
        }
    }

    /// Handle of the federate, unique for the lifetime of the federation execution.
    pub(crate) fn handle(&self) -> FederateHandle {
        self.handle
    }

    /// Name of the federate, unique among the joined federates.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Federate type as given to Join Federation Execution.
    pub(crate) fn federate_type(&self) -> &str {
        &self.federate_type
    }

    /// The connection the federate joined on.
    pub(crate) fn conn(&self) -> ConnId {
        self.conn
    }

    /// Binds the federate to another connection: a federation restore gives a saved federate to the
    /// connection of the joined federate that takes it over (4.30).
    pub(crate) fn rebind(&mut self, conn: ConnId) {
        self.conn = conn;
    }

    /// Designators of the FOM modules the federate supplied, in the order it supplied them.
    pub(crate) fn fom_modules(&self) -> &[String] {
        &self.fom_modules
    }
}
