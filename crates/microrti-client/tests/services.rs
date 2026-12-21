//! Hand-written checks of the service plumbing: connection state, connectors, credentials, FOM module
//! designators, logical time handling, exception mapping, and a selection of services of every clause with
//! their messages spelled out (the complete, generated table is in `generated_services.rs`).

use crate::common;

use common::*;

fn assert_send_sync<T: Send + Sync>() {}
fn assert_clone<T: Clone>() {}

fn mock_factory(_: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
    let link: Arc<dyn RtiLink> = MockLink::new();
    Ok(link)
}

/// Checks one service: the request message it must produce, the scripted response, and the call.
macro_rules! exchange {
    (
        $h:expr,
        $request:ident { $($field:ident : $value:expr),* $(,)? },
        $response:ident { $($rfield:ident : $rvalue:expr),* $(,)? },
        |$rti:ident| $call:expr
    ) => {
        $h.exchange(
            Call::$request(proto::$request { $($field: $value),* }),
            Reply::$response(proto::$response { $($rfield: $rvalue),* }),
            |$rti| $call,
        )
    };
}

#[test]
fn ambassador_is_send_sync_clone_and_the_traits_are_object_safe() {
    assert_send_sync::<RtiAmbassador>();
    assert_send_sync::<WeakRtiAmbassador>();
    assert_clone::<RtiAmbassador>();
    assert_send_sync::<Arc<dyn RtiLink>>();
    assert_send_sync::<Box<dyn LinkFactory>>();
    let _: Option<Box<dyn FederateAmbassador>> = None;
}

#[test]
fn services_require_a_connection() {
    let (rti, link) = unconnected();
    let errors = [
        rti.create_federation_execution("Lunch", &t_fom_module(1)).unwrap_err(),
        rti.join_federation_execution("Chef", "Lunch").unwrap_err(),
        rti.resign_federation_execution(ResignAction::NoAction).unwrap_err(),
        rti.get_object_class_handle("HLAobjectRoot").unwrap_err(),
        rti.query_logical_time().unwrap_err(),
        rti.time_kind().unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.kind, ExceptionKind::NotConnected);
    }
    assert!(link.requests().is_empty());
    assert!(!rti.is_connected());
    assert_eq!(rti.callback_model(), None);
    rti.disconnect().unwrap();
    assert_eq!(rti.hla_version(), "IEEE 1516-2025");
    assert_eq!(rti.hla_version(), HLA_VERSION);
}

/// 1.6 with 4.5.5 (l above e and i) and 4.11.5 (l above g): without a connection a FOM module or MIM file
/// that cannot be read does not matter, Not Connected comes first and nothing is read or sent. Connected,
/// the ambassador refuses the same file before sending anything.
#[test]
fn not_connected_outranks_a_module_file_that_cannot_be_read() {
    let (rti, link) = unconnected();
    let unreadable = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/no-such-module.xml"));
    let modules = [unreadable.clone()];
    let readable = [t_fom_module(1)];
    let errors = [
        rti.create_federation_execution("Lunch", &unreadable).unwrap_err(),
        rti.create_federation_execution_with_modules("Lunch", &modules).unwrap_err(),
        rti.create_federation_execution_with_mim("Lunch", &readable, &unreadable).unwrap_err(),
        rti.join_federation_execution_with_modules("Chef", "Lunch", &modules).unwrap_err(),
        rti.join_federation_execution_with_name_and_modules("chef-1", "Chef", "Lunch", &modules).unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.kind, ExceptionKind::NotConnected, "{error}");
    }
    assert!(link.requests().is_empty());

    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    let errors = [
        (rti.create_federation_execution_with_modules("Lunch", &modules), ExceptionKind::CouldNotOpenFOM),
        (
            rti.create_federation_execution_with_mim("Lunch", &readable, &unreadable),
            ExceptionKind::CouldNotOpenMIM,
        ),
    ];
    for (outcome, kind) in errors {
        assert_eq!(outcome.unwrap_err().kind, kind);
    }
    let error = rti.join_federation_execution_with_modules("Chef", "Lunch", &modules).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM);

    // Neither the FOM module nor the MIM can be read: 4.5.5 ranks the MIM (i) above the FOM module (e).
    let mim = FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/no-such-mim.xml"));
    let errors = [
        rti.create_federation_execution_with_mim("Lunch", &modules, &mim).unwrap_err(),
        rti.create_federation_execution_with_mim_and_time("Lunch", &modules, &mim, "HLAfloat64Time")
            .unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.kind, ExceptionKind::CouldNotOpenMIM, "{error}");
        assert!(error.message.contains("no-such-mim.xml"), "{error}");
    }
    assert_eq!(link.requests().iter().map(request_name).collect::<Vec<_>>(), ["ConnectRequest"]);
}

#[test]
fn connect_twice_is_already_connected() {
    let h = Harness::connected();
    let error = h.rti.connect(NullFederateAmbassador, CallbackModel::Immediate).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::AlreadyConnected);
    let error = h.rti.clone().connect_with_credentials(
        NullFederateAmbassador,
        CallbackModel::Evoked,
        &Credentials::no_credentials(),
    );
    assert_eq!(error.unwrap_err().kind, ExceptionKind::AlreadyConnected);
    assert_eq!(h.link.requests().len(), 1);
    assert!(h.rti.is_connected());
    assert_eq!(h.rti.callback_model(), Some(CallbackModel::Evoked));
}

#[test]
fn connect_reports_rti_exceptions_and_stays_not_connected() {
    let cases = [
        ("Unauthorized", ExceptionKind::Unauthorized),
        ("InvalidCredentials", ExceptionKind::InvalidCredentials),
    ];
    for (name, kind) in cases {
        let (rti, link) = unconnected();
        link.push_exception(name, "denied");
        let credentials = Credentials::plain_text_password("wrong");
        let error = rti
            .connect_with_credentials(NullFederateAmbassador, CallbackModel::Immediate, &credentials)
            .unwrap_err();
        assert_eq!(error.kind, kind);
        assert_eq!(error.message, "denied");
        assert!(link.is_closed());
        assert!(!rti.is_connected());
        assert_eq!(rti.get_federate_handle("chef").unwrap_err().kind, ExceptionKind::NotConnected);
    }
}

#[test]
fn connect_fails_with_connection_failed_when_the_rti_cannot_be_reached() {
    // No connector for the address.
    let rti = RtiAmbassador::with_connectors(Connectors::new());
    let configuration = RtiConfiguration::new().with_rti_address("nowhere://rti");
    let error = rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    assert_eq!(error.unwrap_err().kind, ExceptionKind::ConnectionFailed);

    // The connector cannot open a link.
    let rti = RtiAmbassador::with_connector(|_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
        Err(LinkError::Unreachable("connection refused".to_owned()))
    });
    let error = rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::ConnectionFailed);
    assert!(error.message.contains("connection refused"), "{error}");

    // The link breaks during the Connect exchange.
    let (rti, link) = unconnected();
    link.push_failure(LinkError::Lost("reset by peer".to_owned()));
    let error = rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::ConnectionFailed);
    assert!(link.is_closed());
    assert!(!rti.is_connected());

    // The RTI answers Connect with something else.
    let (rti, link) = unconnected();
    link.push_reply(Reply::DisconnectResponse(proto::DisconnectResponse {}));
    let error = rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    assert!(link.is_closed());

    // A link given with `with_link` serves one connection.
    let h = Harness::connected();
    h.rti.disconnect().unwrap();
    let error = h.rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::ConnectionFailed);
}

