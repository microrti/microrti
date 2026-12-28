//! Update rate reduction (5.1.7, 6.1.13).
//!
//! A federate that subscribes class attributes with an update rate designator gets the updates of the
//! corresponding instance attributes at most at that rate:
//!
//! * an attribute that travels with a best-effort transportation type is left out of a Reflect
//!   Attribute Values † when the federate got a value of that instance attribute less than `1 / rate`
//!   seconds ago;
//! * an attribute that travels with a reliable transportation type is always delivered;
//! * the transportation type that counts is the one of the passel, so a changed transportation type
//!   (6.25) applies from the next update on.
//!
//! The decision is taken per receiving federate and per instance attribute when the RTI releases
//! the callback from the time manager, after subscription filtering. The attributes left in a passel
//! are still delivered together (6.1.12). A queued passel uses the sender's regions at send time.
//!
//! # Clock
//!
//! The engine reads no clock. Wall-clock time is the sum of the intervals between the instants given
//! to `Rti::tick` since the federation execution exists ([`Federation::advance_wall_clock`]); between
//! two ticks no time passes. The rate a federate observes is therefore never above the subscribed rate
//! and never above the tick rate of the host.
//!
//! # Federation save and restore
//!
//! [`UpdateRateState`] is serialized with the rest of the federation execution, but a federation
//! restore (4.27 to 4.33) does not roll it back: wall-clock time does not go back, and what a federate
//! really got, and when, is not undone by restoring an earlier state. The clock and the last deliveries
//! of the running federation execution go on ([`Federation::keep_wall_clock_of`]): each joined federate
//! keeps its record under the handle of the saved federate it takes over, for the object instances that
//! federate knows in the restored state. The saved clock and the saved deliveries are not used. A
//! snapshot that is restored into a federation execution that delivered nothing yet starts without a
//! record, so the first update of every instance attribute is delivered.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;
use serde::{Deserialize, Serialize};

use super::Federation;
use super::federate::Federate;
use super::objects::{ObjectInstance, visited};
use super::scope::subscriptions_for_update;
use crate::handles::{AttributeHandle, FederateHandle, ObjectInstanceHandle, TransportationTypeHandle};
use crate::regions::SentRegions;

/// The wall clock of a federation execution and when each federate last got a value of an instance
/// attribute it subscribes with a reduced update rate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UpdateRateState {
    clock: Duration,
    last_delivery:
        BTreeMap<FederateHandle, BTreeMap<ObjectInstanceHandle, BTreeMap<AttributeHandle, Duration>>>,
}

impl UpdateRateState {
    fn last(
        &self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) -> Option<Duration> {
        self.last_delivery.get(&federate)?.get(&instance)?.get(&attribute).copied()
    }

    fn record(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) {
        let clock = self.clock;
        self.last_delivery.entry(federate).or_default().entry(instance).or_default().insert(attribute, clock);
    }

    fn forget(
        &mut self,
        federate: FederateHandle,
        instance: ObjectInstanceHandle,
        attribute: AttributeHandle,
    ) {
        let Some(instances) = self.last_delivery.get_mut(&federate) else { return };
        if let Some(attributes) = instances.get_mut(&instance) {
            attributes.remove(&attribute);
            if attributes.is_empty() {
                instances.remove(&instance);
            }
        }
        if instances.is_empty() {
            self.last_delivery.remove(&federate);
        }
    }

    /// A federate does not know an object instance any more (6.17, 6.18).
    pub(crate) fn forget_known(&mut self, federate: FederateHandle, instance: ObjectInstanceHandle) {
        if let Some(instances) = self.last_delivery.get_mut(&federate) {
            instances.remove(&instance);
            if instances.is_empty() {
                self.last_delivery.remove(&federate);
            }
        }
    }

    /// The object instance left the federation execution (6.16): nothing is kept about it.
    pub(crate) fn forget_instance(&mut self, instance: ObjectInstanceHandle) {
        self.last_delivery.retain(|_, instances| {
            instances.remove(&instance);
            !instances.is_empty()
        });
    }

