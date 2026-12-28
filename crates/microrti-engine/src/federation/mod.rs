//! State of one federation execution.
//!
//! Every concern keeps its state in its own struct, in its own file of this directory, embedded in
//! [`Federation`], [`Federate`] or [`ObjectInstance`](objects::ObjectInstance):
//!
//! | File | State | Internal API (methods of [`Federation`] unless noted) |
//! | --- | --- | --- |
//! | `mod.rs` | [`Federation`]: name, time representation, FDD, federate table | federate table, hooks of the pre-checks, [`federate_lost`] |
//! | `federate.rs` | [`Federate`]: handle, name, type, connection, FOM modules | accessors |
//! | `declaration.rs` | `Declarations` of a federate: publications, subscriptions | publish / subscribe operations |
//! | `objects.rs` | `ObjectTable`, `ObjectInstance`, `KnownObjects` of a federate, name reservations | register, update, send, delete |
//! | `ownership.rs` | `Owner`, `AttributeOwnership` of an instance attribute | `owns`, release operations, clause 7 hooks |
//! | `switches.rs` | `FederationSwitches`, `FederateSwitches` | plain fields |
//! | `delivery.rs` | `Delivery`: callbacks staged by the running service | `deliver`, time management hooks |
//! | `routing.rs` | none | who receives an update, an interaction, a discovery, a removal; DDM predicates |
//! | `ddm.rs` | `Ddm`: the region store, update region associations, subscriptions with regions | the DDM services, `ddm_owner_changed`, `reevaluate_after_ddm_change` |
//! | `discovery.rs` | none | `evaluate_discovery` |
//! | `resign.rs` | none | `resign`, `resign_on_behalf`, `check_preconditions` |
//! | `args.rs` | none | decoding of handle arguments with the exception of the clause |
//! | `fom.rs` | none | FOM module designators to parsed modules |
//! | `time.rs` | `TimeState`: the time manager, order type preferences, scheduled deletions | clause 8 operations, `check_message_timestamp`, the time facts of a federation save |
//! | `scope.rs` | `ScopeState`: the instance attributes in scope per federate | `reevaluate_object_advisories` (the entry point of all object management advisories), `evaluate_scope` |
//! | `update_advisories.rs` | `UpdateAdvisoryState`: the instance attributes whose updates are on | `evaluate_update_advisories` |
//! | `provide.rs` | none | `solicit_updates`, request attribute value update, auto provide |
//! | `transportation.rs` | `TransportationState`: transportation types the federates chose | the operations of 6.25 to 6.33, `sync_attribute_transportation` |
//! | `update_rate.rs` | `UpdateRateState`: wall clock, last deliveries at a reduced rate | `reduce_update_rate`, `advance_wall_clock` |
//! | `local_delete.rs` | none | `local_delete_object_instance` |
//! | `advisories.rs` | none (the conditions are in `Declarations`) | `evaluate_registration_advisories`, `evaluate_interaction_advisories` (5.14 to 5.17) |
//! | `directed.rs` | none | who receives a directed interaction, Send Directed Interaction (6.14) |
//! | `coordination.rs` | `Coordination`: synchronization points, federation save and restore | lifecycle hooks, one method per service of 4.14 to 4.35, `settle`, the time and state ports |
//! | `hold.rs` | `Hold`: callbacks that wait while their federate saves or restores | `hold_back` |
//!
//! Everything stored here derives `Serialize` / `Deserialize` because federation save and restore
//! snapshot the whole [`Federation`] with postcard. Containers are ordered (`BTreeMap`, `BTreeSet`), so
//! that every iteration, and with it every sequence of callbacks, is deterministic.

mod args;
pub(crate) mod coordination;
pub(crate) mod ddm;
pub(crate) mod declaration;
pub(crate) mod delivery;
pub(crate) mod discovery;
pub(crate) mod federate;
pub(crate) mod fom;
pub(crate) mod hold;
pub(crate) mod objects;
pub(crate) mod ownership;
pub(crate) mod resign;
pub(crate) mod routing;
pub(crate) mod switches;
pub(crate) mod time;

