//! Object management state (clause 6): object instances, their names, the name reservations, and what
//! each federate knows.
//!
//! * [`ObjectTable`] (in [`Federation`]): all object instances, the index of their names, the name
//!   reservations (6.2 to 6.7) and the handle counter.
//! * [`ObjectInstance`]: handle, name, registered class, registering federate and one
//!   [`InstanceAttribute`] for every available attribute of the registered class.
//! * [`KnownObjects`] (in each federate): the object instances the federate knows and their known class
//!   there, which is the registered class for the registering federate and the discovered class for
//!   everybody else (5.1.2 o).
//!
//! The operations of the services are methods of [`Federation`]: they combine this state with the
//! routing seam and hand every callback to the delivery seam.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_core::{LogicalTime, RtiError, RtiResult};
use microrti_fom::OrderType;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::ddm::{AttributeRegions, PasselRegions};
use super::delivery::{DeliveryClass, MessageInfo};
use super::discovery::DiscoveryScope;
use super::ownership::{AttributeOwnership, Owner};
use crate::convert;
use crate::handles::RegionHandle;
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, MessageRetractionHandle, ObjectClassHandle,
    ObjectInstanceHandle, ParameterHandle, TransportationTypeHandle,
};
use crate::mom::{RTI_PRODUCER, objects::MOM_HANDLE_BASE};

/// Prefix that is reserved for names the RTI creates (6.2).
const RESERVED_PREFIX: &str = "HLA";

/// Whether a federate may reserve this object instance name (6.2, 6.5): it is not empty and does not
/// begin with `HLA`.
pub(crate) fn is_legal_instance_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with(RESERVED_PREFIX)
}

/// State of one instance attribute. Each concern has its own part: ownership (clause 7) in
/// [`AttributeOwnership`], transportation (6.25 to 6.28) and order type (8.x) as plain fields, regions
/// (9.6, 9.7) in the DDM component.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InstanceAttribute {
    /// Who owns the instance attribute.
    pub(crate) ownership: AttributeOwnership,
    /// Transportation type of the updates; starts with the one of the class attribute in the FDD.
    pub(crate) transportation: TransportationTypeHandle,
    /// Preferred order type of the updates (8.1.4 a); starts with the one of the class attribute.
    pub(crate) order: OrderType,
}

impl crate::ownership::OwnershipSlot for InstanceAttribute {
    fn ownership(&self) -> &AttributeOwnership {
        &self.ownership
    }

    fn ownership_mut(&mut self) -> &mut AttributeOwnership {
        &mut self.ownership
    }
}

/// One object instance of the federation execution.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ObjectInstance {
    handle: ObjectInstanceHandle,
    name: String,
    /// The registered class, which never changes (5.1.2 l).
    class: ObjectClassHandle,
    /// The federate that registered the instance: the producing federate of Discover Object Instance
    /// (6.9) and Remove Object Instance (6.17). It may have resigned since.
    registered_by: FederateHandle,
    /// One entry for every available attribute of the registered class.
    pub(crate) attributes: BTreeMap<AttributeHandle, InstanceAttribute>,
}

impl ObjectInstance {
    /// Handle of the instance, unique for the lifetime of the federation execution.
    pub(crate) fn handle(&self) -> ObjectInstanceHandle {
        self.handle
    }

    /// Name of the instance, unique among the existing instances.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The registered class.
    pub(crate) fn class(&self) -> ObjectClassHandle {
        self.class
    }

    /// The federate that registered the instance.
    pub(crate) fn registered_by(&self) -> FederateHandle {
        self.registered_by
    }

    /// Whether the federate owns at least one attribute of the instance.
    pub(crate) fn has_attribute_owned_by(&self, federate: FederateHandle) -> bool {
        self.attributes.values().any(|state| state.ownership.is_owned_by(federate))
    }

    /// Whether the federate owns this attribute of the instance.
    pub(crate) fn is_owned_by(&self, federate: FederateHandle, attribute: AttributeHandle) -> bool {
        self.attributes.get(&attribute).is_some_and(|state| state.ownership.is_owned_by(federate))
    }

    /// Whether no attribute of the instance has an owner.
    pub(crate) fn is_unowned(&self) -> bool {
        self.attributes.values().all(|state| state.ownership.owner() == Owner::Unowned)
    }
}

