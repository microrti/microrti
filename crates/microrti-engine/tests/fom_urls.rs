//! FOM modules and MIMs named by URL (12.13.3.3 a) 1)): the engine reads none. Its host asks
//! `Rti::fom_urls_to_read` which URLs a Create (4.5) or Join (4.11) Federation Execution request needs,
//! reads them without holding the engine, and hands what it read to `Rti::call_with_fom_urls`. Here the
//! host is the test, and what it "read" is written by hand: the reading itself, files and downloads, runs
//! against the server and the embedded RTI in `crates/microrti/tests/fom_urls.rs`.

use crate::common;

use common::*;

const VEHICLE_FOM: &str = include_str!("data/VehicleFOM.xml");

fn vehicle() -> proto::FomModule {
    file_module("VehicleFOM.xml", VEHICLE_FOM)
}

fn create(name: &str, module: proto::FomModule) -> proto::CreateFederationExecutionRequest {
    proto::CreateFederationExecutionRequest { federation_name: name.into(), fom_module: Some(module) }
}

fn create_set(
    name: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
) -> proto::CreateFederationExecutionWithModulesRequest {
    proto::CreateFederationExecutionWithModulesRequest {
        federation_name: name.into(),
        fom_modules: Some(module_set(modules)),
    }
}

fn create_with_mim(
    name: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
    mim: proto::FomModule,
) -> proto::CreateFederationExecutionWithMimAndTimeRequest {
    proto::CreateFederationExecutionWithMimAndTimeRequest {
        federation_name: name.into(),
        fom_modules: Some(module_set(modules)),
        mim_module: Some(mim),
        logical_time_implementation_name: "HLAinteger64Time".into(),
    }
}

fn join_with(
    federation: &str,
    name: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
) -> proto::JoinFederationExecutionWithNameAndModulesRequest {
    proto::JoinFederationExecutionWithNameAndModulesRequest {
        federate_name: name.into(),
        federate_type: "test".into(),
        federation_name: federation.into(),
        additional_fom_modules: Some(module_set(modules)),
    }
}

fn join_unnamed(
    federation: &str,
    modules: impl IntoIterator<Item = proto::FomModule>,
) -> proto::JoinFederationExecutionWithModulesRequest {
    proto::JoinFederationExecutionWithModulesRequest {
        federate_type: "test".into(),
        federation_name: federation.into(),
        additional_fom_modules: Some(module_set(modules)),
    }
}

fn read(entries: &[(&str, Result<&[u8], FomUrlError>)]) -> FomUrlContents {
    entries.iter().map(|(url, read)| (*url, read.clone().map(<[u8]>::to_vec))).collect()
}

fn cannot_open(reason: &str) -> Result<&'static [u8], FomUrlError> {
    Err(FomUrlError::CouldNotOpen(reason.to_owned()))
}

fn error_reading(reason: &str) -> Result<&'static [u8], FomUrlError> {
    Err(FomUrlError::ErrorReading(reason.to_owned()))
}

const NOT_READ: &str = "the host of the RTI did not read this URL";

