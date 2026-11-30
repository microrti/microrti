//! The interactions that adjust the RTI (11.3 a, Tables 18 and 20): `HLAmanager.HLAfederate.HLAadjust`
//! (`HLAsetTiming`, `HLAmodifyAttributeState`, `HLAsetSwitches`) and
//! `HLAmanager.HLAfederation.HLAadjust` (`HLAsetSwitches`).
//!
//! An interaction is checked as a whole before anything changes: one that cannot be acted on has no
//! effect and is a fault, which `Federation::receive_mom_interaction` answers with
//! `HLAreportMOMexception`. Parameters are read with `parameters.rs`. Parameter names are those of
//! the MIM document, which is what the FDD holds (`HLAautomaticResignAction`).

use std::collections::BTreeMap;
use std::time::Duration;

use microrti_fom::{ResignAction, UpdateType};
use serde::{Deserialize, Serialize};

use super::objects::MomObject;
use super::parameters::{Decoded, Fault, Received, required};
use crate::federation::Federation;
use crate::handles::{AttributeHandle, FederateHandle, ObjectInstanceHandle};
use crate::rti::Rti;

const FEDERATE_ADJUST: &str = "HLAinteractionRoot.HLAmanager.HLAfederate.HLAadjust.";
const FEDERATION_ADJUST: &str = "HLAinteractionRoot.HLAmanager.HLAfederation.HLAadjust.";
const FEDERATE_CLASS: &str = "HLAobjectRoot.HLAmanager.HLAfederate";
const SWITCH: &str = "HLAswitch";

/// The switches of `HLAfederate.HLAadjust.HLAsetSwitches` that are plain on/off values. The parameter
/// and the attribute of the `HLAfederate` object have the same name.
const FEDERATE_SWITCHES: [&str; 8] = [
    "HLAobjectClassRelevanceAdvisory",
    "HLAattributeRelevanceAdvisory",
    "HLAattributeScopeAdvisory",
    "HLAinteractionRelevanceAdvisory",
    "HLAconveyRegionDesignatorSets",
    "HLAserviceReporting",
    "HLAexceptionReporting",
    "HLAsendServiceReportsToFile",
];
const RESIGN_ACTION: &str = "HLAautomaticResignAction";

/// What the adjust interactions and the service reports keep per federation execution. Part of a
/// snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AdjustState {
    /// The federates with periodic updates of their `HLAfederate` object (`HLAsetTiming`).
    timing: BTreeMap<FederateHandle, Timing>,
    /// The `HLAserialNumber` of the next service report about each federate (11.5).
    pub(super) serials: BTreeMap<FederateHandle, u32>,
}

/// The report period of one federate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Timing {
    /// `HLAreportPeriod` in seconds, never zero.
    period: u32,
    /// The wall-clock time of the federation execution at which the next update is due.
    due: Duration,
}

/// Does the class belong to one of the two adjust families?
pub(super) fn handles(class_name: &str) -> bool {
    class_name.starts_with(FEDERATE_ADJUST) || class_name.starts_with(FEDERATION_ADJUST)
}

/// Acts on an adjust interaction. A subclass added by a FOM module is received as the predefined class
/// it extends, and added parameters are ignored (11.3.1 b).
pub(super) fn receive(federation: &mut Federation, received: &Received) -> Decoded<()> {
    match (received.leaf(FEDERATE_ADJUST), received.leaf(FEDERATION_ADJUST)) {
        (Some("HLAsetTiming"), _) => federation.adjust_timing(received),
        (Some("HLAmodifyAttributeState"), _) => federation.adjust_attribute_state(received),
        (Some("HLAsetSwitches"), _) => federation.adjust_federate_switches(received),
        (_, Some("HLAsetSwitches")) => federation.adjust_federation_switches(received),
        // Not a predefined adjust class: the RTI ignores it (11.3.1 c).
        _ => Ok(()),
    }
}