/// 4.2.5 c for each alternative of Connect: no link to the RTI can be opened, or the link breaks during the
/// Connect exchange. The ambassador stays not connected and the same alternative succeeds once the RTI
/// answers.
#[test]
fn every_alternative_of_connect_fails_with_connection_failed() {
    let configuration = RtiConfiguration::new().with_rti_address("mock://rti");
    let credentials = Credentials::plain_text_password("secret");
    let connect = |rti: &RtiAmbassador, request: &str| match request {
        "ConnectRequest" => rti.connect(NullFederateAmbassador, CallbackModel::Evoked),
        "ConnectWithCredentialsRequest" => {
            rti.connect_with_credentials(NullFederateAmbassador, CallbackModel::Evoked, &credentials)
        }
        "ConnectWithConfigurationRequest" => {
            rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration)
        }
        "ConnectWithConfigurationAndCredentialsRequest" => rti.connect_with_configuration_and_credentials(
            NullFederateAmbassador,
            CallbackModel::Immediate,
            &configuration,
            &credentials,
        ),
        other => panic!("not an alternative of Connect: {other}"),
    };
    for request in [
        "ConnectRequest",
        "ConnectWithCredentialsRequest",
        "ConnectWithConfigurationRequest",
        "ConnectWithConfigurationAndCredentialsRequest",
    ] {
        // Nothing answers at the address.
        let rti =
            RtiAmbassador::with_connector(|_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
                Err(LinkError::Unreachable("connection refused".to_owned()))
            });
        let error = connect(&rti, request).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{request}: {error}");
        assert!(error.message.contains("connection refused"), "{request}: {error}");
        assert!(!rti.is_connected(), "{request}");
        assert_eq!(rti.callback_model(), None, "{request}");

        // The link breaks while the request of this alternative is on its way.
        let (rti, link) = unconnected();
        link.push_failure(LinkError::Lost("reset by peer".to_owned()));
        let error = connect(&rti, request).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{request}: {error}");
        assert!(error.message.contains("reset by peer"), "{request}: {error}");
        let sent: Vec<&str> = link.requests().iter().map(request_name).collect();
        assert_eq!(sent, [request]);
        assert!(link.is_closed(), "{request}");
        assert!(!rti.is_connected(), "{request}");
        assert_eq!(rti.get_federate_handle("chef").unwrap_err().kind, ExceptionKind::NotConnected);

        // The same alternative connects when the RTI answers.
        let (rti, link) = unconnected();
        connect(&rti, request).unwrap_or_else(|error| panic!("{request}: {error}"));
        assert!(rti.is_connected(), "{request}");
        assert_eq!(link.requests().iter().map(request_name).collect::<Vec<_>>(), [request]);
        rti.disconnect().unwrap();
    }
}

#[test]
fn callback_model_values_outside_the_standard_are_unsupported() {
    assert_eq!(CallbackModel::try_from(0).unwrap(), CallbackModel::Evoked);
    assert_eq!(CallbackModel::try_from(1).unwrap(), CallbackModel::Immediate);
    assert_eq!(CallbackModel::try_from(2).unwrap_err().kind, ExceptionKind::UnsupportedCallbackModel);
    assert_eq!(CallbackModel::ALL, [CallbackModel::Evoked, CallbackModel::Immediate]);
}

/// Checks the conversions of one enumeration against the protobuf numbers, written independently of
/// the code under test, and the exception that refuses any other number.
fn check_numbers<E>(expected: &[(E, i32)], all: &[E], to_i32: fn(E) -> i32, invalid: ExceptionKind)
where
    E: Copy + PartialEq + std::fmt::Debug + TryFrom<i32, Error = RtiError>,
{
    assert_eq!(all, expected.iter().map(|(value, _)| *value).collect::<Vec<_>>());
    for (position, (value, number)) in expected.iter().enumerate() {
        assert_eq!(to_i32(*value), *number, "{value:?}");
        assert_eq!(*number, position as i32, "{value:?}: the number is the position in ALL");
        assert_eq!(E::try_from(*number), Ok(*value));
    }
    let name = std::any::type_name::<E>().rsplit("::").next().unwrap();
    for number in [-1, expected.len() as i32, i32::MAX, i32::MIN] {
        let error = E::try_from(number).unwrap_err();
        assert_eq!(error.kind, invalid, "{name} {number}");
        assert_eq!(error.message, format!("no value of {name} has the number {number}"));
    }
}

#[test]
fn every_enumeration_converts_to_and_from_its_protocol_number() {
    use ExceptionKind::{
        CouldNotDecode, InvalidOrderType, InvalidResignAction, InvalidServiceGroup, UnsupportedCallbackModel,
    };
    use proto::{
        AdditionalSettingsResultCode as PA, CallbackModel as PC, OrderType as PO, ResignAction as PR,
        RestoreFailureReason as PRF, RestoreStatus as PRS, SaveFailureReason as PSF, SaveStatus as PSS,
        ServiceGroup as PG, SynchronizationPointFailureReason as PY,
    };
    // The number usable in a constant expression, as a binding to another language may need.
    const IMMEDIATE: i32 = CallbackModel::Immediate.to_i32();
    assert_eq!(IMMEDIATE, 1);

    use CallbackModel as C;
    let expected = [(C::Evoked, PC::Evoked as i32), (C::Immediate, PC::Immediate as i32)];
    check_numbers(&expected, C::ALL, C::to_i32, UnsupportedCallbackModel);

    use AdditionalSettingsResultCode as A;
    let expected = [
        (A::SettingsIgnored, PA::SettingsIgnored as i32),
        (A::SettingsFailedToParse, PA::SettingsFailedToParse as i32),
        (A::SettingsApplied, PA::SettingsApplied as i32),
    ];
    check_numbers(&expected, A::ALL, A::to_i32, CouldNotDecode);

    use ResignAction as R;
    let expected = [
        (R::UnconditionallyDivestAttributes, PR::UnconditionallyDivestAttributes as i32),
        (R::DeleteObjects, PR::DeleteObjects as i32),
        (R::CancelPendingOwnershipAcquisitions, PR::CancelPendingOwnershipAcquisitions as i32),
        (R::DeleteObjectsThenDivest, PR::DeleteObjectsThenDivest as i32),
        (R::CancelThenDeleteThenDivest, PR::CancelThenDeleteThenDivest as i32),
        (R::NoAction, PR::NoAction as i32),
    ];
    check_numbers(&expected, R::ALL, R::to_i32, InvalidResignAction);

    use SynchronizationPointFailureReason as Y;
    let expected = [
        (Y::SynchronizationPointLabelNotUnique, PY::SynchronizationPointLabelNotUnique as i32),
        (Y::SynchronizationSetMemberNotJoined, PY::SynchronizationSetMemberNotJoined as i32),
    ];
    check_numbers(&expected, Y::ALL, Y::to_i32, CouldNotDecode);

    use SaveFailureReason as SF;
    let expected = [
        (SF::RtiUnableToSave, PSF::RtiUnableToSave as i32),
        (SF::FederateReportedFailureDuringSave, PSF::FederateReportedFailureDuringSave as i32),
        (SF::FederateResignedDuringSave, PSF::FederateResignedDuringSave as i32),
        (SF::RtiDetectedFailureDuringSave, PSF::RtiDetectedFailureDuringSave as i32),
        (SF::SaveTimeCannotBeHonored, PSF::SaveTimeCannotBeHonored as i32),
        (SF::SaveAborted, PSF::SaveAborted as i32),
    ];
    check_numbers(&expected, SF::ALL, SF::to_i32, CouldNotDecode);

    use RestoreFailureReason as RF;
    let expected = [
        (RF::RtiUnableToRestore, PRF::RtiUnableToRestore as i32),
        (RF::FederateReportedFailureDuringRestore, PRF::FederateReportedFailureDuringRestore as i32),
        (RF::FederateResignedDuringRestore, PRF::FederateResignedDuringRestore as i32),
        (RF::RtiDetectedFailureDuringRestore, PRF::RtiDetectedFailureDuringRestore as i32),
        (RF::RestoreAborted, PRF::RestoreAborted as i32),
    ];
    check_numbers(&expected, RF::ALL, RF::to_i32, CouldNotDecode);

    use SaveStatus as SS;
    let expected = [
        (SS::NoSaveInProgress, PSS::NoSaveInProgress as i32),
        (SS::FederateInstructedToSave, PSS::FederateInstructedToSave as i32),
        (SS::FederateSaving, PSS::FederateSaving as i32),
        (SS::FederateWaitingForFederationToSave, PSS::FederateWaitingForFederationToSave as i32),
    ];
    check_numbers(&expected, SS::ALL, SS::to_i32, CouldNotDecode);

    use RestoreStatus as RS;
    let expected = [
        (RS::NoRestoreInProgress, PRS::NoRestoreInProgress as i32),
        (RS::FederateRestoreRequestPending, PRS::FederateRestoreRequestPending as i32),
        (RS::FederateWaitingForRestoreToBegin, PRS::FederateWaitingForRestoreToBegin as i32),
        (RS::FederatePreparedToRestore, PRS::FederatePreparedToRestore as i32),
        (RS::FederateRestoring, PRS::FederateRestoring as i32),
        (RS::FederateWaitingForFederationToRestore, PRS::FederateWaitingForFederationToRestore as i32),
    ];
    check_numbers(&expected, RS::ALL, RS::to_i32, CouldNotDecode);

    use OrderType as O;
    let expected = [(O::Receive, PO::Receive as i32), (O::Timestamp, PO::Timestamp as i32)];
    check_numbers(&expected, O::ALL, O::to_i32, InvalidOrderType);

    use ServiceGroup as G;
    let expected = [
        (G::FederationManagement, PG::FederationManagement as i32),
        (G::DeclarationManagement, PG::DeclarationManagement as i32),
        (G::ObjectManagement, PG::ObjectManagement as i32),
        (G::OwnershipManagement, PG::OwnershipManagement as i32),
        (G::TimeManagement, PG::TimeManagement as i32),
        (G::DataDistributionManagement, PG::DataDistributionManagement as i32),
        (G::SupportServices, PG::SupportServices as i32),
    ];
    check_numbers(&expected, G::ALL, G::to_i32, InvalidServiceGroup);
}

