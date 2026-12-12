//! The text output: aligned tables, `key: value` blocks in the order of the server, values decoded, the
//! FDD as a tree, notes for empty lists and further pages.

use crate::common;

use common::{ApiServer, Options, ok, ok_list, run};

#[test]
fn lists_are_aligned_tables_and_records_are_key_value_blocks() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/federations",
        ok_list(
            r#"[{"name":"Restaurant","time_representation":"HLAinteger64Time","federates":3,"created_at":"2026-12-08T09:00:00Z","created_by":null},
                {"name":"Chat","time_representation":"HLAfloat64Time","federates":12,"created_at":null,"created_by":null}]"#,
        ),
    );
    let output = run(&options.args(&["federations", "list"])).success();
    assert_eq!(
        output.lines(),
        [
            "NAME        TIME              FEDERATES  CREATED_AT",
            "Restaurant  HLAinteger64Time  3          2026-12-08T09:00:00Z",
            "Chat        HLAfloat64Time    12         -",
        ]
    );

    server.on(
        "GET",
        "/v1/server",
        ok(r#"{"name":"microrti","version":"0.6.0","commit":null,
              "listeners":[{"transport":"tcp","endpoint":"tcp://127.0.0.1:15164"},
                           {"transport":"admin","endpoint":"http://127.0.0.1:15170"}],
              "counts":{"sessions":3,"federates":2},"log_level":"info"}"#),
    );
    let output = run(&options.args(&["server", "info"])).success();
    assert_eq!(
        output.lines(),
        [
            "name: microrti",
            "version: 0.6.0",
            "commit: -",
            "listeners:",
            "  TRANSPORT  ENDPOINT",
            "  tcp        tcp://127.0.0.1:15164",
            "  admin      http://127.0.0.1:15170",
            "counts:",
            "  sessions: 3",
            "  federates: 2",
            "log_level: info",
        ]
    );
}

#[test]
fn an_empty_list_prints_nothing_and_says_so_on_the_standard_error() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/v1/federations", ok_list("[]"));
    let output = run(&options.args(&["federations", "list"])).success();
    assert_eq!((output.stdout.as_str(), output.stderr.trim()), ("", "no federation executions"));
    // As JSON, the list itself, and nothing on the standard error.
    let output = run(&options.args(&["--json", "federations", "list"])).success();
    // ProtoJSON: the field next_cursor of the last page is absent, never null.
    assert_eq!(output.json(), serde_json::json!({"items": [], "total": 0}));
    assert_eq!(output.stderr, "");
}

#[test]
fn a_page_says_how_to_get_the_next_one() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/events",
        ok(r#"{"items":[{"seq":17,"time":"2026-12-08T10:00:00Z","level":"warn","kind":"federate_lost",
                "message":"federate Cook lost","host":null,"session":"5f0c2a9b13d4e877","federation":"Restaurant",
                "federate":{"handle":4,"name":"Cook"},"details":{},"hint":null},
               {"seq":16,"time":"2026-12-08T09:59:00Z","level":"warn","kind":"access_refused",
                "message":"a request without a token","host":"192.0.2.7"}],
              "next_cursor":"c2","total":40}"#),
    );
    let output = run(&options.args(&["events", "--limit", "1"])).success();
    assert_eq!(
        output.lines(),
        [
            "SEQ  TIME                  LEVEL  KIND            HOST       FEDERATION  FEDERATE  MESSAGE",
            "17   2026-12-08T10:00:00Z  warn   federate_lost   -          Restaurant  Cook (4)  federate Cook lost",
            "16   2026-12-08T09:59:00Z  warn   access_refused  192.0.2.7  -           -         a request without a token",
        ]
    );
    assert_eq!(output.stderr.trim(), "2 of 40 shown; the next page: --cursor c2");
}

#[test]
fn an_object_shows_its_attribute_values_decoded() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/federations/Restaurant/objects/101",
        ok(r#"{"handle":"101","name":"HLAobjectInstance101","class":{"handle":7,"name":"Food.Drink.Soda"},
              "registered_by":{"federate":{"handle":2,"name":"Waiter"}},
              "attributes":[
                {"handle":1,"name":"Flavor","owner":2,"ownership":"owned","transportation":"HLAreliable","order":"Receive",
                 "last_value":{"value":{"raw":"00000065","decoded":{"enumerator":{"name":"Cola","int32":101}}},
                               "updated_at":"2026-12-08T10:00:01Z","producer":2,"timestamp":null}},
                {"handle":2,"name":"NumberCups","owner":2,"ownership":"owned","transportation":"HLAreliable","order":"Receive",
                 "last_value":{"value":{"raw":"0a0b","error":"2 octets, 4 expected"},
                               "updated_at":"2026-12-08T10:00:02Z","producer":2,"timestamp":{"integer":"10"}}},
                {"handle":3,"name":"Spare","owner":null,"ownership":"unowned","transportation":"HLAreliable","order":"Receive",
                 "last_value":null}],
              "known_by":[{"federate":3,"known_class":{"handle":6,"name":"Food.Drink"}}]}"#),
    );
    let output = run(&options.args(&["federation", "object", "Restaurant", "101"])).success();
    assert_eq!(
        output.lines(),
        [
            "handle: 101",
            "name: HLAobjectInstance101",
            "class: Food.Drink.Soda (7)",
            "registered_by: Waiter (2)",
            "attributes:",
            "  HANDLE  NAME        OWNER  OWNERSHIP  VALUE                          TIMESTAMP  PRODUCER  UPDATED_AT",
            "  1       Flavor      2      owned      Cola(101)                      -          2         2026-12-08T10:00:01Z",
            "  2       NumberCups  2      owned      0x0a0b (2 octets, 4 expected)  10         2         2026-12-08T10:00:02Z",
            "  3       Spare       -      unowned    -                              -          -         -",
            "known_by:",
            "  FEDERATE  KNOWN_CLASS",
            "  3         Food.Drink (6)",
        ]
    );
}