/// Hook of `Rti::tick`: the periodic updates of the `HLAfederate` objects that are due.
pub(super) fn tick(rti: &mut Rti) {
    let names: Vec<String> = rti.federations().map(|federation| federation.name().to_owned()).collect();
    for name in names {
        if let Some(federation) = rti.federation_mut(&name) {
            // One tick for the HLAfederate objects: the wall-clock durations, the periodic updates
            // that are due, then the conditional attributes of the federates marked since.
            federation.forget_departed_mom_federates();
            federation.mom_account_wall_clock();
            federation.periodic_mom_updates();
            federation.refresh_mom_federates();
            federation.sync_mom_federation_object();
        }
        rti.commit_deliveries(&name);
    }
}

impl Federation {
    /// `HLAsetTiming`: sets, or with zero ends, the periodic updates for the designated federate. The
    /// first update comes one period after the interaction.
    fn adjust_timing(&mut self, received: &Received) -> Decoded<()> {
        let subject = self.mom_subject(received)?;
        let seconds = received.number("HLAreportPeriod", "HLAseconds")?;
        let Ok(period) = u32::try_from(seconds) else {
            return Err(Fault::Parameter("parameter HLAreportPeriod is negative".into()));
        };
        if period == 0 {
            self.mom_adjust.timing.remove(&subject);
        } else {
            let due = self.wall_clock().saturating_add(Duration::from_secs(period.into()));
            self.mom_adjust.timing.insert(subject, Timing { period, due });
        }
        Ok(())
    }

    /// Federation restore: `self` is the saved state that is about to replace the running federation
    /// execution, whose wall clock goes on at `running_clock` (`keep_wall_clock_of`, to be called after
    /// this). An update that was due some time after the save is due the same time after the restore,
    /// one period at most: the saved due times are on the clock of the save, which may be far ahead of
    /// or behind the running one (11.2 a).
    pub(super) fn rebase_mom_report_periods(&mut self, running_clock: Duration) {
        let saved_clock = self.wall_clock();
        for timing in self.mom_adjust.timing.values_mut() {
            let period = Duration::from_secs(timing.period.into());
            let remaining = timing.due.saturating_sub(saved_clock).min(period);
            timing.due = running_clock.saturating_add(remaining);
        }
    }

    /// Forgets what the adjust interactions, the service reports and their logs keep about the
    /// federates that are gone. Once per tick, not where a federate leaves: the report of its Resign
    /// Federation Execution is made after it has left.
    fn forget_departed_mom_federates(&mut self) {
        let joined: Vec<FederateHandle> = self.federates().map(|federate| federate.handle()).collect();
        self.mom_adjust.timing.retain(|federate, _| joined.contains(federate));
        self.mom_adjust.serials.retain(|federate, _| joined.contains(federate));
        self.mom_service.logs.retain(&joined);
    }

    /// Reflects the attributes of the `HLAfederate` objects whose update type is periodic, for the
    /// federates whose period has elapsed.
    fn periodic_mom_updates(&mut self) {
        let now = self.wall_clock();
        let mut due = Vec::new();
        for (federate, timing) in &mut self.mom_adjust.timing {
            if now >= timing.due {
                timing.due = now.saturating_add(Duration::from_secs(timing.period.into()));
                due.push(*federate);
            }
        }
        if due.is_empty() {
            return;
        }
        let periodic = self.periodic_federate_attributes();
        let names: Vec<&str> = periodic.iter().map(String::as_str).collect();
        for federate in due {
            self.update_mom_object(MomObject::Federate(federate), &names);
        }
    }

    /// The attributes of `HLAfederate` whose update type is periodic (Table 8).
    fn periodic_federate_attributes(&self) -> Vec<String> {
        let fdd = self.fdd();
        let Some(class) = fdd.object_class_by_name(FEDERATE_CLASS) else { return Vec::new() };
        fdd.attributes_of(class)
            .iter()
            .filter_map(|id| fdd.attribute(*id))
            .filter(|attribute| attribute.update_type == Some(UpdateType::Periodic))
            .map(|attribute| attribute.name.clone())
            .collect()
    }