/// What a federate knows about one object instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KnownObject {
    /// The known class of the instance at this federate (5.1.2 o).
    pub(crate) class: ObjectClassHandle,
}

/// Called for each object instance a scan of the federation state goes through. The tests count them
/// (`visits.rs`): what a service does about one instance must not go through the others.
#[inline]
pub(super) fn visited() {
    #[cfg(test)]
    super::visits::count();
}

/// The object instances one federate knows: the ones it registered and the ones it discovered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KnownObjects {
    objects: BTreeMap<ObjectInstanceHandle, KnownObject>,
}

impl KnownObjects {
    /// The instance becomes known with this known class.
    pub(crate) fn insert(&mut self, instance: ObjectInstanceHandle, class: ObjectClassHandle) {
        self.objects.insert(instance, KnownObject { class });
    }

    /// The instance is not known any more. Returns whether it was known.
    pub(crate) fn remove(&mut self, instance: ObjectInstanceHandle) -> bool {
        self.objects.remove(&instance).is_some()
    }

    /// Whether the federate knows the instance.
    pub(crate) fn contains(&self, instance: ObjectInstanceHandle) -> bool {
        self.objects.contains_key(&instance)
    }

    /// The known class of an instance, if the federate knows it.
    pub(crate) fn class_of(&self, instance: ObjectInstanceHandle) -> Option<ObjectClassHandle> {
        self.objects.get(&instance).map(|known| known.class)
    }

    /// The known instances, ascending.
    pub(crate) fn handles(&self) -> impl Iterator<Item = ObjectInstanceHandle> + '_ {
        self.objects.keys().copied().inspect(|_| visited())
    }

    /// The known instances whose known class is exactly `class`, ascending.
    pub(crate) fn with_class(
        &self,
        class: ObjectClassHandle,
    ) -> impl Iterator<Item = ObjectInstanceHandle> + '_ {
        self.objects
            .iter()
            .inspect(|_| visited())
            .filter(move |(_, known)| known.class == class)
            .map(|(instance, _)| *instance)
    }
}

/// All object instances of a federation execution, their names and the name reservations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ObjectTable {
    instances: BTreeMap<ObjectInstanceHandle, ObjectInstance>,
    /// Name of every existing instance.
    names: BTreeMap<String, ObjectInstanceHandle>,
    /// Reserved names and the federate that holds each reservation (6.3, 6.6).
    reservations: BTreeMap<String, FederateHandle>,
    /// The last ordinary object instance handle assigned; handles are never reused (6.16).
    last_instance: u64,
    /// RTI-created instance handles, retained after deletion for normalization (10.33).
    assigned_rti_instances: BTreeSet<ObjectInstanceHandle>,
}

impl ObjectTable {
    /// An existing object instance.
    pub(crate) fn get(&self, handle: ObjectInstanceHandle) -> Option<&ObjectInstance> {
        self.instances.get(&handle)
    }

    /// An existing object instance, mutable.
    pub(crate) fn get_mut(&mut self, handle: ObjectInstanceHandle) -> Option<&mut ObjectInstance> {
        self.instances.get_mut(&handle)
    }

    /// The existing object instances in the order of their handles (the order of registration).
    pub(crate) fn iter(&self) -> impl Iterator<Item = &ObjectInstance> {
        self.instances.values().inspect(|_| visited())
    }

    /// The existing object instances, mutable.
    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut ObjectInstance> {
        self.instances.values_mut().inspect(|_| visited())
    }

    /// Number of existing object instances.
    #[cfg_attr(not(test), allow(dead_code))] // read by MOM
    pub(crate) fn len(&self) -> usize {
        self.instances.len()
    }

    /// The existing object instance with this name.
    pub(crate) fn handle_by_name(&self, name: &str) -> Option<ObjectInstanceHandle> {
        self.names.get(name).copied()
    }

    /// True for every handle this federation execution has assigned, also to an instance that was
    /// deleted since.
    pub(crate) fn was_assigned(&self, handle: ObjectInstanceHandle) -> bool {
        (handle.0 >= 1 && handle.0 <= self.last_instance) || self.assigned_rti_instances.contains(&handle)
    }

