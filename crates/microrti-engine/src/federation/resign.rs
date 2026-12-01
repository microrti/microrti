//! Resignation of a federate (4.12, 4.13) for all its causes: the federate invokes Resign Federation
//! Execution, the federate is lost (4.1.6), or the RTI resigns it on behalf of somebody else (MOM).
//!
//! Resignation ends negotiations involving the departing federate (4.12, clause 7). After deleting
//! instances selected by the directive, the ownership component cancels pending acquisitions and
//! handles each property transfer on the remaining instances. Coordination, time management, DDM
//! and MOM have their own lifecycle hooks.

use bytes::Bytes;
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_fom::ResignAction;
use microrti_proto as proto;
use microrti_proto::callback_request::CallbackRequest as Callback;

use super::Federation;
use super::federate::Federate;
use crate::handles::{FederateHandle, ObjectInstanceHandle};
use crate::rti::Rti;

/// The actions a resign directive stands for (4.12.1): cancel pending acquisitions, delete objects,
/// divest attributes, performed in this order.
fn actions(directive: ResignAction) -> (bool, bool, bool) {
    match directive {
        ResignAction::UnconditionallyDivestAttributes => (false, false, true),
        ResignAction::DeleteObjects => (false, true, false),
        ResignAction::CancelPendingOwnershipAcquisitions => (true, false, false),
        ResignAction::DeleteObjectsThenDivest => (false, true, true),
        ResignAction::CancelThenDeleteThenDivest => (true, true, true),
        ResignAction::NoAction => (false, false, false),
    }
}

/// The preconditions of Resign Federation Execution that depend on the directive (4.12.3 d to f), in the
/// precedence of the exception list: `FederateOwnsAttributes`, then `OwnershipAcquisitionPending`.
///
/// * Directive 2: the federate owns no attribute of an object instance for which it does not also hold
///   the privilege to delete.
/// * Directives 3 and 6: the federate owns no instance attribute at all.
/// * Directives 1, 2, 4 and 6: the federate has no pending ownership acquisition.
pub(crate) fn check_preconditions(
    federation: &Federation,
    federate: FederateHandle,
    directive: ResignAction,
) -> RtiResult<()> {
    let privilege = federation.privilege_to_delete();
    let still_owned = federation.objects.iter().find(|object| match directive {
        ResignAction::DeleteObjects => {
            object.has_attribute_owned_by(federate)
                && !privilege.is_some_and(|privilege| object.is_owned_by(federate, privilege))
        }
        ResignAction::CancelPendingOwnershipAcquisitions | ResignAction::NoAction => {
            object.has_attribute_owned_by(federate)
        }
        _ => false,
    });
    if let Some(object) = still_owned {
        return Err(RtiError::new(
            ExceptionKind::FederateOwnsAttributes,
            format!(
                "the federate owns instance attributes of object instance {} ('{}') that the resign action {directive} does not settle",
                object.handle(),
                object.name()
            ),
        ));
    }
    let (cancels, _, _) = actions(directive);
    if !cancels && federation.has_pending_acquisitions(federate) {
        return Err(RtiError::new(
            ExceptionKind::OwnershipAcquisitionPending,
            format!(
                "the federate has pending ownership acquisitions that the resign action {directive} does not cancel"
            ),
        ));
    }
    Ok(())
}