/// The URLs to read are those of the modules of the request, the MIM first, each once; none for a
/// request without them, and none for another service.
#[test]
fn the_urls_to_read_are_those_of_the_mim_and_the_modules() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let urls = conn.urls_to_read(create_set(
        "F",
        [url_module("b.xml"), vehicle(), url_module("file:///a.xml"), url_module("b.xml")],
    ));
    assert_eq!(urls, ["b.xml", "file:///a.xml"], "in their order, each once, even what is not a URL");
    let urls = conn.urls_to_read(create_with_mim(
        "F",
        [url_module("http://h/fom.xml"), url_module("http://h/mim.xml")],
        url_module("http://h/mim.xml"),
    ));
    assert_eq!(urls, ["http://h/mim.xml", "http://h/fom.xml"], "the MIM first");
    assert_eq!(conn.urls_to_read(create("F", url_module(""))), [""]);
    assert_eq!(conn.urls_to_read(create("F", vehicle())), [] as [String; 0]);
    assert_eq!(conn.urls_to_read(create_with_mim("F", [vehicle()], vehicle())), [] as [String; 0]);
    let fom_module = Some(url_module("http://h/fom.xml"));
    let with_time = proto::CreateFederationExecutionWithTimeRequest {
        federation_name: "F".into(),
        fom_module,
        logical_time_implementation_name: "HLAfloat64Time".into(),
    };
    assert_eq!(conn.urls_to_read(with_time), ["http://h/fom.xml"]);
    // Join, also to a federation execution that does not exist: that exception ranks below those of the
    // modules (4.11.5).
    assert_eq!(conn.urls_to_read(join_with("No such federation", "A", [url_module("x.xml")])), ["x.xml"]);
    assert_eq!(conn.urls_to_read(join_unnamed("No such federation", [url_module("y.xml")])), ["y.xml"]);
    // Many URLs: the first 65 distinct ones only (the 64 a host reads and one more for the exception),
    // whatever follows them.
    let many = (0..200_000).map(|n| url_module(&format!("http://h/m{}.xml", n % 1000)));
    let urls = conn.urls_to_read(create_set("F", many));
    let first: Vec<String> = (0..65).map(|n| format!("http://h/m{n}.xml")).collect();
    assert_eq!(urls, first);
    // Other services, and an empty request.
    assert_eq!(conn.urls_to_read(proto::ListFederationExecutionsRequest {}), [] as [String; 0]);
    let empty = proto::CallRequest { call_request: None };
    assert!(rti.with_rti(|rti| rti.fom_urls_to_read(conn.id(), &empty)).is_empty());
    assert!(rti.with_rti(|rti| rti.fom_urls_to_read(999, &empty)).is_empty());
}

/// Authorizes Create and Join for the federation execution "Open" only.
struct OpenOnly;

impl Authorizer for OpenOnly {
    fn name(&self) -> &str {
        "OpenOnly"
    }

    fn authorize_rti_operation(&self, _: &proto::Credentials) -> auth::AuthorizationResult {
        auth::AuthorizationResult::authorized()
    }

    fn authorize_federation_operation(
        &self,
        _: &proto::Credentials,
        name: &str,
    ) -> auth::AuthorizationResult {
        match name {
            "Open" | "Saving" => auth::AuthorizationResult::authorized(),
            _ => auth::AuthorizationResult::unauthorized("not this one"),
        }
    }

    fn authorize_federate_operation(
        &self,
        credentials: &proto::Credentials,
        federation: &str,
        _: Option<&str>,
        _: &str,
    ) -> auth::AuthorizationResult {
        self.authorize_federation_operation(credentials, federation)
    }
}

/// A service that raises an exception before it uses its modules needs nothing read, and raises that
/// exception: not connected, unauthorized, the federation execution exists (Create), the federate is
/// joined already or a save is in progress (Join). The same request in a state where it goes on needs
/// its URL: each case is a positive witness against a probe that says "nothing" too often.
#[test]
fn nothing_is_read_for_a_service_that_fails_before_its_modules() {
    let rti = TestRti::with_authorizer(Box::new(OpenOnly));
    let url = || url_module("http://h/fom.xml");
    let none: [String; 0] = [];

    let unconnected = rti.open();
    assert_eq!(unconnected.urls_to_read(create("Open", url())), none);
    unconnected.expect_exception(create("Open", url()), ExceptionKind::NotConnected);
    assert_eq!(unconnected.urls_to_read(join_unnamed("Open", [url()])), none);
    unconnected.expect_exception(join_unnamed("Open", [url()]), ExceptionKind::NotConnected);

    let conn = rti.connect();
    assert_eq!(conn.urls_to_read(create("Closed", url())), none);
    conn.expect_exception(create("Closed", url()), ExceptionKind::Unauthorized);
    assert_eq!(conn.urls_to_read(join_with("Closed", "B", [url()])), none);
    conn.expect_exception(join_with("Closed", "B", [url()]), ExceptionKind::Unauthorized);
    assert_eq!(conn.urls_to_read(create("Open", url())), ["http://h/fom.xml"]);

    conn.call_ok(create("Open", vehicle()));
    assert_eq!(conn.urls_to_read(create("Open", url())), none);
    conn.expect_exception(create("Open", url()), ExceptionKind::FederationExecutionAlreadyExists);
    assert_eq!(conn.urls_to_read(join_with("Open", "B", [url()])), ["http://h/fom.xml"]);

    let a = rti.join("Open", "A");
    assert_eq!(a.urls_to_read(join_with("Open", "A2", [url()])), none);
    a.expect_exception(join_with("Open", "A2", [url()]), ExceptionKind::FederateAlreadyExecutionMember);

    conn.call_ok(create("Saving", vehicle()));
    let saver = rti.join("Saving", "S");
    assert_eq!(conn.urls_to_read(join_with("Saving", "B", [url()])), ["http://h/fom.xml"]);
    saver.call_ok(proto::RequestFederationSaveRequest { label: "S".into() });
    assert_eq!(conn.urls_to_read(join_with("Saving", "B", [url()])), none);
    conn.expect_exception(join_with("Saving", "B", [url()]), ExceptionKind::SaveInProgress);
}