    /// Keeps what was delivered to the federates about the object instances for which `keep` answers
    /// true: a resigned federate leaves nothing behind.
    pub(crate) fn retain(&mut self, keep: impl Fn(FederateHandle, ObjectInstanceHandle) -> bool) {
        for (federate, instances) in &mut self.last_delivery {
            instances.retain(|instance, _| {
                visited();
                keep(*federate, *instance)
            });
        }
        self.last_delivery.retain(|_, instances| !instances.is_empty());
    }

    /// The same clock and the same deliveries with the federate handles after a federation restore:
    /// `takeovers` maps the handle of each joined federate to the handle of the saved federate it
    /// takes over. What was delivered to a federate that takes nobody over is dropped.
    fn renamed(&self, takeovers: &BTreeMap<FederateHandle, FederateHandle>) -> Self {
        let last_delivery = self
            .last_delivery
            .iter()
            .filter_map(|(federate, instances)| Some((*takeovers.get(federate)?, instances.clone())))
            .collect();
        Self { clock: self.clock, last_delivery }
    }
}

impl Federation {
    /// Federation restore: `self` is the saved state that is about to replace `running`. Its
    /// wall-clock based bookkeeping becomes the one of the running federation execution (see the
    /// module documentation): the clock goes on, and so does what each joined federate got and when,
    /// under the handle of the saved federate it takes over (`takeovers`: handle before the restore,
    /// handle after it) and for the object instances that federate knows in the saved state.
    pub(crate) fn keep_wall_clock_of(
        &mut self,
        running: &Federation,
        takeovers: impl IntoIterator<Item = (FederateHandle, FederateHandle)>,
    ) {
        let mut kept = running.update_rates.renamed(&takeovers.into_iter().collect());
        let federates = &self.federates;
        kept.retain(|federate, instance| {
            federates.get(&federate).is_some_and(|state| state.known.contains(instance))
        });
        self.update_rates = kept;
    }
}

impl Federation {
    /// The wall-clock time of the federation execution: the sum of the tick intervals so far.
    pub(crate) fn wall_clock(&self) -> Duration {
        self.update_rates.clock
    }

    /// Wall-clock time passes: called by `Rti::tick` with the time since the previous tick.
    pub(crate) fn advance_wall_clock(&mut self, elapsed: Duration) {
        self.update_rates.clock = self.update_rates.clock.saturating_add(elapsed);
    }

    /// The reduced update rate, in updates per second, at which a federate is subscribed to an
    /// instance attribute at its known class of the object instance: the highest rate of its
    /// subscriptions in effect (without regions, or with regions that overlap the update regions),
    /// `None` (no reduction) as soon as one of them has the default rate. Also the answer of Get Update
    /// Rate Value For Attribute (10.12).
    pub(crate) fn reduced_update_rate(
        &self,
        federate: &Federate,
        object: &ObjectInstance,
        attribute: AttributeHandle,
    ) -> Option<f64> {
        self.reduced_update_rate_for(federate, object, attribute, None)
    }

    fn reduced_update_rate_for(
        &self,
        federate: &Federate,
        object: &ObjectInstance,
        attribute: AttributeHandle,
        sent: Option<&SentRegions>,
    ) -> Option<f64> {
        let class = federate.known.class_of(object.handle())?;
        let mut maximum: Option<f64> = None;
        for subscription in subscriptions_for_update(self, object, attribute, federate, class, sent) {
            let rate = self.update_rate_of(subscription.update_rate)?;
            maximum = Some(maximum.map_or(rate, |highest| highest.max(rate)));
        }
        maximum.filter(|rate| rate.is_finite() && *rate > 0.0)
    }