    /// The federate that holds the reservation of a name.
    pub(crate) fn reservation_holder(&self, name: &str) -> Option<FederateHandle> {
        self.reservations.get(name).copied()
    }

    /// Whether a name can be reserved: nobody holds a reservation for it and no existing object instance
    /// has it (only one instance at a time exists with a particular name, 6.2).
    pub(crate) fn is_name_available(&self, name: &str) -> bool {
        !self.reservations.contains_key(name) && !self.names.contains_key(name)
    }

    /// Reserves a name for a federate (6.2). Returns false, without effect, when it is not available.
    pub(crate) fn reserve(&mut self, name: &str, federate: FederateHandle) -> bool {
        if !self.is_name_available(name) {
            return false;
        }
        self.reservations.insert(name.to_owned(), federate);
        true
    }

    /// Reserves several names at once (6.5): all of them, or none when one is not available.
    pub(crate) fn reserve_all(&mut self, names: &[String], federate: FederateHandle) -> bool {
        if !names.iter().all(|name| self.is_name_available(name)) {
            return false;
        }
        for name in names {
            self.reservations.insert(name.clone(), federate);
        }
        true
    }

    /// Ends the reservation of a name (6.4). Returns false, without effect, when the federate does not
    /// hold it. An object instance registered with the name keeps it.
    pub(crate) fn release(&mut self, name: &str, federate: FederateHandle) -> bool {
        if self.reservations.get(name) != Some(&federate) {
            return false;
        }
        self.reservations.remove(name);
        true
    }

    /// Ends all reservations of a federate that resigns (6.3).
    pub(crate) fn release_reservations(&mut self, federate: FederateHandle) {
        self.reservations.retain(|_, holder| *holder != federate);
    }

    /// The next object instance handle.
    fn allocate(&mut self) -> RtiResult<ObjectInstanceHandle> {
        let Some(next) = self.last_instance.checked_add(1).filter(|&next| next < MOM_HANDLE_BASE) else {
            return Err(RtiError::internal(
                "the object instance handles of the federation execution are used up",
            ));
        };
        self.last_instance = next;
        Ok(ObjectInstanceHandle(next))
    }

    fn insert(&mut self, instance: ObjectInstance) {
        self.names.insert(instance.name.clone(), instance.handle);
        self.instances.insert(instance.handle, instance);
    }

    /// Takes an object instance out of the table; its name can be used again (6.16).
    fn remove(&mut self, handle: ObjectInstanceHandle) -> Option<ObjectInstance> {
        let instance = self.instances.remove(&handle)?;
        self.names.remove(&instance.name);
        Some(instance)
    }
}

/// The object management operations on a federation execution. The handlers have validated the
/// arguments in the precedence order of the clause; these methods perform the service.
impl Federation {
    /// Register an RTI-owned object instance without a joined federate or a reservation.
    pub(crate) fn register_rti_object(
        &mut self,
        handle: ObjectInstanceHandle,
        class: ObjectClassHandle,
        name: String,
        attributes: BTreeMap<AttributeHandle, InstanceAttribute>,
    ) {
        self.objects.assigned_rti_instances.insert(handle);
        self.objects.insert(ObjectInstance { handle, name, class, registered_by: RTI_PRODUCER, attributes });
        self.evaluate_discovery(DiscoveryScope::Instance(handle));
    }

    /// Populate attributes appended by a join's FOM modules on already registered objects. New
    /// attributes start unowned, even on RTI-owned MOM instances (11.2.1).
    pub(super) fn add_new_instance_attributes(&mut self) {
        let fdd = &self.fdd;
        for object in self.objects.iter_mut() {
            for &id in fdd.attributes_of(object.class.into()) {
                if let Some(definition) = fdd.attribute(id) {
                    object.attributes.entry(id.into()).or_insert_with(|| InstanceAttribute {
                        ownership: AttributeOwnership::unowned(),
                        transportation: definition.transportation.into(),
                        order: definition.order,
                    });
                }
            }
        }
    }

    /// The known class of an object instance at a federate; `None` when the federate does not know it.
    pub(crate) fn known_class(
        &self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
    ) -> Option<ObjectClassHandle> {
        self.federate(federate)?.known.class_of(instance)
    }