// Object management beyond the kernel (clause 6): scope and the advisories, soliciting updates,
// transportation types, update rate reduction, local deletion.
mod local_delete;
mod provide;
pub(crate) mod scope;
pub(crate) mod transportation;
pub(crate) mod update_advisories;
pub(crate) mod update_rate;
// Declaration management beyond the publications and subscriptions themselves (clause 5, 6.14).
pub(crate) mod advisories;
pub(crate) mod directed;

#[cfg(test)]
mod visits;

use std::collections::BTreeMap;

use microrti_core::{ExceptionKind, RtiError, RtiResult, TimeKind};
use microrti_fom::Fdd;
use serde::{Deserialize, Serialize};

use self::delivery::Delivery;
pub(crate) use self::federate::Federate;
use self::hold::Hold;
use self::objects::ObjectTable;
use self::scope::ScopeState;
use self::switches::{FederateSwitches, FederationSwitches};
use self::time::TimeState;
use self::transportation::TransportationState;
use self::update_advisories::UpdateAdvisoryState;
use self::update_rate::UpdateRateState;
use crate::conn::ConnId;
use crate::coordination::{Coordination, Departure};
use crate::handles::{AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle};
use crate::rti::Rti;

/// Upper bound of the dimensions for which the FDD gives none. Every 4-byte handle below it is its own
/// normalized value (10.30 to 10.32).
pub(crate) const RTI_DIMENSION_UPPER_BOUND: u32 = u32::MAX;

/// Name of the class attribute that carries the privilege to delete an object instance (5.1.2, 6.16).
pub(crate) const PRIVILEGE_TO_DELETE: &str = "HLAprivilegeToDeleteObject";

/// Name of the MOM interaction class that reports service invocations (5.10, 10.47, 11.5).
pub(crate) const REPORT_SERVICE_INVOCATION: &str =
    "HLAmanager.HLAfederate.HLAreport.HLAreportServiceInvocation";

/// One federation execution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Federation {
    name: String,
    time_kind: TimeKind,
    /// The current FDD: the MIM and every FOM module of Create and Join Federation Execution.
    fdd: Fdd,
    /// The joined federates.
    federates: BTreeMap<FederateHandle, Federate>,
    /// The last federate handle that was assigned; handles are never reused (4.12).
    last_federate: u32,
    /// The connection that created the federation execution and the FOM module designators it supplied:
    /// they count as supplied by the federate that joins on that connection (4.1.4.2 b).
    creator: Option<ConnId>,
    creation_modules: Vec<String>,
    /// Object instances, their names and the name reservations (clause 6).
    pub(crate) objects: ObjectTable,
    /// Regions and what they are used for (clause 9).
    pub(crate) ddm: ddm::Ddm,
    /// The federation execution-wide switches (10.52 to 10.56).
    pub(crate) switches: FederationSwitches,
    /// Callbacks staged by the service that is running (the delivery seam).
    pub(crate) delivery: Delivery,
    /// Time management (clause 8): temporal state of the federates and the message queues.
    pub(crate) time: TimeState,
    /// The instance attributes in scope for each federate (6.1.2, 6.19, 6.20).
    pub(crate) scope: ScopeState,
    /// The instance attributes whose updates are on for their owner (6.23, 6.24).
    pub(crate) update_advisories: UpdateAdvisoryState,
    /// The transportation types the federates chose (6.25 to 6.33).
    pub(crate) transportation: TransportationState,
    /// Update rate reduction: the wall clock and the last deliveries (6.1.13).
    pub(crate) update_rates: UpdateRateState,
    /// Synchronization points, federation save and federation restore (4.14 to 4.35). The one field
    /// that is not part of a snapshot (see `coordination.rs`).
    pub(crate) coordination: Coordination,
    /// Callbacks that wait while their federate saves or restores (4.1.1).
    pub(crate) hold: Hold,
    /// MOM (clause 11): counters and reflected state behind the HLAfederate objects and reports.
    pub(crate) mom_federates: crate::mom::federate_object::FederateObjects,
    /// MOM report periods and service report serial numbers (11.2, 11.5).
    pub(crate) mom_adjust: crate::mom::adjust::AdjustState,
    /// MOM service interactions and HLAfederation updates between two steps of one service invocation
    /// (clause 11). Transient: never part of a snapshot.
    #[serde(skip)]
    pub(crate) mom_service: crate::mom::service::Transient,
}

