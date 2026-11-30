//! Registration and attributes of the RTI-owned MOM instances (11.2).
//!
//! * [`Federation::mom_attribute_value`] is the one place that produces the value of an RTI-owned MOM
//!   attribute: the identity of the federation execution here, its other attributes in
//!   `federation_object.rs`, those of a federate in `federate_object.rs`. Every predefined attribute of
//!   Table 8 has a value.
//! * [`Federation::update_mom_object`] reflects current values when they change or periodically
//!   (11.2); [`Federation::provide_mom_values`] answers the explicit requests (6.21, 9.13) and is
//!   where every update leaves. Both use the routing, the point region of 11.4.1 h and the queueing
//!   of an ordinary update.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_encoding::fom::Value;
use microrti_fom::OrderType;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::{RTI_PRODUCER, mom_codec, standard_mim};
use crate::convert::{self, Range};
use crate::federation::Federation;
use crate::federation::delivery::MessageInfo;
use crate::federation::objects::InstanceAttribute;
use crate::federation::ownership::{AttributeOwnership, Owner};
use crate::handles::{AttributeHandle, DimensionHandle, FederateHandle, ObjectInstanceHandle};

const FEDERATION_CLASS: &str = "HLAobjectRoot.HLAmanager.HLAfederation";
const FEDERATE_CLASS: &str = "HLAobjectRoot.HLAmanager.HLAfederate";
const FEDERATE_DIMENSION: &str = "HLAfederate";

// Keep MOM handles separate from the ordinary allocator. This preserves the application handle
// sequence and lets the object table and known-object sets use their existing snapshot layout.
pub(crate) const MOM_HANDLE_BASE: u64 = 1 << 63;
const FEDERATION_INSTANCE: ObjectInstanceHandle = ObjectInstanceHandle(MOM_HANDLE_BASE);

fn federate_instance(federate: FederateHandle) -> ObjectInstanceHandle {
    ObjectInstanceHandle(MOM_HANDLE_BASE + u64::from(federate.0))
}

fn federate_subject(instance: ObjectInstanceHandle) -> Option<FederateHandle> {
    let handle = u32::try_from(instance.0.checked_sub(MOM_HANDLE_BASE)?).ok()?;
    (handle != RTI_PRODUCER.0).then_some(FederateHandle(handle))
}

/// One of the object instances the RTI registers for MOM (11.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MomObject {
    /// The HLAfederation object of the execution.
    Federation,
    /// The HLAfederate object of a joined federate.
    Federate(FederateHandle),
}

impl MomObject {
    fn instance(self) -> ObjectInstanceHandle {
        match self {
            Self::Federation => FEDERATION_INSTANCE,
            Self::Federate(federate) => federate_instance(federate),
        }
    }

    fn of(instance: ObjectInstanceHandle) -> Option<Self> {
        if instance == FEDERATION_INSTANCE {
            return Some(Self::Federation);
        }
        federate_subject(instance).map(Self::Federate)
    }
}

impl Federation {
    /// Create the execution's one HLAfederation instance.
    pub(crate) fn register_mom_federation(&mut self) {
        self.register_mom_object(FEDERATION_INSTANCE, FEDERATION_CLASS, "HLAmanager-federation".into());
    }

    /// Register the MOM object for a newly joined federate.
    pub(crate) fn register_mom_federate(&mut self, federate: FederateHandle) {
        self.register_mom_object(
            federate_instance(federate),
            FEDERATE_CLASS,
            format!("HLAmanager-federate-{federate}"),
        );
    }

    /// Remove the MOM object of a departing federate without depending on its resign directive.
    pub(crate) fn remove_mom_federate(&mut self, federate: FederateHandle) {
        self.delete_object_instance(federate_instance(federate), None, &Bytes::new(), None);
        // The federate is out of the federate table: `HLAfederatesInFederation` follows at once.
        self.sync_mom_federation_object();
    }

    /// The only specified dimension of an RTI-owned HLAfederate attribute (11.4.1 h). The subject
    /// comes from the reserved object handle, so a restore needs no separate region state.
    pub(crate) fn mom_federate_point(
        &self,
        instance: ObjectInstanceHandle,
    ) -> Option<(DimensionHandle, Range)> {
        let subject = federate_subject(instance)?;
        let dimension = self.fdd().dimension_by_name(FEDERATE_DIMENSION)?;
        let point = self.normalized_handle(FEDERATE_DIMENSION, subject.0.into());
        Some((dimension.into(), Range::new(point, point.checked_add(1)?).ok()?))
    }