    /// Register Object Instance (6.8). The registering federate owns the instance attributes whose
    /// class attributes it publishes at the registered class (the privilege to delete among them while
    /// it is implicitly or explicitly published); the other attributes are unowned. Without a name the
    /// instance gets a unique one, which federates cannot reserve. The other federates discover the
    /// instance according to their subscriptions.
    pub(crate) fn register_object_instance(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        name: Option<String>,
    ) -> RtiResult<ObjectInstanceHandle> {
        self.register_object_instance_with_regions(federate, class, name, &AttributeRegions::new())
    }

    /// Register Object Instance With Regions (9.5), and the body of Register Object Instance (6.8),
    /// which is the same service without regions. `update_regions` are the regions the federate uses
    /// for update of the instance attributes; an attribute without entry uses the default region. The
    /// associations are made before the other federates evaluate the discovery of the instance.
    pub(crate) fn register_object_instance_with_regions(
        &mut self,
        federate: FederateHandle,
        class: ObjectClassHandle,
        name: Option<String>,
        update_regions: &AttributeRegions,
    ) -> RtiResult<ObjectInstanceHandle> {
        let published = self.expect_federate(federate)?.declarations.published_attributes(class);
        let handle = self.objects.allocate()?;
        let name = name.unwrap_or_else(|| format!("{RESERVED_PREFIX}object-{handle}"));
        let mut attributes = BTreeMap::new();
        for id in self.fdd.attributes_of(class.into()) {
            let Some(definition) = self.fdd.attribute(*id) else { continue };
            let attribute = AttributeHandle::from(*id);
            let owner =
                if published.contains(&attribute) { Owner::Federate(federate) } else { Owner::Unowned };
            let state = InstanceAttribute {
                ownership: AttributeOwnership::new(owner),
                transportation: definition.transportation.into(),
                order: self.default_attribute_order(federate, attribute),
            };
            attributes.insert(attribute, state);
        }
        self.objects.insert(ObjectInstance { handle, name, class, registered_by: federate, attributes });
        self.expect_federate_mut(federate)?.known.insert(handle, class);
        self.ddm_associate_at_registration(federate, handle, update_regions);
        self.mom_federates.count_registration(federate);
        self.evaluate_discovery(DiscoveryScope::Instance(handle));
        Ok(handle)
    }