#[test]
fn an_unknown_enumeration_number_from_the_rti_is_a_malformed_message() {
    // A number the RTI sends is not an argument of the federate: the fault is the RTI's, whatever the
    // exception `try_from` raises for the same number taken from elsewhere.
    let h = Harness::joined();
    h.link.push_reply(Reply::GetAutomaticResignDirectiveResponse(
        proto::GetAutomaticResignDirectiveResponse { result: 6 },
    ));
    let error = h.rti.get_automatic_resign_directive().unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    assert_eq!(error.message, "malformed message from the RTI: no value of ResignAction has the number 6");
    h.link.push_reply(Reply::GetOrderTypeResponse(proto::GetOrderTypeResponse { result: -1 }));
    let error = h.rti.get_order_type("HLAreliable").unwrap_err();
    assert_eq!(
        (error.kind, error.message.as_str()),
        (
            ExceptionKind::RTIinternalError,
            "malformed message from the RTI: no value of OrderType has the number -1"
        )
    );
    h.link.push_reply(Reply::GetOrderTypeResponse(proto::GetOrderTypeResponse { result: 1 }));
    assert_eq!(h.rti.get_order_type("HLAtimestamp"), Ok(OrderType::Timestamp));
}

#[test]
fn connectors_select_the_link_factory_by_address_scheme() {
    let opened: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let factory = |tag: &'static str| {
        let opened = opened.clone();
        move |configuration: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
            opened.lock().unwrap().push((tag.to_owned(), configuration.rti_address().to_owned()));
            mock_factory(configuration)
        }
    };
    let mut connectors = Connectors::new();
    connectors
        .register("mock", factory("mock"))
        .register("TLS", factory("tls"))
        .register_default(factory("default"));
    assert_eq!(connectors.schemes(), ["mock", "tls"]);

    let cases = [
        ("mock://a", "mock"),
        ("MOCK:b", "mock"),
        ("tls://host:15165", "tls"),
        ("host:15164", "default"),
        ("192.168.1.1:15164", "default"),
        ("", "default"),
    ];
    for (address, expected) in cases {
        let rti = RtiAmbassador::with_connectors(connectors.clone());
        let configuration = RtiConfiguration::new().with_rti_address(address);
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration)
            .unwrap();
        assert_eq!(opened.lock().unwrap().last(), Some(&(expected.to_owned(), address.to_owned())));
        rti.disconnect().unwrap();
        // Connectors make new links, so the same ambassador can connect again.
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration)
            .unwrap();
        assert!(rti.is_connected());
    }
    assert_eq!(opened.lock().unwrap().len(), 2 * cases.len());

    assert!(connectors.resolve("unknown://x").is_none(), "an explicit unknown scheme has no connector");
    assert!(connectors.resolve("unknown:x").is_some(), "host:port style addresses use the default");
    let mut without_default = Connectors::new();
    without_default.register("mock", mock_factory);
    assert!(without_default.resolve("host:15164").is_none());
    let error = without_default.open(&RtiConfiguration::new()).err().unwrap();
    assert!(matches!(error, LinkError::Unreachable(_)));
}

#[test]
fn process_wide_connectors_serve_new_ambassadors() {
    register_connector("microrti-client-test", mock_factory);
    assert!(global_connectors().schemes().contains(&"microrti-client-test".to_owned()));
    let configuration = RtiConfiguration::new().with_rti_address("microrti-client-test://local");
    let rti = RtiAmbassador::new();
    rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration).unwrap();
    assert!(rti.is_connected());
    rti.disconnect().unwrap();

    let unknown = RtiConfiguration::new().with_rti_address("microrti-client-no-such-scheme://local");
    let error = RtiAmbassador::default().connect_with_configuration(
        NullFederateAmbassador,
        CallbackModel::Evoked,
        &unknown,
    );
    assert_eq!(error.unwrap_err().kind, ExceptionKind::ConnectionFailed);

    register_default_connector(mock_factory);
    let rti = RtiAmbassador::new();
    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    assert!(rti.is_connected());
}

#[test]
fn predefined_credentials() {
    let none = Credentials::no_credentials();
    assert_eq!(none.credentials_type(), "HLAnoCredentials");
    assert!(none.data().is_empty());

    let password = Credentials::plain_text_password("pa$s");
    assert_eq!(password.credentials_type(), "HLAplainTextPassword");
    let encoded = [0, 0, 0, 4, 0, b'p', 0, b'a', 0, b'$', 0, b's'];
    assert_eq!(password.data(), encoded);
    assert!(!format!("{password:?}").contains("112"), "Debug must not print the data");

    // HLAunicodeString: element count, then UTF-16 big endian; a surrogate pair is two elements.
    let text = "\u{e9}\u{1f600}";
    let encoded_text = encode_hla_unicode_string(text);
    assert_eq!(&encoded_text[..], [0, 0, 0, 3, 0x00, 0xe9, 0xd8, 0x3d, 0xde, 0x00]);
    assert_eq!(decode_hla_unicode_string(&encoded_text).unwrap(), text);
    assert_eq!(decode_hla_unicode_string(&[0, 0, 0, 0]).unwrap(), "");
    let malformed: [&[u8]; 4] =
        [&[0, 0], &[0, 0, 0, 2, 0, 65], &[0, 0, 0, 1, 0xd8, 0x00], &[0, 0, 0, 0, 0, 65]];
    for bytes in malformed {
        assert_eq!(decode_hla_unicode_string(bytes).unwrap_err().kind, ExceptionKind::CouldNotDecode);
    }

    let (rti, link) = unconnected();
    rti.connect_with_credentials(NullFederateAmbassador, CallbackModel::Evoked, &password).unwrap();
    let request = proto::ConnectWithCredentialsRequest {
        credentials: Some(proto::Credentials {
            r#type: "HLAplainTextPassword".to_owned(),
            data: Bytes::copy_from_slice(&encoded),
        }),
    };
    assert_eq!(link.last_request(), Some(Call::ConnectWithCredentialsRequest(request)));
}

