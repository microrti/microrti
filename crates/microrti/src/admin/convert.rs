//! The views of the engine as messages of the schema (`microrti-admin-proto`): the API writes nothing that
//! the schema does not declare. Every function copies; none takes a lock.

use microrti_admin_proto::v1;
use microrti_engine::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle,
};
use microrti_engine::inspect::{
    AdvanceState, AttributeDeclaration, AuthorizationView, BroughtBy, DdmView, DeclarationsView,
    DirectedDeclaration, DirectedSubscriptionMode, FederateCounters, FederateStateView, FederateSwitchesView,
    FederateSyncPoint, FederationSwitchesView, InstanceAttributeView, InteractionDeclaration, KnownBy,
    KnownObjectView, ModuleService, ModuleView, Named, ObjectSummary, ObjectView, OwnershipView,
    ProgressState, Registrant, RestoreView, SaveInProgress, SaveRecordView, SaveView, SubscriptionMode,
    SyncPointStatus, SyncPointView, SyncScope, SyncState, TimeRequestKind, TimeRow, TimeValue,
};

use super::api::rfc3339;
use crate::service::{FederationBook, SessionBook, UnderWay};

/// A handle of 32 bits as the schema writes it.
pub(crate) trait Handle32: Copy {
    fn raw(self) -> u32;
}

macro_rules! handle32 {
    ($($handle:ty),+) => {$(
        impl Handle32 for $handle {
            fn raw(self) -> u32 {
                self.0
            }
        }
    )+};
}

handle32!(FederateHandle, ObjectClassHandle, AttributeHandle, InteractionClassHandle, DimensionHandle);

pub(crate) fn named<H: Handle32>(named: &Named<H>) -> v1::Named {
    v1::Named { handle: named.handle.raw(), name: named.name.clone() }
}

/// A logical time or an interval.
pub(crate) fn time(time: TimeValue) -> v1::LogicalTime {
    use v1::logical_time::Value;
    let value = match time {
        TimeValue::Integer(value) => Value::Integer(value),
        TimeValue::Float(value) => Value::Float(value),
    };
    v1::LogicalTime { value: Some(value) }
}

/// A count of things held in memory; it cannot reach 2^32.
pub(crate) fn count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// An enumeration value given by its name, as the engine writes the enumerations of the standard
/// (`cancel_then_delete_then_divest`); 0, the unspecified value, for a name the schema does not have.
fn by_name<E: Into<i32>>(name: &str, parse: impl Fn(&str) -> Option<E>) -> i32 {
    parse(name).map_or(0, Into::into)
}

pub(crate) fn resign_action(name: &str) -> i32 {
    by_name(name, v1::ResignAction::from_str_name)
}

pub(crate) fn federation_switches(switches: &FederationSwitchesView) -> v1::FederationSwitches {
    v1::FederationSwitches {
        auto_provide: switches.auto_provide,
        advisories_use_known_class: switches.advisories_use_known_class,
        delay_subscription_evaluation: switches.delay_subscription_evaluation,
        non_regulated_grant: switches.non_regulated_grant,
        allow_relaxed_ddm: switches.allow_relaxed_ddm,
    }
}

fn progress(state: ProgressState) -> i32 {
    match state {
        ProgressState::Requested => v1::ProgressState::Requested,
        ProgressState::InProgress => v1::ProgressState::InProgress,
        ProgressState::Failing => v1::ProgressState::Failing,
    }
    .into()
}

/// When an operation of a federation execution was requested, as the server booked it.
fn since(under_way: Option<&UnderWay>, label: &str) -> Option<String> {
    under_way.filter(|under_way| under_way.label == label).map(|under_way| rfc3339(under_way.since))
}

pub(crate) fn save_in_progress(save: &SaveInProgress, book: Option<&FederationBook>) -> v1::SaveInProgress {
    v1::SaveInProgress {
        label: save.label.clone(),
        time: save.time.map(time),
        state: progress(save.state),
        instructed: count(save.instructed),
        failure: save.failure.as_deref().map(|name| by_name(name, v1::SaveFailureReason::from_str_name)),
        since: since(book.and_then(|book| book.saving.as_ref()), &save.label),
        unfinished: handles(&save.unfinished),
    }
}

