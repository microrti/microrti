# microrti-engine

The RTI as a synchronous state machine: `Rti::call(conn, CallRequest) -> CallResponse`, callbacks leave
through `Rti::take_callbacks`. Contract: `docs/ARCHITECTURE.md` 3 and 4. This file is the working guide for
whoever changes a service group.

The engine reads nothing itself, FOM modules named by URL included: its host asks `Rti::fom_urls_to_read`,
reads them (`microrti_fom::FomUrlReader`) and calls `Rti::call_with_fom_urls`.

Part of [MicroRTI](https://microrti.org), an open-source implementation of HLA 4 (IEEE Std
1516-2025, 1516.1-2025 and 1516.2-2025) in Rust. Licensed under Apache-2.0.

## Where things are

| File | Content | Edited by |
| --- | --- | --- |
| `src/meta.rs` | `ServiceMeta` table, `ServiceGroup`, `ServiceRequest`, `meta_of`, `default_requests` | generator only |
| `src/dispatch.rs` | `Ctx`, `precheck`, `dispatch`; `route` between the `@generated` markers | hand, except `route` |
| `src/services/<group>.rs` | one handler per `CallRequest` alternative | hand (stubs generated once) |
| `src/rti.rs`, `src/conn.rs` | public API, connection table, federation directory, outboxes, ready set | hand |
| `src/auth.rs` | `Authorizer`, `HLAauthorizer` (with the passwords of federation executions), `HLAunicodeString` codec | hand |
| `src/inspect/` | read-only view for the administration interface of a host: types in `mod.rs`, built in `views.rs` | hand |
| `src/admin.rs` | administration actions `Rti::admin_resign`, `Rti::admin_destroy`, `AdminError` | hand |
| `src/handles.rs`, `src/convert.rs` | handle newtypes, protobuf <-> engine conversions | hand |
| `src/federation/` | state of a federation execution and the seams between service groups (kernel guide below) | hand |
| `src/timemgmt/`, `src/regions/`, `src/ownership/`, `src/coordination/`, `src/mom/` | components of the other service groups | hand |
| `tests/common/mod.rs` | test harness | hand |

## Implementing a handler

```rust
/// Publish Object Class Attributes (5.2).
pub(crate) fn publish_object_class_attributes(
    ctx: &mut Ctx<'_>,
    req: PublishObjectClassAttributesRequest,
) -> RtiResult<PublishObjectClassAttributesResponse> {
    let class: ObjectClassHandle = convert::decode_handle(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?;
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    ...
}
```

* `dispatch` has already answered `NotConnected`, `FederateNotExecutionMember`, `RestoreInProgress` and
  `SaveInProgress` (in this precedence) from the flags of the service's row. The handler starts with the
  service specific checks. Exception lists are in order of increasing precedence (1.6): check the last
  listed exception first. Return an error before changing any state.
* Join Federation Execution is the one service that lists save / restore in progress without requiring
  membership: its handler checks them for the federation execution to join.
* `Ctx`: `rti` (field, `&mut Rti`), `conn_id()`, `connection()`, `connection_mut()`, `membership()`,
  `federate_handle()`, `federation()`, `federation_mut()` (the last four answer
  `FederateNotExecutionMember` when not joined), `emit(conn, callback)` / `emit_to_caller(callback)` for
  callbacks outside a federation execution (4.8, 4.10), `authorize_federation_operation(name)` and
  `authorize_federate_operation(federation, federate_name, federate_type)` for 4.5, 4.6, 4.11.
* `Rti` internals for federation management: `insert_federation`, `remove_federation`, `federation(_mut)`,
  `federations()`, `Connection::join(Membership)` / `leave()`, `push_callback`.
* A callback for a joined federate never goes to `emit` or `push_callback`: it goes through
  `Federation::deliver` or `Federation::deliver_with_regions` (kernel guide below).
* No service is a stub any more. A stub would answer `RTIinternalError` with
  `not implemented: <service name> (<clause>)`; `tests/stubs.rs` calls every alternative and compares the
  stubs it finds with `tests/data/stubs.txt`, which is empty, and the unit test
  `every_service_is_routed_for_a_joined_federate` in `src/rti.rs` checks that no service of clauses 4 to
  10 answers that way.

### Exceptions of clause 4 that no handler raises

`meta.rs` takes the exception lists from the official APIs. Four exceptions of Connect (4.2), Disconnect
(4.3), Join Federation Execution (4.11) and Resign Federation Execution (4.12) cannot come from the engine,
by construction; the federate's library raises them (`microrti-client`, see its crate documentation), and
its tests and the end-to-end tests prove them, not the tests of this crate:

| Exception | Alternatives | Why the engine cannot raise it | Proof |
| --- | --- | --- | --- |
| `ConnectionFailed` (4.2.5 c) | the four of Connect | the engine sees a Connect only through a session that exists | client `services.rs`; end-to-end `federates.rs`, `connect.rs` |
| `UnsupportedCallbackModel` (4.2.5 d) | the four of Connect | the callback model is not part of the Connect messages (12.13.3.2); `microrti-client` cannot even express another model at Connect, its `CallbackModel` has the two standard values and `CallbackModel::try_from` raises the exception for any other | client `services.rs` (the conversion) |
| `CallNotAllowedFromWithinCallback` (12.8, the API mappings; not in the lists of clause 4) | the four of Connect, Disconnect, the four of Join, Resign | callbacks are delivered by the federate's library (12.13.3.2), and calls and callbacks travel independently on a session: a call does not tell whether a callback made it | client `callback_models.rs`; end-to-end `audit_c4.rs` |
| `CouldNotCreateLogicalTimeFactory` (4.11.5 a) | the four of Join | the library creates the time factory from the name in the Join result (12.11.5.3, 12.12.5.3); the engine names only `HLAinteger64Time` or `HLAfloat64Time`, since Create refuses any other name with this exception (4.5.5 a, `tests/create.rs`) | client `services.rs` |

The Exceptions column of `docs/COMPLIANCE.md` counts them as tested when a test of the client or an
end-to-end test calls the client method of the alternative and names the exception; the conversion test of
`UnsupportedCallbackModel` calls no Connect, so those four cells stay open there.

## Kernel guide for service engineers

All 178 Federate Protocol request alternatives for clauses 4 to 10 have handlers. A handler is not a
conformance claim: see the notes of its service group below and `docs/COMPLIANCE.md`.

### State: where your fields go

`src/federation/mod.rs` has the table of files. One struct per concern, each in its own file, all
`Serialize + Deserialize + PartialEq` with ordered containers (the unit test
`the_whole_state_survives_a_postcard_snapshot` round-trips a populated `Federation`).

| Struct (file) | Holds |
| --- | --- |
| `Federation` (`mod.rs`) | name, `TimeKind`, `Fdd`, federate table and handle counter, the creating connection and its FOM modules, and one field per component: `objects`, `ddm`, `switches`, `delivery`, `time`, `scope`, `update_advisories`, `transportation`, `update_rates`, `coordination`, `hold`, `mom_federates`, `mom_adjust`, `mom_service` |
| `Federate` (`federate.rs`) | handle, name, type, `ConnId`, FOM module designators, `declarations`, `known`, `switches` |
| `Declarations` (`declaration.rs`) | published / subscribed object class attributes (active or passive, update rate), interaction classes, directed interaction classes per object class (by ownership or universal), and the condition of the advisories 5.14 to 5.17 per published class; a subscription with regions is state of the DDM component |
| `ObjectTable`, `ObjectInstance`, `InstanceAttribute` (`objects.rs`) | instances, names, name reservations, handle counter; per instance attribute `ownership`, `transportation`, `order` |
| `KnownObjects` (`objects.rs`) | the instances a federate knows, each with its known class |
| `AttributeOwnership` (`src/ownership/state.rs`, re-exported by `ownership.rs`) | `owner: Owner::{Federate(h), Rti, Unowned}` and the clause 7 negotiation in progress |
| `FederationSwitches`, `FederateSwitches` (`switches.rs`) | 10.52 to 10.56 federation-wide (read-only for federates), 10.34 to 10.51 per federate; initial values from the FDD |