#[test]
fn fom_module_designators() {
    let directory = std::env::temp_dir().join(format!("microrti-client-fom-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("Restaurant.xml");
    std::fs::write(&path, b"<objectModel/>").unwrap();

    let file = |name: &str, content: &'static [u8]| proto::FomModule {
        fom_module: Some(proto::fom_module::FomModule::File(proto::FileFomModule {
            name: name.to_owned(),
            content: Bytes::from_static(content),
        })),
    };
    let h = Harness::connected();
    let modules = [
        FomModule::file(&path),
        FomModule::url("https://example.org/Soup.xml"),
        FomModule::compressed(vec![0x50, 0x4b]),
    ];
    exchange!(
        h,
        CreateFederationExecutionWithMimRequest {
            federation_name: "Lunch".to_owned(),
            fom_modules: Some(proto::FomModuleSet {
                fom_module: vec![
                    file("Restaurant.xml", b"<objectModel/>"),
                    proto::FomModule {
                        fom_module: Some(proto::fom_module::FomModule::Url(
                            "https://example.org/Soup.xml".to_owned()
                        )),
                    },
                    proto::FomModule {
                        fom_module: Some(proto::fom_module::FomModule::CompressedModule(Bytes::from_static(
                            &[0x50, 0x4b]
                        ))),
                    },
                ],
            }),
            mim_module: Some(file("MIM.xml", b"<mim/>")),
        },
        CreateFederationExecutionWithMimResponse {},
        |rti| rti.create_federation_execution_with_mim(
            "Lunch",
            &modules,
            &FomModule::content("MIM.xml", "<mim/>")
        )
    );

    // A file that cannot be read never reaches the RTI.
    let missing = FomModule::file(directory.join("missing.xml"));
    let only_missing = std::slice::from_ref(&missing);
    let sent = h.link.requests().len();
    let errors = [
        (h.rti.create_federation_execution("Lunch", &missing), ExceptionKind::CouldNotOpenFOM),
        (
            h.rti.create_federation_execution_with_modules("Lunch", only_missing),
            ExceptionKind::CouldNotOpenFOM,
        ),
        (h.rti.create_federation_execution_with_mim("Lunch", &[], &missing), ExceptionKind::CouldNotOpenMIM),
        (
            h.rti.create_federation_execution_with_mim_and_time("Lunch", &[], &missing, "HLAfloat64Time"),
            ExceptionKind::CouldNotOpenMIM,
        ),
    ];
    for (result, kind) in errors {
        let error = result.unwrap_err();
        assert_eq!(error.kind, kind);
        assert!(error.message.contains("missing.xml"), "{error}");
    }
    let error = h.rti.join_federation_execution_with_modules("Chef", "Lunch", only_missing).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM);
    assert_eq!(h.link.requests().len(), sent);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn join_fixes_the_time_representation() {
    let h = Harness::connected();
    assert_eq!(h.rti.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
    h.link.push_reply(join_reply("HLAinteger64Time"));
    let joined = h.rti.join_federation_execution("Chef", "Lunch").unwrap();
    let expected = JoinResult {
        federate_handle: t_federate_handle(1),
        logical_time_implementation_name: "HLAinteger64Time".to_owned(),
        time_kind: TimeKind::Integer64,
    };
    assert_eq!(joined, expected);
    assert_eq!(h.rti.time_kind().unwrap(), TimeKind::Integer64);

    // Times travel as 64-bit big-endian integers in this federation execution.
    exchange!(
        h,
        TimeAdvanceRequestRequest {
            time: Some(proto::LogicalTime { data: Bytes::from_static(&[0, 0, 0, 0, 0, 0, 0, 42]) }),
        },
        TimeAdvanceRequestResponse {},
        |rti| rti.time_advance_request(LogicalTime::Integer64(42))
    );
    let now = exchange!(
        h,
        QueryLogicalTimeRequest {},
        QueryLogicalTimeResponse {
            result: Some(proto::LogicalTime { data: Bytes::copy_from_slice(&(-7i64).to_be_bytes()) }),
        },
        |rti| rti.query_logical_time()
    );
    assert_eq!(now, LogicalTime::Integer64(-7));
    let lookahead = exchange!(
        h,
        QueryLookaheadRequest {},
        QueryLookaheadResponse {
            result: Some(proto::LogicalTimeInterval { data: Bytes::copy_from_slice(&5i64.to_be_bytes()) }),
        },
        |rti| rti.query_lookahead()
    );
    assert_eq!(lookahead, LogicalTimeInterval::Integer64(5));

    // A value of the other representation is sent without bytes, which no time representation reads as a
    // time: the RTI raises Invalid Logical Time or Invalid Lookahead, or an exception that has precedence
    // over them (1.6), such as Save In Progress during a save (8.8.5).
    let float_time = LogicalTime::Float64(1.0);
    let float_interval = LogicalTimeInterval::Float64(1.0);
    let object = t_object_instance_handle(1);
    let no_time = || Some(proto::LogicalTime { data: Bytes::new() });
    let no_interval = || Some(proto::LogicalTimeInterval { data: Bytes::new() });
    type Service<'a> = Box<dyn Fn(&RtiAmbassador) -> RtiResult<()> + 'a>;
    let cases: Vec<(&str, Service, Call)> = vec![
        (
            "InvalidLogicalTime",
            Box::new(|rti| rti.time_advance_request(float_time)),
            Call::TimeAdvanceRequestRequest(proto::TimeAdvanceRequestRequest { time: no_time() }),
        ),
        (
            "SaveInProgress",
            Box::new(|rti| rti.request_federation_save_with_time("save", float_time)),
            Call::RequestFederationSaveWithTimeRequest(proto::RequestFederationSaveWithTimeRequest {
                label: "save".to_owned(),
                time: no_time(),
            }),
        ),
        (
            "InvalidLogicalTime",
            Box::new(|rti| rti.delete_object_instance_with_time(&object, b"", float_time).map(|_| ())),
            Call::DeleteObjectInstanceWithTimeRequest(proto::DeleteObjectInstanceWithTimeRequest {
                object_instance: p_object_instance_handle(1),
                user_supplied_tag: Bytes::new(),
                time: no_time(),
            }),
        ),
        (
            "InvalidLookahead",
            Box::new(|rti| rti.enable_time_regulation(float_interval)),
            Call::EnableTimeRegulationRequest(proto::EnableTimeRegulationRequest {
                lookahead: no_interval(),
            }),
        ),
        (
            "InvalidLookahead",
            Box::new(|rti| rti.modify_lookahead(float_interval)),
            Call::ModifyLookaheadRequest(proto::ModifyLookaheadRequest { lookahead: no_interval() }),
        ),
    ];
    for (raised, invoke, request) in cases {
        let name = request_name(&request);
        h.link.push_exception(raised, "the RTI cannot read that time");
        let error = invoke(&h.rti).unwrap_err();
        assert_eq!(error.kind.name(), raised, "{name}");
        assert_eq!(h.link.last_request(), Some(request), "{name}");
    }

    // Resigning forgets the representation.
    h.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    assert_eq!(h.rti.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
}

#[test]
fn join_with_an_unknown_time_implementation_is_undone() {
    let h = Harness::connected();
    h.link.push_reply(join_reply("AcmeCalendarTime"));
    let error = h.rti.join_federation_execution_with_name("chef-1", "Chef", "Lunch").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    assert!(error.message.contains("AcmeCalendarTime"), "{error}");
    let undo =
        proto::ResignFederationExecutionRequest { resign_action: proto::ResignAction::NoAction as i32 };
    assert_eq!(h.link.last_request(), Some(Call::ResignFederationExecutionRequest(undo)));
    assert_eq!(h.rti.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
    assert!(h.rti.is_connected());
}

/// 4.11.5 a (12.11.5.3, 12.12.5.3) for each alternative of Join Federation Execution: the RTI names a
/// logical time implementation that this API cannot create. The federate is resigned at once and stays
/// connected and not joined; the same alternative joins a federation execution that uses a standard
/// implementation.
#[test]
fn every_alternative_of_join_refuses_a_time_implementation_it_cannot_create() {
    let modules = [t_fom_module(1)];
    let join = |rti: &RtiAmbassador, request: &str| match request {
        "JoinFederationExecutionRequest" => rti.join_federation_execution("Chef", "Lunch"),
        "JoinFederationExecutionWithModulesRequest" => {
            rti.join_federation_execution_with_modules("Chef", "Lunch", &modules)
        }
        "JoinFederationExecutionWithNameRequest" => {
            rti.join_federation_execution_with_name("chef-1", "Chef", "Lunch")
        }
        "JoinFederationExecutionWithNameAndModulesRequest" => {
            rti.join_federation_execution_with_name_and_modules("chef-1", "Chef", "Lunch", &modules)
        }
        other => panic!("not an alternative of Join Federation Execution: {other}"),
    };
    let reply = |request: &str, time: &str| {
        let result = Some(proto::JoinResult {
            federate_handle: p_federate_handle(1),
            logical_time_implementation_name: time.to_owned(),
        });
        match request {
            "JoinFederationExecutionRequest" => {
                Reply::JoinFederationExecutionResponse(proto::JoinFederationExecutionResponse { result })
            }
            "JoinFederationExecutionWithModulesRequest" => Reply::JoinFederationExecutionWithModulesResponse(
                proto::JoinFederationExecutionWithModulesResponse { result },
            ),
            "JoinFederationExecutionWithNameRequest" => Reply::JoinFederationExecutionWithNameResponse(
                proto::JoinFederationExecutionWithNameResponse { result },
            ),
            "JoinFederationExecutionWithNameAndModulesRequest" => {
                Reply::JoinFederationExecutionWithNameAndModulesResponse(
                    proto::JoinFederationExecutionWithNameAndModulesResponse { result },
                )
            }
            other => panic!("not an alternative of Join Federation Execution: {other}"),
        }
    };
    let undo = Call::ResignFederationExecutionRequest(proto::ResignFederationExecutionRequest {
        resign_action: proto::ResignAction::NoAction as i32,
    });
    for request in [
        "JoinFederationExecutionRequest",
        "JoinFederationExecutionWithModulesRequest",
        "JoinFederationExecutionWithNameRequest",
        "JoinFederationExecutionWithNameAndModulesRequest",
    ] {
        let h = Harness::connected();
        h.link.push_reply(reply(request, "AcmeCalendarTime"));
        let error = join(&h.rti, request).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::CouldNotCreateLogicalTimeFactory, "{request}: {error}");
        assert!(error.message.contains("AcmeCalendarTime"), "{request}: {error}");
        let sent: Vec<&str> = h.link.requests().iter().map(request_name).collect();
        assert_eq!(sent, ["ConnectRequest", request, "ResignFederationExecutionRequest"]);
        assert_eq!(h.link.last_request().as_ref(), Some(&undo), "{request}");
        assert_eq!(h.rti.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
        assert!(h.rti.is_connected(), "{request}");

        h.link.push_reply(reply(request, "HLAinteger64Time"));
        let joined = join(&h.rti, request).unwrap_or_else(|error| panic!("{request}: {error}"));
        assert_eq!(joined.time_kind, TimeKind::Integer64, "{request}");
        assert_eq!(h.rti.time_kind().unwrap(), TimeKind::Integer64, "{request}");
    }
}

#[test]
fn optional_results_and_absent_collections() {
    let h = Harness::joined();
    let galt = exchange!(
        h,
        QueryGaltRequest {},
        QueryGaltResponse {
            result: Some(proto::TimeQueryReturn { logical_time_is_valid: false, logical_time: None }),
        },
        |rti| rti.query_galt()
    );
    assert_eq!(galt.time, None);
    assert!(!galt.time_is_valid());

    let lits = exchange!(
        h,
        QueryLitsRequest {},
        QueryLitsResponse {
            result: Some(proto::TimeQueryReturn {
                logical_time_is_valid: true,
                logical_time: Some(proto::LogicalTime {
                    data: Bytes::copy_from_slice(&3.5f64.to_be_bytes())
                }),
            }),
        },
        |rti| rti.query_lits()
    );
    assert_eq!(lits, TimeQueryReturn { time: Some(LogicalTime::Float64(3.5)) });
    assert!(lits.time_is_valid());

    let sent = exchange!(
        h,
        SendInteractionWithTimeRequest {
            interaction_class: p_interaction_class_handle(1),
            parameter_values: p_parameter_handle_value_map(2),
            user_supplied_tag: Bytes::from_static(b"tag"),
            time: Some(proto::LogicalTime { data: Bytes::copy_from_slice(&2.0f64.to_be_bytes()) }),
        },
        SendInteractionWithTimeResponse {
            result: Some(proto::MessageRetractionReturn {
                retraction_handle_is_valid: false,
                message_retraction_handle: None,
            }),
        },
        |rti| rti.send_interaction_with_time(
            &t_interaction_class_handle(1),
            &t_parameter_handle_value_map(2),
            b"tag",
            LogicalTime::Float64(2.0)
        )
    );
    assert_eq!(sent.handle, None);
    assert!(!sent.retraction_handle_is_valid());

    let dimensions = exchange!(
        h,
        GetDimensionHandleSetRequest { region: p_region_handle(1) },
        GetDimensionHandleSetResponse { result: None },
        |rti| rti.get_dimension_handle_set(&t_region_handle(1))
    );
    assert!(dimensions.is_empty());
}

#[test]
fn malformed_responses_are_rti_internal_errors() {
    let h = Harness::joined();
    let internal = |result: RtiError| assert_eq!(result.kind, ExceptionKind::RTIinternalError, "{result}");

    let truncated = proto::LogicalTime { data: Bytes::from_static(&[1, 2, 3]) };
    h.link.push_reply(Reply::QueryLogicalTimeResponse(proto::QueryLogicalTimeResponse {
        result: Some(truncated),
    }));
    internal(h.rti.query_logical_time().unwrap_err());
    h.link.push_reply(Reply::QueryLogicalTimeResponse(proto::QueryLogicalTimeResponse { result: None }));
    internal(h.rti.query_logical_time().unwrap_err());
    h.link.push_reply(Reply::RegisterObjectInstanceResponse(proto::RegisterObjectInstanceResponse {
        result: None,
    }));
    internal(h.rti.register_object_instance(&t_object_class_handle(1)).unwrap_err());
    h.link.push_reply(Reply::GetOrderTypeResponse(proto::GetOrderTypeResponse { result: 17 }));
    internal(h.rti.get_order_type("HLAtimestamp").unwrap_err());
    h.link.push_reply(Reply::DeleteObjectInstanceWithTimeResponse(
        proto::DeleteObjectInstanceWithTimeResponse {
            result: Some(proto::MessageRetractionReturn {
                retraction_handle_is_valid: true,
                message_retraction_handle: None,
            }),
        },
    ));
    internal(
        h.rti
            .delete_object_instance_with_time(&t_object_instance_handle(1), b"", LogicalTime::Float64(1.0))
            .unwrap_err(),
    );

    // The response of another service.
    h.link.push_reply(Reply::GetFederateNameResponse(proto::GetFederateNameResponse {
        result: "chef".to_owned(),
    }));
    let error = h.rti.get_object_class_name(&t_object_class_handle(1)).unwrap_err();
    internal(error.clone());
    assert!(error.message.contains("GetObjectClassNameRequest"), "{error}");

    // A response without any alternative (for example one this version of the protocol does not know).
    h.link.push_raw_reply(proto::CallResponse { call_response: None });
    internal(h.rti.enable_asynchronous_delivery().unwrap_err());

    // A logical time while not joined cannot be interpreted.
    let h = Harness::connected();
    h.link.push_reply(Reply::QueryLogicalTimeResponse(proto::QueryLogicalTimeResponse {
        result: Some(proto::LogicalTime { data: Bytes::from_static(&[0; 8]) }),
    }));
    internal(h.rti.query_logical_time().unwrap_err());
}

#[test]
fn every_standard_exception_name_maps_to_its_kind() {
    let h = Harness::joined();
    assert_eq!(ExceptionKind::ALL.len(), 100);
    for kind in ExceptionKind::ALL {
        let error =
            h.exception(kind.name(), |rti| rti.publish_interaction_class(&t_interaction_class_handle(1)));
        assert_eq!(error.kind, *kind);
        assert_eq!(error.name(), kind.name());
        assert_eq!(error.message, "details from the RTI");
    }
    // Services with a result, and the services with client-side state, map exceptions the same way.
    let error =
        h.exception("ObjectClassNotPublished", |rti| rti.register_object_instance(&t_object_class_handle(1)));
    assert_eq!(error.kind, ExceptionKind::ObjectClassNotPublished);
    let error = h.exception("FederateIsExecutionMember", |rti| rti.disconnect());
    assert_eq!(error.kind, ExceptionKind::FederateIsExecutionMember);
    assert!(h.rti.is_connected());
    let error =
        h.exception("FederateOwnsAttributes", |rti| rti.resign_federation_execution(ResignAction::NoAction));
    assert_eq!(error.kind, ExceptionKind::FederateOwnsAttributes);
    assert_eq!(h.rti.time_kind().unwrap(), TimeKind::Float64, "a failed resign leaves the federate joined");
    let error =
        h.exception("FederateAlreadyExecutionMember", |rti| rti.join_federation_execution("Chef", "Lunch"));
    assert_eq!(error.kind, ExceptionKind::FederateAlreadyExecutionMember);
    assert_eq!(h.rti.time_kind().unwrap(), TimeKind::Float64);
}

#[test]
fn unknown_exception_names_become_rti_internal_error() {
    let h = Harness::connected();
    let error = h.exception("VendorSpecificProblem", |rti| rti.destroy_federation_execution("Lunch"));
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    assert!(error.message.contains("VendorSpecificProblem"), "{error}");
    assert!(error.message.contains("details from the RTI"), "{error}");
}

#[test]
fn link_failures_map_to_rti_internal_error_or_not_connected() {
    let h = Harness::connected();
    h.link.push_failure(LinkError::Failed("message too large".to_owned()));
    let error = h.rti.destroy_federation_execution("Lunch").unwrap_err();
    assert_eq!(error.kind, ExceptionKind::RTIinternalError);
    assert!(error.message.contains("message too large"), "{error}");
    assert!(h.rti.is_connected());

    h.link.push_failure(LinkError::Closed);
    assert_eq!(h.rti.destroy_federation_execution("Lunch").unwrap_err().kind, ExceptionKind::NotConnected);

    // Disconnect on a link that is gone already has nothing left to do.
    h.link.push_failure(LinkError::Lost("gone".to_owned()));
    h.rti.disconnect().unwrap();
    assert!(!h.rti.is_connected());
}

/// Everything a handle does, through the trait alone.
fn check_handle<H: Handle>(type_name: &str) -> H {
    assert_eq!(H::TYPE_NAME, type_name);
    let handle = H::from_encoded(vec![0x0a, 0xff]);
    assert_eq!(Handle::encode(&handle), Bytes::from_static(&[0x0a, 0xff]));
    assert_eq!(Handle::as_bytes(&handle), [0x0a, 0xff]);
    assert_eq!(handle.as_ref(), [0x0a, 0xff]);
    assert_eq!(Handle::encoded_length(&handle), 2);
    assert_eq!(handle.to_string(), "0aff");
    assert_eq!(format!("{handle:?}"), format!("{type_name}(0aff)"));
    assert_eq!(<H as Handle>::decode(&[0x0a, 0xff]), Ok(handle.clone()));
    let empty = <H as Handle>::decode(&[]).unwrap_err();
    assert_eq!(empty.kind, ExceptionKind::CouldNotDecode, "{type_name}");
    assert!(empty.message.contains(type_name), "{empty}");
    assert!(H::from_encoded(vec![0x0a]) < handle && handle < H::from_encoded(vec![0x0b]));
    handle
}

#[test]
fn the_ten_handle_types_share_the_handle_trait() {
    check_handle::<FederateHandle>("FederateHandle");
    check_handle::<ObjectClassHandle>("ObjectClassHandle");
    check_handle::<AttributeHandle>("AttributeHandle");
    check_handle::<InteractionClassHandle>("InteractionClassHandle");
    check_handle::<ParameterHandle>("ParameterHandle");
    check_handle::<ObjectInstanceHandle>("ObjectInstanceHandle");
    check_handle::<DimensionHandle>("DimensionHandle");
    check_handle::<RegionHandle>("RegionHandle");
    check_handle::<TransportationTypeHandle>("TransportationTypeHandle");
    let retraction = check_handle::<MessageRetractionHandle>("MessageRetractionHandle");
    // The trait and the methods of the type are the same operations.
    assert_eq!(retraction.encode(), Handle::encode(&retraction));
    fn thread_safe<H: Handle>(handle: H) -> H {
        std::thread::spawn(move || handle).join().unwrap()
    }
    assert_eq!(thread_safe(retraction.clone()), retraction);
}

#[test]
fn handles_are_opaque_bytes() {
    let handle = ObjectInstanceHandle::from_encoded(vec![0x00, 0x2a, 0xff]);
    assert_eq!(handle.to_string(), "002aff");
    assert_eq!(format!("{handle:?}"), "ObjectInstanceHandle(002aff)");
    assert_eq!(handle.encode(), Bytes::from_static(&[0x00, 0x2a, 0xff]));
    assert_eq!(handle.as_bytes(), [0x00, 0x2a, 0xff]);
    assert_eq!(handle.encoded_length(), 3);
    assert_eq!(ObjectInstanceHandle::decode(&handle.encode()).unwrap(), handle);
    assert_eq!(ObjectInstanceHandle::decode(&[]).unwrap_err().kind, ExceptionKind::CouldNotDecode);
    // Any width works: nothing assumes the handle encoding of a particular RTI.
    assert_eq!(FederateHandle::decode(&[7; 16]).unwrap().encoded_length(), 16);

    let ordered: Vec<AttributeHandle> =
        BTreeSet::from([t_attribute_handle(2), t_attribute_handle(1), t_attribute_handle(2)])
            .into_iter()
            .collect();
    assert_eq!(ordered, [t_attribute_handle(1), t_attribute_handle(2)]);
    let hashed =
        std::collections::HashSet::from([t_region_handle(1), t_region_handle(1), t_region_handle(3)]);
    assert_eq!(hashed.len(), 2);

    // A handle goes back to the RTI exactly as it came.
    let h = Harness::connected();
    let wide = proto::ObjectInstanceHandle { data: Bytes::from_static(&[9; 11]) };
    let received = exchange!(
        h,
        GetObjectInstanceHandleRequest { object_instance_name: "soup".to_owned() },
        GetObjectInstanceHandleResponse { result: Some(wide.clone()) },
        |rti| rti.get_object_instance_handle("soup")
    );
    let name = exchange!(
        h,
        GetObjectInstanceNameRequest { object_instance: Some(wide) },
        GetObjectInstanceNameResponse { result: "soup".to_owned() },
        |rti| rti.get_object_instance_name(&received)
    );
    assert_eq!(name, "soup");
}

#[test]
fn federation_management_services() {
    let h = Harness::joined();
    exchange!(
        h,
        CreateFederationExecutionWithModulesAndTimeRequest {
            federation_name: "Lunch".to_owned(),
            fom_modules: p_fom_module_set(1),
            logical_time_implementation_name: "HLAinteger64Time".to_owned(),
        },
        CreateFederationExecutionWithModulesAndTimeResponse {},
        |rti| rti.create_federation_execution_with_modules_and_time(
            "Lunch",
            &t_fom_module_set(1),
            TimeKind::Integer64.name()
        )
    );
    exchange!(h, ListFederationExecutionsRequest {}, ListFederationExecutionsResponse {}, |rti| rti
        .list_federation_executions());
    exchange!(
        h,
        ListFederationExecutionMembersRequest { federation_name: "Lunch".to_owned() },
        ListFederationExecutionMembersResponse {},
        |rti| rti.list_federation_execution_members("Lunch")
    );
    exchange!(
        h,
        RegisterFederationSynchronizationPointWithSetRequest {
            synchronization_point_label: "ReadyToRun".to_owned(),
            user_supplied_tag: Bytes::from_static(b"go"),
            synchronization_set: p_federate_handle_set(3),
        },
        RegisterFederationSynchronizationPointWithSetResponse {},
        |rti| rti.register_federation_synchronization_point_with_set(
            "ReadyToRun",
            b"go",
            &t_federate_handle_set(3)
        )
    );
    exchange!(
        h,
        SynchronizationPointAchievedRequest {
            synchronization_point_label: "ReadyToRun".to_owned(),
            successfully: true,
        },
        SynchronizationPointAchievedResponse {},
        |rti| rti.synchronization_point_achieved("ReadyToRun", true)
    );
    exchange!(
        h,
        RequestFederationSaveWithTimeRequest { label: "noon".to_owned(), time: p_logical_time(2) },
        RequestFederationSaveWithTimeResponse {},
        |rti| rti.request_federation_save_with_time("noon", t_logical_time(2))
    );
    exchange!(h, QueryFederationRestoreStatusRequest {}, QueryFederationRestoreStatusResponse {}, |rti| rti
        .query_federation_restore_status());
}

#[test]
fn declaration_management_services() {
    let h = Harness::joined();
    exchange!(
        h,
        PublishObjectClassAttributesRequest {
            object_class: p_object_class_handle(1),
            attributes: p_attribute_handle_set(2),
        },
        PublishObjectClassAttributesResponse {},
        |rti| rti.publish_object_class_attributes(&t_object_class_handle(1), &t_attribute_handle_set(2))
    );
    exchange!(
        h,
        SubscribeObjectClassAttributesPassivelyWithRateRequest {
            object_class: p_object_class_handle(1),
            attributes: p_attribute_handle_set(2),
            update_rate_designator: "Hi".to_owned(),
        },
        SubscribeObjectClassAttributesPassivelyWithRateResponse {},
        |rti| rti.subscribe_object_class_attributes_passively_with_rate(
            &t_object_class_handle(1),
            &t_attribute_handle_set(2),
            "Hi"
        )
    );
    exchange!(
        h,
        PublishObjectClassDirectedInteractionsRequest {
            object_class: p_object_class_handle(1),
            interaction_classes: p_interaction_class_handle_set(2),
        },
        PublishObjectClassDirectedInteractionsResponse {},
        |rti| rti.publish_object_class_directed_interactions(
            &t_object_class_handle(1),
            &t_interaction_class_handle_set(2)
        )
    );
    exchange!(
        h,
        UnsubscribeInteractionClassRequest { interaction_class: p_interaction_class_handle(4) },
        UnsubscribeInteractionClassResponse {},
        |rti| rti.unsubscribe_interaction_class(&t_interaction_class_handle(4))
    );
}

#[test]
fn object_management_services() {
    let h = Harness::joined();
    exchange!(
        h,
        ReserveMultipleObjectInstanceNamesRequest {
            object_instance_names: vec!["soup".to_owned(), "tea".to_owned()]
        },
        ReserveMultipleObjectInstanceNamesResponse {},
        |rti| rti
            .reserve_multiple_object_instance_names(&BTreeSet::from(["tea".to_owned(), "soup".to_owned()]))
    );
    let object = exchange!(
        h,
        RegisterObjectInstanceWithNameRequest {
            object_class: p_object_class_handle(1),
            object_instance_name: "soup".to_owned(),
        },
        RegisterObjectInstanceWithNameResponse { result: p_object_instance_handle(5) },
        |rti| rti.register_object_instance_with_name(&t_object_class_handle(1), "soup")
    );
    assert_eq!(object, t_object_instance_handle(5));
    exchange!(
        h,
        UpdateAttributeValuesRequest {
            object_instance: p_object_instance_handle(5),
            attribute_values: p_attribute_handle_value_map(1),
            user_supplied_tag: Bytes::from_static(b"hot"),
        },
        UpdateAttributeValuesResponse {},
        |rti| rti.update_attribute_values(&object, &t_attribute_handle_value_map(1), b"hot")
    );
    let retraction = exchange!(
        h,
        SendDirectedInteractionWithTimeRequest {
            interaction_class: p_interaction_class_handle(1),
            object_instance: p_object_instance_handle(5),
            parameter_values: p_parameter_handle_value_map(3),
            user_supplied_tag: Bytes::new(),
            time: p_logical_time(4),
        },
        SendDirectedInteractionWithTimeResponse { result: p_message_retraction_return(6) },
        |rti| rti.send_directed_interaction_with_time(
            &t_interaction_class_handle(1),
            &object,
            &t_parameter_handle_value_map(3),
            b"",
            t_logical_time(4)
        )
    );
    assert_eq!(retraction.handle, Some(t_message_retraction_handle(6)));
    assert!(retraction.retraction_handle_is_valid());
    exchange!(
        h,
        RequestAttributeTransportationTypeChangeRequest {
            object_instance: p_object_instance_handle(5),
            attributes: p_attribute_handle_set(1),
            transportation_type: p_transportation_type_handle(2),
        },
        RequestAttributeTransportationTypeChangeResponse {},
        |rti| rti.request_attribute_transportation_type_change(
            &object,
            &t_attribute_handle_set(1),
            &t_transportation_type_handle(2)
        )
    );
    exchange!(
        h,
        QueryInteractionTransportationTypeRequest {
            federate: p_federate_handle(1),
            interaction_class: p_interaction_class_handle(2),
        },
        QueryInteractionTransportationTypeResponse {},
        |rti| rti
            .query_interaction_transportation_type(&t_federate_handle(1), &t_interaction_class_handle(2))
    );
}

#[test]
fn ownership_management_services() {
    let h = Harness::joined();
    let object = t_object_instance_handle(1);
    let divested = exchange!(
        h,
        AttributeOwnershipDivestitureIfWantedRequest {
            object_instance: p_object_instance_handle(1),
            attributes: p_attribute_handle_set(1),
            user_supplied_tag: Bytes::from_static(b"take"),
        },
        AttributeOwnershipDivestitureIfWantedResponse {
            result: Some(proto::AttributeHandleSet { attribute_handle: vec![raw_attribute_handle(2)] }),
        },
        |rti| rti.attribute_ownership_divestiture_if_wanted(&object, &t_attribute_handle_set(1), b"take")
    );
    assert_eq!(divested, AttributeHandleSet::from([t_attribute_handle(2)]));
    let owned = exchange!(
        h,
        IsAttributeOwnedByFederateRequest {
            object_instance: p_object_instance_handle(1),
            attribute: p_attribute_handle(2),
        },
        IsAttributeOwnedByFederateResponse { result: true },
        |rti| rti.is_attribute_owned_by_federate(&object, &t_attribute_handle(2))
    );
    assert!(owned);
    exchange!(
        h,
        ConfirmDivestitureRequest {
            object_instance: p_object_instance_handle(1),
            confirmed_attributes: p_attribute_handle_set(3),
            user_supplied_tag: Bytes::new(),
        },
        ConfirmDivestitureResponse {},
        |rti| rti.confirm_divestiture(&object, &t_attribute_handle_set(3), b"")
    );
}

#[test]
fn time_management_services() {
    let h = Harness::joined();
    exchange!(
        h,
        EnableTimeRegulationRequest {
            lookahead: Some(proto::LogicalTimeInterval {
                data: Bytes::copy_from_slice(&0.5f64.to_be_bytes())
            }),
        },
        EnableTimeRegulationResponse {},
        |rti| rti.enable_time_regulation(LogicalTimeInterval::Float64(0.5))
    );
    exchange!(h, FlushQueueRequestRequest { time: p_logical_time(1) }, FlushQueueRequestResponse {}, |rti| {
        rti.flush_queue_request(t_logical_time(1))
    });
    exchange!(h, RetractRequest { retraction: p_message_retraction_handle(3) }, RetractResponse {}, |rti| {
        rti.retract(&t_message_retraction_handle(3))
    });
    exchange!(
        h,
        ChangeDefaultAttributeOrderTypeRequest {
            the_object_class: p_object_class_handle(1),
            attributes: p_attribute_handle_set(2),
            order_type: proto::OrderType::Timestamp as i32,
        },
        ChangeDefaultAttributeOrderTypeResponse {},
        |rti| rti.change_default_attribute_order_type(
            &t_object_class_handle(1),
            &t_attribute_handle_set(2),
            OrderType::Timestamp
        )
    );
}

#[test]
fn data_distribution_management_services() {
    let h = Harness::joined();
    let region = exchange!(
        h,
        CreateRegionRequest { dimensions: p_dimension_handle_set(1) },
        CreateRegionResponse { result: p_region_handle(7) },
        |rti| rti.create_region(&t_dimension_handle_set(1))
    );
    assert_eq!(region, t_region_handle(7));
    let object = exchange!(
        h,
        RegisterObjectInstanceWithNameAndRegionsRequest {
            object_class: p_object_class_handle(1),
            attributes_and_regions: p_attribute_set_region_set_pair_list(2),
            object_instance_name: "soup".to_owned(),
        },
        RegisterObjectInstanceWithNameAndRegionsResponse { result: p_object_instance_handle(3) },
        |rti| rti.register_object_instance_with_name_and_regions(
            &t_object_class_handle(1),
            &t_attribute_set_region_set_pair_list(2),
            "soup"
        )
    );
    assert_eq!(object, t_object_instance_handle(3));
    exchange!(
        h,
        SubscribeInteractionClassWithRegionsRequest {
            interaction_class: p_interaction_class_handle(1),
            active: true,
            regions: p_region_handle_set(3),
        },
        SubscribeInteractionClassWithRegionsResponse {},
        |rti| rti.subscribe_interaction_class_with_regions(
            &t_interaction_class_handle(1),
            true,
            &t_region_handle_set(3)
        )
    );
    let retraction = exchange!(
        h,
        SendInteractionWithRegionsAndTimeRequest {
            interaction_class: p_interaction_class_handle(1),
            parameter_values: p_parameter_handle_value_map(2),
            regions: p_region_handle_set(3),
            user_supplied_tag: Bytes::from_static(b"order"),
            time: p_logical_time(5),
        },
        SendInteractionWithRegionsAndTimeResponse { result: p_message_retraction_return(8) },
        |rti| rti.send_interaction_with_regions_and_time(
            &t_interaction_class_handle(1),
            &t_parameter_handle_value_map(2),
            &t_region_handle_set(3),
            b"order",
            t_logical_time(5)
        )
    );
    assert_eq!(retraction, t_message_retraction_return(8));
}

#[test]
fn support_services() {
    let h = Harness::joined();
    let attribute = exchange!(
        h,
        GetAttributeHandleRequest {
            object_class: p_object_class_handle(1),
            attribute_name: "Name".to_owned()
        },
        GetAttributeHandleResponse { result: p_attribute_handle(4) },
        |rti| rti.get_attribute_handle(&t_object_class_handle(1), "Name")
    );
    assert_eq!(attribute, t_attribute_handle(4));
    let rate = exchange!(
        h,
        GetUpdateRateValueForAttributeRequest {
            object_instance: p_object_instance_handle(1),
            attribute: p_attribute_handle(4),
        },
        GetUpdateRateValueForAttributeResponse { result: 12.5 },
        |rti| rti.get_update_rate_value_for_attribute(&t_object_instance_handle(1), &attribute)
    );
    assert_eq!(rate, 12.5);
    let bounds = exchange!(
        h,
        GetRangeBoundsRequest { region: p_region_handle(1), dimension: p_dimension_handle(2) },
        GetRangeBoundsResponse { result: Some(proto::RangeBounds { lower: 10, upper: 20 }) },
        |rti| rti.get_range_bounds(&t_region_handle(1), &t_dimension_handle(2))
    );
    assert_eq!(bounds, RangeBounds::new(10, 20));
    exchange!(
        h,
        SetRangeBoundsRequest {
            region: p_region_handle(1),
            dimension: p_dimension_handle(2),
            range_bounds: Some(proto::RangeBounds { lower: 11, upper: 21 }),
        },
        SetRangeBoundsResponse {},
        |rti| rti.set_range_bounds(
            &t_region_handle(1),
            &t_dimension_handle(2),
            RangeBounds { lower: 11, upper: 21 }
        )
    );
    let normalized = exchange!(
        h,
        NormalizeServiceGroupRequest {
            service_group: proto::ServiceGroup::DataDistributionManagement as i32
        },
        NormalizeServiceGroupResponse { result: 5 },
        |rti| rti.normalize_service_group(ServiceGroup::DataDistributionManagement)
    );
    assert_eq!(normalized, 5);
    let directive = exchange!(
        h,
        GetAutomaticResignDirectiveRequest {},
        GetAutomaticResignDirectiveResponse {
            result: proto::ResignAction::CancelThenDeleteThenDivest as i32
        },
        |rti| rti.get_automatic_resign_directive()
    );
    assert_eq!(directive, ResignAction::CancelThenDeleteThenDivest);
    exchange!(
        h,
        SetAutomaticResignDirectiveRequest { value: proto::ResignAction::NoAction as i32 },
        SetAutomaticResignDirectiveResponse {},
        |rti| rti.set_automatic_resign_directive(ResignAction::NoAction)
    );
    let name = exchange!(
        h,
        GetOrderNameRequest { order_type: proto::OrderType::Receive as i32 },
        GetOrderNameResponse { result: "HLAreceive".to_owned() },
        |rti| rti.get_order_name(OrderType::Receive)
    );
    assert_eq!(name, "HLAreceive");
    let relaxed = exchange!(
        h,
        GetAllowRelaxedDdmSwitchRequest {},
        GetAllowRelaxedDdmSwitchResponse { result: true },
        |rti| rti.get_allow_relaxed_ddm_switch()
    );
    assert!(relaxed);
}

#[test]
fn optional_callback_arguments_are_options() {
    let reflect = |retraction: Option<proto::MessageRetractionHandle>, sent_order_type: i32| {
        let message = proto::ReflectAttributeValuesWithTime {
            object_instance: p_object_instance_handle(1),
            attribute_values: None,
            user_supplied_tag: Bytes::new(),
            transportation_type: p_transportation_type_handle(2),
            producing_federate: p_federate_handle(3),
            optional_sent_regions: None,
            time: p_logical_time(4),
            sent_order_type,
            received_order_type: proto::OrderType::Receive as i32,
            optional_retraction: retraction,
        };
        proto::CallbackRequest {
            callback_request: Some(WireCallback::ReflectAttributeValuesWithTime(message)),
        }
    };
    let timestamp = proto::OrderType::Timestamp as i32;
    let expected = Callback::ReflectAttributeValuesWithTime {
        object_instance: t_object_instance_handle(1),
        attribute_values: AttributeHandleValueMap::new(),
        user_supplied_tag: Bytes::new(),
        transportation_type: t_transportation_type_handle(2),
        producing_federate: t_federate_handle(3),
        sent_regions: None,
        time: t_logical_time(4),
        sent_order_type: OrderType::Timestamp,
        received_order_type: OrderType::Receive,
        retraction: None,
    };
    // No retraction handle: the field is absent, or present without bytes.
    let absent = Callback::decode(&reflect(None, timestamp), Some(TimeKind::Float64)).unwrap();
    assert_eq!(absent, expected);
    let empty = Some(proto::MessageRetractionHandle { data: Bytes::new() });
    assert_eq!(Callback::decode(&reflect(empty, timestamp), Some(TimeKind::Float64)).unwrap(), expected);
    assert_eq!(absent.name(), "ReflectAttributeValuesWithTime");

    let info = SupplementalReflectInfo { producing_federate: t_federate_handle(3), sent_regions: None };
    assert_eq!(absent.supplemental_reflect_info(), Some(info));
    assert_eq!(absent.supplemental_receive_info(), None);

    // What cannot be decoded is an error, never a guess.
    let internal = |request: &proto::CallbackRequest, time: Option<TimeKind>| {
        assert_eq!(Callback::decode(request, time).unwrap_err().kind, ExceptionKind::RTIinternalError);
    };
    internal(&reflect(None, timestamp), None);
    internal(&reflect(None, 9), Some(TimeKind::Float64));
    internal(&proto::CallbackRequest { callback_request: None }, Some(TimeKind::Float64));

    let receive = Callback::ReceiveInteraction {
        interaction_class: t_interaction_class_handle(1),
        parameter_values: t_parameter_handle_value_map(2),
        user_supplied_tag: t_bytes(3),
        transportation_type: t_transportation_type_handle(4),
        producing_federate: t_federate_handle(5),
        sent_regions: Some(t_conveyed_region_set(6)),
    };
    let info = SupplementalReceiveInfo {
        producing_federate: t_federate_handle(5),
        sent_regions: Some(t_conveyed_region_set(6)),
    };
    assert_eq!(receive.supplemental_receive_info(), Some(info));
    assert_eq!(receive.supplemental_reflect_info(), None);
    let directed = Callback::ReceiveDirectedInteraction {
        interaction_class: t_interaction_class_handle(1),
        object_instance: t_object_instance_handle(2),
        parameter_values: t_parameter_handle_value_map(3),
        user_supplied_tag: t_bytes(4),
        transportation_type: t_transportation_type_handle(5),
        producing_federate: t_federate_handle(6),
    };
    let info = SupplementalReceiveInfo { producing_federate: t_federate_handle(6), sent_regions: None };
    assert_eq!(directed.supplemental_receive_info(), Some(info));
}

/// A toy in-process RTI: registering a named object instance makes every other connection discover it.
#[derive(Default)]
struct ToyRti {
    connections: u64,
    outbox: BTreeMap<u64, Vec<proto::CallbackRequest>>,
    closed: Vec<u64>,
}

impl local::LocalRti for ToyRti {
    fn open_connection(&mut self) -> u64 {
        self.connections += 1;
        self.outbox.insert(self.connections, Vec::new());
        self.connections
    }

    fn call(&mut self, connection: u64, request: proto::CallRequest) -> proto::CallResponse {
        let reply = match request.call_request {
            Some(Call::RegisterObjectInstanceWithNameRequest(request)) => {
                let handle =
                    proto::ObjectInstanceHandle { data: Bytes::from(request.object_instance_name.clone()) };
                let discover = proto::DiscoverObjectInstance {
                    object_instance: Some(handle.clone()),
                    object_class: request.object_class,
                    object_instance_name: request.object_instance_name,
                    producing_federate: Some(proto::FederateHandle {
                        data: Bytes::copy_from_slice(&connection.to_be_bytes()),
                    }),
                };
                for (other, queue) in &mut self.outbox {
                    if *other != connection {
                        queue.push(proto::CallbackRequest {
                            callback_request: Some(WireCallback::DiscoverObjectInstance(discover.clone())),
                        });
                    }
                }
                Reply::RegisterObjectInstanceWithNameResponse(proto::RegisterObjectInstanceWithNameResponse {
                    result: Some(handle),
                })
            }
            Some(other) => testing::default_reply(&other),
            None => Reply::ExceptionData(proto::ExceptionData {
                exception_name: "RTIinternalError".to_owned(),
                details: "empty request".to_owned(),
            }),
        };
        proto::CallResponse { call_response: Some(reply) }
    }

    fn take_callbacks(&mut self, connection: u64) -> Vec<proto::CallbackRequest> {
        self.outbox.get_mut(&connection).map(std::mem::take).unwrap_or_default()
    }

    fn close_connection(&mut self, connection: u64) {
        self.outbox.remove(&connection);
        self.closed.push(connection);
    }
}

#[test]
fn federates_of_one_process_share_an_in_process_rti() {
    let hub = local::LocalRtiHub::new(ToyRti::default());
    let mut connectors = Connectors::new();
    connectors.register("local", hub.clone());

    let (seen, federate) = collector();
    let listener = RtiAmbassador::with_connectors(connectors);
    let configuration = RtiConfiguration::new().with_rti_address("local:");
    listener.connect_with_configuration(federate, CallbackModel::Immediate, &configuration).unwrap();
    let producer = RtiAmbassador::with_connector(hub.clone());
    producer.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();

    let soup = producer.register_object_instance_with_name(&t_object_class_handle(1), "soup").unwrap();
    assert_eq!(soup.as_bytes(), b"soup");
    assert!(wait_until(Duration::from_secs(5), || seen.lock().unwrap().len() == 1));
    let expected = Callback::DiscoverObjectInstance {
        object_instance: soup,
        object_class: t_object_class_handle(1),
        object_instance_name: "soup".to_owned(),
        producing_federate: FederateHandle::from_encoded(2u64.to_be_bytes().to_vec()),
    };
    assert_eq!(*seen.lock().unwrap(), [expected]);
    assert!(
        !producer.evoke_callback(Duration::ZERO).unwrap(),
        "the producer does not discover its own object"
    );

    producer.disconnect().unwrap();
    listener.disconnect().unwrap();
    assert_eq!(hub.with_rti(|rti| rti.closed.clone()), [2, 1]);
    assert_eq!(producer.get_federate_handle("chef").unwrap_err().kind, ExceptionKind::NotConnected);
}
