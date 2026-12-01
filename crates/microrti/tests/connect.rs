//! End-to-end: what a federate learns from Connect (4.2) about its RTI configuration and its
//! credentials, with the Federate Protocol link of `microrti-client` against a real server.

mod common;

use common::{ALL_TRANSPORTS, TestRti, round_trip};
use microrti::{RtiConfig, TransportKind};
use microrti_client::AdditionalSettingsResultCode::{
    SettingsApplied, SettingsFailedToParse, SettingsIgnored,
};
use microrti_client::{
    CallbackModel, ConfigurationResult, Credentials, ExceptionKind, NullFederateAmbassador, RtiAmbassador,
    RtiConfiguration, RtiResult, ServiceGroup,
};

/// Connects a new ambassador with the given RTI address and additional settings.
fn connect(address: &str, settings: &str) -> RtiResult<(RtiAmbassador, ConfigurationResult)> {
    let rti = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Immediate, &configuration)?;
    Ok((rti, result))
}

/// The connection works: services reach the engine, then Disconnect.
fn works(rti: RtiAmbassador) {
    assert!(rti.is_connected());
    for group in ServiceGroup::ALL {
        round_trip(&rti, *group);
    }
    rti.disconnect().unwrap();
    assert!(!rti.is_connected());
}

#[test]
fn the_link_reports_the_address_and_the_settings_it_used() {
    let server = TestRti::start();
    for transport in ALL_TRANSPORTS {
        let address = server.address(transport);
        let (rti, result) = connect(&address, "FED_INT_HEART=30\nfed_timeout_connect = 5\n").unwrap();
        let expected = ConfigurationResult {
            configuration_used: false,
            address_used: true,
            additional_settings_result_code: SettingsApplied,
            message: "applied on the federate side: FED_INT_HEART, FED_TIMEOUT_CONNECT".to_owned(),
        };
        assert_eq!(result, expected, "{transport}");
        works(rti);
    }

    // A bare host:port is a TCP address too; without settings nothing was applied.
    let bare = server.address(TransportKind::Tcp).replace("tcp://", "");
    let (rti, result) = connect(&bare, "").unwrap();
    assert!(result.address_used, "{result:?}");
    assert_eq!((result.additional_settings_result_code, result.message.as_str()), (SettingsIgnored, ""));
    works(rti);

    // Settings for the RTI next to those of the link: the RTI names what it ignored, never the values.
    let address = server.address(TransportKind::Tcp);
    let (rti, result) = connect(
        &address,
        "FED_INT_HEART=30\nvendorOption=secret value\n# a comment\nTLS_SERVER_NAME=localhost",
    )
    .unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsApplied);
    assert_eq!(
        result.message,
        "applied on the federate side: FED_INT_HEART, TLS_SERVER_NAME; \
         additional settings ignored by the RTI: vendorOption"
    );
    works(rti);

    // A named configuration the RTI does not have: the default one is used.
    let rti = RtiAmbassador::new();
    let configuration =
        RtiConfiguration::new().with_configuration_name("Lab").with_rti_address(address.clone());
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    let result = result.unwrap();
    assert!(!result.configuration_used && result.address_used, "{result:?}");
    assert_eq!(result.message, "no configuration named 'Lab': the default configuration is used");
    rti.disconnect().unwrap();
    server.shutdown();
}

#[test]
fn settings_that_cannot_be_parsed_do_not_stop_the_connection() {
    // 4.2: a failure to parse the additional settings does not stop the RTI from completing the
    // connection; the result says so.
    let server = TestRti::start();
    let address = server.address(TransportKind::Tcp);
    let (rti, result) =
        connect(&address, "FED_TIMEOUT_HEART=never\nFED_INT_HEART=30\nFED_NO_SUCH_SETTING=1").unwrap();
    assert!(result.address_used);
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    assert_eq!(
        result.message,
        "applied on the federate side: FED_INT_HEART; \
         not usable on the federate side: line 1: FED_TIMEOUT_HEART: `never` is not a number of seconds; \
         not usable on the federate side: line 3: FED_NO_SUCH_SETTING: unknown setting (known: FED_INT_HEART, \
         FED_TIMEOUT_HEART, FED_TIMEOUT_RECONNECT, FED_INT_RECONNECT, FED_TIMEOUT_CONNECT, TLS_TRUST_ANCHORS, \
         TLS_SERVER_NAME)"
    );
    works(rti);

    // An empty server name: the host of the address is matched, as without the setting.
    let (rti, result) = connect(&server.address(TransportKind::Tls), "TLS_SERVER_NAME=").unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    assert!(result.message.contains("line 1: TLS_SERVER_NAME: "), "{}", result.message);
    works(rti);

    // Unusable trust anchors would turn the validation of the RTI certificate off: refused instead.
    for transport in [TransportKind::Tls, TransportKind::WebSocketSecure] {
        let error = connect(&server.address(transport), "TLS_TRUST_ANCHORS=").expect_err("refused");
        assert_eq!(error.kind, ExceptionKind::ConnectionFailed, "{transport}: {error}");
        assert!(error.message.contains("TLS_TRUST_ANCHORS"), "{transport}: {error}");
    }
    // Over a transport without TLS they mean nothing: reported, connected.
    let (rti, result) = connect(&address, "TLS_TRUST_ANCHORS=").unwrap();
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    works(rti);
    server.shutdown();
}

#[test]
fn credentials_need_an_rti_configured_for_authorization() {
    // 12.5: an RTI that is not configured for authorization acts as if a federate that supplies
    // credentials were not authorized; HLAnoCredentials are no credentials. 4.1.7: one that is configured
    // requires them.
    let open = TestRti::start();
    let guarded = TestRti::with(|settings| settings.engine = RtiConfig::with_password("sésame"));
    let connect_with = |server: &TestRti, credentials: &Credentials| {
        let rti = RtiAmbassador::new();
        let configuration = RtiConfiguration::new().with_rti_address(server.address(TransportKind::Tcp));
        rti.connect_with_configuration_and_credentials(
            NullFederateAmbassador,
            CallbackModel::Evoked,
            &configuration,
            credentials,
        )
        .map(|_| rti)
    };

    let refused = connect_with(&open, &Credentials::plain_text_password("left over")).expect_err("refused");
    assert_eq!(refused.kind, ExceptionKind::Unauthorized, "{refused}");
    assert!(refused.message.contains("not configured for authorization"), "{refused}");
    works(connect_with(&open, &Credentials::no_credentials()).unwrap());

    let refused = connect_with(&guarded, &Credentials::no_credentials()).expect_err("refused");
    assert_eq!(refused.kind, ExceptionKind::Unauthorized, "{refused}");
    works(connect_with(&guarded, &Credentials::plain_text_password("sésame")).unwrap());
    open.shutdown();
    guarded.shutdown();
}