The components keep what they know about each federate, object instance or instance attribute in their
own field of `Federation`, keyed by handle (`time`, `scope`, `ddm`, `update_rates` and the others): a new
component does the same. A new field needs the same derives on its type and an initial value in the
constructor of the struct (no `serde(default)`, no `skip_serializing_if`: postcard), and it changes the
saved state, so it needs a new snapshot format number (`FORMAT` in `src/coordination/snapshot.rs`). A
handler gets the state with
`ctx.federation_mut()?` and `federation.expect_federate_mut(federate)?`, where `federate` is
`ctx.federate_handle()?`.

Arguments: `federation/args.rs` decodes a handle argument and checks it against the FDD or the object
table in one call, with the exception kind the clause has for it:
`federation.object_class_arg(req.object_class.as_ref(), ExceptionKind::ObjectClassNotDefined)?`,
`class_attributes_arg`, `interaction_class_arg`, `attribute_arg`, `parameter_arg`, `dimension_arg`,
`transportation_type_arg`, `known_object_instance_arg` (the instance and its known class at the caller),
`assigned_federate_arg`, `assigned_object_instance_arg`, `timestamp_arg`. Malformed bytes, a missing
field and a handle that designates nothing all give that exception; nothing panics.

### Delivering a callback

```rust
federation.deliver(federate, Callback::DiscoverObjectInstance(msg), DeliveryClass::Callback);
federation.deliver(federate, Callback::RemoveObjectInstanceWithTime(msg), DeliveryClass::Message(info));
federation.deliver_with_regions(federate, Callback::ReflectAttributeValuesWithTime(msg), info, &sent);
```

`Federation::deliver` and its variant `deliver_with_regions` (`delivery.rs`), which reflections and
interactions use, are the only way a callback reaches a joined federate. They stage the callback;
`dispatch` moves the staged callbacks to the outboxes, in `deliver` order, when the handler returns `Ok`,
and drops them when it returns an exception. Confirm Divestiture is the one service that keeps them when
it fails: with `NoAcquisitionPending` the new offers it made are committed (7.6). Code that runs outside
a service invocation (`federate_lost`, `Rti::tick`) calls `rti.commit_deliveries(federation_name)` itself.

`DeliveryClass::Message(MessageInfo { sender, timestamp, preferred_order, sent_order, retraction })` is
for reflect, receive, receive directed and remove. Build the callback alternative with timestamp when
the sender supplied one and leave `sent_order_type`, `received_order_type` and `optional_retraction`
alone: they are filled when the message is delivered (12.10). `delivery.rs` has the hooks of time
management (`sent_order_type`, `received_order_type`, `retraction_for`, `deliver`, `deliver_with_regions`;
`check_timestamp` is an empty leftover, the check is `check_message_timestamp` of `time.rs`); a message
waits in the queues of the time manager until the temporal state of its receiver lets it through, see
the next section.

### Time management (clause 8)

Implemented: 8.2 to 8.26 (`services/time.rs`). State: `Federation::time` (`federation/time.rs`), which
holds the `TimeManager` of `src/timemgmt/` (temporal state of every federate, receive-order and
timestamp-order queues, retraction records), the order type preferences of the federates (8.25, 8.26)
and the deletions scheduled in timestamp order (6.16.4 c). All of it is in the snapshot of `Federation`.

A service that sends messages (6.10, 6.12, 6.14, 6.16 and 9.12 do this; MOM follows the same steps):

1. after all other checks, `federation.check_message_timestamp(sender, preferred, timestamp)?` raises
   `InvalidLogicalTime` (8.1.5); `check_update_timestamp`, `check_interaction_timestamp`,
   `check_directed_interaction_timestamp` and `check_delete_timestamp` find `preferred` themselves.
   `timestamp_arg` only decodes;
2. per passel, `sent_order_type(sender, preferred, timestamp)` (Table 2 of 8.1.4); once per invocation,
   `retraction_for(sender, timestamp, any_passel_in_timestamp_order)` is the handle of the response
   (`convert::retraction_return`);
3. per receiver and passel, `deliver(receiver, callback, DeliveryClass::Message(info))`; for a
   reflection or an interaction `deliver_with_regions(receiver, callback, info, &sent)`, `sent` being
   the copy of the update region set taken once per passel or interaction with `sent_regions_of_update`
   or `sent_regions_of_interaction`.

Preferred order types: `InstanceAttribute::order` (8.24); `default_attribute_order(owner, attribute)`
for an instance attribute that gets a new owner (8.25: set `order` with it at an ownership transfer);
`interaction_order(Some(sender), class)` (8.26).

`dispatch` commits a service with `take_staged_deliveries`: only then do the staged messages and the
retraction handles reach the time manager. What the time manager produced while the service ran (the
grant or the messages a clause 8 service released, the Request Retraction † of Retract) comes first,
then the staged callbacks in `deliver` order, then what is due once the time manager has settled; the
module documentation of `delivery.rs` lists the steps. A handler that fails leaves nothing behind as long
as its clause 8 operation is its last fallible step. A message that waited in a queue is filtered again
when it is delivered (8.1.8), reflect, receive, receive directed and remove alike. So is every
interaction and directed interaction, queued or not, since its received class is the one of the moment
of receipt (5.1.3, 6.1.7), and every reflection routed while the Delay Subscription Evaluation switch is
enabled. `filter_at_delivery` in `time.rs` checks what the receiver still knows,
`filter_by_current_subscriptions` in `declaration.rs` (and its variant `..._and_regions` for a reflection
or an interaction) applies its subscriptions.

Where the decisions about one receiver are taken on the path of a message:

| When | Decision | Where |
| --- | --- | --- |
| the service is invoked | who receives (knowledge, subscription, region overlap), the reflected attributes, the passels; the callback is built, for an interaction with its sent class and all its parameters | `route_update`, `route_interaction`, `route_directed_interaction`, `route_removal`, `objects.rs`, `directed.rs` |
| the service is committed | the received order type (Table 3 of 8.1.4) and with it the queue: delivered at once, receive-order queue, timestamp-order queue | `take_staged_deliveries`, `TimeManager::submit` |
| the message leaves the time manager, at once or from its queue | knowledge, current subscriptions and committed regions, conveyed regions and update rate; the received class and parameters of an interaction; only accepted copies count for grants, floors or retraction receipts | `TimeHooks::prepare_delivery`, `filter_at_delivery` |
| the accepted message becomes a callback | order types and retraction designator | `absorb_time_events` |
| a save or restore ends | nothing: the hold layer releases what it was given | `hold.rs` |

Delay Subscription Evaluation (8.1.8, `switches.delay_subscription_evaluation`, from the FDD). With the
switch enabled, `route_update`, `route_interaction` and `route_directed_interaction` give every other
joined federate as a candidate, with every attribute the sender may update, or with the sent class and
all the parameters, and the subscriptions are evaluated only when the message leaves the time manager:
a federate that subscribes between the two receives it. With the switch disabled, routing at send time
leaves out for good a federate that does not subscribe then, and a message that waits is still checked
at delivery. The updates of the MOM object instances (`route_update` without sender) and the MOM
interactions (`send_mom_interaction`) follow the switch the same way: 11.4.1 makes no exception for the
RTI. Tests: `tests/audit_c8.rs`
(`a_queued_interaction_has_the_received_class_of_the_moment_of_receipt`,
`directed_interactions_follow_the_delay_subscription_evaluation_switch`, both with the switch enabled
and disabled), the tests of `tests/time_ddm.rs` whose names contain `delayed`, and for the MOM
`a_queued_mom_report_follows_the_delay_subscription_evaluation_switch` (`tests/mom_service.rs`) and
`a_queued_mom_reflection_follows_the_delay_subscription_evaluation_switch` (`tests/mom_objects.rs`).

Next Message Request and Next Message Request Available skip a queued timestamp whose messages are all
filtered out at delivery and grant at the first timestamp that delivers something, or at the requested
time (8.10, 8.11). The grant of Flush Queue Request counts only the timestamps of delivered messages
(8.12).