fn save_record(record: &SaveRecordView) -> v1::SaveRecord {
    v1::SaveRecord { label: record.label.clone(), time: record.time.map(time) }
}

pub(crate) fn save(save: &SaveView, book: Option<&FederationBook>) -> v1::Save {
    v1::Save {
        in_progress: save.in_progress.as_ref().map(|save| save_in_progress(save, book)),
        last: save.last.as_ref().map(save_record),
        next: save.next.as_ref().map(save_record),
    }
}

pub(crate) fn restore_in_progress(
    restore: &microrti_engine::inspect::RestoreInProgress,
    book: Option<&FederationBook>,
) -> v1::RestoreInProgress {
    v1::RestoreInProgress {
        label: restore.label.clone(),
        state: progress(restore.state),
        failure: restore
            .failure
            .as_deref()
            .map(|name| by_name(name, v1::RestoreFailureReason::from_str_name)),
        since: since(book.and_then(|book| book.restoring.as_ref()), &restore.label),
        unfinished: handles(&restore.unfinished),
    }
}

pub(crate) fn restore(restore: &RestoreView, book: Option<&FederationBook>) -> v1::Restore {
    v1::Restore {
        in_progress: restore.in_progress.as_ref().map(|restore| restore_in_progress(restore, book)),
    }
}

pub(crate) fn module(module: &ModuleView) -> v1::Module {
    v1::Module {
        index: count(module.index),
        designator: module.designator.clone(),
        brought_by: Some(brought_by(&module.brought_by)),
        is_mim: module.is_mim,
        contributed: module.contributed,
        bytes: module.bytes as u64,
    }
}

fn brought_by(brought_by: &BroughtBy) -> v1::BroughtBy {
    let service = match brought_by.service {
        ModuleService::Create => v1::brought_by::Service::Create,
        ModuleService::Join => v1::brought_by::Service::Join,
    };
    v1::BroughtBy { service: service.into(), federate: brought_by.federate.map(Handle32::raw) }
}

/// A time row, with what the server books of the federate when it knows its session.
pub(crate) fn time_row(row: &TimeRow, book: Option<&SessionBook>) -> v1::TimeRow {
    let state = match row.state {
        AdvanceState::Granted => v1::time_row::State::Granted,
        AdvanceState::Advancing => v1::time_row::State::Advancing,
    };
    let request = row.request.as_ref().map(|request| {
        let kind = match request.kind {
            TimeRequestKind::Tar => v1::time_request::Kind::Tar,
            TimeRequestKind::Tara => v1::time_request::Kind::Tara,
            TimeRequestKind::Nmr => v1::time_request::Kind::Nmr,
            TimeRequestKind::Nmra => v1::time_request::Kind::Nmra,
            TimeRequestKind::Fqr => v1::time_request::Kind::Fqr,
        };
        v1::TimeRequest { kind: kind.into(), time: Some(time(request.time)) }
    });
    v1::TimeRow {
        handle: row.handle.raw(),
        name: row.name.clone(),
        regulating: row.regulating,
        regulation_pending: row.regulation_pending,
        constrained: row.constrained,
        constrained_pending: row.constrained_pending,
        logical_time: Some(time(row.logical_time)),
        lookahead: row.lookahead.map(time),
        galt: row.galt.map(time),
        lits: row.lits.map(time),
        state: state.into(),
        request,
        asynchronous_delivery: row.asynchronous_delivery,
        queues: Some(v1::QueueLengths {
            receive_order: count(row.queues.receive_order),
            timestamp_order: count(row.queues.timestamp_order),
        }),
        grants: book.map(|book| book.grants),
        held_by: handles(&row.held_by),
        state_since: book.and_then(|book| book.state_since).map(rfc3339),
    }
}

fn handles(handles: &[FederateHandle]) -> Vec<u32> {
    handles.iter().map(|handle| handle.0).collect()
}