/// Without what the host read, a URL cannot be opened, for each role and service; with it, the module
/// is the content under the URL as designator.
#[test]
fn a_url_is_the_content_its_host_read() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let fom = "https://example.org/Vehicle.xml";
    let mim = "file:///srv/fom/Mim.xml";
    let e = conn.expect_exception(create("F", url_module(fom)), ExceptionKind::CouldNotOpenFOM);
    assert_eq!(e.message, format!("could not open FOM module '{fom}': {NOT_READ}"));
    let e = conn
        .expect_exception(create_with_mim("F", [vehicle()], url_module(mim)), ExceptionKind::CouldNotOpenMIM);
    assert_eq!(e.message, format!("could not open MIM '{mim}': {NOT_READ}"));

    let contents = read(&[(fom, Ok(VEHICLE_FOM.as_bytes())), (mim, Ok(STANDARD_MIM))]);
    conn.call_with_urls(create_with_mim("F", [url_module(fom)], url_module(mim)), contents.clone())
        .expect("the modules the host read");
    // What the host read served this call only.
    let e = conn.expect_exception(create("G", url_module(fom)), ExceptionKind::CouldNotOpenFOM);
    assert!(e.message.ends_with(NOT_READ), "{}", e.message);
    let guest = rti.connect();
    let e = guest.expect_exception(join_with("F", "B", [url_module(fom)]), ExceptionKind::CouldNotOpenFOM);
    assert!(e.message.ends_with(NOT_READ), "{}", e.message);
    guest.call_with_urls(join_with("F", "B", [url_module(fom)]), contents).expect("join with the module");
    let class = proto::GetObjectClassHandleRequest { object_class_name: "Vehicle".into() };
    guest.call_ok(class);
}

/// What the host could not read ranks where the module ranks: could not open before error reading before
/// invalid over all modules, the MIM before the FOM modules, and the modules of a Join before the
/// federation execution that does not exist (4.5.5, 4.11.5).
#[test]
fn what_the_host_could_not_read_ranks_like_the_module() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let (gone, broken, good) = ("http://h/gone.xml", "http://h/broken.xml", "http://h/good.xml");
    let contents = || {
        read(&[
            (gone, cannot_open("the server answered with the HTTP status 404")),
            (broken, error_reading("the download did not end within 30s")),
            (good, Ok(VEHICLE_FOM.as_bytes())),
        ])
    };
    let invalid = || file_module("invalid.xml", "<notAnObjectModel/>");
    let kind =
        |result: Result<proto::CreateFederationExecutionWithModulesResponse, RtiError>| result.unwrap_err();
    let e = kind(
        conn.call_with_urls(create_set("F", [invalid(), url_module(broken), url_module(gone)]), contents()),
    );
    assert_eq!(e.kind, ExceptionKind::CouldNotOpenFOM);
    assert_eq!(
        e.message,
        format!("could not open FOM module '{gone}': the server answered with the HTTP status 404")
    );
    let e = kind(conn.call_with_urls(create_set("F", [invalid(), url_module(broken)]), contents()));
    assert_eq!(e.kind, ExceptionKind::ErrorReadingFOM);
    assert_eq!(
        e.message,
        format!("error reading FOM module '{broken}': the download did not end within 30s")
    );
    let e = kind(conn.call_with_urls(create_set("F", [url_module(good), invalid()]), contents()));
    assert_eq!(e.kind, ExceptionKind::InvalidFOM);

    // The MIM before the FOM modules, whatever they are.
    let e = conn
        .call_with_urls(create_with_mim("F", [url_module(gone)], url_module(broken)), contents())
        .unwrap_err();
    assert_eq!(e.kind, ExceptionKind::ErrorReadingMIM);
    let e = conn
        .call_with_urls(create_with_mim("F", [url_module(good)], url_module(gone)), contents())
        .unwrap_err();
    assert_eq!(e.kind, ExceptionKind::CouldNotOpenMIM);

    // Join: the modules first, then whether the federation execution exists.
    let e = conn
        .call_with_urls(join_with("No such federation", "A", [url_module(gone)]), contents())
        .unwrap_err();
    assert_eq!(e.kind, ExceptionKind::CouldNotOpenFOM);
    let e = conn
        .call_with_urls(join_with("No such federation", "A", [url_module(good)]), contents())
        .unwrap_err();
    assert_eq!(e.kind, ExceptionKind::FederationExecutionDoesNotExist);
    assert!(executions_of(&conn).is_empty(), "nothing was created");
}