Equal timestamps. The standard leaves the order of timestamp-order messages with one timestamp open
(clause 3, 8.1.4). A federate receives them in the order of submission, except that a Remove Object
Instance † comes after the others (`TimeHooks::after_equal_timestamps`, the most significant bit of the
second half of the queue key): an update stamped like the scheduled deletion of its instance (6.10.3 i)
is reflected whether it was sent before or after the deletion.

Regions of a message that waits (clause 9). The sender's side is fixed when the service is invoked: the
update region set of the instance attributes "at the wall-clock time" of the Update Attribute Values
invocation (9.1.5 s 2), the regions of the Send Interaction With Regions invocation (9.1.3.3 a), with the
range bounds committed then; the copies conveyed to the receiver are the ones "in effect when the region
overlap calculation was performed" (9.1.7). The receiver's side is read at delivery: 8.1.8 names the
current subscriptions of the receiver when the message is eligible for delivery, and its subscription
regions with their committed bounds are part of them. So a `SentRegions` copy travels with the message
(`QueuedCallback`, also in a snapshot), `ddm_sent_update_reaches` and `ddm_sent_interaction_reaches`
(`ddm.rs`) compare it with the subscriptions of the receiver exactly as the routing predicates do, and the
callback conveys the copy if the Convey Region Designator Sets switch of the receiver is enabled when it
is invoked. Nothing the sender does later (commit, Delete Region, lost ownership, resignation) changes a
queued message.

Callbacks released by the hold layer are not filtered again. 8.1.8 fixes the evaluation at the moment
the message is eligible for delivery, which is when it leaves the time manager; the hold only keeps a
federate that saves or restores from being invoked for anything else (4.1.1, 4.1.2), and until the
release that federate cannot change its subscriptions or regions: every service that could is refused
with `SaveInProgress` or `RestoreInProgress`. A component that changes the subscriptions of another
federate (the MOM subscribe and unsubscribe interactions) has to refuse during a save or filter the
hold queue of that federate itself.

State of a federate, for the other service groups (all on `Federation`):

* `is_time_advancing(f)`, `is_time_regulating(f)`, `is_time_constrained(f)`, `logical_time(f)`,
  `any_time_managed()`, `time_status(f)` (everything MOM reports about a federate);
* `last_known_time_position(f)` (4.1.6; ask before the federate is resigned);
* `set_non_regulated_grant(enabled)` (no service calls it: the switch comes from the FDD, 10.56 reads
  `switches.non_regulated_grant`);
* `deletion_scheduled(instance)`: the instance is still in the object table, known to the federates that
  have not received its removal yet, and nobody discovers it any more;
* federation save: `time_facts(f)`, `is_valid_tso_timestamp(f, t)` and `has_received_tso_through(f, t)`,
  exposed by `TimeView` (`FederationTime` in `federation/coordination.rs`, the `TIME SEAM`) along
  with the greatest current time position among the constrained members.

Federation save and restore: the save state machine decides who is instructed and when (4.19, 4.20);
`align_time_with_save_state` (`time.rs`, called at every commit) makes the time manager wait for it. A
timed save must be strictly later than every constrained member's current time position. While the
save still has members left to instruct, its timestamp holds strict grants at or beyond it and available
or flush grants beyond it. A flush that can be granted at or before the save still drains its whole
queue, including future messages (8.12). A save without timestamp holds the advance of constrained
federates, so that one that requests an advance is instructed in the Time Advancing state. A
constrained federate with a pending Enable Time Regulation is in the Time Advancing state of its
implicit Time Advance Request Available (8.2). Initiate Federate Save † with a timestamp tells the time
manager (`time_save_initiated`): a constrained federate instructed at t receives nothing up to t any
more, and a federate that becomes time-regulating later starts where it cannot send up to t (see the
decisions in `src/timemgmt/mod.rs`). Degenerate state (8.1.6): with no time-regulating federate and the
Non-Regulated Grant switch disabled, a constrained federate that asks to become time-regulating after
such an instruction, with a lookahead that puts its start (t plus one step minus the lookahead) beyond
its logical time, can be neither granted nor instructed, and the save waits for it until a federate
becomes time-regulating or that federate disables time constrained or resigns. Aborting the save lets
the others go on; the request of that federate still waits for a time-regulating federate.
The commit calls `coordination_time_state_changed` after the time manager has settled. A federate that
saves or restores gets its grants and messages from the hold layer (`hold.rs`), behind Federation Saved †
or Federation Restored †; a snapshot has the time manager and the hold queues.

Tests: `tests/time.rs` (`world::<N>(TimeKind, non_regulated_grant)`, `Fed` with `regulate`, `constrain`,
`tar`, `nmr`, `update_at`, `send_at`, `delete_at`, and `events()` as lines such as
`receive tag @5 TSO>TSO`), with `tests/data/TimeFOM.xml`; `tests/time_ddm.rs` for messages with regions
(the DDM test FOM with every order type set to timestamp order; lines end with the conveyed regions,
`in {X 5..6}`).

### Routing

`routing.rs` only reads the state and returns recipients, ordered by federate handle (`route_discovery`:
by object instance, then by federate):

* `route_update(sender, instance, &attributes) -> Vec<UpdateRecipient { federate, attributes }>`: the
  attributes each federate subscribes at its known class of the instance;
* `route_interaction(sender, class, &parameters, sent_regions) -> Vec<InteractionRecipient { federate,
  class, parameters }>`: who receives, by the candidate received class at send time (the closest
  subscribed superclass). The callback still carries the sent class and all the parameters: the received
  class is decided at delivery (see "Time management" above);
* `route_discovery(scope) -> Vec<Discovery { federate, instance, class }>`;
* `route_removal(instance, deleter)`;
* `candidate_discovery_class`, `candidate_received_class`.

Predicates of the other groups, free functions at the top of `routing.rs`: `update_overlaps_subscription`
and `interaction_overlaps_subscription` (DDM: subscribed without regions, or with regions that overlap; see
"Data distribution management" below),
`may_update` (ownership: only the owner provides values). `objects.rs` builds the callbacks from the
recipients (`update_attribute_values`, `send_interaction`, `send_interaction_with_regions`,
`delete_object_instance`), for the services with and without regions. For the routing functions
`sender: None` is the RTI: MOM reflects its object instances with `route_update(None, ..)`
(`mom/objects.rs`), sends its interactions through `send_mom_interaction` and deletes with
`delete_object_instance(.., None, ..)`.

### Discovery

`federation.evaluate_discovery(DiscoveryScope::Instance(i) | Federate(f) | All)` finds what must be
discovered, makes the instances known and delivers Discover Object Instance. Call it after every change
that can make an instance discoverable: registration, subscription (also with regions), an instance
attribute that gets an owner, a region change, a local delete. Calling it too often is harmless.

### Object management advisories (6.18 to 6.33)

`federation.reevaluate_object_advisories(DiscoveryScope::...)` (`scope.rs`) is the one entry point for
Attributes In Scope / Out Of Scope (6.19, 6.20), Turn Updates On / Off For Object Instance (6.23, 6.24),
auto provide (6.1.9) and the transportation type of instance attributes that got a new owner (6.27).
The exception is a transfer of ownership through the unowned state (7.1.2.1): `scope_ownership_gap`
sends the Attributes Out Of Scope † of the transferred attributes before the re-evaluation. It
compares with the state of the last evaluation (`Federation::scope`, `Federation::update_advisories`)
and sends a callback per difference; too many calls are harmless. Which call after which change:

| Change | Call |
| --- | --- |
| registration, subscription and unsubscription (also with regions), an instance attribute got an owner, a region changed, local deletion | `evaluate_discovery(scope)`; it ends with the re-evaluation for the same scope |
| an instance attribute lost or changed its owner (5.3, clause 7, resignation, MOM `HLAmodifyAttributeState`) | `evaluate_discovery(DiscoveryScope::Instance(i))`, after `scope_ownership_gap`: done by `operate_ownership` (`federation/ownership.rs`) |
| deletion (6.16), resignation, lost federate | already done by `delete_object_instance` and `resign::resign` |
| Auto-Provide Switch, Advisories Use Known Class Switch (MOM `HLAsetSwitches`) | `set_auto_provide_switch(bool)`, `set_advisories_use_known_class_switch(bool)` |
| update regions of instance attributes that have an owner: Commit Region Modifications (9.3), Associate / Unassociate Regions For Updates (9.6, 9.7), Register Object Instance With Regions (9.5) | `evaluate_discovery(DiscoveryScope::Instance(i))`, once per object instance: done by `ddm.rs` and `objects.rs` |
| subscription regions of object class attributes: Commit Region Modifications (9.3), Subscribe / Unsubscribe Object Class Attributes With Regions (9.8, 9.9) | `evaluate_discovery(DiscoveryScope::Federate(f))`, once: done by `ddm.rs` |
| Delete Region (9.4), the interaction services with regions (9.10 to 9.12), Request Attribute Value Update With Regions (9.13) | nothing: a region in use cannot be deleted (the associations it leaves wait for ownership and have no effect), and the others change nothing about object instances |

Nothing is to be called for the per-federate advisory switches (10.37, 10.39): a switch only decides
whether a change is told. Regions: `scope::subscriptions_in_effect` is the one place that says which
subscriptions of a federate an update of an instance attribute satisfies: the one without regions, and the
one with regions when its region set overlaps the update region set (`Federation::update_region_set`) on
committed bounds; it is active when an actively subscribed region overlaps. Scope, update relevance with
the reported update rate, update rate reduction and Get Update Rate Value For Attribute (10.12) all read
it, so they follow the regions together. `scope::is_subscribed` (subscribed at all, with or without
regions) decides the implicit out-of-scope situations of 10.1.2.1. Clause 7 answers
`Federation::is_acquiring_attributes_of` (`federation/ownership.rs`, 6.18). Other pieces:
`provide.rs` (`solicit_updates`, the only sender of Provide Attribute Value Update: 6.21, 9.13 and auto
provide), `transportation.rs`
(`attribute_transportation_in_use`, `interaction_transportation_in_use(sender, class)`, also used for
directed interactions and for Send Interaction With Regions), `update_rate.rs` (6.1.13 applies the limit
per recipient and attribute when the reflection leaves the time manager, not when the update is sent).
The queued passel keeps its transportation type and its original update regions; the receiver's current
subscription supplies the rate, and the wall clock only moves with `Rti::tick`.

Order of the evaluations. Every operation of `Federation` evaluates each family once for what it changed,
always in this order, so the callbacks of one service invocation come in it too:

1. removal: Remove Object Instance, for a deletion and for a resignation that deletes (the evaluation of
   step 3 for a deleted instance only clears state: nothing is told about an instance nobody knows);
2. discovery: Discover Object Instance (`evaluate_discovery`);
3. object instances (`reevaluate_object_advisories`): transportation type of new owners, Attributes Out Of
   Scope then In Scope per federate and instance, every Turn Updates Off then every Turn Updates On (one
   callback per owner and instance), then Provide Attribute Value Update by auto provide;
4. classes (`advisories.rs`): Start / Stop Registration For Object Class, then Turn Interactions On / Off.

| Service | 2 | 3 | 4 |
| --- | --- | --- | --- |
| publish object class attributes, publish / subscribe / unsubscribe interaction class | cannot change | cannot change | once, for the class |
| unpublish interaction class | cannot change | cannot change | none: the end of a publication is not told (5.17.3 c) |
| unpublish object class attributes | once per instance whose owner changed | once, inside each 2 | once, for the class |
| subscribe, unsubscribe object class attributes | once, for the federate | once, inside 2 | once, for the class |
| register, local delete | once | once, inside 2 (plus once per orphan that is purged) | cannot change |
| delete | cannot change | once, for the instance | cannot change |
| resign, lost federate | once per instance whose owner changed | once per deleted instance, once inside each 2, then once for everything left | once, everything |
| join | once, for the `HLAfederate` object instance the RTI registers for the federate (11.2) | once, inside 2 | cannot change: a federate that joins declares nothing |
| register with regions (9.5) | once | once, inside 2 | cannot change |
| associate, unassociate regions for updates (9.6, 9.7) | once, for the instance | once, inside 2 | cannot change |
| subscribe, unsubscribe object class attributes with regions (9.8, 9.9) | once, for the federate | once, inside 2 | once, for the class |
| commit region modifications (9.3) | once per instance of which the federate owns an attribute that uses a committed region (2 then 3 for one instance before the next), then once for the federate if a committed region is in one of its attribute subscriptions | once, inside each 2 | once per class of a subscription that uses a committed region; it finds no change, because 5.14 to 5.17 depend on no range bound |
| subscribe, unsubscribe interaction class with regions (9.10, 9.11) | cannot change | cannot change | once, for the class |
| delete region (9.4), send interaction with regions (9.12), request attribute value update with regions (9.13) | cannot change | cannot change | cannot change |

"Cannot change" means the condition does not depend on what the service changes, so no evaluation runs.
An evaluation only reports differences with its last result: evaluating a scope again sends nothing. That
is what makes a commit that touches update regions and subscription regions of the same federate tell
everything once: the pair of that federate and one of its own instances is looked at by both scopes, and
the second look finds nothing new. A resigning federate loses its regions, associations and subscriptions
with regions (`ddm_federate_resigned`) after the deletions and the ownership releases of its directive and
before the last two evaluations of the resignation (`DiscoveryScope::All`, declaration advisories).
`tests/advisory_order.rs` pins the order per service, with and without regions.

Snapshots: `scope`, `update_advisories`, `transportation` and `update_rates` are part of the serialized
`Federation`, and a federation restore brings the first three back as saved. The wall-clock bookkeeping of
`update_rates` is the exception: `Federation::keep_wall_clock_of`, called by `replace_state` of
`coordination.rs`, keeps the clock and the last deliveries of the running federation execution under the
restored federate handles, because wall-clock time and what a federate really got are not rolled back.

### Declarations, advisories, directed interactions

