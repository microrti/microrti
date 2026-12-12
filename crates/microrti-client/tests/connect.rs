//! Connect (4.2): the configuration result a federate sees is the answer of the RTI completed with what
//! the link did itself (`RtiLink::configuration_usage`), since the link is part of the RTI for the
//! federate.

use crate::common;

use common::*;
use microrti_client::AdditionalSettingsResultCode::{
    SettingsApplied, SettingsFailedToParse, SettingsIgnored,
};

/// A mock link that reports a configuration usage of its own.
struct ReportingLink {
    mock: Arc<MockLink>,
    usage: ConfigurationUsage,
}

impl RtiLink for ReportingLink {
    fn call(&self, request: proto::CallRequest) -> Result<proto::CallResponse, LinkError> {
        self.mock.call(request)
    }

    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError> {
        self.mock.next_callback(timeout)
    }

    fn respond(&self, id: u64, response: proto::CallbackResponse) -> Result<(), LinkError> {
        self.mock.respond(id, response)
    }

    fn state(&self) -> LinkState {
        self.mock.state()
    }

    fn close(&self) {
        self.mock.close();
    }

    fn configuration_usage(&self) -> ConfigurationUsage {
        self.usage.clone()
    }
}

fn usage(address_used: bool, applied: &[&str], unparsed: &[&str], ignored: &[&str]) -> ConfigurationUsage {
    let mut usage = ConfigurationUsage::default();
    usage.address_used = address_used;
    usage.applied_settings = applied.iter().map(|key| key.to_string()).collect();
    usage.unparsed_settings = unparsed.iter().map(|text| text.to_string()).collect();
    usage.ignored_settings = ignored.iter().map(|key| key.to_string()).collect();
    usage
}

fn rti_answer(address_used: bool, code: proto::AdditionalSettingsResultCode, message: &str) -> Reply {
    Reply::ConnectWithConfigurationResponse(proto::ConnectWithConfigurationResponse {
        configuration_result: Some(proto::ConfigurationResult {
            configuration_used: true,
            address_used,
            additional_settings_result_code: code as i32,
            message: message.to_owned(),
        }),
    })
}

/// Connects through a link with the given usage, the RTI answering `answer`.
fn connect(usage: ConfigurationUsage, answer: Reply) -> ConfigurationResult {
    let mock = MockLink::new();
    mock.push_reply(answer);
    let rti = RtiAmbassador::with_link(Arc::new(ReportingLink { mock: mock.clone(), usage }));
    let configuration = RtiConfiguration::new().with_rti_address("anywhere").with_additional_settings("x=1");
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    let result = result.expect("connected");
    // The RTI received the configuration unchanged.
    let Some(Call::ConnectWithConfigurationRequest(request)) = mock.requests().first().cloned() else {
        panic!("no Connect request: {:?}", mock.requests())
    };
    let sent = request.rti_configuration.expect("the configuration");
    assert_eq!((sent.rti_address.as_str(), sent.additional_settings.as_str()), ("anywhere", "x=1"));
    result
}

#[test]
fn a_link_that_did_nothing_leaves_the_answer_of_the_rti_unchanged() {
    use proto::AdditionalSettingsResultCode as Code;
    for (code, expected) in [
        (Code::SettingsIgnored, SettingsIgnored),
        (Code::SettingsApplied, SettingsApplied),
        (Code::SettingsFailedToParse, SettingsFailedToParse),
    ] {
        for address_used in [false, true] {
            let result =
                connect(ConfigurationUsage::default(), rti_answer(address_used, code, "said the RTI"));
            let expected = ConfigurationResult {
                configuration_used: true,
                address_used,
                additional_settings_result_code: expected,
                message: "said the RTI".to_owned(),
            };
            assert_eq!(result, expected);
        }
    }
}

#[test]
fn the_link_completes_the_answer_of_the_rti() {
    use proto::AdditionalSettingsResultCode as Code;

    // The link reached the RTI at the address and applied settings the RTI ignored.
    let result = connect(
        usage(true, &["FED_INT_HEART", "TLS_SERVER_NAME"], &[], &[]),
        rti_answer(false, Code::SettingsIgnored, "additional settings ignored by the RTI: color"),
    );
    assert_eq!(
        result,
        ConfigurationResult {
            configuration_used: true,
            address_used: true,
            additional_settings_result_code: SettingsApplied,
            message: "applied on the federate side: FED_INT_HEART, TLS_SERVER_NAME; \
                      additional settings ignored by the RTI: color"
                .to_owned(),
        }
    );

    // A setting the link could not parse wins over applied ones, on either side (4.2).
    let result = connect(
        usage(
            true,
            &["FED_INT_HEART"],
            &["line 2: FED_TIMEOUT_HEART: `never` is not a number of seconds"],
            &[],
        ),
        rti_answer(false, Code::SettingsApplied, ""),
    );
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    assert_eq!(
        result.message,
        "applied on the federate side: FED_INT_HEART; \
         not usable on the federate side: line 2: FED_TIMEOUT_HEART: `never` is not a number of seconds"
    );
    let result = connect(
        usage(false, &["FED_INT_HEART"], &[], &[]),
        rti_answer(false, Code::SettingsFailedToParse, "bad"),
    );
    assert_eq!(result.additional_settings_result_code, SettingsFailedToParse);
    assert_eq!(result.message, "applied on the federate side: FED_INT_HEART; bad");
    assert!(!result.address_used);

    // Settings the link has no use for are named; they change nothing to the code.
    let result =
        connect(usage(false, &[], &[], &["FED_INT_HEART"]), rti_answer(false, Code::SettingsIgnored, ""));
    assert_eq!(result.additional_settings_result_code, SettingsIgnored);
    assert_eq!(result.message, "without effect on the federate side: FED_INT_HEART");

    // An address the RTI used stays used.
    let result = connect(usage(false, &[], &[], &[]), rti_answer(true, Code::SettingsIgnored, ""));
    assert!(result.address_used);
}

#[test]
fn an_address_whose_scheme_chose_the_connector_was_used() {
    let opened = Arc::new(Mutex::new(Vec::new()));
    let open = |seen: Arc<Mutex<Vec<String>>>| {
        move |configuration: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
            seen.lock().unwrap().push(configuration.rti_address().to_owned());
            Ok(MockLink::new())
        }
    };
    let mut connectors = Connectors::new();
    connectors.register("lab", open(opened.clone()));
    connectors.register_default(open(opened.clone()));
    let rti = RtiAmbassador::with_connectors(connectors);
    for (address, used) in [("lab://rti", true), ("LAB:rti", true), ("rti.example:15164", false), ("", false)]
    {
        let configuration = RtiConfiguration::new().with_rti_address(address);
        let result =
            rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
        assert_eq!(result.expect("connected").address_used, used, "{address:?}");
        rti.disconnect().unwrap();
    }
    assert_eq!(*opened.lock().unwrap(), ["lab://rti", "LAB:rti", "rti.example:15164", ""]);

    // One connector for every address: the address chose nothing.
    let rti = RtiAmbassador::with_connector(open(opened.clone()));
    let configuration = RtiConfiguration::new().with_rti_address("lab://rti");
    let result =
        rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
    assert!(!result.expect("connected").address_used);
}