#[test]
fn the_fdd_is_a_tree_of_classes() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/federations/Restaurant/fom",
        ok(r#"{"object_classes":{"handle":1,"name":"HLAobjectRoot","qualified_name":"HLAobjectRoot",
                "attributes":[{"handle":1,"name":"HLAprivilegeToDeleteObject","data_type":"HLAtoken","order":"TimeStamp",
                               "transportation":"HLAreliable","update_type":"Static","update_rate":null}],
                "children":[{"handle":2,"name":"Food","qualified_name":"HLAobjectRoot.Food","attributes":[],
                             "children":[{"handle":3,"name":"Drink","qualified_name":"HLAobjectRoot.Food.Drink",
                               "attributes":[{"handle":2,"name":"NumberCups","data_type":"HLAinteger32BE","order":"Receive",
                                              "transportation":"HLAreliable","update_type":"Conditional","update_rate":null}],
                               "children":[]}]}]},
              "interaction_classes":[{"handle":1,"name":"HLAinteractionRoot","qualified_name":"HLAinteractionRoot",
                "parameters":[],"order":"Receive","transportation":"HLAreliable",
                "children":[{"handle":2,"name":"FoodServed","qualified_name":"HLAinteractionRoot.FoodServed",
                             "parameters":[{"handle":1,"name":"TimelinessOk","data_type":"HLAboolean"}],
                             "order":"Receive","transportation":"HLAreliable","children":[]}]}],
              "dimensions":[{"handle":1,"name":"Table","upper_bound":10}]}"#),
    );
    let output = run(&options.args(&["federation", "fom", "Restaurant"])).success();
    assert_eq!(
        output.lines(),
        [
            "object classes:",
            "  HLAobjectRoot (1)",
            "    - HLAprivilegeToDeleteObject (1): HLAtoken, HLAreliable, TimeStamp, Static",
            "    Food (2)",
            "      Drink (3)",
            "        - NumberCups (2): HLAinteger32BE, HLAreliable, Receive, Conditional",
            "interaction classes:",
            "  HLAinteractionRoot (1): HLAreliable, Receive",
            "    FoodServed (2): HLAreliable, Receive",
            "      - TimelinessOk (1): HLAboolean",
            "dimensions:",
            "  HANDLE  NAME   UPPER_BOUND",
            "  1       Table  10",
        ]
    );
}

#[test]
fn the_logical_time_of_the_federates_is_a_table() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/federations/Restaurant/time",
        ok_list(
            r#"[{"handle":1,"name":"Waiter","regulating":true,"constrained":true,"logical_time":{"integer":"10"},"lookahead":{"integer":"1"},
                 "galt":{"integer":"11"},"lits":{"integer":"12"},"state":"advancing","request":{"kind":"tar","time":{"integer":"12"}},"grants":"7",
                 "asynchronous_delivery":false,"queues":{"receive_order":0,"timestamp_order":0}},
                {"handle":2,"name":"Cook","regulating":false,"constrained":false,"logical_time":{"integer":"0"},
                 "state":"granted","grants":"0",
                 "asynchronous_delivery":false,"queues":{"receive_order":0,"timestamp_order":0}}]"#,
        ),
    );
    let output = run(&options.args(&["federation", "time", "Restaurant"])).success();
    assert_eq!(
        output.lines(),
        [
            "HANDLE  NAME    REG    CON    TIME  LOOKAHEAD  GALT  LITS  STATE      REQUEST  REQUESTED  GRANTS",
            "1       Waiter  true   true   10    1          11    12    advancing  tar      12         7",
            "2       Cook    false  false  0     -          -     -     granted    -        -          0",
        ]
    );
}

#[test]
fn actions_say_what_they_did() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("DELETE", "/v1/federations/Restaurant", ok(r#"{"destroyed":true,"resigned":[1,2]}"#));
    let output = run(&options.args(&[
        "federation",
        "destroy",
        "Restaurant",
        "--yes",
        "--force",
        "--resign-action",
        "no_action",
    ]))
    .success();
    assert_eq!(output.lines(), ["federation Restaurant destroyed", "resigned federates: 1, 2"]);
    server.on("POST", "/v1/federations/Restaurant/federates/2/resign", ok(r#"{"resigned":true}"#));
    let output = run(&options.args(&[
        "federate",
        "resign",
        "Restaurant",
        "2",
        "--resign-action",
        "no_action",
        "--yes",
    ]))
    .success();
    assert_eq!(output.lines(), ["federate 2 resigned from Restaurant"]);
    server.on("DELETE", "/v1/sessions/5f0c2a9b13d4e877", ok(r#"{"closed":true}"#));
    let output = run(&options.args(&["sessions", "close", "5f0c2a9b13d4e877", "--yes"])).success();
    assert_eq!(output.lines(), ["session 5f0c2a9b13d4e877 closed"]);
}