Clause 5 is complete (5.2 to 5.17), and so are 6.14 and 6.15. The operations of `declaration.rs`
(`federation.publish_object_class_attributes(federate, class, &attributes)`, `unpublish_...`,
`subscribe_...`, `unsubscribe_...`, the same for interaction classes and for the directed interaction
classes of an object class) perform the whole service: discovery and the advisories of the other federates
included. The MOM service interactions reach them through the ordinary handlers (see "MOM service
interactions" below).

Advisories (`advisories.rs`): one evaluation function per kind. It compares the condition of every
publication in its scope with what it found the last time and delivers the changes.

| After | Call |
| --- | --- |
| publish, unpublish, subscribe, unsubscribe of object class attributes (5.2, 5.3, 5.8, 5.9) | `evaluate_registration_advisories(AdvisoryScope::Classes(&[class]))`: done by the operations |
| publish, subscribe, unsubscribe of interaction classes (5.4, 5.10, 5.11) | `evaluate_interaction_advisories(AdvisoryScope::Classes(&[class]))`: done by the operations; Unpublish Interaction Class (5.5) needs none, the end of a publication is not told |
| resignation, lost federate | `evaluate_declaration_advisories()` (both kinds, `AdvisoryScope::All`): done by `resign::resign` |
| a subscription with regions was added, changed or removed (9.8 to 9.11), a region of one was modified (9.3) | the function of the kind with `AdvisoryScope::Classes(&[class])`, `class` being the class the subscription is for: done by `reevaluate_after_ddm_change` (`ddm.rs`) |
| join, Set Object Class / Interaction Relevance Advisory Switch (10.35, 10.41) | nothing: a new federate declares nothing, and a switch only decides whether the next change is told (10.1.2.1) |

`AdvisoryScope::Classes` looks at the publications of the given classes and of their subclasses; evaluating
too often is harmless. The predicates `actively_subscribes_attribute` and
`actively_subscribes_interaction` at the top of `advisories.rs` count the active subscriptions with regions
of DDM (9.8, 9.10), and `candidate_discovery_class` of `routing.rs` counts a class that is subscribed with
regions. The Advisories Use Known Class Switch (10.54) is not read
here: it belongs to Turn Updates On / Off For Object Instance (6.1.5, 6.23).

Directed interactions (`directed.rs`): `route_directed_interaction(sender, class, target, &parameters)`
gives the recipients by 6.1.8, `directed_recipient` the view of one federate, and
`send_directed_interaction` delivers Receive Directed Interaction † as `DeliveryClass::Message`, like
`send_interaction` does. The transportation type is the one of the interaction class at the sending
federate (`interaction_transportation_in_use`, 6.15, 6.30); the preferred order type comes from the FDD
definition of the sent class: a component that lets a federate change it (8.26) changes both functions
alike.

Queued messages (8.1.8): `federation.filter_by_current_subscriptions(to, callback)` applies the
subscriptions of the receiver to a reflect, receive or receive directed callback that waited in a queue and
returns what is left of it, or `None`; `filter_by_current_subscriptions_and_regions(to, callback, &sent)`
does it with the copy of the regions the message was sent with. The queues of time management call them
when they release a message. They decide with the predicates of routing (`ddm_sent_update_reaches`,
`ddm_sent_interaction_reaches`, which share the subscription side with `ddm_update_reaches` and
`ddm_interaction_reaches`).

### Data distribution management

Implemented: 9.2 to 9.13 and 10.26 to 10.28. `Federation::ddm` (`federation/ddm.rs`) holds the region store
(`regions/`, whose module documentation has the reading of clause 9 and the decisions) and what the regions
are used for: update region associations per object instance and (federate, attribute), subscriptions with
regions per federate and class attribute or interaction class, each region active or passive. They live
next to the plain subscriptions of `Declarations` and never replace them (9.1.5).

* **Is a federate subscribed?** `federation.ddm_update_reaches(object, attribute, subscriber, class)` and
  `ddm_interaction_reaches(sent_class, sent_regions, subscriber, received_class)`: true for a plain
  subscription, without overlap test, and for a subscription with regions that overlap on committed range
  bounds. The predicates of `routing.rs` call them; the candidate classes count both kinds of
  subscription. A test on `Declarations` alone misses the subscriptions with regions.
* **Advisories of declaration management (5.14 to 5.17)**: a subscription with at least one active region
  is an active subscription (`Ddm::actively_subscribes_attribute`, `Ddm::actively_subscribes_interaction`,
  asked by the predicates of `advisories.rs`). Range bounds and overlap take no part: a publication has no
  regions, and the standard ties these four advisories to the active or passive nature alone (5.14.3,
  5.16.3, 9.8, 9.10; 9.1.8 names the advisories that depend on overlap). A commit never changes them.
* **Advisories of instance attributes (6.19, 6.20, 6.23, 6.24)** do depend on overlap.
  `scope::subscriptions_in_effect` reads `federation.ddm.attribute_subscription(federate, class, attribute)`
  (regions and update rate) with `SubscriptionRegions::active()` for Turn Updates On / Off, and
  `federation.update_region_set(object, attribute)` as the update side of
  `federation.ddm.regions.overlaps(update, subscription)`; see "Object management advisories" for the
  calls and their order.
* **Ownership**: every change of the owner of an instance attribute made through `operate_ownership`
  (`federation/ownership.rs`: clause 7, unpublication, resignation, MOM `HLAmodifyAttributeState`) drops
  the update region associations of the previous owner (`ddm_drop_owner_association`, 9.1.3.2), so that
  the associations the new owner made earlier take effect, and then evaluates discovery once for the
  object instance. `federation.ddm_owner_changed(instance, attribute, previous_owner)` does the same for
  one attribute; only the removal by a deletion sent in timestamp order (`ownership_knowledge_lost`)
  calls it outside tests. A resigning or lost federate: `ddm_federate_resigned`, called by
  `resign::resign`, drops its subscriptions with regions, its associations and its regions. Deleted
  object instances: `ddm_object_deleted`.
* **Re-evaluation hook**: `Federation::reevaluate_after_ddm_change(&DdmChange)` in `ddm.rs` is called,
  after discovery was evaluated, with `DdmChange::UpdateRegions { instance, attributes }` (commit,
  associate, unassociate, `ddm_owner_changed`), `AttributeSubscription { federate, class, attributes }` and
  `InteractionSubscription { federate, class }` (commit, subscribe, unsubscribe with regions). For the two
  subscription changes it evaluates the registration and the interaction advisories of the class.
  Attribute scope (6.19, 6.20), Turn Updates On / Off (6.23, 6.24) and auto provide were evaluated just
  before, by the evaluation of discovery for the same change, which ends with
  `reevaluate_object_advisories` for its scope: the hook does not evaluate them a second time.
* **Queued messages** (8.1.8): a reflection or an interaction that waits in a queue of time management
  carries a `SentRegions` copy of its update region set (`regions/overlap.rs`: `RegionStore::sent_regions`,
  `sent_regions_overlap`, `SentRegions::conveyed`). At delivery `ddm_sent_update_reaches` and
  `ddm_sent_interaction_reaches` decide with the subscriptions and committed bounds of the receiver at
  that moment; see "Time management" above for the reading of the clauses.
* **Save and restore**: `Ddm` is part of the snapshot with everything else: regions with committed and
  pending bounds, the handle counter, associations, subscriptions with regions.
* **Sending**: `register_object_instance_with_regions`, `send_interaction_with_regions` and
  `update_attribute_values` in `objects.rs` serve the services with and without regions. The region set of
  an instance attribute is part of the passel key. The sent regions of Reflect Attribute Values and Receive
  Interaction come from `ddm_sent_regions_of_update` / `ddm_sent_regions_of_interaction`: absent unless the
  Convey Region Designator Sets switch of the receiver is enabled and the class has available dimensions,
  empty for the default region. Receive Directed Interaction has no such argument. For a message that
  waited in a queue the argument is set again at delivery, from the copy and the switch of that moment.
* **Provide Attribute Value Update † (6.22)**: 9.13 selects the instance attributes whose update regions
  overlap the regions of the request and hands them to `Federation::solicit_updates` of `provide.rs`, like
  6.21 and auto provide do.
* **Update rate and transportation type**: nothing of their own for regions. The update rate designator of
  a subscription with regions counts in Turn Updates On, in update rate reduction and in 10.12 while its
  regions overlap; passels and Receive Interaction carry the transportation type in use at the sender.
  Tests of all of this with regions: `tests/ddm_object.rs`.
* **Allow Relaxed DDM (10.55)** comes from the FDD. Ranges are compared exactly whatever its value;
  `Federation::set_ddm_relaxation` chooses the grid criterion the switch permits (for the RTI
  configuration, unused today).
* Tests: `tests/ddm.rs`, with the FOM module `tests/data/DdmFOM.xml` (classes with dimensions on two
  levels, without dimensions, and with a dimension that is excluded when unspecified).

### Ownership, resignation

The negotiation and current owner of every instance attribute live in `AttributeOwnership`
(`src/ownership/`) and are saved with the federation. `federation/ownership.rs` supplies each
federate's known class and effective publication to the state machine. The state machine emits
ownership callbacks through `deliver`; `NoAcquisitionPending` from Confirm Divestiture is the
exceptional result that can also issue new offers (7.6).

An ownership change drops the former owner's update associations (9.1.3.2), sets the new owner's
preferred order for future updates (8.24, 8.25), and reevaluates discovery, scope, update relevance,
transportation defaults and auto-provide. A transfer through an unowned state breaks scope continuity;
Confirm Divestiture and Divestiture If Wanted preserve it (7.1.2.1). Already sent passels keep their
order. Wall-clock delivery history remains attached to the instance attribute and subscriber.

Publication and discovery notify the state machine of new candidates for open offers. Local Delete,
unpublish and resign check for pending acquisitions; resign also settles acquisitions and divests the
remaining attributes according to the lifecycle rules. MOM `HLAmodifyAttributeState` reaches
`InstanceOwnership::modify_attribute_state` through `operate_ownership` (`mom/adjust.rs`). When a deletion
sent in timestamp order is retracted, the federates that had stopped knowing the instance get back the
attributes they owned and still publish, but the ownership negotiations and the DDM associations that
ended with the deletion are not restored.

### Synchronization points, save and restore (4.14 to 4.35)

`src/coordination/` has the state machines (no kernel types; its module docs describe them),
`src/federation/coordination.rs` plugs them into the federation execution and says what a snapshot
holds, `src/federation/hold.rs` keeps callbacks back during a save or a restore.

* `Federation::coordination` follows the federate table through `add_federate` and the `RESIGN HOOKS`
  (`federate_lost` announces the loss first). `save_in_progress(f)`, `restore_in_progress(f)` and the two
  `..._for_join()` hooks answer from it: a federate is in the save state from Initiate Federate Save † to
  Federation Saved †, in the restore state from the accepted restore request to Federation Restored †.
  Which services are refused then is decided by the `ServiceMeta` flags, except the three MOM service
  interactions that Send Interaction lets through (11.4.2, `service::relax_precheck`, see below).
* Hold: `take_staged_deliveries` passes the staged callbacks through `Federation::hold_back`. A callback
  for a federate in one of the two states waits in the hold queue of the federate and leaves behind
  Federation Saved † or Federation Restored †; the callbacks of the save and restore themselves never
  wait. A component that delivers through `deliver` has nothing to do.
* A snapshot is the whole `Federation` in postcard, without `coordination`, taken when the service that
  completes the save has run (`coordination::settle`, called by `Rti::commit_deliveries`). State that has
  to survive a restore is a serializable field of `Federation` or `Federate`; the staged callbacks are
  not saved, the hold queues are.
  The snapshot format is 8 (`FORMAT` in `src/coordination/snapshot.rs`, whose comment says what each
  version added): the state of 7 (6 plus the sharing of interaction classes and directed interactions
  that no FOM module has given yet, which a later Join may complete), followed by the CRC-32 of every byte
  before it, which is checked before anything is decoded: a save damaged after it was written is refused
  (4.28) instead of being restored with what the damage left. Versions 1 to 7 are rejected before
  decoding; there is no migration. A change of the saved state or of this envelope needs a new number.
* A restore replaces the whole `Federation` inside Request Federation Restore and gives each saved
  federate to the connection of the joined federate that takes it over: `Federate::conn` and the
  `Membership` of the connection are bound anew, nothing else that is keyed by `ConnId` or kept outside
  of `Federation` is. Do not keep copies of federation state elsewhere.
* The snapshot store belongs to the `Rti`: `Rti::set_snapshot_store(Box<dyn SnapshotStore>)`, in memory
  by default; the `microrti` server gives it a `FileSnapshotStore` (one file per save) when its RID names a
  `save_directory`.
* Time management: `TimeView` reads the scheduler facts needed for save validation and initiation.
  The time commit updates those facts and calls `coordination_time_state_changed()` before releasing
  the grants held for the save.
* MOM reads `federation.coordination` (`federate_state`, `next_save`, `last_save`, `sync_points()`).

### Management Object Model (clause 11)

`src/mom/interactions.rs` handles federation requests for active synchronization points, member status,
the MIM and contributing FOM modules. It reads coordination and the loaded FDD without duplicating
state. The standard MIM supplies the encodings; the active FDD supplies the handles. `HLArequestMIMdata`,
`HLAreportMIMdata` and `HLAMIMdata` use the case-sensitive spelling in Annex G. Module reports return the
original XML text, decoded like the XML at load time. `HLAFOMmoduleIndicator` is a zero-based index into
the value of the attribute `HLAFOMmoduleDesignatorList` (of the federation: the contributing module list
of 4.1.4.2, excluding the MIM and modules that did not add information; of a federate: the designators it
supplied). Table 18 and Table 20 say "order number" without a base; zero was chosen for interoperability.

Reports use normal subscription routing and receive-order delivery, with no timestamp or user tag.
Producing federate handle 0 denotes the RTI in MicroRTI's wire mapping; it is not a joined federate.
The two synchronization reports encode an undefined list as a zero-length HLA array.

MOM objects are registered for the execution and its joined federates. Departure removes the
federate's MOM object; normalized handles remain valid after deletion. Late FOM extensions start
unowned on existing objects. Standard RTI-owned federate attributes use a point region on
`HLAfederate` (11.4.1 h): `[n, n+1)` where `n` is the value from Normalize Federate Handle (10.30).
The point is derived from the MOM object handle and the FDD, with no separate region to save or
restore. Discovery, scope, regional requests and reflection use normal DDM; queued reflections keep
a copy of their sent region. Ordinary subscriptions still receive updates without a region test.
Every predefined attribute of Table 8 has a value (`Federation::mom_attribute_value`); every update,
requested or not, leaves through `provide_mom_values`.

One way in, one way out (`src/mom/interactions.rs`, `src/mom/parameters.rs`):

* `Federation::receive_mom_interaction` promotes what a federate sent to its predefined class
  (`parameters::Received`: the class of the MIM it is or extends and the parameters of that class, by
  name), hands it to its family (`adjust`, `service`, `federate_reports`, the federation requests) and
  turns the `Fault` a family returns into the one `HLAreportMOMexception` about the sender.
  `Received` is the only decoder of MOM parameters. `Fault::Parameter` (a parameter is missing or not
  correctly formatted) sets `HLAparameterError`; `Fault::Refused` (a federate that is not joined, a
  module that does not exist, a service whose preconditions are not met) does not (Table 20).
* `Federation::send_mom_interaction(class, regions, values)` is the only place that builds and routes
  an interaction the RTI sends. `send_federate_report` (`exceptions.rs`) adds the `HLAfederate`
  parameter and the point region of 11.4.1 j, or of 11.4.1 i when a service group is given;
  `send_federation_report` uses the default region.

`src/mom/adjust.rs` acts on the four adjust interactions (`HLAsetTiming`, `HLAmodifyAttributeState`, both
`HLAsetSwitches`). `HLAsetTiming` keeps the period and the next due time on the wall clock of the
execution (`Federation::mom_adjust`, in the snapshot); `mom::tick` then calls `update_mom_object` with the
periodic attributes of `HLAfederate`. A federation restore does not roll the wall clock back, so
`Federation::keep_mom_of` moves the saved due times to the running clock (what was left of the period at
the save).
`src/mom/exceptions.rs` sends `HLAreportMOMexception`, `HLAreportException` and `HLAreportFederateLost`.

Service reporting (11.5, `src/mom/service_report.rs`, `narrative.rs`, `report_log.rs`):

* `HLAreportServiceInvocation` is made for the services a joined federate invokes (`mom::service_invoked`)
  and for the callbacks it gets (`mom::callbacks_delivered`, from `Rti::commit_deliveries`). `dispatch`
  hands the hooks the caller as it was before the service (`mom::Invoker`): the two switches of 11.5 are
  read when the service is invoked, so the invocation that enables service reporting is not reported, the
  one that disables it is, and Resign Federation Execution is the last report about its federate. Join
  Federation Execution is not reported: no joined federate invokes it.
* `HLAsuppliedArguments` has the arguments of the service narrative, in its order, with `Null` for an
  optional argument that is not used (11.5.1). They are read from the protobuf message; `narrative.rs`
  has the layout for the alternatives whose fields are not that list, and the service title of the
  callback alternatives that are not named after their service (`FederationNotSaved` is `FederationSaved`).
* With Send Service Reports To File enabled a report becomes a `ServiceReportRecord` of Table 5 and goes
  to the log of its federate (11.5.2): the public port `ServiceReportLog`, set with
  `Rti::set_service_report_log` (`MemoryServiceReportLog` by default; the server writes files). The log
  is opened, with its initial record, the first time both switches are enabled, and
  `HLAreportServiceFile` then has the designator the port returned. Records are staged like callbacks
  and written by `Rti::commit_deliveries`. What MOM knows about a log, like the host of a federate
  (`Rti::open_connection_from`, `HLAfederateHost`), belongs to the connection: it is not in a snapshot
  and follows the federate through a restore (`keep_mom_of`).
* The report about a callback tells its outcome (Table 18, Table 20: `HLAsuccessIndicator`,
  `HLAexception`). The standard does not say when a report is made, and the outcome is known when the
  federate has answered, so there are two cases, chosen per connection:
  * the host declared `Rti::expect_callback_responses(conn)` (the server and the embedded link do): the
    report waits in the `Connection`, next to its callback, and is made by `Rti::callback_response(conn,
    position, response)` (`mom::callbacks_answered`) with the serial number it has then. `position`
    counts the callbacks `Rti::take_callbacks` has returned for the connection, from zero. An answer that
    skips older callbacks (against 12.13.4.6 b) 5) reports them as successes first; a callback that is
    not answered before its federate resigns or is lost is not reported. `Rti::awaits_callback_response`
    lets a host keep the other answers to itself. Nothing of this is in a snapshot.
  * otherwise (the engine used directly) the report is made when the callback is committed, as a
    success: nothing else will ever be known.

