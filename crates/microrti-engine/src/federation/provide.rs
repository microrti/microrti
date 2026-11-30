//! Soliciting attribute values: Request Attribute Value Update (6.21), Provide Attribute Value
//! Update † (6.22) and the Auto-Provide Switch (6.1.9).
//!
//! [`Federation::solicit_updates`] is the one place that sends Provide Attribute Value Update †: one
//! callback per object instance and owning federate, with all solicited attributes that federate owns
//! of the instance. Unowned attributes are solicited from nobody. Explicit requests for attributes
//! owned by the RTI are forwarded to MOM, which supplies their values itself (clause 11).
//!
//! Auto provide: while the Auto-Provide Switch is enabled, every instance attribute that comes into
//! scope for a federate is solicited from its owner, with an empty user-supplied tag and once per
//! evaluation, however many federates it came into scope for. This is the last step of
//! [`Federation::reevaluate_object_advisories`]; it does not depend on the Attribute Scope Advisory
//! Switch of anybody.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::Federation;
use super::delivery::DeliveryClass;
use super::ownership::Owner;
use super::scope::InstanceAttributes;
use crate::convert;
use crate::handles::{AttributeHandle, FederateHandle, ObjectClassHandle, ObjectInstanceHandle};

impl Federation {
    /// Asks the owners of the `wanted` instance attributes for their current values with Provide
    /// Attribute Value Update † (6.22). `requester` is the federate that asked, which is not solicited
    /// for the attributes it owns itself (6.21); `None` when the RTI solicits (auto provide).
    pub(crate) fn solicit_updates(
        &mut self,
        requester: Option<FederateHandle>,
        wanted: &InstanceAttributes,
        tag: &Bytes,
    ) {
        let mut solicited: BTreeMap<(ObjectInstanceHandle, FederateHandle), BTreeSet<AttributeHandle>> =
            BTreeMap::new();
        let mut mom = InstanceAttributes::new();
        for (instance, attributes) in wanted {
            let Some(object) = self.objects.get(*instance) else { continue };
            for attribute in attributes {
                let Some(state) = object.attributes.get(attribute) else { continue };
                match state.ownership.owner() {
                    Owner::Federate(owner) if Some(owner) != requester => {
                        solicited.entry((*instance, owner)).or_default().insert(*attribute);
                    }
                    Owner::Rti if requester.is_some() => {
                        mom.entry(*instance).or_default().insert(*attribute);
                    }
                    _ => {}
                }
            }
        }
        for ((instance, owner), attributes) in solicited {
            let callback = Callback::ProvideAttributeValueUpdate(proto::ProvideAttributeValueUpdate {
                object_instance: Some(instance.to_proto()),
                attributes: Some(convert::encode_handle_set(attributes)),
                user_supplied_tag: tag.clone(),
            });
            self.deliver(owner, callback, DeliveryClass::Callback);
        }
        for (instance, wanted) in mom {
            self.provide_mom_values(instance, &wanted);
        }
    }

    /// Request Attribute Value Update (6.21) for one object instance.
    pub(crate) fn request_instance_attribute_value_update(
        &mut self,
        requester: FederateHandle,
        instance: ObjectInstanceHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
    ) {
        let wanted = InstanceAttributes::from([(instance, attributes.clone())]);
        self.solicit_updates(Some(requester), &wanted, tag);
    }

    /// Request Attribute Value Update (6.21) for an object class: every object instance that is
    /// registered at the class or at a subclass of it, whether the requester knows it or not.
    pub(crate) fn request_class_attribute_value_update(
        &mut self,
        requester: FederateHandle,
        class: ObjectClassHandle,
        attributes: &BTreeSet<AttributeHandle>,
        tag: &Bytes,
    ) {
        let wanted: InstanceAttributes = self
            .objects
            .iter()
            .filter(|object| self.fdd.is_object_class_or_subclass(object.class().into(), class.into()))
            .map(|object| (object.handle(), attributes.clone()))
            .collect();
        self.solicit_updates(Some(requester), &wanted, tag);
    }