    /// Throttles a reflection after it passes the time and subscription gates. Other callbacks pass
    /// unchanged. A reflection with no surviving attributes is not emitted.
    pub(super) fn apply_reflection_rate(
        &mut self,
        recipient: FederateHandle,
        callback: &mut Callback,
        sent: Option<&SentRegions>,
    ) -> bool {
        let (instance, transportation, values) = match callback {
            Callback::ReflectAttributeValues(message) => {
                (&message.object_instance, &message.transportation_type, &mut message.attribute_values)
            }
            Callback::ReflectAttributeValuesWithTime(message) => {
                (&message.object_instance, &message.transportation_type, &mut message.attribute_values)
            }
            _ => return true,
        };
        let (Some(instance), Some(transportation), Some(values)) = (
            ObjectInstanceHandle::from_proto(instance.as_ref()),
            TransportationTypeHandle::from_proto(transportation.as_ref()),
            values.as_mut(),
        ) else {
            return true;
        };
        let mut handle = |value: &proto::AttributeHandleValue| {
            AttributeHandle::from_proto(value.attribute_handle.as_ref())
        };
        let attributes = values.attribute_handle_value.iter().filter_map(&mut handle).collect();
        let delivered = self.reduce_update_rate(recipient, instance, attributes, transportation, sent);
        values.attribute_handle_value.retain(|value| handle(value).is_some_and(|h| delivered.contains(&h)));
        !values.attribute_handle_value.is_empty()
    }