    /// `HLAmodifyAttributeState`: gives the designated federate an instance attribute or takes it away,
    /// without telling the federates concerned (Table 18).
    fn adjust_attribute_state(&mut self, received: &Received) -> Decoded<()> {
        let subject = self.mom_subject(received)?;
        let instance = received.octets("HLAobjectInstance")?;
        let attribute = received.octets("HLAattribute")?;
        let state =
            required(received.enumerator_name("HLAattributeState", "HLAownership")?, "HLAattributeState")?;
        let instance = ObjectInstanceHandle::decode(&instance).ok_or_else(|| {
            Fault::Parameter(format!("parameter HLAobjectInstance has {} octets", instance.len()))
        })?;
        let attribute = AttributeHandle::decode(&attribute).ok_or_else(|| {
            Fault::Parameter(format!("parameter HLAattribute has {} octets", attribute.len()))
        })?;
        if self.objects.get(instance).is_none() {
            return Err(Fault::Refused(format!("ObjectInstanceNotKnown: no object instance {instance}")));
        }
        let owned = state == "Owned";
        let modified = self.operate_ownership(instance, |ownership, outcome| {
            Ok(ownership.modify_attribute_state(subject, attribute, owned, outcome))
        });
        match modified {
            Ok(Ok(())) => Ok(()),
            Ok(Err(refusal)) => Err(Fault::Refused(format!(
                "{refusal} (federate {subject}, object instance {instance}, attribute {attribute})"
            ))),
            Err(error) => Err(Fault::Refused(super::exceptions::exception_text(&error))),
        }
    }

    /// `HLAfederate.HLAadjust.HLAsetSwitches`: sets the supplied switches of the designated federate
    /// (at least one, 11.4.1 l), all or none. Service reporting cannot be enabled for a federate that
    /// is subscribed to the reports of service invocations (11.5).
    fn adjust_federate_switches(&mut self, received: &Received) -> Decoded<()> {
        let subject = self.mom_subject(received)?;
        let mut switches = Vec::new();
        for name in FEDERATE_SWITCHES {
            if let Some(enabled) = switch(received, name)? {
                switches.push((name, enabled));
            }
        }
        let action = match received.enumerator_name(RESIGN_ACTION, "HLAresignAction")? {
            None => None,
            Some(name) => Some(resign_action(&name).ok_or_else(|| {
                Fault::Parameter(format!("parameter {RESIGN_ACTION}: unknown resign action {name}"))
            })?),
        };
        if switches.is_empty() && action.is_none() {
            return Err(Fault::Parameter("no switch parameter was supplied".into()));
        }
        if switches.contains(&("HLAserviceReporting", true)) && self.subscribes_service_reports(subject) {
            return Err(Fault::Refused(format!(
                "ReportServiceInvocationsAreSubscribed: federate {subject} is subscribed to HLAreportServiceInvocation"
            )));
        }
        let Some(state) = self.federate_mut(subject) else { return Ok(()) };
        let mut changed = Vec::new();
        for (name, enabled) in switches {
            let switch = match name {
                "HLAobjectClassRelevanceAdvisory" => &mut state.switches.object_class_relevance_advisory,
                "HLAattributeRelevanceAdvisory" => &mut state.switches.attribute_relevance_advisory,
                "HLAattributeScopeAdvisory" => &mut state.switches.attribute_scope_advisory,
                "HLAinteractionRelevanceAdvisory" => &mut state.switches.interaction_relevance_advisory,
                "HLAconveyRegionDesignatorSets" => &mut state.switches.convey_region_designator_sets,
                "HLAserviceReporting" => &mut state.switches.service_reporting,
                "HLAexceptionReporting" => &mut state.switches.exception_reporting,
                _ => &mut state.switches.send_service_reports_to_file,
            };
            if std::mem::replace(switch, enabled) != enabled {
                changed.push(name);
            }
        }
        if let Some(action) = action
            && std::mem::replace(&mut state.switches.automatic_resign_directive, action) != action
        {
            changed.push(RESIGN_ACTION);
        }
        // The attributes of the same names are updated when their value changes (Table 8): the
        // federate is compared with what was last reflected after the service (`federate_object.rs`).
        if !changed.is_empty() {
            self.mom_federate_addressed(Some(subject));
        }
        Ok(())
    }