HLAfederate (`federate_object.rs`, `federate_reports.rs`). Every predefined attribute of the HLAfederate
object has a value (`federate_object::attribute_value`, the delegate of `mom_attribute_value`). Conditional
attributes are not hooked into their services: the federates a service can have changed are marked (every
joined federate after a clause 4 service, the caller of a clause 8 or 10 service, the receiver of a grant or
of a save or restore callback, the subject of an `HLAmanager.HLAfederate` interaction) and
`refresh_mom_federates` updates what differs from the last reflected values, after the service or at the
next tick. There is one tick (`adjust::tick`): it accounts wall-clock time to the temporal states, sends the
periodic updates that `HLAsetTiming` made due (`AdjustState::timing` is the only period state) and compares
the marked federates. Counters live in `Federation::mom_federates` (in the snapshot): the sending side is
staged by `objects.rs` and `directed.rs` and counted at the commit of the service; reflections, discoveries
and removals are counted where a callback leaves `take_staged_deliveries`; received interactions are counted
by sent class in `TimeHooks::prepare_delivery`. The thirteen `HLAfederate.HLArequest` classes are answered
by `federate_reports::receive`. Every `HLAfederate.HLAreport` class, solicited or not, leaves through
`send_federate_report(report, subject, group, values)` of `exceptions.rs`, with the point region of
11.4.1 j, or of 11.4.1 i when a service group is given. `HLAtimeGrantedTime` and `HLAtimeAdvancingTime`
start again at every update of their attribute, periodic or requested (Table 19). `HLAfederateHost` is the
host the connection was opened from (empty for `Rti::open_connection`).