/// The service is judged when it executes: a state that changed while the host read its URLs decides.
#[test]
fn the_state_when_the_service_executes_decides() {
    let rti = TestRti::new();
    let reader = rti.connect();
    let other = rti.connect();
    let url = "https://example.org/Vehicle.xml";
    assert_eq!(reader.urls_to_read(create("F", url_module(url))), [url]);
    // Meanwhile another federate creates the federation execution.
    other.call_ok(create("F", vehicle()));
    let e = reader
        .call_with_urls(create("F", url_module(url)), read(&[(url, Ok(VEHICLE_FOM.as_bytes()))]))
        .unwrap_err();
    assert_eq!(e.kind, ExceptionKind::FederationExecutionAlreadyExists);
}

fn executions_of(conn: &TestConn) -> Vec<String> {
    conn.call_ok(proto::ListFederationExecutionsRequest {});
    let report: proto::ReportFederationExecutions = conn.expect();
    let set = report.report.expect("the list of federation executions");
    set.federation_execution_information.into_iter().map(|info| info.federation_execution_name).collect()
}

// ---------------------------------------------------------------------------------------------------
// what a module read by URL shows

/// The UTF-16BE octets of a text, as an HLAunicodeString holds them.
fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|window| window == needle)
}

/// A module read by URL may be a file of the host of the RTI or the answer of a server of its network,
/// which the federate cannot read itself: the exception says what is wrong and where, never with a name,
/// a value or a text of the document; the full message is for the host (`Rti::fom_url_detail`). The same
/// documents sent by content keep their detailed messages: they quote the federate's own text.
#[test]
fn a_module_read_by_url_is_quoted_in_no_exception() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let secret_value = VEHICLE_FOM.replacen(
        "<transportation>HLAbestEffort</transportation>",
        "<transportation>SECRET-TRANSPORT</transportation>",
        1,
    );
    assert_ne!(secret_value, VEHICLE_FOM, "the module has the text replaced");
    let conflicting = VEHICLE_FOM.replacen("HLAbestEffort", "HLAreliable", 1);
    let cases: Vec<(&str, Vec<u8>, ExceptionKind, &str)> = vec![
        (
            "http://h/config.xml",
            b"<secretConfig password=\"SECRET-PASS\"/>".to_vec(),
            ExceptionKind::InvalidFOM,
            "",
        ),
        (
            "http://h/tag.xml",
            b"<a>\n<SECRET-TAG></a>".to_vec(),
            ExceptionKind::ErrorReadingFOM,
            " at line 2, column",
        ),
        (
            "http://h/encoding.xml",
            b"<?xml version=\"1.0\" encoding=\"SECRET-ENCODING\"?><a/>".to_vec(),
            ExceptionKind::ErrorReadingFOM,
            "its characters cannot be decoded",
        ),
        (
            "http://h/entity.xml",
            b"<a>&SECRET-ENTITY;</a>".to_vec(),
            ExceptionKind::ErrorReadingFOM,
            " at line 1",
        ),
        ("http://h/bytes.xml", b"<a>SECRET\xff</a>".to_vec(), ExceptionKind::ErrorReadingFOM, " at byte 9"),
        ("http://h/value.xml", secret_value.clone().into_bytes(), ExceptionKind::InconsistentFOM, ""),
    ];
    for (url, content, kind, position) in &cases {
        let read: FomUrlContents = [(*url, Ok(content.clone()))].into_iter().collect();
        let error = conn.call_with_urls(create("F", url_module(url)), read).unwrap_err();
        assert_eq!(error.kind, *kind, "{url}: {error}");
        assert!(!error.message.contains("SECRET") && !error.message.contains("secret"), "{url}: {error}");
        assert!(error.message.contains(position), "{url}: {error}");
        assert!(error.message.contains("the RTI quotes nothing of a module it read by URL"), "{error}");
        let detail = rti.with_rti(|rti| rti.fom_url_detail().map(str::to_owned)).expect("the detail");
        // Sent by content, the same document has the detailed message, which the host got.
        let error = conn.call_err(create("F", file_module("own.xml", content)));
        assert_eq!(error.kind, *kind);
        assert_eq!(error.message, detail.replace(url, "own.xml"), "{url}");
        assert_eq!(rti.with_rti(|rti| rti.fom_url_detail().map(str::to_owned)), None, "nothing concealed");
    }

    // A conflict between modules quotes nothing when one of them was read by URL, whichever is blamed.
    let url = "http://h/conflicting.xml";
    let conflict = || read(&[(url, Ok(conflicting.as_bytes()))]);
    let error = conn.call_with_urls(create_set("F", [vehicle(), url_module(url)]), conflict()).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::InconsistentFOM);
    assert!(!error.message.contains("Position") && !error.message.contains("HLAreliable"), "{error}");
    let error = conn.call_err(create_set("F", [vehicle(), file_module("Conflicting.xml", &conflicting)]));
    assert!(error.message.contains("Position"), "by content: {error}");
    // The same with the current FDD, at Join.
    conn.call_ok(create("Vehicles", vehicle()));
    let guest = rti.connect();
    let error = guest.call_with_urls(join_with("Vehicles", "G", [url_module(url)]), conflict()).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::InconsistentFOM);
    assert!(!error.message.contains("Position") && !error.message.contains("HLAreliable"), "{error}");

    // A MIM read by URL.
    let mim = "http://h/mim.xml";
    let contents = read(&[(mim, Ok(b"<secretConfig/>".as_slice()))]);
    let error =
        conn.call_with_urls(create_with_mim("M", [vehicle()], url_module(mim)), contents).unwrap_err();
    assert_eq!(error.kind, ExceptionKind::InvalidMIM);
    assert!(!error.message.contains("secretConfig"), "{error}");
}