    /// Auto provide (6.1.9): solicits the instance attributes that came into scope for some federate,
    /// when the Auto-Provide Switch is enabled.
    pub(crate) fn auto_provide(&mut self, entered: &InstanceAttributes) {
        if self.switches.auto_provide && !entered.is_empty() {
            self.solicit_updates(None, entered, &Bytes::new());
        }
    }

    /// Sets the Auto-Provide Switch (6.1.9; MOM interaction `HLAsetSwitches`). When the switch becomes
    /// enabled, every instance attribute that is in scope for some federate is solicited from its
    /// owner.
    #[cfg_attr(not(test), allow(dead_code))] // called by MOM (clause 11)
    pub(crate) fn set_auto_provide_switch(&mut self, enabled: bool) {
        let was_enabled = std::mem::replace(&mut self.switches.auto_provide, enabled);
        if enabled && !was_enabled {
            let in_scope = self.scope.everything_in_scope();
            self.solicit_updates(None, &in_scope, &Bytes::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::scope::tests::staged;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    #[test]
    fn enabling_auto_provide_solicits_everything_in_scope() {
        let (mut f, [a, b, c]) = restaurant();
        f.switches.auto_provide = false;
        let soda = class(&f, "Food.Drink.Soda");
        let drink = class(&f, "Food.Drink");
        let cups = attributes(&f, drink, &["NumberCups"]);
        let flavor = attributes(&f, soda, &["Flavor"]);
        let (cup, taste) = (cups.first().unwrap().0, flavor.first().unwrap().0);
        // a and c each own one attribute of two instances; b has both in scope, c only NumberCups.
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).unwrap();
        f.subscribe_object_class_attributes(b, soda, &flavor, true, None).unwrap();
        f.subscribe_object_class_attributes(c, drink, &cups, false, None).unwrap();
        let first = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        let second = registered(&mut f, c, "Food.Drink.Soda", &["Flavor"]);
        let provided = |f: &mut Federation| -> Vec<_> {
            staged(f).into_iter().filter(|(_, what, _)| *what == "provide").collect()
        };
        assert_eq!(provided(&mut f), [], "the switch is disabled");

        f.set_auto_provide_switch(true);
        assert_eq!(
            provided(&mut f),
            [(1, "provide", vec![cup]), (3, "provide", vec![taste])],
            "once per owner and instance, whatever the number of federates that have it in scope"
        );
        f.set_auto_provide_switch(true);
        assert_eq!(provided(&mut f), [], "the switch did not change");
        f.set_auto_provide_switch(false);
        assert_eq!(provided(&mut f), []);
        assert!(f.scope.is_in_scope(c, first, AttributeHandle(cup)));
        assert!(f.scope.is_in_scope(b, second, AttributeHandle(taste)));
    }

    #[test]
    fn a_request_reaches_every_owner_but_the_requester() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let food = class(&f, "Food");
        let both = attributes(&f, soda, &["NumberCups", "Flavor"]);
        let (cup, taste) = (both.first().unwrap().0, both.last().unwrap().0);
        let first = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups"]);
        let second = registered(&mut f, b, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        staged(&mut f);
        let tag = Bytes::from_static(b"why");
        // By instance: Flavor of the first instance is unowned and solicited from nobody.
        f.request_instance_attribute_value_update(c, first, &both, &tag);
        assert_eq!(staged(&mut f), [(1, "provide", vec![cup])]);
        f.request_instance_attribute_value_update(a, first, &both, &tag);
        assert_eq!(staged(&mut f), [], "the requester owns what it asks for");
        // By class: the instances of the subclasses too, known to the requester or not.
        let privilege = BTreeSet::from([f.privilege_to_delete().unwrap()]);
        f.request_class_attribute_value_update(c, food, &privilege, &tag);
        let delete = privilege.first().unwrap().0;
        assert_eq!(staged(&mut f), [(1, "provide", vec![delete]), (2, "provide", vec![delete])]);
        f.request_class_attribute_value_update(a, soda, &both, &tag);
        assert_eq!(staged(&mut f), [(2, "provide", vec![cup, taste])]);
        assert!(f.objects.get(second).is_some());
    }
}