    /// Is the federate subscribed, with or without regions, to `HLAreportServiceInvocation`?
    fn subscribes_service_reports(&self, federate: FederateHandle) -> bool {
        let Some(class) = self.report_service_invocation_class() else { return false };
        self.ddm.is_interaction_subscribed(federate, class)
            || self
                .federate(federate)
                .is_some_and(|state| state.declarations.is_interaction_subscribed(class))
    }

    /// `HLAfederation.HLAadjust.HLAsetSwitches`: the Auto-Provide Switch, the one federation-wide
    /// switch the MIM lets a federate set.
    fn adjust_federation_switches(&mut self, received: &Received) -> Decoded<()> {
        let Some(enabled) = switch(received, "HLAautoProvide")? else {
            return Err(Fault::Parameter("no switch parameter was supplied".into()));
        };
        if self.switches.auto_provide != enabled {
            // The comparison after the service reflects `HLAautoProvide` (`federation_object.rs`).
            self.set_auto_provide_switch(enabled);
        }
        Ok(())
    }
}

/// An optional parameter of the data type `HLAswitch`.
fn switch(received: &Received, name: &str) -> Decoded<Option<bool>> {
    Ok(received.enumerator_name(name, SWITCH)?.map(|enumerator| enumerator == "Enabled"))
}

