# Conformance: what MicroRTI claims, its limits, and its choices

No authority certifies an RTI for HLA 4 today, so MicroRTI is not certified, and it never calls itself "HLA
Conforming": IEEE 1516.1 clause 13 keeps that label for results certified by a recognized authority. What it
can do is say exactly what it claims and prove it. This page gathers:

* what MicroRTI claims, and where the proof of each claim is;
* the limits it declares;
* the choices it made where the standards leave room: a point they do not settle, or settle twice in two
  different ways. Each choice gives its clause, the question, the answer, the reason and a test that fails
  if the behaviour changes;
* the exceptions and states that cannot occur, and why;
* its known deviations from the text;
* the inconsistencies of the standards noticed on the way.

The standards are cited by clause number and paraphrased: their text is licensed and is not reproduced
here. "1516.1" and "1516.2" are IEEE Std 1516.1-2025 and IEEE Std 1516.2-2025; a clause without a prefix
is one of 1516.1. A test is cited by its function name and links to its file;
[`conformance.rs`](../crates/microrti-examples/tests/conformance.rs) checks that every test this page
cites exists, so that the page cannot keep citing a test that was renamed or removed.

## What MicroRTI claims

MicroRTI implements HLA 4: IEEE Std 1516-2025, IEEE Std 1516.1-2025 and IEEE Std 1516.2-2025. Precisely:

* **1516.1**: every service of clauses 4 to 10, the ones a federate invokes and the callbacks the RTI
  invokes, with every alternative of the Federate Protocol (12.13.3.3); the Management Object Model of
  clause 11; the Federate Protocol of 12.13 (session layer with resume, over the four transports of
  12.13.5). Proof: [`COMPLIANCE.md`](COMPLIANCE.md), generated from the tree, lists each service with its
  handler and the tests that name it, and counts the exceptions proved by a test (the four it leaves
  open are explained under [Exceptions and states that cannot occur](#exceptions-and-states-that-cannot-occur)).
* **1516.2**: the OMT as an RTI needs it: reading FOM modules and MIMs (the OMT DIF of Annex D and the
  rules of clauses 3, 4 and 6), merging them (clause 7, Table 56, Annex C, applied as 1516.1 4.1.4.1
  asks), and the encodings of 4.14. Proof: the tests of `microrti-fom` and `microrti-encoding`, and the
  choices below.
* **1516**: the rules of the framework that bind an RTI. Rule 2 (the RTI keeps no attribute values and
  owns only attributes of the MOM): [`subscribing_discovers_one_rti_owned_federation_instance`](../crates/microrti-engine/tests/mom_objects.rs);
  rule 5 (one owner at most): an instance attribute has one owner field, by construction; rules 1, 3 and
  4 hold by construction (the MIM is always loaded, data goes through the RTI, the interface is the one of
  1516.1); rules 6 to 10 bind federates.

The RTI is reached through the Federate Protocol (12.13), which carries every service. Clause 13 verifies
an RTI through the language APIs it implements; the Rust client of this repository has an API of its own,
not one of the mappings of clause 12, and which API a future verification would use is not decided.

What is not established is written in the README of the repository (section "State of the
implementation"): no formal conformance test has been run, and the interoperability runs with clients of
other origins cover only part of the services.

## Declared limits

| Area | Limit | Proof |
| --- | --- | --- |
| Logical time (4.1.5, 12.4) | The two standard representations only, `HLAinteger64Time` and `HLAfloat64Time`. 4.1.5 also lets a federation supply its own implementation; MicroRTI does not support that: any other name makes Create Federation Execution fail with `CouldNotCreateLogicalTimeFactory` (4.5.5). | [`unknown_logical_time_implementation`](../crates/microrti-engine/tests/create.rs) |
| Transports (12.13.5) | TCP, TLS, WebSocket and secure WebSocket, with the standard ports by default. | [`transport_kinds_have_the_standard_default_ports`](../crates/microrti-fedpro/tests/session.rs) |
| Message size | A Federate Protocol message is at most 64 MiB by default (`max_message_size`, 1 KiB to 4 GiB). A larger call is answered with `RTIinternalError` and the session goes on; over WebSocket, a message more than 1 MiB above the limit ends the session. | [`an_oversized_call_is_refused_alone_and_the_session_goes_on`](../crates/microrti-fedpro/tests/session.rs) |
| FOM modules by URL (12.13.3.3) | `file:`, `http:` and `https:` URLs; at most 8 MiB per module, 64 modules and 16 MiB per call. A module sent by content is bounded by the message size. | [`by_default_file_http_and_https_urls_are_read`](../crates/microrti/tests/fom_urls.rs), [`by_default_a_download_stops_at_the_largest_module`](../crates/microrti/tests/fom_urls.rs), [`one_call_reads_at_most_64_urls`](../crates/microrti/tests/fom_urls.rs), [`one_call_reads_at_most_16_mib`](../crates/microrti/tests/fom_urls.rs) |
| Authorization (4.1.7, 12.5, 12.6) | The predefined `HLAauthorizer` with `HLAplainTextPassword` credentials: one global password, and as an extension one password per federation execution. | [`refused_connect_can_be_repeated_with_the_right_password`](../crates/microrti-engine/tests/authorization.rs), [`a_federation_with_its_own_password_accepts_that_password_only`](../crates/microrti-engine/tests/admin.rs) |
| Encoding (1516.2 4.14) | Basic representations of 1 to 1024 bits in the codec driven by the FOM (a larger one is passed on as raw octets). One decoded value holds at most 65 536 elements that take no octets (`HLAtoken`, empty records or arrays), those of nested arrays together: an `HLAvariableArray` of such elements decodes on its count alone, up to that bound. | [`basic_representations_of_any_size`](../crates/microrti-encoding/tests/omt_encoding.rs), [`an_array_of_elements_without_octets_decodes_on_its_count_alone`](../crates/microrti-encoding/tests/constructed.rs), [`memory_is_bounded_by_the_input`](../crates/microrti-encoding/tests/fom_codec.rs) |
| Saved federations (4.19 to 4.35) | A save is restored only by a version with the same snapshot format, there is no migration; a damaged file is refused. | [`incompatible_snapshot_versions_are_rejected_before_decoding`](../crates/microrti-engine/src/coordination/snapshot.rs) |
| Platforms | Binary releases for Linux (glibc and musl) on x86-64 and ARM64, macOS on ARM and Intel, Windows on x86-64 and ARM. The whole test suite runs on Linux x86-64 in continuous integration; the other systems run a smoke test (the server starts and the operator tool reaches it). | `.github/workflows/ci.yml` |

## Choices where the standards leave room

### Federation management (clause 4)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 4.3 | Disconnect from a connection that is not connected: no exception is listed for it. | It succeeds and changes nothing. | There is nothing to undo, and an exception the service does not list would surprise a federate. | [`disconnect_without_connection_has_no_effect`](../crates/microrti-engine/tests/connect.rs) |
| 4.5 | Create Federation Execution without any FOM module: 4.5 requires one, and no exception is named for none. | `CouldNotOpenFOM`. | The closest exception: there is no module to open. | [`module_that_cannot_be_opened`](../crates/microrti-engine/tests/create.rs) |
| 4.5 | An empty logical time implementation name. | It means no name: the federation execution uses `HLAfloat64Time`, the default (4.5.1 d). | The C++ API has no other way to say "not provided": its default argument is the empty string. | [`an_empty_logical_time_implementation_name_is_the_default`](../crates/microrti-engine/tests/create.rs) |
| 4.11.3, 4.11.5 | Join is refused while a save or a restore of "the federate" is in progress, said of a federate that has not joined yet. | A save or a restore in progress in the federation execution named by the Join. | It is the only save or restore a federate outside the federation execution can be concerned by. | [`a_saving_federate_is_refused_everything_but_the_save`](../crates/microrti-engine/tests/coordination.rs), [`a_restoring_federate_is_refused_everything_but_the_restore`](../crates/microrti-engine/tests/coordination.rs) |
| 4.12 | The last federate leaves with the "delete objects" directive whatever it gives, while 4.12.3 ties preconditions to the directive given. | The preconditions of the directive given still apply (`FederateOwnsAttributes` for `NoAction` while it owns attributes); a directive that passes them is then carried out as "delete objects". | The text does not say which wins; this way the exceptions of 4.12.5 mean the same for every federate. | [`the_last_federate_is_held_to_the_preconditions_of_the_directive_it_gives`](../crates/microrti-engine/tests/join_resign.rs) |
| 4.16 | The order in which a federate that joins late is announced the pending synchronization points. | The order of their labels. | Deterministic, whatever the order in which they were registered and achieved. | [`register_federation_synchronization_point`](../crates/microrti-engine/tests/audit_c4_b.rs) |
| 4.17 | Synchronization Point Achieved invoked twice for the same point: Figure 9 has no such transition. | `SynchronizationPointLabelNotAnnounced` the second time. | The only listed exception for a point the federate cannot achieve now. | [`synchronization_point_achieved`](../crates/microrti-engine/tests/audit_c4_b.rs) |
| 4.19 | Request Federation Save needs "no save in progress" without saying whose. | Once any federate has been instructed to save, every new request gets `SaveInProgress`, also from a federate not instructed yet. | One save at a time per federation execution. | [`a_save_with_timestamp_instructs_each_constrained_federate_when_it_reaches_the_time`](../crates/microrti-engine/src/coordination/tests.rs) |
| 4.23, 4.32 | When Federation Not Saved or Federation Not Restored is sent after an instructed federate resigns or is lost. | Once every remaining instructed federate has reported its own outcome; Abort Federation Save or Restore stays available. | The others are in the middle of their own save or restore and finish it first. | [`a_federate_that_resigns_during_a_save_fails_it`](../crates/microrti-engine/tests/coordination.rs), [`a_federate_that_resigns_or_is_lost_during_a_restore_fails_it`](../crates/microrti-engine/tests/coordination.rs) |
| 4.27, 4.28 | Request Federation Restore while other federates save: an exception, or a refusal? | Request Federation Restore Failed (4.28); the federate that saves itself gets `SaveInProgress`. | 4.28 allows a negative confirmation; the exception is about the caller's own state. | [`a_restore_cannot_begin_while_federates_are_saving`](../crates/microrti-engine/src/coordination/tests.rs) |
| 4.8, 4.10 | Report Federation Executions and Report Federation Execution Members while the federate saves or restores. | Delivered at once. | 4.8.3 and 4.10.3 have no precondition, unlike the callbacks that wait for the end of a save. | [`list_federation_executions`](../crates/microrti-engine/tests/audit_c4.rs) (during a save) |

### Declaration and object management (clauses 5 and 6)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 6.2 | Is an empty object instance name legal? 6.2 only forbids the reserved prefix. | No: `IllegalName`. | An empty name designates nothing and cannot be told from a missing one. | [`illegal_names`](../crates/microrti-engine/tests/object.rs) |
| 6.4, 6.2 | A released name that a live object instance still bears: 6.4 makes it available, 6.2 allows one instance per name. | Its reservation fails (Object Instance Name Reservation Failed) until the instance is deleted. | Otherwise two live instances could bear the same name. | [`the_name_of_an_existing_instance_cannot_be_reserved`](../crates/microrti-engine/tests/object.rs) |
| 8.1.4, clause 3 | The order of timestamp-order messages with equal timestamps. | The order in which they reached the RTI, a Remove Object Instance after the other messages of its timestamp. | An update stamped with the time of a deletion its sender scheduled (6.10 allows it) is then still reflected. The order between federates depends on their timing: see `docs/ARCHITECTURE.md` on reproducibility. | [`an_update_stamped_like_the_scheduled_deletion_is_reflected_before_the_removal`](../crates/microrti-engine/tests/audit_c6.rs) |
| 6.18, 8.1.8 | The messages queued for an object instance that the receiver deletes locally. | Evaluated when they become deliverable, like every queued message: a reflection is delivered if the instance was discovered again meanwhile, dropped otherwise; a dropped message neither ends a Next Message Request nor delays a grant. | 6.18 only undoes the discovery. | [`local_delete_and_the_messages_queued_for_the_instance`](../crates/microrti-engine/tests/audit_c8.rs) |

### Ownership management (clause 7)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 7.1.4 | The tag of Attribute Ownership Acquisition Notification for an attribute that had no owner. | The tag of the divestiture that left it without owner; empty if it never had one. | 7.1.4 says which tag reaches which callback for the listed pairs of services only. | [`acquisition_if_available`](../crates/microrti-engine/src/ownership/tests/services.rs), [`acquisition_of_unowned_and_rti_owned_attributes`](../crates/microrti-engine/src/ownership/tests/services.rs) |
| 7.1.4 | The tag of Attribute Ownership Unavailable when Attribute Ownership Acquisition If Available is refused at once, or after a negotiated divestiture is cancelled. | Empty. | No service of the owner supplies one. | [`cancel_negotiated_divestiture`](../crates/microrti-engine/src/ownership/tests/services.rs) |
| 7.18 | Inform Attribute Ownership callbacks pending when the instance is removed. | Nothing is purged: callbacks keep their order, so none comes after the Remove Object Instance. | It meets 7.18 without a special case. | [`inform_ownership_never_follows_the_removal_of_the_instance_7_18`](../crates/microrti-engine/tests/audit_c7.rs) |
| 7.14, 7.11 | Acquisitions pending when the owner cancels a negotiated divestiture. | They are announced to the owner again by Request Attribute Ownership Release. If one acquisition named several attributes whose divestitures are cancelled one by one, the owner gets one such callback per cancellation, more than the one per acquisition 7.11 speaks of. | Otherwise the request would stay pending without the owner knowing. The case of several callbacks is not tested. | [`cancel_negotiated_divestiture_returns_to_not_divesting_7_14`](../crates/microrti-engine/tests/audit_c7.rs) |
| 7.12 | Attribute Ownership Release Denied while the owner divests by negotiation (not in Figure 16). | It ends the pending acquisitions; the divestiture goes on. | 7.12 ends acquisitions; nothing in it ends a divestiture. | [`release_denied_while_divesting_keeps_the_divestiture`](../crates/microrti-engine/src/ownership/tests/services.rs) |
| 7.1 | Offering ownership (7.4) of attributes left without owner otherwise than by a resignation or an unconditional divestiture: unowned since registration, given up by Unpublish Object Class Attributes, or added by a FOM module. | No offer; such attributes are acquired with 7.8 or 7.9. Offers follow a resignation or an unconditional divestiture only. | 7.1 asks the RTI to look for an owner after those events. | [`registration`](../crates/microrti-engine/src/ownership/tests/triggers.rs), [`an_attribute_added_by_a_fom_module_is_an_unowned_instance_attribute_7_1`](../crates/microrti-engine/tests/audit_c7_b.rs) |

### Time management (clause 8) and logical time (12.4)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 8.1.1 | A requested time below the initial time: 8.1.1 allows negative values but puts nothing before the initial time. | `LogicalTimeAlreadyPassed`; a time beyond the final time is `InvalidLogicalTime`. | Such a time is behind every logical time a federate can have. | [`advance_request_exceptions`](../crates/microrti-engine/src/timemgmt/tests/services.rs), [`a_time_beyond_the_final_time_is_invalid`](../crates/microrti-engine/tests/audit_c8.rs) |
| 8.8.3 e (and 8.9 to 8.12) | The exception for a request below the optimistic time of the last Flush Queue Grant: the precondition has none of its own. | `InvalidLogicalTime`; `LogicalTimeAlreadyPassed` when the time is also before the logical time. | A time already passed is reported as such; the precedence rule of 1.5 would give `InvalidLogicalTime` if both conditions are counted. | [`time_advance_request_exceptions`](../crates/microrti-engine/tests/audit_c8.rs) |
| 8.6, E.8.6 | Time Constrained Enabled: a time at or below GALT for an immediate answer, beyond GALT for a pending request. | At or below GALT in both cases. | E.8.6 settles the immediate case; one rule for both. | [`enable_time_constrained_at_or_beyond_galt`](../crates/microrti-engine/tests/audit_c8.rs) |
| 8.26, 6.14 | Does Change Interaction Order Type reach Send Directed Interaction? 8.26 names Send Interaction and Send Interaction With Regions only. | No: a directed interaction keeps the order type of the FDD. | The text names those two services only. | [`a_directed_interaction_keeps_the_order_type_of_the_fdd`](../crates/microrti-engine/tests/time.rs) |
| 8.1.1 | What remains possible at the final time, where additions saturate. | A federate with a positive lookahead may still send with the final time; one with a zero lookahead granted to the final time can send nothing more; a later message with the final timestamp is received in receive order. | Saturation is required; its consequences are not described. | [`the_final_time`](../crates/microrti-engine/src/timemgmt/tests/scenarios.rs) |
| 8.1.6 | The Non-Regulated Grant switch is disabled and GALT is undefined: what of the messages? | Requests are granted up to the current logical time only, and the messages up to the requested time are still delivered. | 8.1.6 holds back the grant, not the messages. | [`non_regulated_grant_switch`](../crates/microrti-engine/src/timemgmt/tests/services.rs) |
| 8.2 | The implicit Time Advance Request Available of Enable Time Regulation at a constrained federate (Figure 17 does not show it). | Receive-order messages are delivered while it waits; timestamp-order messages come with Time Regulation Enabled, never before. | Its time is fixed only when it is granted, and a message delivered earlier could lie beyond it. | [`the_implicit_advance_of_enable_time_regulation_delivers_timestamp_order_messages_with_its_grant`](../crates/microrti-engine/tests/audit_c8.rs) |
| 8.23, E.8.22 | Which federates receive Request Retraction. | Only those to which the message was delivered. | Notices to the others are permitted but useless. | [`request_retraction_reaches_the_federates_that_received_the_message`](../crates/microrti-engine/tests/audit_c8.rs) |
| 8.2, 8.3, 4.19 to 4.26 | A federate that becomes time-regulating while a save at a logical time runs. | It starts where it cannot send a message at or before the time of the save. | The federates instructed to save at that time were promised every message up to it. | [`a_federate_that_becomes_time_regulating_after_an_instruction_to_save_sends_beyond_the_save_time`](../crates/microrti-engine/tests/audit_c8.rs) |
| 12.4, 12.4.2, Annex B | `HLAfloat64Time`: does the rule that epsilon always changes a value apply to an interval plus or minus an interval? 12.4 speaks of times, 12.4.2 can be read either way, the Java API asks it for intervals, the C++ API says nothing. | No: an interval plus or minus an interval is the nearest value (1e9 plus epsilon is 1e9); a time plus or minus a nonzero interval always moves. | The RTI subtracts intervals when a lookahead decreases (8.20); moving to the neighbour there would lower the time it promised. The Java client of MicroRTI follows the Java API for intervals: a local difference, without effect on the octets exchanged. | [`interval_arithmetic_keeps_the_nearest_value`](../crates/microrti-core/src/time.rs) |

### Data distribution management (clause 9) and support services (clause 10)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 9.1.2 c | DDM services for a class without available dimensions are forbidden, with no exception named. | A region without any dimension is accepted (it overlaps nothing); a region with a dimension gives `InvalidRegionContext`. | The empty region changes nothing, and `InvalidRegionContext` is the exception for a region that does not fit the class. | [`classes_without_available_dimensions_9_1_2`](../crates/microrti-engine/tests/audit_c9.rs) |
| clause 9 | The regions of a federate that resigns or is lost. | Removed with all their uses. | Nobody else can name them. | [`a_resigned_federate_leaves_no_regions_behind`](../crates/microrti-engine/tests/ddm.rs) |
| 9.4, 9.1.3.2 a | What becomes of an update region association that waits for ownership when its region is deleted. Such an association has no effect and does not put the region in use, so Delete Region takes the region. | The association loses the region: when the federate acquires the attribute, its other regions take effect, or the default region when it has none left. | A region that no longer exists cannot be used for update. | [`a_region_only_waiting_associations_use_is_deleted_with_them`](../crates/microrti-engine/tests/ddm.rs) |
| 10.27 | "Current bounds": the committed ones or the ones set since? | The committed ones. | Changes to a region take effect at Commit Region Modifications (9.1.3.1). | [`range_bounds_are_pending_until_they_are_committed`](../crates/microrti-engine/tests/ddm.rs) |
| 10.12 | The update rate value of an attribute whose updates are not reduced. | 0. | No rate applies. | [`update_rate_value_for_attribute`](../crates/microrti-engine/tests/support.rs) |
| 10.3 | What separates an invalid federate handle from one that is not found. | `InvalidFederateHandle` for a handle never given or malformed, `FederateHandleNotKnown` for a federate that left. | The second one existed. | [`federate_handles_that_are_invalid_or_not_known`](../crates/microrti-engine/tests/support.rs) |
| 10.34, 10.36 to 10.56 (even) | The 14 services that read a switch: their clauses forbid them during a restore only, the Java and C++ APIs also declare `SaveInProgress`. | They answer during a save and are refused during a restore. | The preconditions of the clauses decide; reading a switch changes nothing a save could miss. | [`the_switches_are_read_during_a_save_and_not_during_a_restore`](../crates/microrti-engine/tests/audit_c10.rs) |
| 10.27, 10.28 | `InvalidDimensionHandle` is in the text and absent from both APIs. | Raised, with the precedence the text gives it. | The text specifies the service, and the Federate Protocol carries any exception by its name. | [`get_range_bounds_exceptions_in_precedence_order`](../crates/microrti-engine/tests/ddm.rs) |
| 10.6, 10.8, 10.12 | The text lists an invalid object instance handle; the APIs have no exception for it. | `ObjectInstanceNotKnown`. | An invalid handle also designates no known instance, and that exception takes precedence in the text (1.5): the answer satisfies the text and the APIs. | [`object_instance_handles_that_designate_nothing`](../crates/microrti-engine/tests/support.rs) |
| 10.26 to 10.28 | The text lists an invalid region handle; no exception of the APIs matches it. | `InvalidRegion`. | Same reason. | [`create_region_returns_templates_with_their_dimensions`](../crates/microrti-engine/tests/ddm.rs) |
| 10.21 | Two exceptions about attributes, for a service without attribute argument. | Not raised; `InvalidObjectClassHandle` only, as in the APIs. | Nothing can trigger them. | [`invalid_object_class_handles`](../crates/microrti-engine/tests/support.rs) |

### Management Object Model (clause 11)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| Tables 9 and 20, 11.6, Annex G | Two tables give a parameter `HLAuniversal` that the MIM document does not define; 11.6 makes the tables prevail, Annex G the document. | The subscription is universal only when the FDD defines `HLAuniversal` for the class and the interaction carries it as true; the report never carries it. | Parameter handles come from the FDD: with the standard MIM the parameter does not exist and nothing is made up. | [`a_universal_directed_subscription_needs_the_parameter_the_mim_document_lacks`](../crates/microrti-engine/tests/mom_service.rs) |
| Table 8, 11.6, Annex G | `HLAreportServiceFile`: update type Static in the table, Conditional in the MIM document. | Conditional, as in the document. | The document is what federates load. | [`conditional_attributes_are_updated_when_their_value_changes`](../crates/microrti-engine/tests/mom_federate.rs) |
| 11.5 | When the two switches of service reporting are read. | When the service is invoked; the report about a callback waits for its outcome. | Table 18 wants the outcome, known only when the federate answers. | [`only_the_callbacks_invoked_while_the_switch_is_enabled_wait_for_a_report`](../crates/microrti-engine/tests/mom_callback_outcome.rs) |
| 11.5, Table 18 | A callback the federate never answers. | Reported as a success once a later callback is answered; not reported if the federate leaves first. | The invocation must still be reported (Table 18), and no exception came back to the RTI. | [`a_callback_that_was_skipped_is_reported_as_a_success_before_the_one_that_is_answered`](../crates/microrti-engine/tests/mom_callback_outcome.rs), [`a_callback_that_is_not_answered_before_the_federate_resigns_is_not_reported`](../crates/microrti-engine/tests/mom_callback_outcome.rs) |
| Table 20 | The serial numbers of service reports when reports about callbacks wait. | A report is numbered when it is made, not when its callback is sent. | A report has no number before it exists; the numbers then follow the order in which the reports are sent. | [`the_report_about_a_callback_waits_for_its_outcome_and_tells_it`](../crates/microrti-engine/tests/mom_callback_outcome.rs) |
| 11.5 | Reports about Join and Resign Federation Execution. | Join is not reported (the federate has no handle yet); Resign is the last report about its federate. | Service reporting is about joined federates. | [`resign_is_the_last_service_report_about_a_federate_and_join_is_not_reported`](../crates/microrti-engine/tests/mom_adjust.rs) |
| Table 5, 12.13.3.2 | The callback model in the first record of a service report log and in the report about Connect. | Always null. | The Federate Protocol leaves the callback model out of Connect: the RTI never learns it. | [`the_log_of_a_federate_begins_with_what_it_supplied_to_connect_and_follows_it_through_a_restore`](../crates/microrti-engine/tests/mom_adjust.rs) |
| 11.5.1 | `HLAargumentName`, which the standard leaves to the implementation. | The name of the field of the Federate Protocol message, in upper camel case. | Stable and documented by the protobuf files. | [`a_request_is_described_by_its_fields`](../crates/microrti-engine/src/mom/service_report.rs) |
| 11.5, 12.13.3.3 | A failed callback whose exception name is not an exception of the standard. | Reported as `RTIinternalError`, the name sent kept in the text. | The report must name a standard exception. The test checks the mapping, not the text. | [`exception_data_roundtrip`](../crates/microrti-core/src/exception.rs) |
| 6.1.9 | Does auto provide solicit the RTI for the attributes of MOM objects? | No: a late subscriber asks with Request Attribute Value Update, which the RTI answers (Table 6). | Auto provide solicits owning federates; the RTI is none. Proved indirectly: a federate joining an execution with auto provide enabled receives no reflection it did not ask for. | [`conditional_attributes_are_updated_when_their_value_changes`](../crates/microrti-engine/tests/mom_federate.rs) |
| 11.4.2 | `HLAresignFederationExecution` while its sender saves or restores. | Refused like any service interaction but the three that 11.4.2 lists. | 11.4.2 exempts those three only. | [`resign_federation_execution_is_not_sent_while_the_sender_saves_or_restores`](../crates/microrti-engine/tests/mom_service.rs) |
| 11.4.1 h to j, Table 10 | The "point" region of a report around a normalized value, and the bound of the MIM dimension `HLAfederate`. | The range from n to n + 1 for the normalized value n; the bound of `HLAfederate` is the one of the RTI (2^32 - 1), the one of `HLAserviceGroup` 7, from the MIM. | Table 10 leaves the first bound to the RTI. | [`a_report_is_sent_with_the_point_region_of_its_federate`](../crates/microrti-engine/tests/mom_federate.rs), [`dimension_handle_name_and_upper_bound`](../crates/microrti-engine/tests/support.rs) |
| 11.4.1 | Does a federate that subscribes to `HLAmanager.HLAfederate` discover the instance that describes itself? | Yes, like the others; it may delete none of them. | The RTI owns them. Deletion is tested on the `HLAfederation` instance only. | [`federate_instances_follow_explicit_and_lost_membership`](../crates/microrti-engine/tests/mom_objects.rs) |
| 11.4.1 g | The producing federate of what the RTI sends. | Federate handle 0. | No federate is given that handle. | [`subscriptions_of_a_federate_that_subscribes_nothing_are_three_null_responses`](../crates/microrti-engine/tests/mom_federate.rs) |
| Table 20 | `HLAFOMmoduleIndicator` is an order number whose base is not given. | Counted from 0; an index beyond the list gives `HLAreportMOMexception`. | Its type is `HLAindex`, and 0 is the usual base of an index. | [`fom_module_data_follows_the_designator_list_of_the_federate`](../crates/microrti-engine/tests/mom_federate.rs), [`a_federation_module_request_for_a_module_that_does_not_exist_is_a_mom_exception`](../crates/microrti-engine/tests/mom_federate.rs) |

### Federate Protocol (12.13)

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 12.13.4.4 d) 1 | Resume: the oldest message the federate still holds must not be newer than the last one the RTI received, yet the same subclause lets the federate drop the messages the RTI acknowledged, which makes it one newer. | Accepted up to one newer. | Otherwise a federate that follows the subclause could never resume. | [`raw_resume_checks_of_the_rti`](../crates/microrti-fedpro/tests/resume.rs) |
| 12.13.4.6 a) 4 and c) 3, 12.13.4.7, Figure 31 | Every NEW_SESSION and RESUME_REQUEST gets a status, yet a message of the wrong type for the state is a bad message. | In an established session both are bad messages: the session ends without a status. While the RTI shuts down, a connection that sent nothing yet is closed, and a request already read is refused with a status. | The state machine of 12.13.4.7 decides. The shutdown case is not tested. | [`bad_messages_end_the_session_on_the_rti_side`](../crates/microrti-fedpro/tests/wire.rs) |
| 12.13.4.6 b) 5, Figure 29 | Every callback gets a response, yet during termination the federate waits only for SESSION_TERMINATED. | Callbacks that arrive during termination are neither delivered nor answered. | The federate is leaving; Figure 29 has no other transition. | [`callbacks_that_arrive_during_the_termination_are_ignored_even_oversized`](../crates/microrti-fedpro/tests/wire.rs) |
| 12.13.4.6 b) 7 | The rule names a message the RTI never receives (HLA_CALLBACK_REQUEST). | Read as HLA_CALL_REQUEST: the RTI executes one call at a time, in order. | The only reading under which the rule applies to the RTI. | [`a_flood_of_pipelined_calls_is_served_in_order`](../crates/microrti-fedpro/tests/session.rs) |
| 12.13.4.5, 12.13.4.4 b | Sequence numbers strictly increase, yet the messages resent after a resume carry older numbers than the resume messages. | The order is checked on HLA messages only. | Control messages and resent messages would break the rule. | [`the_rti_resumes_across_the_wrap_of_the_federate_numbers`](../crates/microrti-fedpro/tests/rules.rs) |
| Figure 27, 12.13.4.7 | A federate without NEW_SESSION_STATUS in time sends NEW_SESSION again on the same connection; an RTI that has created the session sees a message out of state. | The federate side resends as Figure 27 says; the RTI side treats the second NEW_SESSION as a bad message, so a federate whose status was only late loses its session. | The figures conflict; the RTI side is not tested. | [`session_startup_failures_on_the_federate_side`](../crates/microrti-fedpro/tests/wire.rs) |
| 12.13.4.5 | The first sequence number. | The RTI starts at 1, the federate at 0. | The range and the wrap are fixed, not the start. | [`rti_side_wire_behaviour`](../crates/microrti-fedpro/tests/wire.rs) |
| 12.13.4.6 b) 3 and 5, 12.13.4.7 | A response that answers no outstanding request. | Ignored, by both sides. | It is not in the list of bad messages. | [`federate_side_wire_behaviour`](../crates/microrti-fedpro/tests/wire.rs) |
| 12.13.3.3 a) 1 | Which URLs of FOM modules an RTI reads. | `file:`, `http:` and `https:`, all of them by default; an option restricts them to the files of one directory, or to none. | A module named by URL is common practice; an RTI reachable from outside a trusted network should restrict it. | [`by_default_file_http_and_https_urls_are_read`](../crates/microrti/tests/fom_urls.rs), [`with_fom_url_directory_only_its_files_are_read`](../crates/microrti/tests/fom_urls.rs) |