impl Federation {
    /// A federation execution without federates. The federation-wide switches start with the values of
    /// the switches table of the FDD (10.1.2).
    pub(crate) fn new(name: impl Into<String>, time_kind: TimeKind, fdd: Fdd) -> Self {
        let switches = FederationSwitches::initial(fdd.switches());
        let ddm = ddm::Ddm::new(&fdd, switches.allow_relaxed_ddm);
        Self {
            name: name.into(),
            time_kind,
            fdd,
            federates: BTreeMap::new(),
            last_federate: 0,
            creator: None,
            creation_modules: Vec::new(),
            objects: ObjectTable::default(),
            ddm,
            switches,
            delivery: Delivery::default(),
            time: TimeState::new(time_kind, switches.non_regulated_grant),
            scope: ScopeState::default(),
            update_advisories: UpdateAdvisoryState::default(),
            transportation: TransportationState::default(),
            update_rates: UpdateRateState::default(),
            coordination: Coordination::new(),
            hold: Hold::default(),
            mom_federates: Default::default(),
            mom_adjust: Default::default(),
            mom_service: Default::default(),
        }
    }

    /// Name of the federation execution.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Logical time representation, fixed at creation (4.5).
    pub(crate) fn time_kind(&self) -> TimeKind {
        self.time_kind
    }

    /// The current FDD.
    pub(crate) fn fdd(&self) -> &Fdd {
        &self.fdd
    }

    /// Upper bound of a dimension (10.25): the one of the FDD, or [`RTI_DIMENSION_UPPER_BOUND`] for a
    /// dimension the FDD gives none (the dimensions of the MIM that hold normalized handles: their
    /// upper bound is up to the RTI). `None` for a dimension that is not in the FDD.
    pub(crate) fn dimension_upper_bound(&self, dimension: DimensionHandle) -> Option<u32> {
        self.fdd.dimension_name(dimension.into())?;
        let bound = self.fdd.dimension_upper_bound(dimension.into());
        Some(bound.map_or(RTI_DIMENSION_UPPER_BOUND, |bound| u32::try_from(bound).unwrap_or(u32::MAX)))
    }

    /// Normalize an assigned handle for a MIM dimension (10.1.3), also used to locate MOM points.
    pub(crate) fn normalized_handle(&self, dimension: &str, value: u64) -> u32 {
        let bound = self
            .fdd
            .dimension_by_name(dimension)
            .and_then(|dimension| self.dimension_upper_bound(dimension.into()))
            .filter(|bound| *bound > 0)
            .unwrap_or(RTI_DIMENSION_UPPER_BOUND);
        u32::try_from(value % u64::from(bound)).unwrap_or(0)
    }

    /// Replaces the FDD by one that was extended with the FOM modules of a Join Federation Execution
    /// (4.11). The FDD is append-only, so no handle in use changes.
    pub(crate) fn set_fdd(&mut self, fdd: Fdd) {
        let has_new_attributes = fdd.attributes().len() > self.fdd.attributes().len();
        self.fdd = fdd;
        self.ddm.regions.sync_dimensions(&self.fdd);
        if has_new_attributes {
            self.add_new_instance_attributes();
        }
    }

    /// Records who created the federation execution and with which FOM module designators.
    pub(crate) fn set_creator(&mut self, conn: ConnId, modules: Vec<String>) {
        self.creator = Some(conn);
        self.creation_modules = modules;
    }

    /// The connection that created the federation execution and the FOM module designators it
    /// supplied (administration inspection).
    pub(crate) fn creation(&self) -> (Option<ConnId>, &[String]) {
        (self.creator, &self.creation_modules)
    }