Where to add something (all in `src/mom/`):

* (a) Attribute of a MOM object. Add the arm for its name in `Federation::mom_attribute_value`
  (`objects.rs` and its two delegates): it returns the MIM data type and the value, read from where the
  state already lives. Where the value changes, mark the federate (`mom_federates.mark`) or call
  `update_mom_object`. Routing, the point region of 11.4.1 h, queueing and snapshots need nothing more.
* (b) Interaction the RTI acts on. Add the arm for the class name in its family (`adjust::receive`,
  `service::request`, `federate_reports::receive`, `federation_request`), read the parameters from the
  `Received` it is given, return `Err(Fault::...)` for what cannot be done, and answer with
  `send_federate_report` or `send_federation_report`.

### MOM service interactions and the HLAfederation object

`src/mom/service.rs` acts on the 36 classes `HLAmanager.HLAfederate.HLAservice.*` of the MIM. It
implements no service: `receive` (inside Send Interaction of the sender) decodes the parameters with the
MIM encodings and queues the `CallRequest` the designated federate would have sent; `run_pending` (from
`mom::service_invoked`, once Send Interaction is committed) runs it through `dispatch::dispatch_service`
on the connection of that federate, so pre-checks, handler, commit and MOM hooks are those of an ordinary
invocation. An exception of the service is reported with `exceptions::report_mom_exception`; a missing
required parameter and an undecodable one are faults of `receive`. `HLAresignFederationExecution` also
sends Federate Resigned † (4.13).
Parameters of optional arguments may be left out (11.4.1 l; the table is in the module documentation).
Send Interaction lets `HLAfederateSaveBegun`, `HLAfederateSaveComplete` (save) and
`HLAfederateRestoreComplete` (restore) through for a sender that saves or restores (11.4.2,
`service::relax_precheck` in `dispatch`). The queue is `Federation::mom_service`, transient
(`#[serde(skip)]`, not compared).

`src/mom/federation_object.rs` gives the HLAfederation object its other twelve attributes
(`attribute_value`, reached from `mom_attribute_value`). `Federation::sync_mom_federation_object` reflects
the eight conditional ones when their value differs from what was last reflected (kept in
`Federation::mom_service`, transient: after a federation restore all eight are reflected once). It runs
where the conditional HLAfederate attributes are compared, after every service (`mom::service_invoked`) and
at every tick (`adjust::tick`), and in `remove_mom_federate`; `HLAsetSwitches` only sets the switch. A MOM
report carries its sent class and all its parameters: its received class is decided at delivery
(`TimeHooks::prepare_delivery`), as for an interaction of a federate.
`Federation::mom_subscribes_interaction` is the active subscription of the RTI to the leaf classes the MIM
marks `Subscribe` (11.4.1 f); `interactions_are_relevant` counts it, so their publishers get Turn
Interactions On † (5.16). Auto provide (6.1.9) does not solicit the RTI for its MOM attributes
(`provide.rs`): the standard does not require it, see below.

### MOM: what the standard leaves open, and what is not verified

`HLAuniversal`. Tables 9 and 20 of clause 11 give the classes
`HLAsubscribeObjectClassDirectedInteractions` and `HLAreportDirectedInteractionSubscription` a parameter
`HLAuniversal`. The MIM document does not have it in either class (`fom/HLAstandardMIM-2025.xml`, the
same octets as the file published with the standard). Annex G says the document takes precedence over
the tables of clause 11, and 11.6 says the opposite: the standard does not settle it. Parameter handles
come from the FDD, so with the standard MIM the parameter does not exist and nothing is made up:

* the service interaction subscribes by ownership (5.12), and universally only when the FDD of the
  federation execution defines `HLAuniversal` for the class and the interaction carries it as true;
* the report never carries it: there is one report per object class, with the directed interaction
  classes subscribed either way, and `HLAnumberOfClasses` counts object classes. An FDD that adds the
  parameter to the report class changes nothing (11.3.1 a) 2).

Readings the standard does not settle, as implemented:

* Both switches of 11.5 are read when the service is invoked (see service reporting above); the report
  about a callback waits for its outcome when the host tells it.
* A callback the federate never answers is reported as a success when a later one is answered, and not
  at all when the federate leaves first.
* Auto provide (6.1.9) solicits federates, not the RTI: an attribute of a MOM object that comes into
  scope is not updated for that reason. A late subscriber uses Request Attribute Value Update, which
  Table 6 obliges the RTI to answer.
* `HLAresignFederationExecution`, like every service interaction outside the three of 11.4.2, is refused
  by Send Interaction while its sender saves or restores.
* Join Federation Execution is not reported by service reporting; Resign Federation Execution is the
  last report about its federate.

Not conforming, or a choice of this implementation:

* `CallbackModel` in the initial record of a service report log (Table 5) is always `null`, and so is
  the argument in the report of Connect: the Federate Protocol leaves the callback model out of Connect
  (12.13.3.2), the RTI never learns it.
* `HLAfederateHost` is what the host of the engine gave `Rti::open_connection_from`, which the engine
  stores without any I/O. The server gives by default the IP address of the peer that created the
  session, the loopback address included, not a host name: every federate may read it, and the name of a
  computer is something the operator did not choose to show. The operator opts in to names with the RID
  key `federate_host_names` (this computer, the DNS), an application that embeds the server also with
  `microrti::FederateHostNames` (a source of its own); they are found before the engine lock is taken. The value does not follow a session that is resumed from another address.
  The embedded link gives the name of its computer: its federates are in the process.
