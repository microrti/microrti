//! Sanity of the generated service table (`meta.rs`).

use crate::common;

use std::collections::{BTreeMap, BTreeSet};

use ExceptionKind as E;
use common::*;

fn clause_number(clause: &str) -> (u32, u32) {
    let (chapter, section) = clause.split_once('.').expect("clause like 5.2");
    (chapter.parse().expect("chapter"), section.parse().expect("section"))
}

#[test]
fn request_names_are_unique_and_findable() {
    let names: BTreeSet<&str> = meta::ALL.iter().map(|m| m.request).collect();
    assert_eq!(names.len(), meta::ALL.len());
    for m in meta::ALL {
        assert!(m.request.ends_with("Request"), "{}", m.request);
        assert!(std::ptr::eq(ServiceMeta::find(m.request).expect("findable"), *m));
    }
    assert!(ServiceMeta::find("EvokeCallbackRequest").is_none());
    assert!(ServiceMeta::find("").is_none());
}

#[test]
fn clause_and_name_identify_each_other() {
    let mut name_of_clause = BTreeMap::new();
    let mut clause_of_name = BTreeMap::new();
    for m in meta::ALL {
        assert_eq!(
            *name_of_clause.entry(m.clause).or_insert(m.name),
            m.name,
            "clause {} has two names",
            m.clause
        );
        assert_eq!(*clause_of_name.entry(m.name).or_insert(m.clause), m.clause, "{} has two clauses", m.name);
        assert!(!m.name.is_empty() && m.name.chars().next().is_some_and(char::is_uppercase), "{}", m.name);
        assert!(!m.name.contains("  ") && m.name.trim() == m.name);
    }
    // 149 federate-initiated services in clauses 4 to 10, four of them only in the client (12.13.3.2).
    assert_eq!(name_of_clause.len(), 145);
    for client_only in ["Evoke Callback", "Evoke Multiple Callbacks", "Enable Callbacks", "Disable Callbacks"]
    {
        assert!(!clause_of_name.contains_key(client_only), "{client_only}");
    }
    for clause in ["10.57", "10.58", "10.59", "10.60"] {
        assert!(!name_of_clause.contains_key(clause), "{clause}");
    }
}

#[test]
fn groups_follow_the_clauses() {
    let mut per_group = BTreeMap::new();
    let mut previous = (0, 0);
    for m in meta::ALL {
        let (chapter, section) = clause_number(m.clause);
        assert_eq!(chapter, m.group.clause(), "{}", m.request);
        assert!(section >= 2, "{}: clause x.1 is the overview", m.request);
        assert!(
            (chapter, section) >= previous || m.group == ServiceGroup::FederationManagement,
            "{}",
            m.request
        );
        previous = (chapter, section);
        *per_group.entry(m.group).or_insert(0) += 1;
    }
    let counts: Vec<u32> = ServiceGroup::ALL.iter().map(|g| per_group[g]).collect();
    assert_eq!(counts, [34, 21, 22, 11, 20, 15, 55]);
}

#[test]
fn flags_mirror_the_exception_lists() {
    for m in meta::ALL {
        assert_eq!(m.requires_connection, m.raises(E::NotConnected), "{}", m.request);
        assert_eq!(m.requires_membership, m.raises(E::FederateNotExecutionMember), "{}", m.request);
        // The API declares `SaveInProgress` for the fourteen read services too; their clauses name the
        // restore alone (10.34.5 and the like), so they answer during a save.
        let answers_during_save = READS_ANSWERING_DURING_A_SAVE.contains(&m.request);
        assert_eq!(m.fails_during_save, m.raises(E::SaveInProgress) && !answers_during_save, "{}", m.request);
        if answers_during_save {
            assert!(m.raises(E::SaveInProgress) && m.fails_during_restore, "{}", m.request);
        }
        assert_eq!(m.fails_during_restore, m.raises(E::RestoreInProgress), "{}", m.request);
        if m.requires_membership {
            assert!(m.requires_connection, "{}", m.request);
        }
        // Only Connect and Disconnect work without a connection.
        assert_eq!(!m.requires_connection, matches!(m.name, "Connect" | "Disconnect"), "{}", m.request);
    }
}

/// The read services of clause 10 that answer during a federate save: 10.34, 10.36, 10.38, 10.40, 10.42,
/// 10.44, 10.46, 10.48, 10.50, 10.52, 10.53, 10.54, 10.55 and 10.56. Their preconditions (10.x.3) and
/// exceptions (10.x.5) name the restore alone.
const READS_ANSWERING_DURING_A_SAVE: [&str; 14] = [
    "GetObjectClassRelevanceAdvisorySwitchRequest",
    "GetAttributeRelevanceAdvisorySwitchRequest",
    "GetAttributeScopeAdvisorySwitchRequest",
    "GetInteractionRelevanceAdvisorySwitchRequest",
    "GetConveyRegionDesignatorSetsSwitchRequest",
    "GetAutomaticResignDirectiveRequest",
    "GetServiceReportingSwitchRequest",
    "GetExceptionReportingSwitchRequest",
    "GetSendServiceReportsToFileSwitchRequest",
    "GetAutoProvideSwitchRequest",
    "GetDelaySubscriptionEvaluationSwitchRequest",
    "GetAdvisoriesUseKnownClassSwitchRequest",
    "GetAllowRelaxedDDMSwitchRequest",
    "GetNonRegulatedGrantSwitchRequest",
];