    /// Applies update rate reduction (6.1.13) to the attributes of one passel that `recipient` is about
    /// to reflect and returns the ones to deliver. An attribute of a best-effort passel is dropped when
    /// the federate got a value of it less than `1 / rate` seconds ago; every delivery of an attribute
    /// with a reduced rate is remembered, reliable or not.
    pub(crate) fn reduce_update_rate(
        &mut self,
        recipient: FederateHandle,
        instance: ObjectInstanceHandle,
        attributes: BTreeSet<AttributeHandle>,
        transportation: TransportationTypeHandle,
        sent: Option<&SentRegions>,
    ) -> BTreeSet<AttributeHandle> {
        let (Some(federate), Some(object)) = (self.federates.get(&recipient), self.objects.get(instance))
        else {
            return attributes;
        };
        let reliable = self.fdd.transportation(transportation.into()).is_none_or(|t| t.reliable);
        let rates: Vec<(AttributeHandle, Option<f64>)> = attributes
            .into_iter()
            .map(|attribute| (attribute, self.reduced_update_rate_for(federate, object, attribute, sent)))
            .collect();
        let now = self.update_rates.clock;
        let mut delivered = BTreeSet::new();
        for (attribute, rate) in rates {
            let Some(rate) = rate else {
                self.update_rates.forget(recipient, instance, attribute);
                delivered.insert(attribute);
                continue;
            };
            let too_early = self
                .update_rates
                .last(recipient, instance, attribute)
                .is_some_and(|last| now >= last && (now - last).as_secs_f64() * rate < 1.0);
            if too_early && !reliable {
                continue;
            }
            self.update_rates.record(recipient, instance, attribute);
            delivered.insert(attribute);
        }
        delivered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    #[test]
    fn best_effort_is_reduced_and_reliable_is_not() {
        let (mut f, [a, b, c]) = restaurant();
        let soda = class(&f, "Food.Drink.Soda");
        let both = attributes(&f, soda, &["NumberCups", "Flavor"]);
        let cups = attributes(&f, soda, &["NumberCups"]);
        let flavor = attributes(&f, soda, &["Flavor"]);
        let reliable: TransportationTypeHandle =
            f.fdd().transportation_by_name("HLAreliable").unwrap().into();
        let best_effort: TransportationTypeHandle =
            f.fdd().transportation_by_name("HLAbestEffort").unwrap().into();
        // b: NumberCups at 5 Hz, Flavor at the default rate. c: both at the default rate.
        f.subscribe_object_class_attributes(b, soda, &cups, true, Some("Medium")).unwrap();
        f.subscribe_object_class_attributes(b, soda, &flavor, true, None).unwrap();
        f.subscribe_object_class_attributes(c, soda, &both, true, None).unwrap();
        let instance = registered(&mut f, a, "Food.Drink.Soda", &["NumberCups", "Flavor"]);
        let reduce = |f: &mut Federation, to, transportation| {
            f.reduce_update_rate(to, instance, both.clone(), transportation, None)
        };

        assert_eq!(reduce(&mut f, b, best_effort), both, "the first value");
        assert_eq!(reduce(&mut f, b, best_effort), flavor, "no time has passed");
        assert_eq!(reduce(&mut f, c, best_effort), both, "c has no reduction");
        f.advance_wall_clock(Duration::from_millis(199));
        assert_eq!(reduce(&mut f, b, best_effort), flavor, "1 ms too early");
        assert_eq!(reduce(&mut f, b, reliable), both, "reliable is never dropped");
        f.advance_wall_clock(Duration::from_millis(199));
        assert_eq!(reduce(&mut f, b, best_effort), flavor, "counted from the reliable delivery");
        f.advance_wall_clock(Duration::from_millis(1));
        assert_eq!(reduce(&mut f, b, best_effort), both, "exactly 1 / rate later");

        // Without reduction nothing is remembered; neither is it for a federate that resigned.
        assert!(!f.update_rates.last_delivery.contains_key(&c));
        f.subscribe_object_class_attributes(b, soda, &cups, true, None).unwrap();
        assert_eq!(reduce(&mut f, b, best_effort), both);
        assert_eq!(f.update_rates.last_delivery, BTreeMap::new());
        assert_eq!(f.update_rates.clock, Duration::from_millis(399));
    }

    #[test]
    fn what_was_delivered_is_forgotten_with_the_instance() {
        let mut state = UpdateRateState::default();
        let (b, c) = (FederateHandle(2), FederateHandle(3));
        let (one, two) = (ObjectInstanceHandle(1), ObjectInstanceHandle(2));
        for (federate, instance) in [(b, one), (b, two), (c, one)] {
            state.record(federate, instance, AttributeHandle(7));
        }
        state.forget_known(b, one);
        assert_eq!(state.last(b, one, AttributeHandle(7)), None);
        assert_eq!(state.last(b, two, AttributeHandle(7)), Some(Duration::ZERO));
        state.forget_instance(one);
        assert!(!state.last_delivery.contains_key(&c));
        state.retain(|federate, _| federate != b);
        assert_eq!(state, UpdateRateState::default());
    }

    #[test]
    fn a_restore_keeps_the_running_clock_and_the_deliveries_under_the_new_handles() {
        // Saved: a owns an instance that b knows. The saved record says b got a value at 0 ms.
        let (mut saved, [a, b, c]) = restaurant();
        let soda = class(&saved, "Food.Drink.Soda");
        let cups = attributes(&saved, soda, &["NumberCups"]);
        let cup = *cups.first().unwrap();
        saved.subscribe_object_class_attributes(b, soda, &cups, true, Some("Medium")).unwrap();
        let instance = registered(&mut saved, a, "Food.Drink.Soda", &["NumberCups"]);
        saved.update_rates.record(b, instance, cup);
        saved.advance_wall_clock(Duration::from_millis(50));

        // Running, later: the federate with the handle of c got values of the instance and of another
        // one the saved state does not have; the one with the handle of a got a value too, and the one
        // with the handle of b still has its record of 0 ms.
        let mut running = saved.clone();
        running.advance_wall_clock(Duration::from_secs(60));
        let other = ObjectInstanceHandle(99);
        running.update_rates.record(c, instance, cup);
        running.update_rates.record(c, other, cup);
        running.update_rates.record(a, instance, cup);

        // The restore: the federate that is c takes over the saved b, the one that is b the saved a,
        // and the one that is a the saved c, which does not know the instance.
        saved.keep_wall_clock_of(&running, [(c, b), (b, a), (a, c)]);
        let at = Duration::from_millis(60_050);
        assert_eq!(saved.update_rates.clock, at, "the running clock, not the saved one");
        assert_eq!(saved.update_rates.last(b, instance, cup), Some(at), "what the running c got");
        assert_eq!(saved.update_rates.last(b, other, cup), None, "the saved b does not know that instance");
        assert_eq!(saved.update_rates.last(a, instance, cup), Some(Duration::ZERO), "from the running b");
        assert_eq!(saved.update_rates.last(c, instance, cup), None, "the saved c does not know the instance");
        assert_eq!(saved.update_rates.last_delivery.len(), 2);

        // A federate that takes nobody over leaves nothing behind.
        saved.keep_wall_clock_of(&running, [(c, b)]);
        assert_eq!(saved.update_rates.last_delivery.keys().copied().collect::<Vec<_>>(), [b]);
    }
}
