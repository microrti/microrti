//! The attributes of the object `HLAmanager.HLAfederation` beyond its static identity (11.2 b,
//! Tables 8 and 19), and the interaction classes the RTI subscribes to (11.4.1 f).
//!
//! # Values
//!
//! [`attribute_value`] reads every value where the federation execution already keeps it; nothing is
//! copied. The names, data types and encodings are those of the MIM document:
//!
//! | Attribute | Data type | Value |
//! | --- | --- | --- |
//! | `HLAfederatesInFederation` | `HLAfederateReferenceList` | the handles of the joined federates, ascending |
//! | `HLAFOMmoduleDesignatorList` | `HLAmoduleDesignatorList` | the FOM modules that added to the FDD, in load order (4.1.4.2) |
//! | `HLAcurrentFDD` | `HLAunicodeString` | the current FDD as an XML document |
//! | `HLAlastSaveName`, `HLAlastSaveTime` | `HLAunicodeString`, `HLAlogicalTime` | the last successful federation save |
//! | `HLAnextSaveName`, `HLAnextSaveTime` | `HLAunicodeString`, `HLAlogicalTime` | the requested federation save that has not ended |
//! | `HLAautoProvide`, `HLAadvisoriesUseKnownClass`, `HLAdelaySubscriptionEvaluation`, `HLAnonRegulatedGrant`, `HLAallowRelaxedDDM` | `HLAswitch` | the federation-wide switches (10.52 to 10.56) |
//!
//! A save name that does not exist is the empty string, a save time that does not exist (no save, or
//! a save without timestamp) the empty array.
//!
//! # Updates
//!
//! The eight attributes the MIM calls conditional are reflected when their value changes.
//! [`Federation::sync_mom_federation_object`] compares the values with the ones the subscribers were
//! last told and reflects the attributes that differ. Nothing is hooked into the services that change
//! a value: like the conditional attributes of the HLAfederate objects (`federate_object.rs`), the
//! comparison runs after every service invocation (`mom::service_invoked`) and at every tick
//! (`adjust::tick`), and where a federate leaves the federate table (`remove_mom_federate`), because a
//! federate that resigned or was lost has no service invocation left to follow. `HLAsetSwitches` of
//! `adjust.rs` therefore only sets the Auto-Provide Switch. The five switches other than Auto-Provide
//! are static in the MIM and are only provided on request.
//!
//! What was last told is transient (`Transient::reflected`): it is not part of a snapshot. After a
//! federation restore it is unknown, and the first comparison reflects all eight attributes: the restored
//! federation execution has other federate handles, and its subscribers cannot tell which of the
//! values they hold still stand.

use microrti_encoding::fom::Value;
use microrti_fom::Sharing;

use super::objects::MomObject;
use super::standard_mim;
use crate::convert;
use crate::coordination::SaveRecord;
use crate::federation::Federation;
use crate::handles::InteractionClassHandle;

const UNICODE: &str = "HLAunicodeString";
const TIME: &str = "HLAlogicalTime";
const SWITCH: &str = "HLAswitch";

const MEMBERS: &str = "HLAfederatesInFederation";
const MODULES: &str = "HLAFOMmoduleDesignatorList";
const CURRENT_FDD: &str = "HLAcurrentFDD";
const LAST_SAVE_NAME: &str = "HLAlastSaveName";
const LAST_SAVE_TIME: &str = "HLAlastSaveTime";
const NEXT_SAVE_NAME: &str = "HLAnextSaveName";
const NEXT_SAVE_TIME: &str = "HLAnextSaveTime";
const AUTO_PROVIDE: &str = "HLAautoProvide";

/// What decides the values of the conditional attributes, as of the last reflection.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reflected {
    /// False until the first comparison, and again after a federation restore.
    known: bool,
    /// Number of joined federates and the greatest of their handles: one of them changes with every
    /// join and every departure, because handles grow and are never reused.
    members: (usize, u32),
    /// Number of FOM modules that added to the FDD. The FDD is append-only.
    modules: usize,
    last_save: Option<SaveRecord>,
    next_save: Option<SaveRecord>,
    auto_provide: bool,
}