pub(crate) fn sync_point(point: &SyncPointView) -> v1::SyncPoint {
    let scope = match point.scope {
        SyncScope::Federation => v1::sync_point::Scope::Federation,
        SyncScope::Federates => v1::sync_point::Scope::Federates,
    };
    let state = match point.state {
        SyncState::Announced => v1::sync_point::State::Announced,
        SyncState::Synchronized => v1::sync_point::State::Synchronized,
    };
    v1::SyncPoint {
        label: point.label.clone(),
        tag: v1_hex(&point.tag),
        registered_by: point.registered_by.0,
        scope: scope.into(),
        members: handles(&point.members),
        achieved: handles(&point.achieved),
        unsuccessful: handles(&point.unsuccessful),
        pending: handles(&point.pending),
        state: state.into(),
    }
}

fn v1_hex(octets: &[u8]) -> String {
    microrti_admin_proto::convert::hex(octets)
}

pub(crate) fn registrant(registrant: &Registrant) -> v1::Registrant {
    use v1::registrant::By;
    let by = match registrant {
        Registrant::Rti => By::Rti(true),
        Registrant::Federate { handle, name } => {
            By::Federate(v1::RegisteringFederate { handle: handle.0, name: name.clone() })
        }
    };
    v1::Registrant { by: Some(by) }
}

pub(crate) fn object_summary(object: &ObjectSummary) -> v1::ObjectSummary {
    v1::ObjectSummary {
        handle: object.handle.0,
        name: object.name.clone(),
        class: Some(named(&object.class)),
        registered_by: Some(registrant(&object.registered_by)),
    }
}

/// An object instance; `last_value` gives the last value of an attribute, by its handle.
pub(crate) fn object_detail(
    object: &ObjectView,
    mut last_value: impl FnMut(u32) -> Option<v1::LastValue>,
) -> v1::ObjectDetail {
    let summary = &object.summary;
    v1::ObjectDetail {
        handle: summary.handle.0,
        name: summary.name.clone(),
        class: Some(named(&summary.class)),
        registered_by: Some(registrant(&summary.registered_by)),
        attributes: object
            .attributes
            .iter()
            .map(|attribute| instance_attribute(attribute, last_value(attribute.handle.0)))
            .collect(),
        known_by: object.known_by.iter().map(known_by).collect(),
    }
}

fn instance_attribute(
    attribute: &InstanceAttributeView,
    last_value: Option<v1::LastValue>,
) -> v1::InstanceAttribute {
    use v1::instance_attribute::Ownership;
    let ownership = match attribute.ownership {
        OwnershipView::Owned => Ownership::Owned,
        OwnershipView::OwnedByRti => Ownership::OwnedByRti,
        OwnershipView::Unowned => Ownership::Unowned,
        OwnershipView::Divesting => Ownership::Divesting,
        OwnershipView::Acquiring => Ownership::Acquiring,
    };
    v1::InstanceAttribute {
        handle: attribute.handle.0,
        name: attribute.name.clone(),
        owner: attribute.owner.map(Handle32::raw),
        ownership: ownership.into(),
        acquirers: handles(&attribute.acquirers),
        transportation: attribute.transportation.clone(),
        order: attribute.order.clone(),
        last_value,
    }
}

fn known_by(known: &KnownBy) -> v1::KnownBy {
    v1::KnownBy { federate: known.federate.0, known_class: Some(named(&known.known_class)) }
}

pub(crate) fn federate_counters(counters: &FederateCounters) -> v1::FederateCounters {
    v1::FederateCounters {
        updates_sent: counters.updates_sent,
        reflections_received: counters.reflections_received,
        interactions_sent: counters.interactions_sent,
        interactions_received: counters.interactions_received,
        directed_interactions_sent: counters.directed_interactions_sent,
        directed_interactions_received: counters.directed_interactions_received,
        objects_registered: counters.objects_registered,
        objects_discovered: counters.objects_discovered,
        objects_updated: counters.objects_updated,
        objects_reflected: counters.objects_reflected,
        objects_deleted: counters.objects_deleted,
        objects_removed: counters.objects_removed,
        objects_deletable: counters.objects_deletable,
    }
}