    /// Update Attribute Values (6.10): sends the values to the federates that know the instance and
    /// subscribe the attributes at their known class, one Reflect Attribute Values † (6.11) per passel
    /// and recipient. A passel holds the attributes with the same transportation type, the same sent
    /// order type and the same update regions (6.1.12). Returns the message retraction designator, if
    /// the invocation sent a timestamp-order message.
    pub(crate) fn update_attribute_values(
        &mut self,
        sender: FederateHandle,
        instance: ObjectInstanceHandle,
        values: &BTreeMap<AttributeHandle, Bytes>,
        tag: &Bytes,
        timestamp: Option<LogicalTime>,
    ) -> Option<MessageRetractionHandle> {
        let object = self.objects.get(instance)?;
        // Key: transportation type, sent order type and update regions. Value: preferred order type of
        // the passel (timestamp order as soon as one attribute prefers it) and its attributes.
        let mut passels: BTreeMap<
            (TransportationTypeHandle, OrderType, PasselRegions),
            (OrderType, BTreeSet<AttributeHandle>),
        > = BTreeMap::new();
        for attribute in values.keys() {
            let Some(state) = object.attributes.get(attribute) else { continue };
            let sent_order = self.sent_order_type(Some(sender), state.order, timestamp);
            let passel = passels
                .entry((
                    state.transportation,
                    sent_order,
                    self.ddm_passel_regions(sender, instance, *attribute),
                ))
                .or_insert_with(|| (OrderType::Receive, BTreeSet::new()));
            if state.order == OrderType::TimeStamp {
                passel.0 = OrderType::TimeStamp;
            }
            passel.1.insert(*attribute);
        }
        let transportations: BTreeSet<_> = passels.keys().map(|key| key.0).collect();
        self.mom_federates.count_update(sender, instance, object.class(), transportations);
        let any_timestamp_order =
            passels.keys().any(|(_, sent_order, _)| *sent_order == OrderType::TimeStamp);
        let retraction = self.retraction_for(Some(sender), timestamp, any_timestamp_order);
        for ((transportation, sent_order, regions), (preferred_order, attributes)) in passels {
            let info = MessageInfo {
                sender: Some(sender),
                timestamp,
                preferred_order,
                sent_order,
                retraction: retraction.filter(|_| sent_order == OrderType::TimeStamp),
            };
            // TIME MANAGEMENT (8.1.8, 9.1.7): the update regions as they are now go with the messages.
            let sent = self.sent_regions_of_update(sender, instance, regions.as_ref());
            for recipient in self.route_update(Some(sender), instance, &attributes) {
                let reflected = recipient
                    .attributes
                    .iter()
                    .filter_map(|attribute| values.get(attribute).map(|value| (*attribute, value.clone())));
                let attribute_values = Some(convert::encode_attribute_values(reflected));
                let sent_regions =
                    self.ddm_sent_regions_of_update(recipient.federate, sender, instance, regions.as_ref());
                let callback = match timestamp {
                    None => Callback::ReflectAttributeValues(proto::ReflectAttributeValues {
                        object_instance: Some(instance.to_proto()),
                        attribute_values,
                        user_supplied_tag: tag.clone(),
                        transportation_type: Some(transportation.to_proto()),
                        producing_federate: Some(sender.to_proto()),
                        optional_sent_regions: sent_regions,
                    }),
                    // The order types and the retraction designator are stamped by the delivery seam.
                    Some(time) => {
                        Callback::ReflectAttributeValuesWithTime(proto::ReflectAttributeValuesWithTime {
                            object_instance: Some(instance.to_proto()),
                            attribute_values,
                            user_supplied_tag: tag.clone(),
                            transportation_type: Some(transportation.to_proto()),
                            producing_federate: Some(sender.to_proto()),
                            optional_sent_regions: sent_regions,
                            time: Some(convert::encode_time(time)),
                            sent_order_type: 0,
                            received_order_type: 0,
                            optional_retraction: None,
                        })
                    }
                };
                self.deliver_with_regions(recipient.federate, callback, info, &sent);
            }
        }
        retraction
    }

    /// Send Interaction (6.12): one Receive Interaction † (6.13) for every other federate that subscribes
    /// the sent class or a superclass of it, with the received class and the parameters of that class.
    /// Returns the message retraction designator, if the interaction was sent in timestamp order.
    pub(crate) fn send_interaction(
        &mut self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        values: &BTreeMap<ParameterHandle, Bytes>,
        tag: &Bytes,
        timestamp: Option<LogicalTime>,
    ) -> Option<MessageRetractionHandle> {
        self.send_interaction_with_regions(sender, class, values, tag, timestamp, None)
    }