### FOM modules: reading (1516.2 clauses 3, 4 and 6, Annex D; 1516.1 4.1.4)

1516.1 4.1.4 rejects any module that is not compliant, 1516.1 Annex F asks an RTI to read every document
that is valid against the FDD schema, 1516.2 Annex D allows incomplete documents, and the official sample
modules break some rules themselves. MicroRTI therefore rejects what makes the FDD wrong or ambiguous
(names, values, references, kinds of data types) and does not check that the documentation is complete.

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 1516.1 4.1.4, Annex F; 1516.2 Annex D | Tables outside the FDD, prose, identification. | Neither validated nor kept; the MOM gives each module as it was supplied (4.1.4.2). | The RTI considers only the FDD (4.1.4.1). | [`tables_outside_the_fdd_are_not_validated`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 3.3.1 c | Names beginning with "hla" are reserved for the standard. | Not checked. | Only the merged FDD tells a repeated standard name from a new one, and modules may copy standard constructs of another edition. | [`names_beginning_with_hla_are_not_refused`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 3.3.1 e | "NA" is reserved in any case, yet the official Restaurant module uses it as an enumerator. | Refused as a name, tolerated for enumerators and alternatives. | The official samples must load. | [`names_follow_the_xml_and_hla_naming_conventions`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 4.14.4, 6.2.15(2) | A simple data type must rest on a basic representation, yet the official Restaurant module bases one on `HLAboolean`. | A simple or enumerated type may rest on any scalar type, without a cycle. | The official samples must load. | [`a_simple_data_type_is_based_on_a_scalar`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 4.5.2, 4.14.3, 6.2.5(3) | A basic representation used directly as the data type of an attribute, parameter, element or field: 4.5.2 and 4.14.3 exclude it, 6.2.5(3) does not. | Tolerated. | Common practice, and the codec handles it. | [`attributes_and_parameters_may_use_a_basic_representation_or_no_data_type`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 4.7.2, 6.2.7(3) | A dimension without upper bound: 4.7.2 allows it for dimensions the RTI defines, 6.2.7(3) requires a bound. | Tolerated; the RTI supplies the bound. A value written `[n)` reads as `n` (4.7.2 does not define that spelling). | Incomplete documents are allowed (Annex D). | [`the_value_when_unspecified_lies_within_the_upper_bound`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 6.2.17(4), 4.14.9 | A reference data type must name an attribute, yet 4.14.9 lets it name `HLAobjectInstanceName` or `HLAobjectInstanceHandle`, which are not attributes. | Both accepted, as well as an attribute of the class with the same data type. | The standard MIM uses them. | [`a_reference_names_an_attribute_of_its_class_with_the_same_data_type`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 4.14.8 | The order of the two bounds of a range of enumerators. | The first bound must come first. | Like a cardinality; a reversed range would select nothing. | [`variant_record_selectors_are_enumerators_ranges_or_hla_other`](../crates/microrti-fom/tests/omt_tables.rs) |
| 1516.2 4.13.2, 4.13.3; schema | A module must give every switch (4.13.2), yet 4.13.3 gives defaults for missing ones; the schema has a default of its own. | A missing switch is disabled and a missing Automatic Resign Directive is CancelThenDeleteThenDivest (4.13.3); an `automaticResignAction` element without its `resignAction` attribute is `NoAction` (the schema). | Each default applies where its document defines it. | [`switches_left_out_take_the_defaults_of_4_13_3`](../crates/microrti-fom/tests/omt_tables.rs), [`lost_federate_is_resigned_with_the_default_directive`](../crates/microrti-engine/tests/join_resign.rs) |
| 1516.1 4.5.5, 4.11.5 | The exceptions are named, not the defects they stand for. | Unreadable or not well formed: `ErrorReading...`; not compliant on its own: `Invalid...`; depends on other modules: `InconsistentFOM`. For a MIM the same with `...MIM`, except that a conflict with another document (the standard MIM) is `InvalidMIM`: no exception exists for an inconsistent MIM. | One rule for every defect. | [`garbage_and_truncated_documents_are_reading_errors`](../crates/microrti-fom/tests/parse.rs), [`mim_errors_map_to_mim_exceptions`](../crates/microrti-fom/tests/parse.rs) |
| 1516.2 (silent) | Documents in the 2010 format. | Read: dimensions listed per attribute go to the declaring class, `timeStamp` and `lookahead` become the logical time types, `conveyProducingFederate` is dropped (not a switch of 4.13.2). | Existing FOM modules use that format. | [`module_in_the_2010_namespace_is_mapped_to_the_2025_model`](../crates/microrti-fom/tests/parse.rs) |
| 1516.2 4.14.5, C.3 | An extension of a data type that no module defines. | Rejected. | The result would have no representation or encoding. | [`enumerated_types_gain_enumerators`](../crates/microrti-fom/tests/rejection.rs) |

### FOM modules: merging (1516.2 clause 7, Table 56, Annex C; 1516.1 4.1.4, 4.1.4.1)

1516.1 has the RTI combine modules by the rules of 1516.2 while considering only the FDD, whose content
4.1.4 fixes; 1516.2 Table 56 judges the conformance of the assembled FOM and asks for more columns to be
identical. MicroRTI rejects a repeated definition only on the columns of the FDD.

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 1516.1 4.1.4, 4.1.4.1; 1516.2 Table 56, C.2 | Which columns of a repeated definition must agree. | The FDD columns: sharing of classes and directed interactions, dimensions, transportation and order, reliability, maximum update rate, switches. Other columns (data type, update type and condition, value required, ownership, data type of a parameter) are not compared: the first definition stays. | The RTI considers only the FDD. | [`attributes_must_agree_on_transportation_and_order_only`](../crates/microrti-fom/tests/omt_merge.rs), [`parameters_keep_their_first_definition`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 (silent), Annex D | Is a column that a repeated definition leaves out a difference? | No: it is unspecified and taken from a later definition, sharing included, whatever the order of the modules. The bound and the default of a dimension are the exception: left out, they differ from given ones. | Incomplete documents are allowed, and the official extension sample leaves columns out. | [`an_omitted_sharing_is_completed_whatever_the_order`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 Table 56, C.2, C.3; 1516.1 4.1.4.1 | Prose columns (semantics, descriptions). | Never compared. | 1516.1 keeps the RTI to the FDD and forbids rejecting on a description. | [`object_classes_are_united_and_regular_definitions_must_agree_on_sharing`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 C.6, C.7, Table 56; 1516.1 4.1.4.1 | Three different lists of what transportation types and update rates must share. | Reliability for a transportation type, the rate for an update rate. | The list of 1516.1, the one that binds an RTI. | [`transportation_types_and_update_rates_must_agree_on_their_value`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 C.8, Table 56; 1516.1 4.1.4.1 | Switches: C.8 3) cannot be read; Table 56 lets the RTI fill a partial table at run time. | A switch given twice must agree; after Create Federation Execution every switch is final, the defaults included, and a Join cannot change one. | 1516.1 has the defaults filled after Create. | [`switches_of_one_create_call_must_agree_and_defaults_fill_the_rest`](../crates/microrti-fom/tests/rejection.rs) |
| 1516.2 C.4 to C.7, C.2, C.3 | Compare with the first module, or with the current FOM? | The current FOM. | The only reading that finds a conflict between two modules joined later. | [`an_omitted_sharing_is_completed_whatever_the_order`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 C.3, 4.14.8 | Where enumerators united from several modules go. | After the known ones, in the order of the calls and modules; a range of enumerators reads that order, so whether it takes in an added enumerator can depend on it. | Deterministic for a given order of calls. | [`ranges_follow_the_order_in_which_enumerators_were_united`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 clause 7, Table 56; 1516.1 4.1.4 | Time representation tables of several modules. | Not compared: the first row given stays, a missing row is completed. | Not part of the FDD. | [`time_representation_keeps_the_first_rows`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 4.4.2, 4.5.2 | A class name qualified only as deep as needed, in an FOM that grows. | Resolved first among the classes of the module that writes it, then in the FDD; once resolved, fixed. | The FDD must not depend on the order of Create and Join. | [`a_name_resolved_against_the_fdd_is_fixed_once_resolved`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 6.2.17 | The attribute named by a reference data type has two definitions of different data types. | The data type kept, the one of its first definition, decides; so the order of the modules can. | 6.2.17 judges one model, where an attribute has one type. | [`a_reference_checks_the_kept_data_type_of_its_attribute`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.2 C.1, 4.1.2, clause 7 | The identification of the merged FOM written back by the RTI, spelled three ways. | One reference per loaded module, MIM first, typed "Composed From" (the spelling of 4.1.2); the rest blank. | 4.1.2 defines the field. | [`identification_references_every_module_and_leaves_the_rest_blank`](../crates/microrti-fom/tests/omt_merge.rs) |
| 1516.1 4.1.4.2; 1516.2 C.1 | Which modules are listed. | The MOM lists the modules that contributed, a content repeated once (4.1.4.2); the merged FOM written back lists every loaded module (C.1). | Each list follows the clause that defines it. | [`fom_module_report_uses_contributing_module_order`](../crates/microrti-engine/tests/mom.rs), [`identical_module_twice_contributes_once`](../crates/microrti-fom/tests/restaurant.rs) |

### Encoding of data (1516.2 4.14)

Where the standard says nothing of the receiver, a value that breaks the layout of the octets (a
negative count, an inconsistent length) is refused without panic, and a well-formed value outside the
domain the FOM describes is passed on.

| Clause | Question left open | Choice | Why | Test |
| --- | --- | --- | --- | --- |
| 4.14.10 | Padding is written as zeros: what of a receiver that finds other values? | Ignored; MicroRTI always writes zeros. | The rule binds the sender; refusing would break exchanges with a sender that does not clear its padding, the MOM included. | [`non_zero_padding_is_ignored`](../crates/microrti-encoding/tests/omt_encoding.rs), [`non_zero_padding_in_a_mom_value_is_ignored`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.10 | Where the padding bits of a representation whose size is not a multiple of 8 go. | The most significant bits of its most significant octet (12 bits 0xABC, big endian: `0A BC`). | No FOM in use has such a size; to settle with other implementations if one appears. | [`basic_representations_of_any_size`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.10.3 | The padding after the length of an `HLAextendableVariantRecord` whose length is 0. | Always written, as the equation computes it; the shorter form of MicroRTI 0.1.2 is still read when fewer octets follow. | The equation does not depend on whether an alternative follows. | [`extendable_padding_after_the_length_field`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.10.3 | A length that a known alternative does not use exactly. | Refused. | The record would not encode back to the same octets. | [`extendable_length_field`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.10.3, 4.14.8, C.3 | An extendable variant record with an alternative this FOM does not know. | Its octets are kept and sent on as they are. | Other modules may add alternatives; the length lets a receiver skip them. | [`extendable_alternatives_added_by_other_modules_in_the_fom_codec`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.10.2, 4.14.8 | A discriminant of an `HLAvariantRecord` that is not an enumerator of the type. | `HLAother` if the type has it, otherwise no alternative applies and the record is the discriminant alone. | Other modules may add enumerators (4.14.5), which no alternative names. | [`variant_record_hlaother_covers_unknown_enumerators`](../crates/microrti-encoding/tests/omt_encoding.rs), [`variant_record_example_of_4_14_10_2_in_the_fom_codec`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.5 | An enumerated value that is not an enumerator of the type. | Decoded as a value without name; refused when encoding. | Passed on, never made up. | [`enumerated_types_in_the_fom_codec`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.6 | A number of elements outside the cardinality of an array. | Accepted when decoding, refused when encoding. | Passed on, never made up. | [`arrays_in_the_fom_codec`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.6 | Arrays of several dimensions, for which the predefined encodings are described with one. | One array per dimension, the first outermost; each dimension of an `HLAvariableArray` has its count. | The natural nesting; for `HLAfixedArray` it gives the same octets as one array. | [`arrays_in_the_fom_codec`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.10, Table 43 | The octet boundaries of the unsigned integers, which Table 43 omits. | 1, 2, 4 and 8 octets, from the formula of 4.14.10. | The formula covers them. | [`table_29_integers_in_the_typed_layer`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.4 | A byte order mark in an `HLAunicodeString`. | An ordinary character, U+FEFF, kept wherever it is; it does not change the byte order of what follows. | The encoding is big endian by definition. | [`a_byte_order_mark_is_an_ordinary_character`](../crates/microrti-encoding/tests/omt_encoding.rs) |
| 4.14.4 | Text that is not what its type says: an unpaired surrogate, an octet above 0x7F in ASCII. | Refused when decoding, and by the constructors of strings. The typed `HLAASCIIchar` alone holds any octet; the codec driven by the FOM checks it. | A string holds valid text on both sides. | [`table_35_in_the_typed_layer`](../crates/microrti-encoding/tests/omt_encoding.rs), [`table_31_and_32_in_the_fom_codec`](../crates/microrti-encoding/tests/omt_encoding.rs) |

## Exceptions and states that cannot occur

The official APIs list some exceptions that MicroRTI never raises, or a state it never shows. Each has a
reason, and where it matters a test proves the path that replaces it.

| Exception or state | Services | Why it cannot occur | Test |
| --- | --- | --- | --- |
| `AttributeAlreadyBeingChanged`, `InteractionClassAlreadyBeingChanged` | 6.25, 6.30 | A change of transportation type is complete within the call that asks for it, confirmation included. | [`a_transportation_type_is_never_found_in_the_process_of_changing`](../crates/microrti-engine/tests/audit_c6_b.rs) |
| "Trying to cancel acquisition" | 7.15 | The cancellation always succeeds within the call (7.16), which 7.15 allows. | [`trying_to_cancel_is_never_at_rest`](../crates/microrti-engine/src/ownership/tests/figure.rs) |
| `InTimeAdvancingState` alone | 8.5 | A federate that is not constrained is granted within its request (8.1.2), so it is never advancing unless constrained, and then `TimeConstrainedAlreadyEnabled` takes precedence (1.5). The check exists and is tested at the level of the component. | [`enable_time_constrained_in_the_time_advancing_state`](../crates/microrti-engine/src/timemgmt/tests/services.rs) |
| `ConnectionFailed`, `UnsupportedCallbackModel`, `CallNotAllowedFromWithinCallback`, `CouldNotCreateLogicalTimeFactory` (Join) | 4.2, 4.3, 4.11, 4.12 | Raised by the library of the federate, not by the RTI: see "Exceptions of clause 4 that no handler raises" in `crates/microrti-engine/README.md`. `UnsupportedCallbackModel` cannot reach the RTI at all: the Federate Protocol leaves the callback model out of Connect, which is why the matrix counts 424 of 428 exceptions. | [`connect_given_up_closes_its_link_and_fails`](../crates/microrti-client/tests/call_timeout.rs), [`callback_model_values_outside_the_standard_are_unsupported`](../crates/microrti-client/tests/services.rs), [`services_may_be_invoked_from_inside_an_evoked_callback`](../crates/microrti-client/tests/callback_models.rs), [`every_alternative_of_join_refuses_a_time_implementation_it_cannot_create`](../crates/microrti-client/tests/services.rs) |

## Known deviations

| Clause | What the text asks | What MicroRTI does, and why | Test |
| --- | --- | --- | --- |
| 11, Table 19 | `HLAfederateHost` is the host name of the federate's computer. | A federate on the computer of the RTI (a session from the loopback interface) or in its process (embedded RTI) gets the host name of that computer. For a federate on another computer the server knows an address only: by default it gives the IP address of the peer that created the session. An application that embeds the server can opt in to the DNS (a reverse look-up, kept only when the name leads back to the address) or give a source of its own; the server asks before it takes the lock of the engine and waits one second at most, then keeps the address. Not by default, because the DNS names an address, not a computer (address translation and proxies share one address among computers, the owner of the address chooses its reverse name), and a look-up is a network request per new address that the operator did not ask for; the `microrti` binary has no setting for it yet. The value does not follow a session resumed from another address. | [`the_host_of_a_federate_on_this_computer_is_the_name_of_the_computer`](../crates/microrti/tests/mom_reports.rs), [`the_host_of_a_federate_comes_from_the_source_of_host_names_in_time`](../crates/microrti/tests/mom_reports.rs) |
| 4.1.4.2 | The designator of a module is the string the federate supplied. | The credentials a URL carries (`user:password@`) are masked in every designator the RTI shows (MOM, exceptions, log): other federates must not read them. | [`the_credentials_of_a_url_show_nowhere`](../crates/microrti-engine/tests/fom_urls.rs) |
| 4.2 | Connect completes whatever additional settings cannot be used. | On the federate side, over `tls://` and `wss://` without trust anchors set in code, an unusable `TLS_*` line fails Connect with `ConnectionFailed`: it may be trust anchors written wrong, and connecting would silently drop the validation of the certificate of the RTI. | [`unusable_tls_lines_are_refused_over_tls_before_any_attempt`](../crates/microrti-client/src/fedpro.rs) |

## Inconsistencies noticed in the standards

Editorial points, without effect on the behaviour above, noted so that nobody has to find them again:

* The official Java API comments Federation Not Restored as 4.29; the text and the C++ API place it in
  4.32, as MicroRTI does (hence the warning in `COMPLIANCE.md`).
* 1516.1 12.13.4.6 b) 7 names a message that only the RTI sends where the RTI's own rule is meant (see
  the Federate Protocol table above).
* 1516.1 10.21 lists two exceptions about attributes for a service that has no attribute argument.
* 1516.2 Table 56 refers to wrong places: attributes and directed interactions to each other's component
  clause (4.4 and 4.5 swapped), time representation and user-supplied tags to the merging of notes (C.9),
  switches to C.9 instead of C.8, data types to a subclause C.3.3 that does not exist.
* 1516.2 C.8 3) is garbled; C.4 to C.7 compare with the first module where C.2 and C.3 compare with the
  current FOM; C.6 omits reliability from what transportation types share.
* 1516.2 spells the identification value three ways (4.1.2, C.1 and clause 7).
* 1516.2 6.3.2 numbers the service entries required of a FOM by their 2010 clauses.
* 1516.2 4.9.2 counts eight categories of user-supplied tags; the DIF schema has seven elements.
* 1516.2 4.14.10.5, third example, computes the boundary of the outer array from 1 where the equation
  gives 4 (same result).
* The sample modules published with 1516.2 break some of its rules: an enumerator named "NA" and a simple
  type based on `HLAboolean` (Restaurant FOM), a model name with spaces (Restaurant extension), `HLAother`
  in an extendable variant record and a reference to a class that does not exist (Restaurant SOM).
* 1516 1.4.4 speaks of Java and C APIs; 1516.1 defines Java and C++.
* The Java mapping (12.11) names the file of the time factory service and one method of the factory
  differently from the official Java API, and 12.4.1 and 12.4.2 mention interval factories that the Java
  API does not have.

## How this page is kept true

* [`conformance.rs`](../crates/microrti-examples/tests/conformance.rs) reads this page: every test it
  links must be a `#[test]` function of the linked file, and every row of the tables of choices,
  exceptions and deviations must cite one.
* A change that settles one of these points differently changes its test, and so this page.
* [`COMPLIANCE.md`](COMPLIANCE.md) is the mechanical view of the services; the README of the repository
  says what has been checked with clients of other origins and what is not established.