/// Resigns a federate: performs the directive and removes the federate from the federation execution.
/// Returns the federate, or `None` when it was not joined.
///
/// The last joined federate always resigns with directive 2, whatever was supplied (4.12). Whatever
/// the directive, the federate owns nothing afterwards (4.12.4 b): attributes it still owns become
/// unowned, which only happens on the paths without preconditions (lost federate, last federate). Its
/// name reservations end (6.3), and the object instances that are left without owner and without
/// anybody knowing them are deleted (6.1.6).
///
/// The callbacks for the remaining federates are staged in the delivery seam; the connection of the
/// resigned federate is not touched (see [`resign_on_behalf`] for the complete operation).
pub(crate) fn resign(
    federation: &mut Federation,
    federate: FederateHandle,
    directive: ResignAction,
) -> Option<Federate> {
    federation.federate(federate)?;
    let last = federation.federate_count() == 1;
    let (cancel, delete, _) = actions(if last { ResignAction::DeleteObjects } else { directive });

    // RESIGN HOOK of time management (clause 8), before the directive: the federate stops being
    // time-regulating, so what the others are due because nothing can come below it any more (8.8,
    // Table 1) is delivered while they still know the object instances the directive deletes. After the
    // deletions, they would not know them and would drop the updates the federate sent before it
    // resigned (6.11.3 c). 4.12 does not order the two. It also comes before coordination: the save
    // state machine then sees the others without the constraint of the federate that leaves. A federate
    // whose messages this releases is not instructed to save here, though: the messages are on their way
    // until the commit hands them over, and the commit instructs it behind them (4.19,
    // `TimeManager::has_received_through`).
    federation.time_federate_removed(federate);

    if cancel {
        federation.cancel_resigning_acquisitions(federate);
    }
    if delete && let Some(privilege) = federation.privilege_to_delete() {
        let deletable: Vec<ObjectInstanceHandle> = federation
            .objects
            .iter()
            .filter(|object| object.is_owned_by(federate, privilege))
            .map(|object| object.handle())
            .collect();
        for instance in deletable {
            federation.delete_object_instance(instance, Some(federate), &Bytes::new(), None);
        }
    }
    federation.resign_ownership(federate);
    federation.objects.release_reservations(federate);
    // DDM (clause 9): the subscriptions with regions, the update region associations and the regions.
    federation.ddm_federate_resigned(federate);

    // RESIGN HOOKS: coordination (4.14 to 4.35) and MOM (clause 11) drop their state of the federate
    // here, before it leaves the federate table (time management above, DDM just before).
    federation.coordination_federate_left(federate, crate::coordination::Departure::Resigned);

    let resigned = federation.remove_federate(federate);
    federation.remove_mom_federate(federate);
    federation.purge_orphans();
    // Scope and update relevance for the remaining federates, and the object management state of the
    // resigned federate and of the deleted object instances (6.19 to 6.24, `scope.rs`).
    federation.reevaluate_object_advisories(super::discovery::DiscoveryScope::All);
    // The subscriptions of the federate are gone: what it made relevant to the others may not be any
    // more (5.15, 5.17). Like everywhere, after the advisories about object instances.
    federation.evaluate_declaration_advisories();
    resigned
}