/// MIM data type and current value of a dynamic attribute of the HLAfederation object; `None` for a
/// name that is not one.
pub(super) fn attribute_value(federation: &Federation, name: &str) -> Option<(&'static str, Value)> {
    let switches = &federation.switches;
    let switch = |enabled: bool| Some((SWITCH, Value::enumerator_value(i32::from(enabled))));
    let save_name = |save: Option<&SaveRecord>| {
        Some((UNICODE, Value::string(save.map_or("", |save| save.label.as_str()))))
    };
    let save_time = |save: Option<&SaveRecord>| {
        let octets = save
            .and_then(|save| save.time)
            .map_or_else(Vec::new, |time| convert::encode_time(time).data.to_vec());
        Some((TIME, Value::bytes(octets)))
    };
    match name {
        MEMBERS => {
            let handles = federation.federates().map(|f| Value::handle(f.handle().encode().to_vec()));
            Some(("HLAfederateReferenceList", Value::array(handles)))
        }
        MODULES => {
            let designators = federation.fdd().contributing_module_designators();
            Some(("HLAmoduleDesignatorList", Value::array(designators.into_iter().map(Value::string))))
        }
        CURRENT_FDD => Some((UNICODE, Value::string(federation.fdd().to_xml()))),
        LAST_SAVE_NAME => save_name(federation.coordination.last_save()),
        LAST_SAVE_TIME => save_time(federation.coordination.last_save()),
        NEXT_SAVE_NAME => save_name(federation.coordination.next_save().as_ref()),
        NEXT_SAVE_TIME => save_time(federation.coordination.next_save().as_ref()),
        AUTO_PROVIDE => switch(switches.auto_provide),
        "HLAadvisoriesUseKnownClass" => switch(switches.advisories_use_known_class),
        "HLAdelaySubscriptionEvaluation" => switch(switches.delay_subscription_evaluation),
        "HLAnonRegulatedGrant" => switch(switches.non_regulated_grant),
        "HLAallowRelaxedDDM" => switch(switches.allow_relaxed_ddm),
        _ => None,
    }
}

impl Federation {
    /// Reflects the conditional attributes of the HLAfederation object whose value changed since the
    /// last call (11.2 b). Cheap when nothing changed: it runs after every service invocation.
    pub(crate) fn sync_mom_federation_object(&mut self) {
        let told = &self.mom_service.reflected;
        let newest = self.federates().map(|federate| federate.handle().0).max().unwrap_or(0);
        let members = (self.federate_count(), newest);
        let modules = self.fdd().modules().iter().filter(|m| !m.is_mim && m.contributed).count();
        let next_save = self.coordination.next_save();
        let last_save = self.coordination.last_save();
        let auto_provide = self.switches.auto_provide;
        let all = !told.known;
        let mut changed: Vec<&str> = Vec::new();
        if all || told.members != members {
            changed.push(MEMBERS);
        }
        if all || told.modules != modules {
            changed.extend([MODULES, CURRENT_FDD]);
        }
        if all || told.last_save.as_ref() != last_save {
            changed.extend([LAST_SAVE_NAME, LAST_SAVE_TIME]);
        }
        if all || told.next_save != next_save {
            changed.extend([NEXT_SAVE_NAME, NEXT_SAVE_TIME]);
        }
        if all || told.auto_provide != auto_provide {
            changed.push(AUTO_PROVIDE);
        }
        if changed.is_empty() {
            return;
        }
        let last_save = last_save.cloned();
        self.mom_service.reflected =
            Reflected { known: true, members, modules, last_save, next_save, auto_provide };
        self.update_mom_object(MomObject::Federation, &changed);
    }