    /// Handle of `HLAprivilegeToDeleteObject`, an attribute of the object root in every FDD.
    pub(crate) fn privilege_to_delete(&self) -> Option<AttributeHandle> {
        self.fdd.attribute_by_name(self.fdd.object_root(), PRIVILEGE_TO_DELETE).map(Into::into)
    }

    /// Handle of the MOM interaction class `HLAreportServiceInvocation`.
    pub(crate) fn report_service_invocation_class(&self) -> Option<InteractionClassHandle> {
        self.fdd.interaction_class_by_name(REPORT_SERVICE_INVOCATION).map(Into::into)
    }

    // -----------------------------------------------------------------------------------------------
    // federate table

    /// The joined federates in the order of their handles, which is the order in which they joined.
    pub(crate) fn federates(&self) -> impl Iterator<Item = &Federate> {
        self.federates.values()
    }

    /// Number of joined federates.
    pub(crate) fn federate_count(&self) -> usize {
        self.federates.len()
    }

    /// A joined federate.
    pub(crate) fn federate(&self, handle: FederateHandle) -> Option<&Federate> {
        self.federates.get(&handle)
    }

    /// A joined federate, mutable.
    #[cfg_attr(not(test), allow(dead_code))] // for the service groups to come
    pub(crate) fn federate_mut(&mut self, handle: FederateHandle) -> Option<&mut Federate> {
        self.federates.get_mut(&handle)
    }

    /// A federate that must be joined because a service runs on its behalf: `RTIinternalError` when the
    /// federate table does not have it.
    pub(crate) fn expect_federate(&self, handle: FederateHandle) -> RtiResult<&Federate> {
        self.federates.get(&handle).ok_or_else(|| missing_federate(&self.name, handle))
    }

    /// Like [`Federation::expect_federate`], mutable.
    pub(crate) fn expect_federate_mut(&mut self, handle: FederateHandle) -> RtiResult<&mut Federate> {
        let name = &self.name;
        self.federates.get_mut(&handle).ok_or_else(|| missing_federate(name, handle))
    }

    /// The joined federate with this name (names are case sensitive).
    pub(crate) fn federate_by_name(&self, name: &str) -> Option<&Federate> {
        self.federates.values().find(|federate| federate.name() == name)
    }

    /// True for every handle this federation execution has assigned, also to a federate that has
    /// resigned since: such a handle is valid but not known (10.3).
    pub(crate) fn federate_handle_was_assigned(&self, handle: FederateHandle) -> bool {
        handle.0 >= 1 && handle.0 <= self.last_federate
    }

    /// `FederateNameAlreadyInUse` when a joined federate has this name (4.11).
    pub(crate) fn check_federate_name_free(&self, name: &str) -> RtiResult<()> {
        match self.federate_by_name(name) {
            Some(federate) => Err(RtiError::new(
                ExceptionKind::FederateNameAlreadyInUse,
                format!("the federate name '{name}' is in use by federate {}", federate.handle()),
            )),
            None => Ok(()),
        }
    }

    /// Adds a joined federate (4.11) and returns its handle, which is new for the lifetime of the
    /// federation execution. Without a name the federate gets a unique one. The per-federate switches
    /// start with the values of the switches table of the FDD. `modules` are the designators of the FOM
    /// modules the federate supplied when it joined.
    pub(crate) fn add_federate(
        &mut self,
        name: Option<String>,
        federate_type: String,
        conn: ConnId,
        modules: Vec<String>,
    ) -> RtiResult<FederateHandle> {
        if let Some(name) = &name {
            self.check_federate_name_free(name)?;
        }
        let Some(next) = self.last_federate.checked_add(1) else {
            return Err(RtiError::internal("the federate handles of the federation execution are used up"));
        };
        let handle = FederateHandle(next);
        let name = name.unwrap_or_else(|| self.unique_federate_name(handle));
        let mut supplied =
            if self.creator == Some(conn) { self.creation_modules.clone() } else { Vec::new() };
        supplied.extend(modules);
        let switches = FederateSwitches::initial(self.fdd.switches());
        self.time_federate_joined(handle)?;
        self.last_federate = next;
        self.federates.insert(handle, Federate::new(handle, name, federate_type, conn, switches, supplied));
        self.coordination_federate_joined(handle);
        Ok(handle)
    }

