//! The requests about one joined federate and their reports (11.3 b, c; Tables 7, 9, 18 and 20):
//! `HLAmanager.HLAfederate.HLArequest.*` answered with `HLAmanager.HLAfederate.HLAreport.*`.
//!
//! A report is sent in receive order, without timestamp or tag (11.4.1 g), with a region that is the
//! point of the reported federate on the `HLAfederate` dimension (11.4.1 j), and for the service
//! invocation report also the point of the service group (11.4.1 i):
//! `Federation::send_federate_report` (`exceptions.rs`). A NULL response (11.4.1 d) carries the parameters Table 20
//! keeps for it; a list without content is a zero-length array.
//!
//! A request the RTI cannot answer is a fault (`parameters.rs`), reported with `HLAreportMOMexception`:
//! a parameter that is missing or cannot be decoded as a parameter error, a federate that is not joined
//! or a FOM module the federate did not supply as an exception.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use microrti_encoding::fom::Value;

use super::federate_object::{CountsBy, count_value};
use super::interactions::ReportValue;
use super::parameters::{Decoded, Fault, MODULE_INDICATOR, Received};
use crate::federation::Federation;
use crate::handles::{
    AttributeHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle, ObjectInstanceHandle,
    TransportationTypeHandle,
};

/// Name prefix of the request classes this module receives.
pub(super) const FEDERATE_REQUEST: &str = "HLAinteractionRoot.HLAmanager.HLAfederate.HLArequest.";

const COUNT: &str = "HLAcount";
const OBJECT_CLASS: &str = "HLAobjectClassHandle";
const ATTRIBUTES: &str = "HLAattributeHandleList";
const INTERACTIONS: &str = "HLAinteractionClassHandleList";
const CLASS_COUNTS: &str = "HLAobjectClassBasedCounts";
const INTERACTION_COUNTS: &str = "HLAinteractionCounts";
const TRANSPORTATION: &str = "HLAtransportationTypeHandle";

fn handle_value(octets: Bytes) -> Value {
    Value::handle(octets.to_vec())
}

fn handle_list<H>(handles: impl IntoIterator<Item = H>, encode: impl Fn(H) -> Bytes) -> Value {
    Value::array(handles.into_iter().map(|handle| handle_value(encode(handle))))
}

fn attribute_list(attributes: impl IntoIterator<Item = AttributeHandle>) -> Value {
    handle_list(attributes, AttributeHandle::encode)
}

fn interaction_list(classes: impl IntoIterator<Item = InteractionClassHandle>) -> Value {
    handle_list(classes, InteractionClassHandle::encode)
}

fn class_counts(counts: impl IntoIterator<Item = (ObjectClassHandle, u64)>) -> Value {
    Value::array(counts.into_iter().map(|(class, count)| {
        Value::record([("HLAobjectClass", handle_value(class.encode())), ("HLAcount", count_value(count))])
    }))
}

fn interaction_counts(counts: impl IntoIterator<Item = (InteractionClassHandle, u64)>) -> Value {
    Value::array(counts.into_iter().map(|(class, count)| {
        Value::record([
            ("HLAinteractionClass", handle_value(class.encode())),
            ("HLAinteractionCount", count_value(count)),
        ])
    }))
}

/// Receives an interaction of a class below `HLAmanager.HLAfederate.HLArequest`. A subclass a FOM
/// module added is promoted to the predefined class and its extension parameters are ignored (11.3.1 b).
pub(super) fn receive(federation: &mut Federation, received: &Received) -> Decoded<()> {
    // Not a predefined request class: the RTI ignores it (11.3.1 c).
    let Some(request) = received.leaf(FEDERATE_REQUEST) else { return Ok(()) };
    let subject = federation.mom_subject(received)?;
    match request {
        "HLArequestPublications" => federation.report_publications(subject),
        "HLArequestSubscriptions" => federation.report_subscriptions(subject),
        "HLArequestObjectInstancesThatCanBeDeleted" => {
            let counts = class_counts(federation.deletable_instances(subject));
            let values = vec![("HLAobjectInstanceCounts", CLASS_COUNTS, counts)];
            federation.send_federate_report(
                "HLAreportObjectInstancesThatCanBeDeleted",
                subject,
                None,
                values,
            );
        }
        "HLArequestObjectInstancesUpdated" => {
            federation.report_instance_counts(subject, "HLAreportObjectInstancesUpdated", true);
        }
        "HLArequestObjectInstancesReflected" => {
            federation.report_instance_counts(subject, "HLAreportObjectInstancesReflected", false);
        }
        "HLArequestUpdatesSent" => federation.report_class_counts(subject, "HLAreportUpdatesSent"),
        "HLArequestReflectionsReceived" => {
            federation.report_class_counts(subject, "HLAreportReflectionsReceived");
        }
        "HLArequestInteractionsSent" => {
            federation.report_interaction_counts(subject, "HLAreportInteractionsSent");
        }
        "HLArequestInteractionsReceived" => {
            federation.report_interaction_counts(subject, "HLAreportInteractionsReceived");
        }
        "HLArequestDirectedInteractionsSent" => {
            federation.report_interaction_counts(subject, "HLAreportDirectedInteractionsSent");
        }
        "HLArequestDirectedInteractionsReceived" => {
            federation.report_interaction_counts(subject, "HLAreportDirectedInteractionsReceived");
        }
        "HLArequestObjectInstanceInformation" => {
            const INSTANCE: &str = "HLAobjectInstance";
            let octets = received.octets(INSTANCE)?;
            let instance = ObjectInstanceHandle::decode(&octets).ok_or_else(|| {
                Fault::Parameter(format!("parameter {INSTANCE} has {} octets", octets.len()))
            })?;
            federation.report_object_instance_information(subject, instance);
        }
        "HLArequestFOMmoduleData" => {
            let number = received.module_indicator()?;
            let xml = federation.mom_module_data(federation.federate_module_designators(subject), number)?;
            let values = vec![
                (MODULE_INDICATOR, "HLAindex", Value::integer(number)),
                ("HLAFOMmoduleData", "HLAunicodeString", Value::string(xml)),
            ];
            federation.send_federate_report("HLAreportFOMmoduleData", subject, None, values);
        }
        _ => {}
    }
    Ok(())
}