#[test]
fn save_and_restore_flags_differ_only_for_the_save_and_restore_services_and_the_switch_reads() {
    let differing: Vec<(&str, bool, bool)> = meta::ALL
        .iter()
        .filter(|m| m.fails_during_save != m.fails_during_restore)
        .map(|m| (m.request, m.fails_during_save, m.fails_during_restore))
        .collect();
    assert_eq!(
        differing,
        [
            ("FederateSaveBegunRequest", false, true),
            ("FederateSaveCompleteRequest", false, true),
            ("FederateSaveNotCompleteRequest", false, true),
            ("QueryFederationSaveStatusRequest", false, true),
            ("FederateRestoreCompleteRequest", true, false),
            ("FederateRestoreNotCompleteRequest", true, false),
            ("QueryFederationRestoreStatusRequest", true, false),
        ]
        .into_iter()
        .chain(READS_ANSWERING_DURING_A_SAVE.map(|request| (request, false, true)))
        .collect::<Vec<_>>()
    );
    // The fourteen are exactly the read services of the switches (10.34 to 10.56): the write service
    // next to each of them is refused during a save.
    let reads: Vec<&str> = meta::ALL
        .iter()
        .filter(|m| m.group == ServiceGroup::SupportServices && m.raises(E::SaveInProgress))
        .filter(|m| m.name.starts_with("Get ") && m.exceptions.len() == 5)
        .map(|m| m.request)
        .collect();
    assert_eq!(reads, READS_ANSWERING_DURING_A_SAVE);
    for m in meta::ALL.iter().filter(|m| m.name.starts_with("Set ") && m.name.ends_with("Switch")) {
        assert!(m.fails_during_save && m.fails_during_restore, "{}", m.request);
    }
    // Only Join Federation Execution lists them without requiring membership: its handler checks them.
    for m in meta::ALL {
        if (m.fails_during_save || m.fails_during_restore) && !m.requires_membership {
            assert_eq!(m.name, "Join Federation Execution", "{}", m.request);
        }
    }
}

#[test]
fn exception_lists_are_well_formed() {
    let general = [E::SaveInProgress, E::RestoreInProgress, E::FederateNotExecutionMember, E::NotConnected];
    for m in meta::ALL {
        let unique: BTreeSet<_> = m.exceptions.iter().collect();
        assert_eq!(unique.len(), m.exceptions.len(), "{}: duplicate exception", m.request);
        assert_eq!(m.exceptions.last(), Some(&E::RTIinternalError), "{}", m.request);
        // The general exceptions keep their relative order: increasing precedence (1.6).
        let listed: Vec<_> = m.exceptions.iter().filter(|e| general.contains(e)).copied().collect();
        let expected: Vec<_> = general.iter().filter(|e| listed.contains(e)).copied().collect();
        assert_eq!(listed, expected, "{}", m.request);
        // After them only the exceptions of the API binding and RTI internal error follow.
        if let Some(last_general) = m.exceptions.iter().rposition(|e| general.contains(e)) {
            for e in &m.exceptions[last_general + 1..] {
                assert!(
                    matches!(e, E::CallNotAllowedFromWithinCallback | E::RTIinternalError),
                    "{}: {e}",
                    m.request
                );
            }
        }
    }
}

#[test]
fn java_methods() {
    for m in meta::ALL {
        assert!(m.java_method.chars().next().is_some_and(char::is_lowercase), "{}", m.request);
        assert!(m.java_method.chars().all(|c| c.is_ascii_alphanumeric()), "{}", m.request);
    }
    let java = |request: &str| ServiceMeta::find(request).expect(request).java_method;
    assert_eq!(java("ConnectWithConfigurationAndCredentialsRequest"), "connect");
    assert_eq!(java("CreateFederationExecutionWithMIMAndTimeRequest"), "createFederationExecutionWithMIM");
    assert_eq!(java("FederateSaveNotCompleteRequest"), "federateSaveNotComplete");
    assert_eq!(
        java("SubscribeObjectClassAttributesPassivelyWithRateRequest"),
        "subscribeObjectClassAttributesPassively"
    );
    assert_eq!(java("RequestClassAttributeValueUpdateRequest"), "requestAttributeValueUpdate");
    assert_eq!(java("TimeAdvanceRequestRequest"), "timeAdvanceRequest");
    assert_eq!(java("RegisterObjectInstanceWithNameAndRegionsRequest"), "registerObjectInstanceWithRegions");
    assert_eq!(java("SubscribeInteractionClassWithRegionsRequest"), "subscribeInteractionClassWithRegions");
}