    /// A federate name nobody uses, derived from the handle.
    fn unique_federate_name(&self, handle: FederateHandle) -> String {
        let mut name = format!("HLAfederate-{handle}");
        while self.federate_by_name(&name).is_some() {
            name.push('+');
        }
        name
    }

    /// Takes a federate out of the federate table. Use [`resign::resign`] to resign a federate: it also
    /// settles what the federate owns, knows and has reserved.
    pub(crate) fn remove_federate(&mut self, handle: FederateHandle) -> Option<Federate> {
        self.federates.remove(&handle)
    }

    // -----------------------------------------------------------------------------------------------
    // hooks of the common pre-checks (clause 4.19 to 4.35, implemented by the coordination component)

    /// Hook of the common pre-checks: is a federation save in progress for this federate, so that the
    /// services that list the exception answer `SaveInProgress`? True from Initiate Federate Save † to
    /// Federation Saved † (4.1.2).
    pub(crate) fn save_in_progress(&self, federate: FederateHandle) -> bool {
        self.coordination.save_in_progress(federate)
    }

    /// Hook of the common pre-checks: is a federation restore in progress for this federate, so that
    /// the services that list the exception answer `RestoreInProgress`? True from the confirmation of
    /// the restore request to Federation Restored † (4.1.2).
    pub(crate) fn restore_in_progress(&self, federate: FederateHandle) -> bool {
        self.coordination.restore_in_progress(federate)
    }

    /// Hook of Join Federation Execution (4.11): does a federation save in progress refuse new
    /// federates? True while any federate is instructed to save.
    pub(crate) fn save_in_progress_for_join(&self) -> bool {
        self.coordination.save_in_progress_anywhere()
    }

    /// Hook of Join Federation Execution (4.11): does a federation restore in progress refuse new
    /// federates? True while a federation restore is under way.
    pub(crate) fn restore_in_progress_for_join(&self) -> bool {
        self.coordination.restore_in_progress_anywhere()
    }
}

fn missing_federate(federation: &str, handle: FederateHandle) -> RtiError {
    RtiError::internal(format!("federate {handle} is not in the federate table of '{federation}'"))
}