    /// The MIM data type and the current value of an RTI-owned MOM attribute, by attribute name;
    /// `None` for a name that is not a predefined attribute of the object, which is then left out of
    /// every reflection. A value is read where the federation execution already keeps it, never
    /// copied.
    fn mom_attribute_value(&self, object: MomObject, name: &str) -> Option<(&'static str, Value)> {
        const UNICODE: &str = "HLAunicodeString";
        match object {
            MomObject::Federation => {
                let identity = match name {
                    "HLAfederationName" => self.name(),
                    "HLARTIversion" => env!("CARGO_PKG_VERSION"),
                    "HLAMIMdesignator" => self.fdd().mim_designator(),
                    "HLAtimeImplementationName" => self.time_kind().name(),
                    // Dynamic HLAfederation attributes.
                    _ => return super::federation_object::attribute_value(self, name),
                };
                Some((UNICODE, Value::string(identity)))
            }
            MomObject::Federate(subject) => super::federate_object::attribute_value(self, subject, name),
        }
    }

    /// Reflect the current values of the named attributes of a MOM object to their subscribers: the
    /// entry for values that changed and for the periodic updates (11.2). Names the object does not
    /// have and attributes without a value yet are skipped.
    pub(crate) fn update_mom_object(&mut self, object: MomObject, names: &[&str]) {
        let instance = object.instance();
        let Some(class) = self.objects.get(instance).map(|object| object.class()) else { return };
        let fdd = self.fdd();
        let wanted = names
            .iter()
            .filter_map(|name| fdd.attribute_by_name(class.into(), name))
            .map(Into::into)
            .collect();
        self.provide_mom_values(instance, &wanted);
    }

    /// Reflect the current values of RTI-owned attributes of a MOM object using ordinary reflection
    /// routing (11.2), for an explicit request or an update. Attributes that
    /// [`Federation::mom_attribute_value`] does not produce are omitted. Every update of this file
    /// leaves here, so this is where a value that counts from its last update starts again (Table 19).
    pub(crate) fn provide_mom_values(
        &mut self,
        instance: ObjectInstanceHandle,
        wanted: &BTreeSet<AttributeHandle>,
    ) {
        let Some(object) = self.objects.get(instance) else { return };
        let Some(subject) = MomObject::of(instance) else { return };
        // Preserve passel separation by transportation, just as with an application update.
        let mut passels = BTreeMap::<_, BTreeMap<_, _>>::new();
        // Whether HLAtimeGrantedTime and HLAtimeAdvancingTime are among the values supplied.
        let mut durations = (false, false);
        for &attribute in wanted {
            let Some(state) = object.attributes.get(&attribute) else { continue };
            // A FOM extension attribute is not the RTI's to update, whoever asks.
            if state.ownership.owner() != Owner::Rti {
                continue;
            }
            let Some(name) = self.fdd().attribute_name(attribute.into()) else { continue };
            let Some((data_type, value)) = self.mom_attribute_value(subject, name) else { continue };
            if let Ok(octets) = mom_codec().encode(data_type, &value) {
                passels.entry(state.transportation).or_default().insert(attribute, Bytes::from(octets));
                durations.0 |= name == "HLAtimeGrantedTime";
                durations.1 |= name == "HLAtimeAdvancingTime";
            }
        }
        // All supplied attributes of this instance share the same update region set (11.4.1 h).
        let Some((&first, _)) = passels.values().next().and_then(BTreeMap::first_key_value) else { return };
        let sent = self.ddm.regions.sent_regions(self.update_region_set(object, first));
        let info = MessageInfo {
            sender: None,
            timestamp: None,
            preferred_order: OrderType::Receive,
            sent_order: OrderType::Receive,
            retraction: None,
        };
        for (transportation, values) in passels {
            let attributes = values.keys().copied().collect();
            for recipient in self.route_update(None, instance, &attributes) {
                let reflected = recipient.attributes.into_iter().map(|id| (id, values[&id].clone()));
                let conveyed = self
                    .federate(recipient.federate)
                    .filter(|federate| federate.switches.convey_region_designator_sets)
                    .and_then(|_| sent.conveyed());
                let callback = Callback::ReflectAttributeValues(proto::ReflectAttributeValues {
                    object_instance: Some(instance.to_proto()),
                    attribute_values: Some(convert::encode_attribute_values(reflected)),
                    user_supplied_tag: Bytes::new(),
                    transportation_type: Some(transportation.to_proto()),
                    producing_federate: Some(RTI_PRODUCER.to_proto()),
                    optional_sent_regions: conveyed,
                });
                self.deliver_with_regions(recipient.federate, callback, info, &sent);
            }
        }
        if let MomObject::Federate(federate) = subject {
            self.mom_durations_updated(federate, durations.0, durations.1);
        }
    }