* `HLAreportServiceFile` has the update type of the MIM document (Conditional); Table 8 of clause 11
  says Static. Its designator is the choice of the `ServiceReportLog` port (`memory:...` by default, a
  file path with the server).
* The argument texts of 11.5.1 follow Table 5 as read here. An attribute handle value map and the like
  are a `PairList` without a type name of their own, and `HLAargumentName` is the protobuf field name in
  upper camel case (the standard calls it implementation dependent).
* A callback whose host never tells the outcome (the engine used directly) is reported as a success.
* The exception of a failed callback is reported with the name and the text the federate sent; a name
  that is no exception of the standard is reported as `RTIinternalError` with the original name in the
  text.

Choices on points the standard leaves open. The third-party client of `interop/pitch-fedpro` exercises
MOM (`--mom`, `--mom-ext`), but its scenarios were written for these choices and do not confirm them;
`interop_scenario --probes` (`interop/other-rti`) prints what any RTI does on the first four:

* the point range of 11.4.1 h, i and j is `[n, n+1)` for the normalized value `n`; the upper bound of the
  MIM dimension `HLAfederate` is `RTI_DIMENSION_UPPER_BOUND`, the one of `HLAserviceGroup` is 7, from the
  MIM;
* a federate that subscribes to `HLAmanager.HLAfederate` discovers the object instance that describes
  itself like any other (the RTI owns it), and may delete none of them;
* producing federate handle 0 for what the RTI sends;
* the zero-based `HLAFOMmoduleIndicator` (see above);
* the serial numbers of the service reports when reports about callbacks wait for their outcome (they
  are numbered when they are made, not when the callback is sent).

### Other hooks

* `federation::federate_lost(rti, federation, federate, reason)`: sends `HLAreportFederateLost`, then
  resigns with the Automatic Resign Directive.
* `mom::before_service`, `mom::service_invoked`: called around every service invocation, also for the ones
  refused by a pre-check; `mom::tick` from `Rti::tick`. Callbacks MOM delivers there are committed.
* `mom::open_logs`, `mom::callbacks_delivered`: called by `Rti::commit_deliveries` (service report logs,
  reports about the callbacks that leave); `mom::callbacks_answered` by `Rti::callback_response`.
* `Federation::dimension_upper_bound(dimension)`: the bound of the FDD, or `RTI_DIMENSION_UPPER_BOUND` for
  the MIM dimensions that leave it to the RTI.

## Regenerating `meta.rs` and `route`

```
python3 tools/gen_engine_meta.py            # write
python3 tools/gen_engine_meta.py --check    # verify only, exit code 1 when stale
python3 tools/gen_engine_meta.py --verbose  # whole mapping and all notes
```

The generator reads `proto/RTIambassador.proto`, the official `RTIambassador.java` (clause comments, throws
lists), the service catalogue `hla4-services.json` and, when present, the clause headings of
`spec/INDEX.md` (`--java`, `--json`, `--index` change the paths). It prints every disagreement between
them and writes nothing while there is one. `src/services/*.rs` are created when missing and never
overwritten; a handler missing for a new alternative is an error until `--append-stubs` adds its stub.
A stub calls `crate::services::not_implemented`, which `src/services/mod.rs` no longer defines now that
every service has its handler: a new stub needs that helper back before it compiles.
The flags of a row come from the throws list, except `fails_during_save` of the fourteen read services of
the switches (table `ANSWERS_DURING_SAVE` of the generator: their clauses name the restore alone).
The output is passed through `rustfmt`, so it is stable under `cargo fmt`.

## Tests

`tests/common/mod.rs` (`mod common; use common::*;`):

```rust
let rti = TestRti::new();                    // or with_password("pw"), with_config(..), with_authorizer(..)
let a = rti.connect();                       // open() = session before Connect, connect_with(credentials)
let r = a.call_ok(proto::GetObjectClassHandleRequest { object_class_name: "HLAobjectRoot".into() });
a.expect_exception(proto::DisconnectRequest {}, ExceptionKind::FederateIsExecutionMember);
let e = a.call_err(request);                 // any exception, returned for inspection
let result = a.call(request);                // Result<Response, RtiError>
let raw = a.call_raw(Req::QueryGaltRequest(Default::default()));   // untyped
let callbacks = a.callbacks();               // drains; expect_callback() = exactly one; expect_no_callbacks()
a.lose("reason"); a.close(); rti.ready(); rti.tick(); rti.with_rti(|rti| ..);
```

Argument builders: `federate(1)`, `object_class(3)`, `attribute`, `interaction_class`, `parameter`,
`dimension`, `transportation_type`, `object_instance`, `region`, `retraction`, `attributes([1, 2])`,
`federates`, `interaction_classes`, `dimensions`, `regions`, `attribute_values([(1, "a")])`,
`parameter_values`, `attribute_region_pairs`, `time_f64`, `time_i64`, `interval_f64`, `interval_i64`,
`range`, `bytes`, `credentials`, `password`. Readers: `handle_of`, `set_of`, `attribute_values_of`,
`parameter_values_of`, `time_of`, `exception_of`, `assert_exception`.

`expect_exception` also asserts that the service has the exception in its row of `meta`.

Scenarios with joined federates (`TestFederate` derefs to `TestConn` and has `handle`, `name`):

```rust
let rti = TestRti::new();
let [a, b, c] = rti.restaurant("F");          // Restaurant FOM, federates "A", "B", "C" (handles 1, 2, 3)
let soda = a.publish("Food.Drink.Soda", &["NumberCups", "Flavor"]);
let flavor = a.attribute(soda, "Flavor");     // also object_class, interaction_class, parameter, attribute_set
b.subscribe("Food.Drink", &["NumberCups"]);   // subscription at a superclass
let instance = a.register("Food.Drink.Soda"); // or register_named(class, "name"): reserve, then register
let discovery: proto::DiscoverObjectInstance = b.expect();   // exactly one callback, of this alternative
assert_eq!(class_of(&discovery.object_class), b.object_class("Food.Drink"));
a.update(instance, &[(flavor, "cola")], "tag");
b.expect_no_callbacks();                      // Flavor is not an attribute of the known class of b
let served = a.publish_interaction("CustomerTransactions.FoodServed");
c.subscribe_interaction("CustomerTransactions");
a.send(served, &[], "tag");
let received: Vec<proto::ReceiveInteraction> = c.take();      // all queued callbacks, of this alternative
a.delete(instance, "tag"); a.resign(proto::ResignAction::NoAction);
```

Advisories: the Restaurant FOM enables the Object Class, the Interaction and the Attribute Relevance
Advisory Switch and the Auto-Provide Switch, so a publishing federate gets Start Registration For Object
Class † or Turn Interactions On † as soon as another one subscribes, and the owner of a discovered object
instance gets Turn Updates On For Object Instance † and Provide Attribute Value Update †. `callbacks()`,
`expect`, `take` and `expect_no_callbacks` drop both families (`AdvisoryFamily` in `tests/common/mod.rs`)
unless the test holds a guard: `let _advisories = show_advisories();` for the four advisories of 5.14 to
5.17, `let _advisories = show_object_advisories();` for 6.19, 6.20, 6.23, 6.24 and the Provide Attribute
Value Update † with an empty tag (what auto provide sends; one a federate requested with a tag is never
dropped). A test that asserts that an advisory does not come holds the guard too. `rti.ready()` is the
engine's answer and counts them: drain the publisher (`a.callbacks()`) before asserting on it.
`tests/data/DirectedFOM.xml` has object classes with directed interactions at two levels and no switches
table.

Other federations: `rti.create_federation("F", [restaurant_module(), file_module("x.xml", text)])`,
`zip_module`, `url_module`, `module_set`, `rti.join("F", "name")`; `RESTAURANT_FOM`,
`RESTAURANT_EXTENSION_FOM`, `STANDARD_MIM`; `tests/data/VehicleFOM.xml` has attributes with different
transportation and order types. Typed readers: `federate_of`, `class_of`, `instance_of`,
`interaction_of`, `transportation_of`, `values_of`, `parameters_of`.