/// The connection of a joined federate is gone without Resign Federation Execution (4.1.6): the RTI
/// resigns the lost federate with its Automatic Resign Directive.
///
/// The connection table has already taken the membership away from the connection, and the Connection
/// Lost callback (4.4) tells the federate; no Federate Resigned callback is sent (4.13). The callbacks
/// for the remaining federates (Remove Object Instance) are committed here, because no service of the
/// federation execution is running.
///
/// MOM: `HLAreportFederateLost` with `reason` is sent from here, before the resignation.
pub(crate) fn federate_lost(rti: &mut Rti, federation: &str, federate: FederateHandle, reason: &str) {
    let Some(state) = rti.federation_mut(federation) else { return };
    state.report_federate_lost(federate, reason);
    let Some(directive) = state.federate(federate).map(|f| f.switches.automatic_resign_directive) else {
        return;
    };
    // Coordination: a save or a restore the federate takes part in fails because the federate is
    // lost, not because it resigned (4.23, 4.32).
    state.coordination_federate_left(federate, Departure::Lost);
    resign::resign(state, federate, directive);
    rti.commit_deliveries(federation);
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeSet;

    use super::discovery::DiscoveryScope;
    use super::ownership::Owner;
    use super::*;
    use crate::handles::{ObjectClassHandle, ObjectInstanceHandle};

    const RESTAURANT: &[u8] = include_bytes!("../../../../fom/RestaurantFOMmodule-2025.xml");

    /// A federation with the Restaurant FOM and federates "a", "b" and "c" on connections 1, 2 and 3.
    pub(crate) fn restaurant() -> (Federation, [FederateHandle; 3]) {
        let module = microrti_fom::parse_module("Restaurant.xml", RESTAURANT).expect("sample FOM");
        let (fdd, _) = Fdd::create(None, &[module]).expect("merge");
        let mut federation = Federation::new("F", TimeKind::Float64, fdd);
        let mut join = |name: &str, conn| {
            federation.add_federate(Some(name.into()), "test".into(), conn, Vec::new()).expect("join")
        };
        let handles = [join("a", 1), join("b", 2), join("c", 3)];
        (federation, handles)
    }

    pub(crate) fn class(federation: &Federation, name: &str) -> ObjectClassHandle {
        federation.fdd().object_class_by_name(name).expect("object class").into()
    }

    pub(crate) fn attributes(
        federation: &Federation,
        class: ObjectClassHandle,
        names: &[&str],
    ) -> BTreeSet<AttributeHandle> {
        names
            .iter()
            .map(|name| federation.fdd().attribute_by_name(class.into(), name).expect("attribute").into())
            .collect()
    }

    /// Federate `owner` publishes `names` of `class_name` and registers one instance of it.
    pub(crate) fn registered(
        federation: &mut Federation,
        owner: FederateHandle,
        class_name: &str,
        names: &[&str],
    ) -> ObjectInstanceHandle {
        let class = class(federation, class_name);
        let published = attributes(federation, class, names);
        federation.publish_object_class_attributes(owner, class, &published).expect("publish");
        federation.register_object_instance(owner, class, None).expect("register")
    }

    #[test]
    fn federate_table_and_names() {
        let (mut federation, [a, b, c]) = restaurant();
        assert_eq!([a, b, c], [FederateHandle(1), FederateHandle(2), FederateHandle(3)]);
        assert_eq!(federation.federate_count(), 3);
        assert_eq!(federation.federate_by_name("b").map(Federate::handle), Some(b));
        assert!(federation.federate_by_name("B").is_none(), "names are case sensitive");
        let e = federation.add_federate(Some("a".into()), "t".into(), 9, Vec::new()).unwrap_err();
        assert_eq!(e.kind, ExceptionKind::FederateNameAlreadyInUse);
        assert_eq!(federation.federate_count(), 3, "a refused join leaves nothing behind");

        // Generated names are unique, also next to a federate that took the name the RTI would use.
        let taken = federation.add_federate(Some("HLAfederate-5".into()), "t".into(), 4, Vec::new()).unwrap();
        let generated = federation.add_federate(None, "t".into(), 5, Vec::new()).unwrap();
        assert_eq!((taken, generated), (FederateHandle(4), FederateHandle(5)));
        assert_eq!(federation.federate(generated).unwrap().name(), "HLAfederate-5+");

        // Handles are never reused, and a resigned federate's handle stays valid.
        federation.remove_federate(generated).expect("was joined");
        let next = federation.add_federate(None, "t".into(), 6, Vec::new()).unwrap();
        assert_eq!(next, FederateHandle(6));
        assert!(federation.federate_handle_was_assigned(generated));
        assert!(!federation.federate_handle_was_assigned(FederateHandle(0)));
        assert!(!federation.federate_handle_was_assigned(FederateHandle(7)));
        assert_eq!(federation.expect_federate(generated).unwrap_err().kind, ExceptionKind::RTIinternalError);
    }

    #[test]
    fn creator_modules_count_for_the_federate_on_the_same_connection() {
        let (mut federation, _) = restaurant();
        federation.set_creator(7, vec!["Restaurant.xml".into()]);
        let creator = federation.add_federate(None, "t".into(), 7, vec!["Extra.xml".into()]).unwrap();
        let other = federation.add_federate(None, "t".into(), 8, vec!["Other.xml".into()]).unwrap();
        assert_eq!(federation.federate(creator).unwrap().fom_modules(), ["Restaurant.xml", "Extra.xml"]);
        assert_eq!(federation.federate(other).unwrap().fom_modules(), ["Other.xml"]);
    }

    #[test]
    fn switches_start_with_the_values_of_the_fdd() {
        let (federation, [a, ..]) = restaurant();
        // The Restaurant FOM enables auto provide and three advisory switches.
        assert!(federation.switches.auto_provide);
        assert!(!federation.switches.delay_subscription_evaluation);
        let switches = &federation.federate(a).unwrap().switches;
        assert!(switches.attribute_relevance_advisory && switches.object_class_relevance_advisory);
        assert!(switches.interaction_relevance_advisory && !switches.attribute_scope_advisory);
        // The Restaurant FOM leaves the directive unspecified: the default of IEEE 1516.2-2025 4.13.3.
        assert_eq!(
            switches.automatic_resign_directive,
            microrti_fom::ResignAction::CancelThenDeleteThenDivest
        );
    }

    #[test]
    fn the_whole_state_survives_a_postcard_snapshot() {
        let (mut federation, [a, b, c]) = restaurant();
        let soda = class(&federation, "Food.Drink.Soda");
        let drink = class(&federation, "Food.Drink");
        let instance = registered(&mut federation, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let subscribed = attributes(&federation, drink, &["NumberCups"]);
        federation.subscribe_object_class_attributes(b, drink, &subscribed, true, Some("Low")).unwrap();
        federation.subscribe_object_class_attributes(c, soda, &subscribed, false, None).unwrap();
        let interaction =
            federation.fdd().interaction_class_by_name("CustomerTransactions.CustomerSeated").unwrap().into();
        federation.publish_interaction_class(a, interaction).unwrap();
        federation.subscribe_interaction_class(b, interaction, false).unwrap();
        assert!(federation.objects.reserve("table-1", c));
        federation.federate_mut(c).unwrap().switches.attribute_scope_advisory = true;
        federation.switches.auto_provide = false;
        federation.set_creator(1, vec!["Restaurant.xml".into()]);
        // Object management beyond the kernel: transportation types the federates chose (6.25, 6.27,
        // 6.30), and an update at a reduced rate some wall-clock time after the creation (6.1.13).
        let best_effort: crate::handles::TransportationTypeHandle =
            federation.fdd().transportation_by_name("HLAbestEffort").unwrap().into();
        let flavor = attributes(&federation, soda, &["Flavor"]);
        federation.request_attribute_transportation_type_change(a, instance, &subscribed, best_effort);
        federation.change_default_attribute_transportation_type(a, &flavor, best_effort);
        federation.request_interaction_transportation_type_change(a, interaction, best_effort);
        federation.advance_wall_clock(std::time::Duration::from_millis(1500));
        let cups = *subscribed.first().unwrap();
        let values = [(cups, bytes::Bytes::from_static(b"3"))].into_iter().collect();
        federation.update_attribute_values(a, instance, &values, &bytes::Bytes::new(), None);
        // The staged callbacks are transient: they belong to the service that is running.
        federation.discard_staged_deliveries();
        // Every part of the object management state has something to lose.
        assert!(
            federation.scope.is_in_scope(b, instance, cups)
                && federation.scope.is_in_scope(c, instance, cups)
        );
        assert!(federation.update_advisories.is_on(instance, cups));
        assert_ne!(federation.transportation, Default::default());
        let empty = crate::federation::update_rate::UpdateRateState::default();
        assert_ne!(federation.update_rates, empty, "the clock and the delivery to b at the rate Low");

        let bytes = postcard::to_stdvec(&federation).expect("serialize");
        let restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored, federation);
        assert_eq!(restored.known_class(b, instance), Some(drink));
        assert_eq!(restored.known_class(c, instance), Some(soda));
        assert_eq!(restored.objects.reservation_holder("table-1"), Some(c));
        assert_eq!(restored.scope, federation.scope);
        assert_eq!(restored.update_advisories, federation.update_advisories);
        assert_eq!(restored.update_rates, federation.update_rates);
        assert_eq!(restored.attribute_transportation_in_use(instance, cups), Some(best_effort));
        assert_eq!(restored.default_attribute_transportation(a, *flavor.first().unwrap()), Some(best_effort));
        assert_eq!(restored.interaction_transportation_in_use(a, interaction), Some(best_effort));
        assert_eq!(postcard::to_stdvec(&restored).expect("serialize again"), bytes, "stable encoding");
    }

    #[test]
    fn staged_callbacks_are_not_part_of_a_snapshot() {
        let (mut federation, [a, b, _]) = restaurant();
        // Without the registration advisory for a (5.14) the discovery is the only callback.
        federation.federate_mut(a).unwrap().switches.object_class_relevance_advisory = false;
        let drink = class(&federation, "Food.Drink");
        let subscribed = attributes(&federation, drink, &["NumberCups"]);
        federation.subscribe_object_class_attributes(b, drink, &subscribed, true, None).unwrap();
        registered(&mut federation, a, "Food.Drink.Water", &["NumberCups"]);
        // The discovery by b, then Turn Updates On † and, by auto provide, Provide Attribute Value
        // Update † for a (the Restaurant FOM enables both switches).
        assert_eq!(federation.delivery.staged_len(), 3);
        let bytes = postcard::to_stdvec(&federation).expect("serialize");
        let restored: Federation = postcard::from_bytes(&bytes).expect("deserialize");
        assert_eq!(restored.delivery.staged_len(), 0);
        // Committing resolves the connection of each federate; b is on connection 2, a on 1.
        let committed = federation.take_staged_deliveries();
        assert_eq!(committed.iter().map(|(conn, _)| *conn).collect::<Vec<_>>(), [2, 1, 1]);
    }

    #[test]
    fn lost_federate_is_resigned_with_its_directive() {
        let (federation, [a, b, _]) = restaurant();
        let mut rti = Rti::new(crate::RtiConfig::default());
        rti.insert_federation(federation).expect("new name");
        let state = rti.federation_mut("F").unwrap();
        let instance = registered(state, a, "Food.Drink.Water", &["NumberCups"]);
        let drink = class(state, "Food.Drink");
        let subscribed = attributes(state, drink, &["NumberCups"]);
        state.subscribe_object_class_attributes(b, drink, &subscribed, true, None).unwrap();
        state.discard_staged_deliveries();
        state.federate_mut(a).unwrap().switches.automatic_resign_directive =
            microrti_fom::ResignAction::DeleteObjects;

        federate_lost(&mut rti, "F", a, "cable cut");
        let state = rti.federation("F").unwrap();
        assert!(state.federate(a).is_none());
        assert!(state.objects.get(instance).is_none(), "deleted by the automatic resign directive");
        assert_eq!(state.delivery.staged_len(), 0, "committed");
        // Unknown federation executions and federates are ignored.
        federate_lost(&mut rti, "F", a, "again");
        federate_lost(&mut rti, "G", b, "no such federation");
    }

    #[test]
    fn unowned_attributes_after_no_action_keep_the_instance_for_those_who_know_it() {
        let (mut federation, [a, b, _]) = restaurant();
        let instance = registered(&mut federation, a, "Food.Drink.Water", &["NumberCups"]);
        let drink = class(&federation, "Food.Drink");
        let subscribed = attributes(&federation, drink, &["NumberCups"]);
        federation.subscribe_object_class_attributes(b, drink, &subscribed, true, None).unwrap();
        assert_eq!(federation.evaluate_discovery(DiscoveryScope::All), [], "already discovered");
        // The lost-federate path may resign a federate that owns attributes with No Action (4.1.6).
        resign::resign(&mut federation, a, microrti_fom::ResignAction::NoAction);
        let object = federation.objects.get(instance).expect("b still knows it");
        assert!(object.attributes.values().all(|state| state.ownership.owner() == Owner::Unowned));
        // When b goes too, nobody knows the instance and nothing is owned: an orphan (6.1.6).
        resign::resign(&mut federation, b, microrti_fom::ResignAction::NoAction);
        assert!(federation.objects.get(instance).is_none());
    }
}