/// The resign action of an enumerator of `HLAresignAction`.
fn resign_action(enumerator: &str) -> Option<ResignAction> {
    Some(match enumerator {
        "DivestOwnership" => ResignAction::UnconditionallyDivestAttributes,
        "DeleteObjectInstances" => ResignAction::DeleteObjects,
        "CancelPendingAcquisitions" => ResignAction::CancelPendingOwnershipAcquisitions,
        "DeleteObjectInstancesThenDivestOwnership" => ResignAction::DeleteObjectsThenDivest,
        "CancelPendingAcquisitionsThenDeleteObjectInstancesThenDivestOwnership" => {
            ResignAction::CancelThenDeleteThenDivest
        }
        "NoAction" => ResignAction::NoAction,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use microrti_fom::Fdd;

    use super::*;
    use crate::handles::ParameterHandle;

    fn set_timing(f: &mut Federation, sender: FederateHandle, subject: FederateHandle, seconds: i32) {
        let fdd = f.fdd();
        let class = fdd.interaction_class_by_name(&format!("{FEDERATE_ADJUST}HLAsetTiming")).unwrap();
        let parameter = |name| ParameterHandle::from(fdd.parameter_by_name(class, name).unwrap());
        let mut handle = vec![0, 0, 0, 4];
        handle.extend_from_slice(&subject.encode());
        let values = BTreeMap::from([
            (parameter("HLAfederate"), Bytes::from(handle)),
            (parameter("HLAreportPeriod"), Bytes::copy_from_slice(&seconds.to_be_bytes())),
        ]);
        f.receive_mom_interaction(sender, class.into(), &values);
    }

    #[test]
    fn the_report_period_schedules_the_periodic_updates_on_the_wall_clock() {
        let mut f = Federation::new("F", microrti_core::TimeKind::Float64, Fdd::with_standard_mim());
        let mut join = |name: &str, conn| {
            f.add_federate(Some(name.into()), "test".into(), conn, Vec::new()).expect("join")
        };
        let (a, b) = (join("a", 1), join("b", 2));
        f.register_mom_federation();
        f.register_mom_federate(a);
        f.register_mom_federate(b);
        let period = |f: &Federation, federate| f.mom_adjust.timing.get(&federate).map(|t| t.period);
        assert_eq!(period(&f, a), None, "no periodic update before HLAsetTiming");
        f.advance_wall_clock(Duration::from_secs(10));

        set_timing(&mut f, b, a, 3);
        assert_eq!((period(&f, a), period(&f, b)), (Some(3), None));
        let due = |f: &Federation| f.mom_adjust.timing.get(&a).map(|timing| timing.due.as_secs());
        assert_eq!(due(&f), Some(13));
        f.advance_wall_clock(Duration::from_millis(2999));
        f.periodic_mom_updates();
        assert_eq!(due(&f), Some(13), "not yet due");
        f.advance_wall_clock(Duration::from_millis(501));
        f.periodic_mom_updates();
        assert_eq!(f.mom_adjust.timing[&a].due, Duration::from_millis(16_500), "one period after the update");

        // A new period restarts the wait; zero ends the updates; a federate that left is forgotten.
        set_timing(&mut f, b, a, 60);
        assert_eq!(f.mom_adjust.timing[&a], Timing { period: 60, due: Duration::from_millis(73_500) });
        set_timing(&mut f, b, a, 0);
        assert_eq!((period(&f, a), due(&f)), (None, None));
        set_timing(&mut f, b, a, 1);
        f.remove_federate(a);
        f.forget_departed_mom_federates();
        assert!(f.mom_adjust.timing.is_empty());

        let state: AdjustState =
            postcard::from_bytes(&postcard::to_allocvec(&f.mom_adjust).unwrap()).unwrap();
        assert_eq!(state, f.mom_adjust);
    }

    #[test]
    fn a_restore_moves_the_due_times_to_the_running_wall_clock() {
        let mut f = Federation::new("F", microrti_core::TimeKind::Float64, Fdd::with_standard_mim());
        let mut join = |name: &str, conn| {
            f.add_federate(Some(name.into()), "test".into(), conn, Vec::new()).expect("join")
        };
        let (a, b) = (join("a", 1), join("b", 2));
        f.advance_wall_clock(Duration::from_secs(3600));
        set_timing(&mut f, b, a, 5);
        set_timing(&mut f, b, b, 60);
        f.advance_wall_clock(Duration::from_secs(2));
        let saved = f.clone();
        let due = |f: &Federation, federate| f.mom_adjust.timing[&federate].due;

        // Into a younger execution, and into an older one: what was left of the period is kept.
        let mut younger = saved.clone();
        younger.rebase_mom_report_periods(Duration::from_secs(10));
        assert_eq!((due(&younger, a), due(&younger, b)), (Duration::from_secs(13), Duration::from_secs(68)));
        let mut older = saved.clone();
        older.rebase_mom_report_periods(Duration::from_secs(90_000));
        assert_eq!(due(&older, a), Duration::from_secs(90_003));
        // An update that was overdue at the save is due at once; never later than one period.
        let mut overdue = saved.clone();
        overdue.advance_wall_clock(Duration::from_secs(100));
        overdue.rebase_mom_report_periods(Duration::from_secs(10));
        assert_eq!((due(&overdue, a), due(&overdue, b)), (Duration::from_secs(10), Duration::from_secs(10)));
        let mut skewed = saved;
        skewed.mom_adjust.timing.insert(a, Timing { period: 5, due: Duration::from_secs(99_999) });
        skewed.rebase_mom_report_periods(Duration::from_secs(10));
        assert_eq!(due(&skewed, a), Duration::from_secs(15));
    }

    #[test]
    fn the_periodic_attributes_are_those_of_table_8() {
        let f = Federation::new("F", microrti_core::TimeKind::Float64, Fdd::with_standard_mim());
        let periodic = f.periodic_federate_attributes();
        assert_eq!(periodic.len(), 21);
        assert_eq!(periodic.first().map(String::as_str), Some("HLAlogicalTime"));
        assert_eq!(periodic.last().map(String::as_str), Some("HLAtimeAdvancingTime"));
        assert!(!periodic.iter().any(|name| name == "HLAfederateName" || name == "HLAtimeRegulating"));
    }
}
