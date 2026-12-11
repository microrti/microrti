//! How the views of [`super`] are taken from the engine state, and the inspection methods of [`Rti`].

use std::collections::{BTreeMap, BTreeSet};

use microrti_fom::{Fdd, OrderType};
use microrti_proto::{RestoreStatus, SaveStatus};

use super::*;
use crate::coordination::{FederateState, SyncPointStatus as CoordinationSyncStatus};
use crate::federation::ownership::Owner;
use crate::federation::{Federate, Federation};
use crate::handles::{ParameterHandle, TransportationTypeHandle};
use crate::mom::RTI_PRODUCER;
use crate::rti::Rti;
use crate::timemgmt::AdvanceKind;

/// Fully qualified name of the root of the MOM object classes (11.2).
const MOM_OBJECT_ROOT: &str = "HLAobjectRoot.HLAmanager";
/// Fully qualified name of the root of the MOM interaction classes (11.3).
const MOM_INTERACTION_ROOT: &str = "HLAinteractionRoot.HLAmanager";

// ---------------------------------------------------------------------------------------------------
// names

fn object_class(fdd: &Fdd, class: ObjectClassHandle) -> Named<ObjectClassHandle> {
    Named { handle: class, name: fdd.object_class_name(class.into()).unwrap_or_default().to_owned() }
}

fn attribute(fdd: &Fdd, attribute: AttributeHandle) -> Named<AttributeHandle> {
    Named { handle: attribute, name: fdd.attribute_name(attribute.into()).unwrap_or_default().to_owned() }
}

fn interaction_class(fdd: &Fdd, class: InteractionClassHandle) -> Named<InteractionClassHandle> {
    Named { handle: class, name: fdd.interaction_class_name(class.into()).unwrap_or_default().to_owned() }
}

fn dimension(fdd: &Fdd, dimension: DimensionHandle) -> Named<DimensionHandle> {
    Named { handle: dimension, name: fdd.dimension_name(dimension.into()).unwrap_or_default().to_owned() }
}

fn transportation_name(fdd: &Fdd, transportation: Option<TransportationTypeHandle>) -> String {
    transportation.and_then(|handle| fdd.transportation_name(handle.into())).unwrap_or_default().to_owned()
}

fn order_name(order: OrderType) -> String {
    order.name().to_owned()
}