impl Federation {
    /// Hook of `receive_mom_interaction` for every class below `HLAmanager.HLAfederate`: the joined
    /// federate the `HLAfederate` parameter of a received interaction names, if it names one.
    pub(super) fn mom_interaction_subject(&self, received: &Received) -> Option<FederateHandle> {
        if !received.class().starts_with("HLAinteractionRoot.HLAmanager.HLAfederate.") {
            return None;
        }
        self.mom_subject(received).ok()
    }

    /// The `HLAFOMmoduleDesignatorList` of a federate: the designators it supplied, each once, in the
    /// order it supplied them. The one list behind the attribute and behind `HLArequestFOMmoduleData`.
    pub(super) fn federate_module_designators(&self, subject: FederateHandle) -> Vec<&str> {
        let mut listed = BTreeSet::new();
        let modules = self.federate(subject).map(|federate| federate.fom_modules()).unwrap_or_default();
        modules.iter().map(String::as_str).filter(|module| listed.insert(*module)).collect()
    }

    /// `HLArequestPublications`: one `HLAreportObjectClassPublication` per published object class, one
    /// `HLAreportInteractionPublication`, one `HLAreportDirectedInteractionPublication` per object
    /// class with published directed interactions; a NULL response where there is nothing.
    fn report_publications(&mut self, subject: FederateHandle) {
        let Some(federate) = self.federate(subject) else { return };
        let declarations = &federate.declarations;
        let classes: Vec<_> = declarations
            .published_classes()
            .map(|class| (class, declarations.published_attributes(class)))
            .collect();
        let interactions: Vec<_> = declarations.published_interactions().collect();
        let directed: Vec<(ObjectClassHandle, Vec<InteractionClassHandle>)> = declarations
            .directed_publications()
            .map(|(class, interactions)| (class, interactions.iter().copied().collect()))
            .collect();

        const CLASS_REPORT: &str = "HLAreportObjectClassPublication";
        let number = count_value(classes.len() as u64);
        if classes.is_empty() {
            let null = vec![("HLAnumberOfClasses", COUNT, number.clone())];
            self.send_federate_report(CLASS_REPORT, subject, None, null);
        }
        for (class, attributes) in classes {
            let values = vec![
                ("HLAnumberOfClasses", COUNT, number.clone()),
                ("HLAobjectClass", OBJECT_CLASS, handle_value(class.encode())),
                ("HLAattributeList", ATTRIBUTES, attribute_list(attributes)),
            ];
            self.send_federate_report(CLASS_REPORT, subject, None, values);
        }
        let values = vec![("HLAinteractionClassList", INTERACTIONS, interaction_list(interactions))];
        self.send_federate_report("HLAreportInteractionPublication", subject, None, values);
        self.report_directed(subject, "HLAreportDirectedInteractionPublication", directed);
    }

    /// The directed interaction reports of publications and subscriptions have the same parameters.
    fn report_directed(
        &mut self,
        subject: FederateHandle,
        report: &str,
        directed: Vec<(ObjectClassHandle, Vec<InteractionClassHandle>)>,
    ) {
        let number = count_value(directed.len() as u64);
        if directed.is_empty() {
            let values = vec![
                ("HLAnumberOfClasses", COUNT, number),
                ("HLAinteractionClassList", INTERACTIONS, interaction_list([])),
            ];
            return self.send_federate_report(report, subject, None, values);
        }
        for (class, interactions) in directed {
            let values = vec![
                ("HLAnumberOfClasses", COUNT, number.clone()),
                ("HLAobjectClass", OBJECT_CLASS, handle_value(class.encode())),
                ("HLAinteractionClassList", INTERACTIONS, interaction_list(interactions)),
            ];
            self.send_federate_report(report, subject, None, values);
        }
    }