    /// Send Interaction With Regions (9.12), and the body of Send Interaction (6.12), which is the same
    /// service with the default region (`sent_regions` is `None`, 9.1.6). A federate that subscribes
    /// with regions receives the interaction when its subscription region set overlaps `sent_regions`;
    /// the caller does not send at all with an empty region set.
    pub(crate) fn send_interaction_with_regions(
        &mut self,
        sender: FederateHandle,
        class: InteractionClassHandle,
        values: &BTreeMap<ParameterHandle, Bytes>,
        tag: &Bytes,
        timestamp: Option<LogicalTime>,
        sent_regions: Option<&BTreeSet<RegionHandle>>,
    ) -> Option<MessageRetractionHandle> {
        // Keep the sender's overrides for both transportation (6.30) and order (8.26).
        let transportation = self.interaction_transportation_in_use(sender, class)?;
        self.mom_federates.count_interaction(sender, class, transportation);
        let preferred_order = self.interaction_order(Some(sender), class);
        let sent_order = self.sent_order_type(Some(sender), preferred_order, timestamp);
        let retraction = self.retraction_for(Some(sender), timestamp, sent_order == OrderType::TimeStamp);
        let info = MessageInfo { sender: Some(sender), timestamp, preferred_order, sent_order, retraction };
        let parameters: BTreeSet<ParameterHandle> = values.keys().copied().collect();
        // TIME MANAGEMENT (8.1.8, 9.1.7): the sent regions as they are now go with the messages.
        let sent = self.sent_regions_of_interaction(class, sent_regions);
        for recipient in self.route_interaction(Some(sender), class, &parameters, sent_regions) {
            // TIME MANAGEMENT (6.1.7, 5.1.3, 8.1.8): the message carries the sent class and all sent
            // parameters; the received class is the candidate received class at the moment of receipt,
            // decided when the message is delivered (`TimeHooks::prepare_delivery` in `time.rs`).
            let sent_values = values.iter().map(|(parameter, value)| (*parameter, value.clone()));
            let parameter_values = Some(convert::encode_parameter_values(sent_values));
            let conveyed = self.ddm_sent_regions_of_interaction(recipient.federate, class, sent_regions);
            let callback = match timestamp {
                None => Callback::ReceiveInteraction(proto::ReceiveInteraction {
                    interaction_class: Some(class.to_proto()),
                    parameter_values,
                    user_supplied_tag: tag.clone(),
                    transportation_type: Some(transportation.to_proto()),
                    producing_federate: Some(sender.to_proto()),
                    optional_sent_regions: conveyed,
                }),
                Some(time) => Callback::ReceiveInteractionWithTime(proto::ReceiveInteractionWithTime {
                    interaction_class: Some(class.to_proto()),
                    parameter_values,
                    user_supplied_tag: tag.clone(),
                    transportation_type: Some(transportation.to_proto()),
                    producing_federate: Some(sender.to_proto()),
                    optional_sent_regions: conveyed,
                    time: Some(convert::encode_time(time)),
                    sent_order_type: 0,
                    received_order_type: 0,
                    optional_retraction: None,
                }),
            };
            self.deliver_with_regions(recipient.federate, callback, info, &sent);
        }
        if sent_regions.is_none_or(|regions| !regions.is_empty()) {
            self.receive_mom_interaction(sender, class, values);
        }
        retraction
    }

    /// Delete Object Instance (6.16), also implied by Resign Federation Execution (4.12): the instance
    /// leaves the federation execution, nobody knows or owns it any more, its name can be used again,
    /// and every federate that knew it, except `deleter`, gets Remove Object Instance † (6.17). The
    /// producing federate of that callback is the federate that registered the instance. Returns the
    /// message retraction designator, if the deletion was sent in timestamp order.
    pub(crate) fn delete_object_instance(
        &mut self,
        instance: ObjectInstanceHandle,
        deleter: Option<FederateHandle>,
        tag: &Bytes,
        timestamp: Option<LogicalTime>,
    ) -> Option<MessageRetractionHandle> {
        let object = self.objects.get(instance)?;
        let producing = object.registered_by();
        self.mom_federates.count_deletion(deleter);
        // The preferred order type of a deletion is the one of the privilege to delete (8.1.4 a).
        let preferred_order = self
            .privilege_to_delete()
            .and_then(|privilege| object.attributes.get(&privilege))
            .map_or(OrderType::Receive, |state| state.order);
        let sent_order = self.sent_order_type(deleter, preferred_order, timestamp);
        let retraction = self.retraction_for(deleter, timestamp, sent_order == OrderType::TimeStamp);
        let info = MessageInfo { sender: deleter, timestamp, preferred_order, sent_order, retraction };
        let recipients = self.route_removal(instance, deleter);
        // TIME MANAGEMENT (6.16.4 c): a deletion sent in timestamp order takes effect later, federate
        // by federate (`schedule_deletion` in `time.rs`); one sent in receive order takes effect here.
        let scheduled = self.schedule_deletion(instance, &info);
        if !scheduled {
            self.objects.remove(instance);
            self.ddm_object_deleted(instance);
            self.mom_federates.instance_departed(instance);
            for federate in self.federates.values_mut() {
                federate.known.remove(instance);
            }
        }
        // Nothing of the instance is in scope or needs updates any more; nobody is told (6.19 to 6.24).
        self.reevaluate_object_advisories(DiscoveryScope::Instance(instance));
        for recipient in recipients {
            let callback = match timestamp {
                None => Callback::RemoveObjectInstance(proto::RemoveObjectInstance {
                    object_instance: Some(instance.to_proto()),
                    user_supplied_tag: tag.clone(),
                    producing_federate: Some(producing.to_proto()),
                }),
                Some(time) => Callback::RemoveObjectInstanceWithTime(proto::RemoveObjectInstanceWithTime {
                    object_instance: Some(instance.to_proto()),
                    user_supplied_tag: tag.clone(),
                    producing_federate: Some(producing.to_proto()),
                    time: Some(convert::encode_time(time)),
                    sent_order_type: 0,
                    received_order_type: 0,
                    optional_retraction: None,
                }),
            };
            self.deliver(recipient, callback, DeliveryClass::Message(info));
        }
        retraction
    }