pub(crate) fn federate_switches(switches: &FederateSwitchesView) -> v1::FederateSwitches {
    v1::FederateSwitches {
        object_class_relevance_advisory: switches.object_class_relevance_advisory,
        attribute_relevance_advisory: switches.attribute_relevance_advisory,
        attribute_scope_advisory: switches.attribute_scope_advisory,
        interaction_relevance_advisory: switches.interaction_relevance_advisory,
        convey_region_designator_sets: switches.convey_region_designator_sets,
        service_reporting: switches.service_reporting,
        exception_reporting: switches.exception_reporting,
        send_service_reports_to_file: switches.send_service_reports_to_file,
        automatic_resign_action: resign_action(&switches.automatic_resign_action),
        asynchronous_delivery: switches.asynchronous_delivery,
    }
}

pub(crate) fn federate_state(state: FederateStateView) -> i32 {
    use v1::federate_detail::FederateState;
    match state {
        FederateStateView::Active => FederateState::Active,
        FederateStateView::SaveInProgress => FederateState::SaveInProgress,
        FederateStateView::RestoreInProgress => FederateState::RestoreInProgress,
    }
    .into()
}

pub(crate) fn save_status(name: &str) -> i32 {
    by_name(name, v1::SaveStatus::from_str_name)
}

pub(crate) fn restore_status(name: &str) -> i32 {
    by_name(name, v1::RestoreStatus::from_str_name)
}

pub(crate) fn federate_sync_point(point: &FederateSyncPoint) -> v1::FederateSyncPoint {
    use v1::federate_sync_point::Status;
    let status = match point.status {
        SyncPointStatus::NoActivity => Status::NoActivity,
        SyncPointStatus::AttemptingToRegisterSyncPoint => Status::AttemptingToRegisterSyncPoint,
        SyncPointStatus::MovingToSyncPoint => Status::MovingToSyncPoint,
        SyncPointStatus::WaitingForRestOfFederation => Status::WaitingForRestOfFederation,
    };
    v1::FederateSyncPoint { label: point.label.clone(), status: status.into() }
}

fn subscription(mode: SubscriptionMode) -> i32 {
    match mode {
        SubscriptionMode::Active => v1::SubscriptionMode::Active,
        SubscriptionMode::Passive => v1::SubscriptionMode::Passive,
    }
    .into()
}

pub(crate) fn declarations(view: &DeclarationsView) -> v1::Declarations {
    v1::Declarations {
        object_classes: view.object_classes.iter().map(attribute_declaration).collect(),
        interaction_classes: view.interaction_classes.iter().map(interaction_declaration).collect(),
        directed_interactions: view.directed_interactions.iter().map(directed_declaration).collect(),
    }
}

fn attribute_declaration(declaration: &AttributeDeclaration) -> v1::AttributeDeclaration {
    v1::AttributeDeclaration {
        class: Some(named(&declaration.class)),
        attribute: Some(named(&declaration.attribute)),
        published: declaration.published,
        subscribed: declaration.subscribed.map(subscription),
        subscribed_with_regions: declaration.subscribed_with_regions,
        order: declaration.order.clone(),
        transportation: declaration.transportation.clone(),
        update_rate: declaration.update_rate.clone(),
    }
}

fn interaction_declaration(declaration: &InteractionDeclaration) -> v1::InteractionDeclaration {
    v1::InteractionDeclaration {
        class: Some(named(&declaration.class)),
        published: declaration.published,
        subscribed: declaration.subscribed.map(subscription),
        subscribed_with_regions: declaration.subscribed_with_regions,
        order: declaration.order.clone(),
        transportation: declaration.transportation.clone(),
    }
}

fn directed_declaration(declaration: &DirectedDeclaration) -> v1::DirectedDeclaration {
    use v1::directed_declaration::Mode;
    v1::DirectedDeclaration {
        object_class: Some(named(&declaration.object_class)),
        interaction_class: Some(named(&declaration.interaction_class)),
        published: declaration.published,
        subscribed: declaration.subscribed.map(|mode| {
            match mode {
                DirectedSubscriptionMode::ByOwnership => Mode::ByOwnership,
                DirectedSubscriptionMode::Universal => Mode::Universal,
            }
            .into()
        }),
    }
}