/// The credentials a URL carries never show: neither in an exception nor in the designators the MOM
/// gives every federate (the standard asks for the URL as supplied, 4.1.4.2, and is silent on
/// credentials in it).
#[test]
fn the_credentials_of_a_url_show_nowhere() {
    let rti = TestRti::new();
    let conn = rti.connect();
    let url = "https://user:SECRET-PASS@example.org/fom.xml";
    let masked = "https://***@example.org/fom.xml";
    let error = conn
        .call_with_urls(create("F", url_module(url)), read(&[(url, cannot_open("refused"))]))
        .unwrap_err();
    assert_eq!(error.message, format!("could not open FOM module '{masked}': refused"));
    let error = conn.expect_exception(create("F", url_module(url)), ExceptionKind::CouldNotOpenFOM);
    assert!(!error.message.contains("SECRET") && error.message.contains(masked), "{error}");

    conn.call_with_urls(create("F", url_module(url)), read(&[(url, Ok(VEHICLE_FOM.as_bytes()))])).unwrap();
    let observer = rti.join("F", "Observer");
    let class = observer.subscribe("HLAmanager.HLAfederation", &["HLAFOMmoduleDesignatorList"]);
    let discovery: proto::DiscoverObjectInstance = observer.expect();
    observer.call_ok(proto::RequestInstanceAttributeValueUpdateRequest {
        object_instance: discovery.object_instance,
        attributes: Some(observer.attribute_set(class, &["HLAFOMmoduleDesignatorList"])),
        user_supplied_tag: Bytes::new(),
    });
    let update: proto::ReflectAttributeValues = observer.expect();
    let values = attribute_values_of(update.attribute_values.as_ref().unwrap());
    let list = values.values().next().expect("the designator list");
    assert!(holds(list, &utf16(masked)), "{list:?}");
    assert!(!holds(list, &utf16("SECRET")), "{list:?}");
}