/// Resigns a federate that did not ask for it, for example on the MOM interaction
/// `HLAresignFederationExecution`: performs the directive, takes the membership away from the connection
/// of the federate and tells it with Federate Resigned † (4.13). The federate stays connected. Returns
/// false when the federation execution or the federate does not exist.
///
/// The callbacks for the remaining federates stay staged: the service that is running (or the caller,
/// outside a service) commits them.
#[cfg_attr(not(test), allow(dead_code))] // called by MOM (clause 11)
pub(crate) fn resign_on_behalf(
    rti: &mut Rti,
    federation: &str,
    federate: FederateHandle,
    directive: ResignAction,
    reason: &str,
) -> bool {
    let Some(state) = rti.federation_mut(federation) else { return false };
    let Some(resigned) = resign(state, federate, directive) else { return false };
    let conn = resigned.conn();
    if let Some(connection) = rti.connection_mut(conn)
        && connection.membership().is_some_and(|m| m.federation == federation && m.federate == federate)
    {
        connection.leave();
    }
    let notice = proto::FederateResigned { reason_for_resign_description: reason.to_owned() };
    rti.push_callback(conn, Callback::FederateResigned(notice));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conn::Membership;
    use crate::federation::ownership::Owner;
    use crate::federation::tests::{attributes, class, registered, restaurant};

    #[test]
    fn directives_map_to_actions() {
        assert_eq!(actions(ResignAction::UnconditionallyDivestAttributes), (false, false, true));
        assert_eq!(actions(ResignAction::DeleteObjects), (false, true, false));
        assert_eq!(actions(ResignAction::CancelPendingOwnershipAcquisitions), (true, false, false));
        assert_eq!(actions(ResignAction::DeleteObjectsThenDivest), (false, true, true));
        assert_eq!(actions(ResignAction::CancelThenDeleteThenDivest), (true, true, true));
        assert_eq!(actions(ResignAction::NoAction), (false, false, false));
    }

    #[test]
    fn preconditions_depend_on_the_directive() {
        let (mut f, [a, b, _]) = restaurant();
        let kind =
            |f: &Federation, who, directive| check_preconditions(f, who, directive).err().map(|e| e.kind);
        for directive in ResignAction::ALL {
            assert_eq!(kind(&f, a, *directive), None, "{directive}: owns nothing");
        }
        // a owns an instance with the privilege to delete.
        let instance = registered(&mut f, a, "Food.Drink.Water", &["NumberCups"]);
        let owns = Some(ExceptionKind::FederateOwnsAttributes);
        assert_eq!(kind(&f, a, ResignAction::NoAction), owns);
        assert_eq!(kind(&f, a, ResignAction::CancelPendingOwnershipAcquisitions), owns);
        assert_eq!(kind(&f, a, ResignAction::DeleteObjects), None);
        assert_eq!(kind(&f, a, ResignAction::UnconditionallyDivestAttributes), None);
        assert_eq!(kind(&f, a, ResignAction::DeleteObjectsThenDivest), None);
        assert_eq!(kind(&f, a, ResignAction::CancelThenDeleteThenDivest), None);
        assert_eq!(kind(&f, b, ResignAction::NoAction), None, "b owns nothing");

        // Without the privilege, directive 2 cannot settle the attributes that are still owned.
        let privilege = [f.privilege_to_delete().unwrap()].into_iter().collect();
        f.release_ownership(a, instance, &privilege);
        assert_eq!(kind(&f, a, ResignAction::DeleteObjects), owns);
        assert_eq!(kind(&f, a, ResignAction::DeleteObjectsThenDivest), None);
    }

    #[test]
    fn rti_initiated_resign_tells_the_federate_and_keeps_it_connected() {
        let (federation, [a, b, _]) = restaurant();
        let mut rti = Rti::new(crate::RtiConfig::default());
        let conn_a = rti.open_connection();
        let conn_b = rti.open_connection();
        assert_eq!((conn_a, conn_b), (1, 2), "the connections the test federation uses");
        for conn in [conn_a, conn_b] {
            rti.connect(conn, crate::auth::no_credentials());
        }
        rti.insert_federation(federation).expect("new name");
        rti.connection_mut(conn_a).unwrap().join(Membership { federation: "F".into(), federate: a });
        rti.connection_mut(conn_b).unwrap().join(Membership { federation: "F".into(), federate: b });

        let state = rti.federation_mut("F").unwrap();
        let instance = registered(state, a, "Food.Drink.Water", &["NumberCups"]);
        let drink = class(state, "Food.Drink");
        let cups = attributes(state, drink, &["NumberCups"]);
        state.subscribe_object_class_attributes(b, drink, &cups, true, None).unwrap();
        rti.commit_deliveries("F");
        assert_eq!(rti.take_callbacks(conn_b).len(), 1, "the discovery");
        let told: Vec<Callback> =
            rti.take_callbacks(conn_a).into_iter().filter_map(|callback| callback.callback_request).collect();
        assert!(
            matches!(
                told[..],
                [
                    Callback::TurnUpdatesOnForObjectInstance(_),
                    Callback::ProvideAttributeValueUpdate(_),
                    Callback::StartRegistrationForObjectClass(_)
                ]
            ),
            "turn updates on (6.23), provide by auto provide (6.1.9), then the registration advisory \
             (5.14): {told:?}"
        );

        let directive = ResignAction::UnconditionallyDivestAttributes;
        assert!(resign_on_behalf(&mut rti, "F", a, directive, "resigned by the federation manager"));
        let callbacks = rti.take_callbacks(conn_a);
        let expected = proto::FederateResigned {
            reason_for_resign_description: "resigned by the federation manager".into(),
        };
        assert_eq!(callbacks.len(), 1);
        assert_eq!(callbacks[0].callback_request, Some(Callback::FederateResigned(expected)));
        let connection = rti.connection(conn_a).unwrap();
        assert!(connection.is_connected() && connection.membership().is_none());

        // Divested, not deleted: b still knows the instance, nobody owns it.
        let state = rti.federation("F").unwrap();
        assert!(state.federate(a).is_none());
        let object = state.objects.get(instance).expect("still there");
        assert!(object.attributes.values().all(|s| s.ownership.owner() == Owner::Unowned));
        assert!(rti.take_callbacks(conn_b).is_empty(), "no removal");

        assert!(!resign_on_behalf(&mut rti, "F", a, directive, "twice"));
        assert!(!resign_on_behalf(&mut rti, "nowhere", b, directive, "no such federation"));
    }

    #[test]
    fn last_federate_deletes_its_objects_whatever_the_directive() {
        let (mut f, [a, b, c]) = restaurant();
        let instance = registered(&mut f, a, "Food.Drink.Water", &["NumberCups"]);
        assert!(f.objects.reserve("mine", a));
        resign(&mut f, b, ResignAction::NoAction).expect("b was joined");
        resign(&mut f, c, ResignAction::NoAction).expect("c was joined");
        assert!(resign(&mut f, c, ResignAction::NoAction).is_none(), "not joined any more");
        let resigned =
            resign(&mut f, a, ResignAction::UnconditionallyDivestAttributes).expect("a was joined");
        assert_eq!(resigned.name(), "a");
        assert_eq!(f.federate_count(), 0);
        assert!(f.objects.get(instance).is_none(), "directive 2 for the last federate");
        assert_eq!(f.objects.len(), 0);
        assert!(f.objects.is_name_available("mine"), "reservations end with the resignation");
    }
}