    fn register_mom_object(&mut self, instance: ObjectInstanceHandle, class_name: &str, name: String) {
        let fdd = self.fdd();
        let Some(class) = fdd.object_class_by_name(class_name) else { return };
        let mim = standard_mim();
        let Some(standard_class) = mim.object_class_by_name(class_name) else { return };
        let attributes = fdd
            .attributes_of(class)
            .iter()
            .filter_map(|id| {
                let definition = fdd.attribute(*id)?;
                // Compare names; the execution's FDD provides the handles. FOM extensions are unowned.
                let ownership = if mim.attribute_by_name(standard_class, &definition.name).is_some() {
                    AttributeOwnership::owned_by_rti()
                } else {
                    AttributeOwnership::unowned()
                };
                let state = InstanceAttribute {
                    ownership,
                    transportation: definition.transportation.into(),
                    order: definition.order,
                };
                Some(((*id).into(), state))
            })
            .collect();
        self.register_rti_object(instance, class.into(), name, attributes);
    }
}

#[cfg(test)]
mod tests {
    use microrti_fom::Fdd;

    use super::*;

    #[test]
    fn an_update_reflects_only_the_attributes_that_have_a_value() {
        let mut f = Federation::new("F", microrti_core::TimeKind::Float64, Fdd::with_standard_mim());
        let mut join = |name: &str, conn| {
            f.add_federate(Some(name.into()), "test".into(), conn, Vec::new()).expect("join")
        };
        let (a, b) = (join("a", 1), join("b", 2));
        let class_id = f.fdd().object_class_by_name(FEDERATE_CLASS).unwrap();
        let attributes = |f: &Federation, names: &[&str]| -> BTreeSet<AttributeHandle> {
            let fdd = f.fdd();
            names.iter().map(|name| fdd.attribute_by_name(class_id, name).unwrap().into()).collect()
        };
        let federate_class = crate::handles::ObjectClassHandle::from(class_id);
        let wanted = attributes(&f, &["HLAfederateName", "HLAupdatesSent"]);
        f.subscribe_object_class_attributes(b, federate_class, &wanted, true, None).unwrap();
        f.register_mom_federation();
        f.register_mom_federate(a);
        let name = attributes(&f, &["HLAfederateName"]);
        let reflections = |f: &mut Federation| -> Vec<_> {
            f.take_staged_deliveries()
                .into_iter()
                .filter_map(|(conn, callback)| match callback {
                    Callback::ReflectAttributeValues(update) => Some((conn, update)),
                    _ => None,
                })
                .collect()
        };
        assert!(reflections(&mut f).is_empty(), "registration alone reflects nothing");

        f.update_mom_object(MomObject::Federate(a), &["HLAfederateName", "HLAupdatesSent", "NoSuchName"]);
        let updates = reflections(&mut f);
        let [(2, update)] = updates.as_slice() else { panic!("one reflection for b, got {updates:?}") };
        assert_eq!(update.object_instance, Some(federate_instance(a).to_proto()));
        assert_eq!(update.producing_federate, Some(RTI_PRODUCER.to_proto()));
        let values = update.attribute_values.as_ref().unwrap();
        // Both subscribed attributes have a value; the name the class does not have is skipped.
        let reflected: BTreeSet<AttributeHandle> = values
            .attribute_handle_value
            .iter()
            .filter_map(|value| AttributeHandle::from_proto(value.attribute_handle.as_ref()))
            .collect();
        assert_eq!(reflected, wanted);
        assert!(reflected.is_superset(&name));

        // Nothing to say: a name the class does not have, an object that is gone.
        f.update_mom_object(MomObject::Federate(a), &["NoSuchName"]);
        f.update_mom_object(MomObject::Federate(FederateHandle(99)), &["HLAfederateName"]);
        f.update_mom_object(MomObject::Federation, &["HLAfederateName"]);
        assert!(reflections(&mut f).is_empty());
    }
}