    /// `HLArequestSubscriptions`: one `HLAreportObjectClassSubscription` per combination of object class
    /// and active or passive nature, one `HLAreportInteractionSubscription`, one
    /// `HLAreportDirectedInteractionSubscription` per object class with subscribed directed
    /// interactions. Subscriptions with regions count like the others (clause 9); an attribute or an
    /// interaction class subscribed with regions is active when one of its regions is.
    fn report_subscriptions(&mut self, subject: FederateHandle) {
        let Some(federate) = self.federate(subject) else { return };
        let declarations = &federate.declarations;
        // Key: class, then passive (so that the active combination of a class comes first).
        type Combination<'a> = (BTreeSet<AttributeHandle>, Vec<Option<&'a str>>);
        let mut combinations: BTreeMap<(ObjectClassHandle, bool), Combination<'_>> = BTreeMap::new();
        let plain = declarations.object_subscriptions().flat_map(|(class, attributes)| {
            attributes.iter().map(move |(attribute, subscription)| {
                (class, *attribute, subscription.active, subscription.update_rate.as_deref())
            })
        });
        let with_regions = self.ddm.attribute_subscriptions_of(subject).flat_map(|(class, attributes)| {
            attributes.iter().map(move |(attribute, subscription)| {
                (class, *attribute, subscription.regions.has_active(), subscription.update_rate.as_deref())
            })
        });
        for (class, attribute, active, update_rate) in plain.chain(with_regions) {
            let combination = combinations.entry((class, !active)).or_default();
            combination.0.insert(attribute);
            combination.1.push(update_rate);
        }
        let classes: Vec<_> = combinations
            .into_iter()
            .map(|((class, passive), (attributes, rates))| {
                (class, !passive, self.maximum_update_rate(&rates).to_owned(), attributes)
            })
            .collect();
        let mut interactions: BTreeMap<InteractionClassHandle, bool> = BTreeMap::new();
        let plain = declarations.interaction_subscriptions().map(|(class, s)| (class, s.active));
        let with_regions = self
            .ddm
            .interaction_subscriptions_of(subject)
            .map(|(class, regions)| (class, regions.has_active()));
        for (class, active) in plain.chain(with_regions) {
            *interactions.entry(class).or_default() |= active;
        }
        let directed: Vec<(ObjectClassHandle, Vec<InteractionClassHandle>)> = declarations
            .directed_subscriptions()
            .map(|(class, interactions)| (class, interactions.collect()))
            .collect();