    /// Is the RTI actively subscribed to the interaction class or to one of its superclasses
    /// (11.4.1 f)? These are the leaf classes the MIM marks as subscribed: the requests, adjustments
    /// and service invocations a federate sends to the RTI. An extension subclass of one is received
    /// promoted (11.3.1 b), so its publisher is advised as well (5.16, 5.17).
    pub(crate) fn mom_subscribes_interaction(&self, class: InteractionClassHandle) -> bool {
        let mim = standard_mim();
        let mut ancestor = Some(class);
        while let Some(candidate) = ancestor {
            let subscribed = self
                .fdd()
                .interaction_class_name(candidate.into())
                .and_then(|name| mim.interaction_class_by_name(name))
                .and_then(|id| mim.interaction_class(id))
                .is_some_and(|class| matches!(class.sharing, Sharing::Subscribe | Sharing::PublishSubscribe));
            if subscribed {
                return true;
            }
            ancestor = self.fdd().interaction_class_parent(candidate.into()).map(Into::into);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use microrti_fom::Fdd;
    use microrti_proto::callback_request::CallbackRequest as Callback;

    use super::*;
    use crate::handles::{AttributeHandle, ObjectClassHandle};

    /// `HLAautoProvide` has no caller outside MOM: the switch is set the way `HLAsetSwitches` does.
    #[test]
    fn the_auto_provide_switch_is_reflected_when_it_changes() {
        let mut f = Federation::new("F", microrti_core::TimeKind::Float64, Fdd::with_standard_mim());
        f.register_mom_federation();
        let observer = f.add_federate(Some("observer".into()), "test".into(), 1, Vec::new()).expect("join");
        f.register_mom_federate(observer);
        let class = f.fdd().object_class_by_name("HLAobjectRoot.HLAmanager.HLAfederation").unwrap();
        let switch: AttributeHandle = f.fdd().attribute_by_name(class, AUTO_PROVIDE).unwrap().into();
        let subscribed = BTreeSet::from([switch]);
        f.subscribe_object_class_attributes(
            observer,
            ObjectClassHandle::from(class),
            &subscribed,
            true,
            None,
        )
        .unwrap();
        let reflected = |f: &mut Federation| -> Vec<Vec<u8>> {
            f.sync_mom_federation_object();
            f.take_staged_deliveries()
                .into_iter()
                .filter_map(|(_, callback)| match callback {
                    Callback::ReflectAttributeValues(update) => {
                        let values = update.attribute_values.unwrap().attribute_handle_value;
                        assert_eq!(values.len(), 1);
                        assert_eq!(values[0].attribute_handle, Some(switch.to_proto()));
                        Some(values[0].value.to_vec())
                    }
                    _ => None,
                })
                .collect()
        };
        // The first comparison tells everything once; after it only changes are told.
        assert_eq!(reflected(&mut f), [[0, 0, 0, 0]]);
        assert!(reflected(&mut f).is_empty());
        f.set_auto_provide_switch(true);
        assert_eq!(reflected(&mut f), [[0, 0, 0, 1]]);
        f.set_auto_provide_switch(true);
        assert!(reflected(&mut f).is_empty());
        f.set_auto_provide_switch(false);
        assert_eq!(reflected(&mut f), [[0, 0, 0, 0]]);
    }

    #[test]
    fn the_rti_subscribes_to_the_classes_it_acts_upon_and_to_their_extensions() {
        let f = Federation::new("F", microrti_core::TimeKind::Float64, Fdd::with_standard_mim());
        let subscribed = |name: &str| {
            let class = f.fdd().interaction_class_by_name(name).unwrap_or_else(|| panic!("{name}"));
            f.mom_subscribes_interaction(class.into())
        };
        for acted_upon in [
            "HLAinteractionRoot.HLAmanager.HLAfederate.HLAservice.HLAenableTimeRegulation",
            "HLAinteractionRoot.HLAmanager.HLAfederate.HLAadjust.HLAsetTiming",
            "HLAinteractionRoot.HLAmanager.HLAfederate.HLArequest.HLArequestPublications",
            "HLAinteractionRoot.HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches",
            "HLAinteractionRoot.HLAmanager.HLAfederation.HLArequest.HLArequestMIMdata",
        ] {
            assert!(subscribed(acted_upon), "{acted_upon}");
        }
        for other in [
            "HLAinteractionRoot",
            "HLAinteractionRoot.HLAmanager.HLAfederate",
            "HLAinteractionRoot.HLAmanager.HLAfederate.HLAservice",
            "HLAinteractionRoot.HLAmanager.HLAfederate.HLAreport.HLAreportMOMexception",
            "HLAinteractionRoot.HLAmanager.HLAfederation.HLAreport.HLAreportMIMdata",
        ] {
            assert!(!subscribed(other), "{other}");
        }
    }
}