/// A proto enumerator name in snake case: `FEDERATE_SAVING` becomes `federate_saving`.
fn snake(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn is_mom_object_class(fdd: &Fdd, class: ObjectClassHandle) -> bool {
    fdd.object_class_by_name(MOM_OBJECT_ROOT)
        .is_some_and(|root| fdd.is_object_class_or_subclass(class.into(), root))
}

fn is_mom_interaction_class(fdd: &Fdd, class: InteractionClassHandle) -> bool {
    fdd.interaction_class_by_name(MOM_INTERACTION_ROOT)
        .is_some_and(|root| fdd.is_interaction_class_or_subclass(class.into(), root))
}

impl DeclarationScope {
    fn includes(self, mom: bool) -> bool {
        match self {
            Self::User => !mom,
            Self::Mom => mom,
            Self::All => true,
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// federation executions

fn summary(federation: &Federation) -> FederationSummary {
    FederationSummary {
        name: federation.name().to_owned(),
        time_representation: federation.time_kind().name().to_owned(),
        federates: federation.federate_count(),
    }
}

fn identity(rti: &Rti, federate: &Federate) -> FederateIdentity {
    let host = rti
        .connection(federate.conn())
        .map(|connection| connection.origin().host.clone())
        .filter(|host| !host.is_empty());
    FederateIdentity {
        handle: federate.handle(),
        name: federate.name().to_owned(),
        federate_type: federate.federate_type().to_owned(),
        host,
        connection: federate.conn(),
    }
}

fn modules(federation: &Federation) -> Vec<ModuleView> {
    let (creator, creation) = federation.creation();
    let creating_federate = creator
        .and_then(|conn| federation.federates().find(|federate| federate.conn() == conn))
        .map(Federate::handle);
    let fdd = federation.fdd();
    fdd.modules()
        .iter()
        .enumerate()
        .map(|(index, module)| {
            let brought_by = if module.is_mim || creation.contains(&module.designator) {
                BroughtBy { service: ModuleService::Create, federate: creating_federate }
            } else {
                let supplier = federation
                    .federates()
                    .find(|federate| federate.fom_modules().contains(&module.designator))
                    .map(Federate::handle);
                BroughtBy { service: ModuleService::Join, federate: supplier }
            };
            ModuleView {
                index,
                designator: module.designator.clone(),
                brought_by,
                is_mim: module.is_mim,
                contributed: module.contributed,
                bytes: module.content.len(),
            }
        })
        .collect()
}

fn save_record(record: &crate::coordination::SaveRecord) -> SaveRecordView {
    SaveRecordView { label: record.label.clone(), time: record.time.map(TimeValue::from) }
}

fn save_view(federation: &Federation) -> SaveView {
    let coordination = &federation.coordination;
    let in_progress = coordination.save_progress().map(|progress| SaveInProgress {
        label: progress.label.to_owned(),
        time: progress.time.map(TimeValue::from),
        state: match (progress.failure, progress.instructed) {
            (Some(_), _) => ProgressState::Failing,
            (None, 0) => ProgressState::Requested,
            (None, _) => ProgressState::InProgress,
        },
        instructed: progress.instructed,
        unfinished: coordination
            .save_status()
            .into_iter()
            .filter(|(_, status)| match status {
                SaveStatus::FederateWaitingForFederationToSave => false,
                // Not instructed yet, which a save that fails does not do any more.
                SaveStatus::NoSaveInProgress => progress.failure.is_none(),
                _ => true,
            })
            .map(|(handle, _)| handle)
            .collect(),
        failure: progress.failure.map(|reason| snake(reason.as_str_name())),
    });
    SaveView {
        in_progress,
        last: coordination.last_save().map(save_record),
        next: coordination.next_save().as_ref().map(save_record),
    }
}

fn restore_view(federation: &Federation) -> RestoreView {
    let coordination = &federation.coordination;
    let in_progress = coordination.restore_label().map(|label| {
        let failure = coordination.restore_failure();
        RestoreInProgress {
            label: label.to_owned(),
            state: if failure.is_some() { ProgressState::Failing } else { ProgressState::InProgress },
            unfinished: coordination
                .restore_status()
                .into_iter()
                .filter(|status| {
                    !matches!(
                        status.status,
                        RestoreStatus::FederateWaitingForFederationToRestore
                            | RestoreStatus::NoRestoreInProgress
                    )
                })
                .filter_map(|status| status.post_restore)
                .collect(),
            failure: failure.map(|reason| snake(reason.as_str_name())),
        }
    });
    RestoreView { in_progress }
}

fn federation_view(rti: &Rti, federation: &Federation) -> FederationView {
    let switches = &federation.switches;
    FederationView {
        name: federation.name().to_owned(),
        time_representation: federation.time_kind().name().to_owned(),
        hla_version: HLA_VERSION.to_owned(),
        mim: federation.fdd().mim_designator().to_owned(),
        modules: modules(federation),
        switches: FederationSwitchesView {
            auto_provide: switches.auto_provide,
            advisories_use_known_class: switches.advisories_use_known_class,
            delay_subscription_evaluation: switches.delay_subscription_evaluation,
            non_regulated_grant: switches.non_regulated_grant,
            allow_relaxed_ddm: switches.allow_relaxed_ddm,
        },
        automatic_resign_action: crate::admin::resign_action_name(
            federation.fdd().switches().automatic_resign_action,
        )
        .to_owned(),
        federates: federation.federates().map(|federate| identity(rti, federate)).collect(),
        save: save_view(federation),
        restore: restore_view(federation),
        sync_points: federation.coordination.sync_points().len(),
        objects: federation.objects.len(),
        regions: federation.ddm.regions.len(),
    }
}

// ---------------------------------------------------------------------------------------------------
// time

/// The rows of every joined federate, in handle order.
fn time_rows(federation: &Federation) -> Vec<TimeRow> {
    let setters = federation.galt_setters();
    federation.federates().map(|federate| time_row(federation, federate, &setters)).collect()
}

/// `galt_setters` is what [`Federation::galt_setters`] gives.
fn time_row(federation: &Federation, federate: &Federate, galt_setters: &[FederateHandle]) -> TimeRow {
    let handle = federate.handle();
    let initial = TimeValue::from(federation.time_kind().initial());
    let Some(status) = federation.time_status(handle) else {
        // Every joined federate has a temporal state; a row of initial values keeps the view total.
        return TimeRow {
            handle,
            name: federate.name().to_owned(),
            regulating: false,
            regulation_pending: false,
            constrained: false,
            constrained_pending: false,
            logical_time: initial,
            lookahead: None,
            galt: None,
            lits: None,
            state: AdvanceState::Granted,
            request: None,
            held_by: Vec::new(),
            asynchronous_delivery: false,
            queues: QueueLengths { receive_order: 0, timestamp_order: 0 },
        };
    };
    let request = status.advancing.map(|(kind, time)| TimeRequest {
        kind: match kind {
            AdvanceKind::TimeAdvanceRequest => TimeRequestKind::Tar,
            AdvanceKind::TimeAdvanceRequestAvailable => TimeRequestKind::Tara,
            AdvanceKind::NextMessageRequest => TimeRequestKind::Nmr,
            AdvanceKind::NextMessageRequestAvailable => TimeRequestKind::Nmra,
            AdvanceKind::FlushQueueRequest => TimeRequestKind::Fqr,
        },
        time: TimeValue::from(time),
    });
    TimeRow {
        handle,
        name: federate.name().to_owned(),
        regulating: status.regulating,
        regulation_pending: status.regulation_pending,
        constrained: status.constrained,
        constrained_pending: status.constrained_pending,
        logical_time: TimeValue::from(status.logical_time),
        lookahead: status.lookahead.map(TimeValue::from),
        galt: status.galt.and_then(TimeValue::bound),
        lits: status.lits.and_then(TimeValue::bound),
        state: if request.is_some() { AdvanceState::Advancing } else { AdvanceState::Granted },
        request,
        held_by: federation.held_by(handle, galt_setters),
        asynchronous_delivery: status.asynchronous_delivery,
        queues: QueueLengths {
            receive_order: status.receive_order_queue,
            timestamp_order: status.timestamp_order_queue,
        },
    }
}

// ---------------------------------------------------------------------------------------------------
// synchronization points

fn sync_points(federation: &Federation) -> Vec<SyncPointView> {
    let points = federation.coordination.sync_points();
    points
        .labels()
        .filter_map(|label| {
            let members = points.members(label)?;
            let pending: Vec<FederateHandle> = members
                .iter()
                .filter(|(_, achieved)| achieved.is_none())
                .map(|(handle, _)| *handle)
                .collect();
            let achieved = members
                .iter()
                .filter(|(_, achieved)| achieved.is_some())
                .map(|(handle, _)| *handle)
                .collect();
            let unsuccessful = members
                .iter()
                .filter(|(_, achieved)| *achieved == Some(false))
                .map(|(handle, _)| *handle)
                .collect();
            let wide = points.is_federation_wide(label).unwrap_or(false);
            Some(SyncPointView {
                label: label.to_owned(),
                tag: points.tag(label).cloned().unwrap_or_default(),
                registered_by: points.registrant(label).unwrap_or(RTI_PRODUCER),
                scope: if wide { SyncScope::Federation } else { SyncScope::Federates },
                members: members.iter().map(|(handle, _)| *handle).collect(),
                achieved,
                unsuccessful,
                state: if pending.is_empty() { SyncState::Synchronized } else { SyncState::Announced },
                pending,
            })
        })
        .collect()
}

fn sync_point_status(status: CoordinationSyncStatus) -> SyncPointStatus {
    match status {
        CoordinationSyncStatus::NoActivity => SyncPointStatus::NoActivity,
        CoordinationSyncStatus::AttemptingToRegisterSyncPoint => {
            SyncPointStatus::AttemptingToRegisterSyncPoint
        }
        CoordinationSyncStatus::MovingToSyncPoint => SyncPointStatus::MovingToSyncPoint,
        CoordinationSyncStatus::WaitingForRestOfFederation => SyncPointStatus::WaitingForRestOfFederation,
    }
}

// ---------------------------------------------------------------------------------------------------
// objects

fn object_summary(
    federation: &Federation,
    object: &crate::federation::objects::ObjectInstance,
) -> ObjectSummary {
    let registrant = object.registered_by();
    let registered_by = if registrant == RTI_PRODUCER {
        Registrant::Rti
    } else {
        Registrant::Federate {
            handle: registrant,
            name: federation.federate(registrant).map(|federate| federate.name().to_owned()),
        }
    };
    ObjectSummary {
        handle: object.handle(),
        name: object.name().to_owned(),
        class: object_class(federation.fdd(), object.class()),
        registered_by,
    }
}

fn object_view(federation: &Federation, object: &crate::federation::objects::ObjectInstance) -> ObjectView {
    let fdd = federation.fdd();
    let instance = object.handle();
    let attributes = object
        .attributes
        .iter()
        .map(|(handle, state)| {
            let ownership = &state.ownership;
            let owner = ownership.owner();
            let view = if ownership.divestiture().is_some() {
                OwnershipView::Divesting
            } else if !ownership.acquirers().is_empty() {
                OwnershipView::Acquiring
            } else {
                match owner {
                    Owner::Federate(_) => OwnershipView::Owned,
                    Owner::Rti => OwnershipView::OwnedByRti,
                    Owner::Unowned => OwnershipView::Unowned,
                }
            };
            InstanceAttributeView {
                handle: *handle,
                name: fdd.attribute_name((*handle).into()).unwrap_or_default().to_owned(),
                owner: owner.federate(),
                ownership: view,
                acquirers: ownership.acquirers().iter().map(|acquirer| acquirer.federate).collect(),
                transportation: transportation_name(
                    fdd,
                    federation.attribute_transportation_in_use(instance, *handle),
                ),
                order: order_name(state.order),
            }
        })
        .collect();
    let known_by = federation
        .federates()
        .filter_map(|federate| {
            let class = federate.known.class_of(instance)?;
            Some(KnownBy { federate: federate.handle(), known_class: object_class(fdd, class) })
        })
        .collect();
    ObjectView { summary: object_summary(federation, object), attributes, known_by }
}

// ---------------------------------------------------------------------------------------------------
// federates

fn federate_summary(rti: &Rti, federation: &Federation, federate: &Federate) -> FederateSummary {
    let handle = federate.handle();
    FederateSummary {
        identity: identity(rti, federate),
        regulating: federation.is_time_regulating(handle),
        constrained: federation.is_time_constrained(handle),
    }
}

fn federate_view(rti: &Rti, federation: &Federation, federate: &Federate) -> FederateView {
    let handle = federate.handle();
    let coordination = &federation.coordination;
    let time = time_row(federation, federate, &federation.galt_setters());
    let switches = &federate.switches;
    let mut seen = BTreeSet::new();
    let modules = federate
        .fom_modules()
        .iter()
        .filter(|designator| seen.insert(designator.as_str()))
        .cloned()
        .collect();
    let restore_state = coordination
        .restore_status()
        .into_iter()
        .find(|status| status.post_restore.unwrap_or(status.pre_restore) == handle)
        .map_or(RestoreStatus::NoRestoreInProgress, |status| status.status);
    let points = coordination.sync_points();
    FederateView {
        identity: identity(rti, federate),
        modules,
        counters: federation.mom_counters(handle),
        switches: FederateSwitchesView {
            object_class_relevance_advisory: switches.object_class_relevance_advisory,
            attribute_relevance_advisory: switches.attribute_relevance_advisory,
            attribute_scope_advisory: switches.attribute_scope_advisory,
            interaction_relevance_advisory: switches.interaction_relevance_advisory,
            convey_region_designator_sets: switches.convey_region_designator_sets,
            service_reporting: switches.service_reporting,
            exception_reporting: switches.exception_reporting,
            send_service_reports_to_file: switches.send_service_reports_to_file,
            automatic_resign_action: crate::admin::resign_action_name(switches.automatic_resign_directive)
                .to_owned(),
            asynchronous_delivery: time.asynchronous_delivery,
        },
        time,
        federate_state: match coordination.federate_state(handle) {
            FederateState::ActiveFederate => FederateStateView::Active,
            FederateState::FederateSaveInProgress => FederateStateView::SaveInProgress,
            FederateState::FederateRestoreInProgress => FederateStateView::RestoreInProgress,
        },
        save_state: snake(coordination.federate_save_status(handle).as_str_name()),
        restore_state: snake(restore_state.as_str_name()),
        sync_points: points
            .labels()
            .map(|label| FederateSyncPoint {
                label: label.to_owned(),
                status: sync_point_status(points.federate_status(handle, label)),
            })
            .collect(),
    }
}

fn declarations(federation: &Federation, federate: &Federate, scope: DeclarationScope) -> DeclarationsView {
    let fdd = federation.fdd();
    let handle = federate.handle();
    let declared = &federate.declarations;
    let ddm = &federation.ddm;

    // Object classes: every (class, attribute) pair that is published, subscribed, or subscribed with
    // regions.
    let mut pairs: BTreeSet<(ObjectClassHandle, AttributeHandle)> = BTreeSet::new();
    for class in declared.published_classes() {
        pairs.extend(declared.published_attributes(class).into_iter().map(|attribute| (class, attribute)));
    }
    for (class, attributes) in declared.object_subscriptions() {
        pairs.extend(attributes.keys().map(|attribute| (class, *attribute)));
    }
    for (class, attributes) in ddm.attribute_subscriptions_of(handle) {
        pairs.extend(attributes.keys().map(|attribute| (class, *attribute)));
    }
    let object_classes = pairs
        .into_iter()
        .filter(|(class, _)| scope.includes(is_mom_object_class(fdd, *class)))
        .map(|(class, handle_of_attribute)| {
            let subscription = declared.attribute_subscription(class, handle_of_attribute);
            AttributeDeclaration {
                class: object_class(fdd, class),
                attribute: attribute(fdd, handle_of_attribute),
                published: declared.is_attribute_published(class, handle_of_attribute),
                subscribed: subscription.map(|subscription| mode(subscription.active)),
                subscribed_with_regions: ddm
                    .attribute_subscription(handle, class, handle_of_attribute)
                    .is_some(),
                order: order_name(federation.default_attribute_order(handle, handle_of_attribute)),
                transportation: transportation_name(
                    fdd,
                    federation.default_attribute_transportation(handle, handle_of_attribute),
                ),
                update_rate: subscription.and_then(|subscription| subscription.update_rate.clone()),
            }
        })
        .collect();

    // Interaction classes.
    let mut classes: BTreeSet<InteractionClassHandle> = declared.published_interactions().collect();
    classes.extend(declared.interaction_subscriptions().map(|(class, _)| class));
    classes.extend(ddm.interaction_subscriptions_of(handle).map(|(class, _)| class));
    let interaction_classes = classes
        .into_iter()
        .filter(|class| scope.includes(is_mom_interaction_class(fdd, *class)))
        .map(|class| InteractionDeclaration {
            class: interaction_class(fdd, class),
            published: declared.is_interaction_published(class),
            subscribed: declared
                .interaction_subscription(class)
                .map(|subscription| mode(subscription.active)),
            subscribed_with_regions: ddm.is_interaction_subscribed(handle, class),
            order: order_name(federation.interaction_order(Some(handle), class)),
            transportation: transportation_name(
                fdd,
                federation.interaction_transportation_in_use(handle, class),
            ),
        })
        .collect();

    // Directed interactions.
    let mut directed: BTreeSet<(ObjectClassHandle, InteractionClassHandle)> = BTreeSet::new();
    for (class, interactions) in declared.directed_publications() {
        directed.extend(interactions.iter().map(|interaction| (class, *interaction)));
    }
    for (class, interactions) in declared.directed_subscriptions() {
        directed.extend(interactions.map(|interaction| (class, interaction)));
    }
    let directed_interactions = directed
        .into_iter()
        .filter(|(class, _)| scope.includes(is_mom_object_class(fdd, *class)))
        .map(|(class, interaction)| DirectedDeclaration {
            object_class: object_class(fdd, class),
            interaction_class: interaction_class(fdd, interaction),
            published: declared.is_directed_published(class, interaction),
            subscribed: declared.directed_subscription(class, interaction).map(|subscription| {
                match subscription {
                    crate::federation::declaration::DirectedSubscription::ByOwnership => {
                        DirectedSubscriptionMode::ByOwnership
                    }
                    crate::federation::declaration::DirectedSubscription::Universal => {
                        DirectedSubscriptionMode::Universal
                    }
                }
            }),
        })
        .collect();

    DeclarationsView { object_classes, interaction_classes, directed_interactions }
}

fn mode(active: bool) -> SubscriptionMode {
    if active { SubscriptionMode::Active } else { SubscriptionMode::Passive }
}

fn ddm_view(federation: &Federation, federate: &Federate) -> DdmView {
    let fdd = federation.fdd();
    let handle = federate.handle();
    let ddm = &federation.ddm;
    let regions = ddm
        .regions
        .regions_of(handle)
        .map(|region| RegionView {
            handle: region,
            specification: ddm.regions.is_specification(region),
            extents: ddm
                .regions
                .extents(region)
                .unwrap_or_default()
                .into_iter()
                .map(|extent| ExtentView {
                    dimension: dimension(fdd, extent.dimension),
                    lower: extent.committed.map(|range| range.lower()),
                    upper: extent.committed.map(|range| range.upper()),
                    pending: extent
                        .pending
                        .map(|range| RangeView { lower: range.lower(), upper: range.upper() }),
                })
                .collect(),
        })
        .collect();

    // Subscriptions without regions first for the same class and attribute: `None` sorts first.
    type Key = (ObjectClassHandle, AttributeHandle, Option<RegionHandle>);
    let mut object_rows: BTreeMap<Key, (Option<String>, bool)> = BTreeMap::new();
    for (class, attributes) in federate.declarations.object_subscriptions() {
        for (handle_of_attribute, subscription) in attributes {
            object_rows.insert(
                (class, *handle_of_attribute, None),
                (subscription.update_rate.clone(), subscription.active),
            );
        }
    }
    for (class, attributes) in ddm.attribute_subscriptions_of(handle) {
        for (handle_of_attribute, subscription) in attributes {
            for region in subscription.regions.regions() {
                object_rows.insert(
                    (class, *handle_of_attribute, Some(*region)),
                    (subscription.update_rate.clone(), subscription.regions.is_active(*region)),
                );
            }
        }
    }
    let object_subscriptions = object_rows
        .into_iter()
        .map(|((class, handle_of_attribute, region), (update_rate, active))| ObjectSubscriptionView {
            class: object_class(fdd, class),
            attribute: attribute(fdd, handle_of_attribute),
            region,
            update_rate,
            mode: mode(active),
        })
        .collect();

    let mut interaction_rows: BTreeMap<(InteractionClassHandle, Option<RegionHandle>), bool> =
        BTreeMap::new();
    for (class, subscription) in federate.declarations.interaction_subscriptions() {
        interaction_rows.insert((class, None), subscription.active);
    }
    for (class, subscription) in ddm.interaction_subscriptions_of(handle) {
        for region in subscription.regions() {
            interaction_rows.insert((class, Some(*region)), subscription.is_active(*region));
        }
    }
    let interaction_subscriptions = interaction_rows
        .into_iter()
        .map(|((class, region), active)| InteractionSubscriptionView {
            class: interaction_class(fdd, class),
            region,
            mode: mode(active),
        })
        .collect();

    let mut update_associations = Vec::new();
    for (instance, handle_of_attribute, associated) in ddm.update_associations_of(handle) {
        let in_effect = federation
            .objects
            .get(instance)
            .is_some_and(|object| object.is_owned_by(handle, handle_of_attribute));
        for region in associated {
            update_associations.push(UpdateAssociationView {
                object: instance,
                attribute: attribute(fdd, handle_of_attribute),
                region: *region,
                in_effect,
            });
        }
    }
    DdmView { regions, object_subscriptions, interaction_subscriptions, update_associations }
}

fn known_objects(federation: &Federation, federate: &Federate) -> Vec<KnownObjectView> {
    let fdd = federation.fdd();
    let handle = federate.handle();
    federate
        .known
        .handles()
        .filter_map(|instance| {
            let object = federation.objects.get(instance)?;
            let known = federate.known.class_of(instance)?;
            Some(KnownObjectView {
                handle: instance,
                name: object.name().to_owned(),
                registered_class: object_class(fdd, object.class()),
                known_class: object_class(fdd, known),
                owned_attributes: object
                    .attributes
                    .iter()
                    .filter(|(_, state)| state.ownership.is_owned_by(handle))
                    .map(|(owned, _)| attribute(fdd, *owned))
                    .collect(),
            })
        })
        .collect()
}

fn federation_dump(rti: &Rti, federation: &Federation) -> FederationDump {
    FederationDump {
        federation: federation_view(rti, federation),
        time: time_rows(federation),
        sync_points: sync_points(federation),
        objects: federation.objects.iter().map(|object| object_view(federation, object)).collect(),
        federates: federation
            .federates()
            .map(|federate| FederateDump {
                federate: federate_view(rti, federation, federate),
                declarations: declarations(federation, federate, DeclarationScope::All),
                ddm: ddm_view(federation, federate),
                known_objects: known_objects(federation, federate),
            })
            .collect(),
    }
}

// ---------------------------------------------------------------------------------------------------
// the methods of the engine

/// Read-only inspection for the administration interface of a host (module [`crate::inspect`]).
impl Rti {
    /// Every federation execution, in the order of the names.
    pub fn inspect_federations(&self) -> Vec<FederationSummary> {
        self.federations().map(summary).collect()
    }

    /// One federation execution: version, MIM, modules, switches, federates, save and restore, counts.
    pub fn inspect_federation(&self, federation: &str) -> Option<FederationView> {
        Some(federation_view(self, self.federation(federation)?))
    }

    /// The federation save and the federation restore of a federation execution, alone.
    pub fn inspect_save_and_restore(&self, federation: &str) -> Option<(SaveView, RestoreView)> {
        let state = self.federation(federation)?;
        Some((save_view(state), restore_view(state)))
    }

    /// The current FDD of a federation execution (4.1.4): every class, attribute, parameter, dimension,
    /// transportation type, update rate, switch and data type, by handle and by name.
    pub fn federation_fdd(&self, federation: &str) -> Option<&Fdd> {
        Some(self.federation(federation)?.fdd())
    }

    /// The current FDD as an XML document: the value of the MOM attribute `HLAcurrentFDD` (4.1.4.2).
    pub fn current_fdd_document(&self, federation: &str) -> Option<String> {
        Some(self.federation(federation)?.fdd().to_xml())
    }

    /// The content of a module of the FDD as it was received, by its [`ModuleView::index`]; the MIM is
    /// at index zero. `None` for an unknown federation execution or index.
    pub fn fom_module(&self, federation: &str, index: usize) -> Option<Vec<u8>> {
        Some(self.federation(federation)?.fdd().modules().get(index)?.content.clone())
    }

    /// One row per joined federate, in handle order: its temporal state (clause 8).
    pub fn inspect_time(&self, federation: &str) -> Option<Vec<TimeRow>> {
        Some(time_rows(self.federation(federation)?))
    }

    /// The registered synchronization points, in the order of the labels.
    pub fn inspect_sync_points(&self, federation: &str) -> Option<Vec<SyncPointView>> {
        Some(sync_points(self.federation(federation)?))
    }

    /// Every object instance, in handle order (the MOM instances last: their handles start at 2^63).
    pub fn inspect_objects(&self, federation: &str) -> Option<Vec<ObjectSummary>> {
        let state = self.federation(federation)?;
        Some(state.objects.iter().map(|object| object_summary(state, object)).collect())
    }

    /// One object instance with its attributes and the federates that know it.
    pub fn inspect_object(&self, federation: &str, object: ObjectInstanceHandle) -> Option<ObjectView> {
        let state = self.federation(federation)?;
        Some(object_view(state, state.objects.get(object)?))
    }

    /// Every joined federate, in handle order.
    pub fn inspect_federates(&self, federation: &str) -> Option<Vec<FederateSummary>> {
        let state = self.federation(federation)?;
        Some(state.federates().map(|federate| federate_summary(self, state, federate)).collect())
    }

    /// One joined federate: identity, modules, MOM counters, time, switches, save, restore and
    /// synchronization point states.
    pub fn inspect_federate(&self, federation: &str, federate: FederateHandle) -> Option<FederateView> {
        let state = self.federation(federation)?;
        Some(federate_view(self, state, state.federate(federate)?))
    }

    /// The publications and subscriptions of a joined federate, restricted to the user classes, the
    /// MOM classes or neither.
    pub fn inspect_declarations(
        &self,
        federation: &str,
        federate: FederateHandle,
        scope: DeclarationScope,
    ) -> Option<DeclarationsView> {
        let state = self.federation(federation)?;
        Some(declarations(state, state.federate(federate)?, scope))
    }

    /// The regions of a joined federate, its subscriptions with and without regions and its update
    /// region associations (clause 9).
    pub fn inspect_ddm(&self, federation: &str, federate: FederateHandle) -> Option<DdmView> {
        let state = self.federation(federation)?;
        Some(ddm_view(state, state.federate(federate)?))
    }

    /// The object instances a joined federate knows, in handle order.
    pub fn inspect_known_objects(
        &self,
        federation: &str,
        federate: FederateHandle,
    ) -> Option<Vec<KnownObjectView>> {
        let state = self.federation(federation)?;
        Some(known_objects(state, state.federate(federate)?))
    }

    /// Everything above for every federation execution, and the authorization settings.
    pub fn inspect_all(&self) -> EngineDump {
        EngineDump {
            authorization: self.inspect_authorization(),
            federations: self.federations().map(|federation| federation_dump(self, federation)).collect(),
        }
    }

    // -----------------------------------------------------------------------------------------------
    // look-ups for the records of a host (trace, traffic, last values)

    /// The federate joined on a connection: federation execution, handle and name. `None` for a
    /// connection that is unknown or not joined.
    pub fn federate_of(&self, conn: ConnId) -> Option<FederateRef> {
        let membership = self.connection(conn)?.membership()?;
        let federate = self.federation(&membership.federation)?.federate(membership.federate)?;
        Some(FederateRef {
            federation: membership.federation.clone(),
            handle: federate.handle(),
            name: federate.name().to_owned(),
        })
    }

    /// The registered class of an object instance, with its fully qualified name.
    pub fn object_class_of(
        &self,
        federation: &str,
        object: ObjectInstanceHandle,
    ) -> Option<(ObjectClassHandle, String)> {
        let state = self.federation(federation)?;
        let class = state.objects.get(object)?.class();
        Some((class, state.fdd().object_class_name(class.into())?.to_owned()))
    }

    /// The name of an object instance.
    pub fn object_name_of(&self, federation: &str, object: ObjectInstanceHandle) -> Option<&str> {
        Some(self.federation(federation)?.objects.get(object)?.name())
    }

    /// The fully qualified name of an object class of the FDD.
    pub fn object_class_name(&self, federation: &str, class: ObjectClassHandle) -> Option<&str> {
        self.federation(federation)?.fdd().object_class_name(class.into())
    }

    /// The name of a class attribute of the FDD.
    pub fn attribute_name(&self, federation: &str, attribute: AttributeHandle) -> Option<&str> {
        self.federation(federation)?.fdd().attribute_name(attribute.into())
    }

    /// The fully qualified name of an interaction class of the FDD.
    pub fn interaction_class_name(&self, federation: &str, class: InteractionClassHandle) -> Option<&str> {
        self.federation(federation)?.fdd().interaction_class_name(class.into())
    }

    /// The name of a parameter of the FDD.
    pub fn parameter_name(&self, federation: &str, parameter: ParameterHandle) -> Option<&str> {
        self.federation(federation)?.fdd().parameter_name(parameter.into())
    }
}