        const CLASS_REPORT: &str = "HLAreportObjectClassSubscription";
        let number = count_value(classes.len() as u64);
        if classes.is_empty() {
            let null = vec![("HLAnumberOfClasses", COUNT, number.clone())];
            self.send_federate_report(CLASS_REPORT, subject, None, null);
        }
        for (class, active, rate, attributes) in classes {
            let values = vec![
                ("HLAnumberOfClasses", COUNT, number.clone()),
                ("HLAobjectClass", OBJECT_CLASS, handle_value(class.encode())),
                ("HLAactive", "HLAboolean", Value::enumerator_value(i32::from(active))),
                ("HLAmaxUpdateRate", "HLAupdateRateName", Value::string(rate)),
                ("HLAattributeList", ATTRIBUTES, attribute_list(attributes)),
            ];
            self.send_federate_report(CLASS_REPORT, subject, None, values);
        }
        let pairs = Value::array(interactions.into_iter().map(|(class, active)| {
            Value::record([
                ("HLAinteractionClass", handle_value(class.encode())),
                ("HLAactive", Value::enumerator_value(i32::from(active))),
            ])
        }));
        let values = vec![("HLAinteractionClassList", "HLAinteractionSubList", pairs)];
        self.send_federate_report("HLAreportInteractionSubscription", subject, None, values);
        self.report_directed(subject, "HLAreportDirectedInteractionSubscription", directed);
    }

    /// The name of the highest update rate among the designators of a combination. An attribute
    /// subscribed without designator has the default update rate, which reduces nothing: the answer is
    /// then the empty name.
    fn maximum_update_rate<'a>(&self, rates: &[Option<&'a str>]) -> &'a str {
        let mut maximum: Option<(&str, f64)> = None;
        for rate in rates {
            let Some(name) = rate else { return "" };
            let value = self.fdd().update_rate_value(name).unwrap_or(f64::INFINITY);
            if maximum.is_none_or(|(_, highest)| value > highest) {
                maximum = Some((name, value));
            }
        }
        maximum.map_or("", |(name, _)| name)
    }

    /// `HLAreportObjectInstancesUpdated` or `HLAreportObjectInstancesReflected`: the object instances
    /// the federate has updated or reflected, counted by registered class.
    fn report_instance_counts(&mut self, subject: FederateHandle, report: &str, updated: bool) {
        let mut counts: BTreeMap<ObjectClassHandle, u64> = BTreeMap::new();
        if let Some(record) = self.mom_federates.get(subject) {
            let instances = if updated { &record.instances_updated } else { &record.instances_reflected };
            for class in instances.values() {
                *counts.entry(*class).or_default() += 1;
            }
        }
        let values = vec![("HLAobjectInstanceCounts", CLASS_COUNTS, class_counts(counts))];
        self.send_federate_report(report, subject, None, values);
    }

    /// The transportation types of the FDD: the reports with counts are sent once for each.
    fn transportation_types(&self) -> Vec<TransportationTypeHandle> {
        let fdd = self.fdd();
        let named = fdd.transportations().iter().filter_map(|t| fdd.transportation_by_name(&t.name));
        named.map(Into::into).collect()
    }

    /// `HLAreportUpdatesSent` or `HLAreportReflectionsReceived`: per transportation type, the counts by
    /// registered class; an empty list for a transportation type without any.
    fn report_class_counts(&mut self, subject: FederateHandle, report: &str) {
        let (parameter, counts) = match (report, self.mom_federates.get(subject)) {
            ("HLAreportUpdatesSent", record) => {
                ("HLAupdateCounts", record.map(|record| record.updates_by.clone()))
            }
            (_, record) => ("HLAreflectCounts", record.map(|record| record.reflections_by.clone())),
        };
        let counts = counts.unwrap_or_default();
        for transportation in self.transportation_types() {
            let values = vec![
                ("HLAtransportation", TRANSPORTATION, handle_value(transportation.encode())),
                (parameter, CLASS_COUNTS, class_counts(counts_of(&counts, transportation))),
            ];
            self.send_federate_report(report, subject, None, values);
        }
    }

    /// The four reports of interactions and directed interactions sent or received: per transportation
    /// type, the counts by interaction class.
    fn report_interaction_counts(&mut self, subject: FederateHandle, report: &str) {
        let counts = self.mom_federates.get(subject).map(|record| match report {
            "HLAreportInteractionsSent" => record.interactions_sent.clone(),
            "HLAreportInteractionsReceived" => record.interactions_received.clone(),
            "HLAreportDirectedInteractionsSent" => record.directed_sent.clone(),
            _ => record.directed_received.clone(),
        });
        let counts = counts.unwrap_or_default();
        for transportation in self.transportation_types() {
            let list = interaction_counts(counts_of(&counts, transportation));
            let values = vec![
                ("HLAtransportation", TRANSPORTATION, handle_value(transportation.encode())),
                ("HLAinteractionCounts", INTERACTION_COUNTS, list),
            ];
            self.send_federate_report(report, subject, None, values);
        }
    }

    /// `HLAreportObjectInstanceInformation`: the instance attributes the federate owns, the registered
    /// class and the known class of the object instance at the federate; a NULL response with an empty
    /// list for an object instance the federate does not know.
    fn report_object_instance_information(
        &mut self,
        subject: FederateHandle,
        instance: ObjectInstanceHandle,
    ) {
        let instance_value: ReportValue =
            ("HLAobjectInstance", "HLAobjectInstanceHandle", handle_value(instance.encode()));
        let known = self.known_class(subject, instance).zip(self.objects.get(instance));
        let values = match known {
            None => vec![instance_value, ("HLAownedInstanceAttributeList", ATTRIBUTES, attribute_list([]))],
            Some((known_class, object)) => {
                let owned = object
                    .attributes
                    .iter()
                    .filter(|(_, state)| state.ownership.is_owned_by(subject))
                    .map(|(attribute, _)| *attribute);
                vec![
                    instance_value,
                    ("HLAownedInstanceAttributeList", ATTRIBUTES, attribute_list(owned)),
                    ("HLAregisteredClass", OBJECT_CLASS, handle_value(object.class().encode())),
                    ("HLAknownClass", OBJECT_CLASS, handle_value(known_class.encode())),
                ]
            }
        };
        self.send_federate_report("HLAreportObjectInstanceInformation", subject, None, values);
    }
}

/// The counts of one transportation type, by class.
fn counts_of<C: Copy + Ord>(
    counts: &CountsBy<C>,
    transportation: TransportationTypeHandle,
) -> impl Iterator<Item = (C, u64)> + '_ {
    counts
        .iter()
        .filter(move |((used, _), _)| *used == transportation)
        .map(|((_, class), count)| (*class, *count))
}