#[test]
fn selected_rows() {
    let m = &meta::PUBLISH_OBJECT_CLASS_ATTRIBUTES_REQUEST;
    assert_eq!(
        (m.request, m.name, m.clause),
        ("PublishObjectClassAttributesRequest", "Publish Object Class Attributes", "5.2")
    );
    assert_eq!(m.group, ServiceGroup::DeclarationManagement);
    assert_eq!(m.java_method, "publishObjectClassAttributes");
    assert_eq!(
        m.exceptions,
        [
            E::AttributeNotDefined,
            E::ObjectClassNotDefined,
            E::SaveInProgress,
            E::RestoreInProgress,
            E::FederateNotExecutionMember,
            E::NotConnected,
            E::RTIinternalError
        ]
    );

    // The request name keeps the spelling of the protobuf file.
    let m = &meta::QUERY_GALT_REQUEST;
    assert_eq!((m.request, m.name, m.clause), ("QueryGALTRequest", "Query GALT", "8.17"));
    assert!(m.requires_membership && m.fails_during_save && m.fails_during_restore);
    assert!(!meta::ABORT_FEDERATION_SAVE_REQUEST.fails_during_save);

    let m = &meta::CONNECT_WITH_CREDENTIALS_REQUEST;
    assert_eq!((m.name, m.clause, m.group), ("Connect", "4.2", ServiceGroup::FederationManagement));
    assert!(m.raises(E::InvalidCredentials) && m.raises(E::Unauthorized) && m.raises(E::AlreadyConnected));
    assert!(!meta::CONNECT_REQUEST.raises(E::InvalidCredentials), "no credentials, nothing to be invalid");

    let m = &meta::DISCONNECT_REQUEST;
    assert_eq!(
        m.exceptions,
        [E::FederateIsExecutionMember, E::CallNotAllowedFromWithinCallback, E::RTIinternalError]
    );

    let m = &meta::JOIN_FEDERATION_EXECUTION_REQUEST;
    assert!(m.requires_connection && !m.requires_membership && m.fails_during_save && m.fails_during_restore);

    let m = &meta::NORMALIZE_SERVICE_GROUP_REQUEST;
    assert_eq!(
        m.exceptions,
        [E::InvalidServiceGroup, E::FederateNotExecutionMember, E::NotConnected, E::RTIinternalError]
    );
    assert_eq!(m.group, ServiceGroup::SupportServices);
}

#[test]
fn typed_requests() {
    fn row<R: ServiceRequest>() -> &'static ServiceMeta {
        R::meta()
    }
    assert!(std::ptr::eq(row::<proto::ConnectRequest>(), &meta::CONNECT_REQUEST));
    assert!(std::ptr::eq(
        row::<proto::GetAllowRelaxedDdmSwitchRequest>(),
        &meta::GET_ALLOW_RELAXED_DDM_SWITCH_REQUEST
    ));

    let request = proto::GetObjectClassHandleRequest { object_class_name: "HLAobjectRoot".into() };
    let wrapped = request.clone().into_call_request();
    assert_eq!(wrapped, Req::GetObjectClassHandleRequest(request));
    assert!(std::ptr::eq(meta::meta_of(&wrapped), &meta::GET_OBJECT_CLASS_HANDLE_REQUEST));

    let response = proto::GetObjectClassHandleResponse { result: Some(object_class(3)) };
    let wrapped = Resp::GetObjectClassHandleResponse(response.clone());
    assert_eq!(proto::GetObjectClassHandleRequest::response_from(wrapped.clone()), Ok(response));
    // The response of another service is given back.
    assert_eq!(proto::ConnectRequest::response_from(wrapped.clone()), Err(wrapped));
}

#[test]
fn service_groups() {
    assert_eq!(ServiceGroup::ALL.len(), 7);
    for (i, group) in ServiceGroup::ALL.into_iter().enumerate() {
        assert_eq!(group.index() as usize, i);
        assert_eq!(group.clause() as usize, i + 4);
        assert_eq!(group.to_proto() as usize, i);
        assert_eq!(ServiceGroup::from_proto(group.to_proto() as i32), Some(group));
        assert_eq!(group.to_string(), group.name());
        let bytes = postcard::to_stdvec(&group).unwrap();
        assert_eq!(postcard::from_bytes::<ServiceGroup>(&bytes).unwrap(), group);
    }
    assert_eq!(ServiceGroup::from_proto(7), None);
    assert_eq!(ServiceGroup::from_proto(-1), None);
    assert_eq!(ServiceGroup::DataDistributionManagement.name(), "Data Distribution Management");
    assert_eq!(ServiceGroup::SupportServices.clause(), 10);
    assert!(ServiceGroup::FederationManagement < ServiceGroup::SupportServices);
}