pub(crate) fn ddm(view: &DdmView) -> v1::Ddm {
    v1::Ddm {
        regions: view
            .regions
            .iter()
            .map(|region| v1::Region {
                handle: region.handle.0,
                specification: region.specification,
                extents: region
                    .extents
                    .iter()
                    .map(|extent| v1::Extent {
                        dimension: Some(named(&extent.dimension)),
                        lower: extent.lower,
                        upper: extent.upper,
                        pending: extent
                            .pending
                            .map(|range| v1::Range { lower: range.lower, upper: range.upper }),
                    })
                    .collect(),
            })
            .collect(),
        object_subscriptions: view
            .object_subscriptions
            .iter()
            .map(|subscription_view| v1::ObjectSubscription {
                class: Some(named(&subscription_view.class)),
                attribute: Some(named(&subscription_view.attribute)),
                region: subscription_view.region.map(|region| region.0),
                update_rate: subscription_view.update_rate.clone(),
                mode: subscription(subscription_view.mode),
            })
            .collect(),
        interaction_subscriptions: view
            .interaction_subscriptions
            .iter()
            .map(|subscription_view| v1::InteractionSubscription {
                class: Some(named(&subscription_view.class)),
                region: subscription_view.region.map(|region| region.0),
                mode: subscription(subscription_view.mode),
            })
            .collect(),
        update_associations: view
            .update_associations
            .iter()
            .map(|association| v1::UpdateAssociation {
                object: association.object.0,
                attribute: Some(named(&association.attribute)),
                region: association.region.0,
                in_effect: association.in_effect,
            })
            .collect(),
    }
}

pub(crate) fn known_object(object: &KnownObjectView) -> v1::KnownObject {
    v1::KnownObject {
        handle: object.handle.0,
        name: object.name.clone(),
        registered_class: Some(named(&object.registered_class)),
        known_class: Some(named(&object.known_class)),
        owned_attributes: object.owned_attributes.iter().map(named).collect(),
    }
}

pub(crate) fn authorization(view: &AuthorizationView) -> v1::Authorization {
    v1::Authorization {
        enabled: view.enabled,
        authorizer: view.authorizer.clone(),
        federations_with_own_password: view.federations_with_own_password.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every value of an enumeration of the standard, as the engine names it (in lower case).
    fn names<E: TryFrom<i32>>(name: impl Fn(&E) -> &'static str) -> Vec<String> {
        (0..64)
            .filter_map(|number| E::try_from(number).ok())
            .map(|value| name(&value).to_ascii_lowercase())
            .collect()
    }

    #[test]
    fn every_value_the_engine_names_is_a_value_of_the_schema() {
        use microrti_proto as fedpro;
        let resign = names(|action: &fedpro::ResignAction| action.as_str_name());
        let save = names(|status: &fedpro::SaveStatus| status.as_str_name());
        let restore = names(|status: &fedpro::RestoreStatus| status.as_str_name());
        let save_failures = names(|reason: &fedpro::SaveFailureReason| reason.as_str_name());
        let restore_failures = names(|reason: &fedpro::RestoreFailureReason| reason.as_str_name());
        assert_eq!((resign.len(), save.len(), restore.len()), (6, 4, 6));
        assert_eq!((save_failures.len(), restore_failures.len()), (6, 5));
        for name in &resign {
            assert_ne!(resign_action(name), 0, "{name}");
        }
        for name in &save {
            assert_ne!(save_status(name), 0, "{name}");
        }
        for name in &restore {
            assert_ne!(restore_status(name), 0, "{name}");
        }
        for name in &save_failures {
            assert_ne!(by_name(name, v1::SaveFailureReason::from_str_name), 0, "{name}");
        }
        for name in &restore_failures {
            assert_ne!(by_name(name, v1::RestoreFailureReason::from_str_name), 0, "{name}");
        }
        assert_eq!(resign_action("unknown"), 0);
    }
}