    /// Whether a joined federate knows the object instance.
    pub(crate) fn is_known_to_a_federate(&self, instance: ObjectInstanceHandle) -> bool {
        self.federates.values().any(|federate| federate.known.contains(instance))
    }

    /// Deletes the orphan object instances (6.1.6): the ones no joined federate knows and of which no
    /// attribute is owned. Nobody can be told. Call it after federates stop knowing instances (resign,
    /// Local Delete Object Instance). Returns the deleted instances.
    pub(crate) fn purge_orphans(&mut self) -> Vec<ObjectInstanceHandle> {
        let orphans: Vec<ObjectInstanceHandle> = self
            .objects
            .iter()
            .filter(|object| object.is_unowned() && !self.is_known_to_a_federate(object.handle()))
            .map(ObjectInstance::handle)
            .collect();
        for orphan in &orphans {
            self.remove_orphan(*orphan);
        }
        orphans
    }

    /// Takes an object instance that no federate knows or owns out of the federation execution.
    pub(super) fn remove_orphan(&mut self, orphan: ObjectInstanceHandle) {
        self.objects.remove(orphan);
        self.ddm_object_deleted(orphan);
        self.mom_federates.instance_departed(orphan);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legal_names() {
        assert!(is_legal_instance_name("table-1"));
        assert!(is_legal_instance_name("hla"), "the prefix is case sensitive");
        assert!(is_legal_instance_name("xHLA"));
        assert!(!is_legal_instance_name("HLAtable"));
        assert!(!is_legal_instance_name("HLA"));
        assert!(!is_legal_instance_name(""));
    }

    #[test]
    fn reservations_are_exclusive_and_all_or_nothing() {
        let (a, b) = (FederateHandle(1), FederateHandle(2));
        let mut table = ObjectTable::default();
        assert!(table.reserve("x", a));
        assert!(!table.reserve("x", b), "held by a");
        assert!(!table.reserve("x", a), "already held, also for the holder");
        assert_eq!(table.reservation_holder("x"), Some(a));

        let names = ["y".to_owned(), "x".to_owned(), "z".to_owned()];
        assert!(!table.reserve_all(&names, b), "x is taken");
        assert_eq!(table.reservation_holder("y"), None, "none of the set was reserved");
        assert!(table.reserve_all(&names[..1], b));
        assert_eq!(table.reservation_holder("y"), Some(b));

        assert!(!table.release("x", b), "not the holder");
        assert!(table.release("x", a));
        assert!(!table.release("x", a), "released already");
        assert!(table.reserve("x", b));
        table.release_reservations(b);
        assert!(table.is_name_available("x") && table.is_name_available("y"));
    }

    #[test]
    fn known_objects_by_class() {
        let mut known = KnownObjects::default();
        known.insert(ObjectInstanceHandle(3), ObjectClassHandle(7));
        known.insert(ObjectInstanceHandle(1), ObjectClassHandle(8));
        known.insert(ObjectInstanceHandle(2), ObjectClassHandle(7));
        assert_eq!(known.handles().map(|h| h.0).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(known.with_class(ObjectClassHandle(7)).map(|h| h.0).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(known.class_of(ObjectInstanceHandle(1)), Some(ObjectClassHandle(8)));
        assert!(known.remove(ObjectInstanceHandle(1)) && !known.remove(ObjectInstanceHandle(1)));
        assert!(!known.contains(ObjectInstanceHandle(1)) && known.contains(ObjectInstanceHandle(2)));
    }
}
