//! `GET /v1/openapi.json`: an OpenAPI 3.1 document of the whole API, built from the table of operations the
//! router is built from, so that the two cannot differ. Each operation carries `x-role`, the role it
//! needs.

use serde_json::{Map, Value, json};

use super::access::Role;
use super::routes::{Answer, In, ROUTES, Route};

/// The document.
pub(crate) fn document() -> Value {
    let mut paths = Map::new();
    for route in ROUTES {
        let entry = paths.entry(route.path.to_owned()).or_insert_with(|| json!({}));
        if let Value::Object(methods) = entry {
            methods.insert(route.method.as_str().to_ascii_lowercase(), operation(route));
        }
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "MicroRTI administration API",
            "version": "1",
            "description": "Reads the state of a MicroRTI server and acts on it. The API is not a federate: it \
                never joins a federation execution. Every JSON document is ProtoJSON, the JSON mapping of \
                protobuf, of a message of the schema microrti.admin.v1 (the crate microrti-admin-proto): the \
                field names of the schema, integers of 64 bits as strings of decimal digits, every field \
                without presence written, a field with presence absent when it has no value. Every JSON \
                response but /healthz, this document, the errors and the streams is an envelope {as_of, \
                revision, data} (the …Response messages). Errors are {error: {code, message, hint, command}} \
                (ErrorBody).",
            "license": { "name": "Apache-2.0", "identifier": "Apache-2.0" },
            "x-server-version": env!("CARGO_PKG_VERSION"),
        },
        "security": [ { "bearer": [] } ],
        "paths": paths,
        "components": {
            "securitySchemes": {
                "bearer": {
                    "type": "http",
                    "scheme": "bearer",
                    "description": "The reader token (every GET and stream) or the admin token (everything). \
                        A server whose settings give none generates an admin token at its start and leaves \
                        it in a file of its user.",
                },
            },
            "schemas": schemas(),
        },
    })
}

fn operation(route: &Route) -> Value {
    let mut parameters: Vec<Value> = path_parameters(route.path)
        .into_iter()
        .map(|name| {
            json!({
                "name": name, "in": "path", "required": true,
                "schema": { "type": "string" },
                "description": path_description(name),
            })
        })
        .collect();
    for param in route.params {
        parameters.push(json!({
            "name": param.name,
            "in": match param.location { In::Query => "query", In::Header => "header" },
            "required": false,
            "schema": { "type": param.kind },
            "description": param.description,
        }));
    }
    let mut responses = Map::new();
    let (status, success) = success(route.answer);
    responses.insert(status.to_owned(), success);
    let error = |description: &str| json!({ "description": description, "content": { "application/json": { "schema": schema_ref("ErrorBody") } } });
    if route.body.is_some() || !route.params.is_empty() || !path_parameters(route.path).is_empty() {
        responses.insert("400".to_owned(), error("bad_request, invalid_parameter"));
    }
    if route.role.is_some() {
        responses.insert("401".to_owned(), error("unauthenticated: no token, or not a valid one"));
    } else if route.body.is_some() {
        responses.insert("401".to_owned(), error("unauthenticated: the ticket is not a valid one"));
    }
    responses.insert(
        "403".to_owned(),
        error("forbidden (the token gives too low a role), origin_not_allowed, host_not_allowed"),
    );
    if !path_parameters(route.path).is_empty() || route.tag == "page" {
        responses.insert("404".to_owned(), error("not found"));
    }
    responses
        .insert("429".to_owned(), error("rate_limited: more than 50 requests per second from one address"));
    let mut operation = json!({
        "operationId": route.id,
        "summary": route.summary,
        "tags": [route.tag],
        "parameters": parameters,
        "responses": responses,
        "x-role": route.role.map_or("none", Role::as_str),
    });
    if matches!(route.id, "setLogFilter" | "shutdown") {
        operation["responses"]["501"] =
            error("not_implemented: the program that embeds the server gives no log control or stop handler");
    }
    if route.role.is_none() {
        operation["security"] = json!([]);
    }
    if let Some(body) = route.body {
        operation["requestBody"] = json!({
            "required": route.id != "shutdown",
            "content": { "application/json": { "schema": schema_ref(body) } },
        });
    }
    operation
}

/// The names of the `{...}` segments of a path.
pub(crate) fn path_parameters(path: &str) -> Vec<&str> {
    path.split('/').filter_map(|segment| segment.strip_prefix('{')?.strip_suffix('}')).collect()
}

fn path_description(name: &str) -> &'static str {
    match name {
        "federation" => "The name of the federation execution, percent-encoded.",
        "federate" => "The handle of the federate.",
        "object" => "The handle of the object instance, in decimal digits (JSON gives it as a string).",
        "id" => "The session id: 16 lowercase hexadecimal digits.",
        "seq" => "The sequence number of the event.",
        "rule" => "The number of the trace rule.",
        "index" => "The position of the module in merge order, from 0.",
        _ => "",
    }
}

fn schema_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn success(answer: Answer) -> (&'static str, Value) {
    let json_content = |schema: Value| json!({ "application/json": { "schema": schema } });
    let response = |name: &str| schema_ref(&format!("{name}Response"));
    match answer {
        Answer::Data(name) => {
            ("200", json!({ "description": "OK", "content": json_content(response(name)) }))
        }
        Answer::Accepted(name) => {
            ("202", json!({ "description": "Accepted", "content": json_content(response(name)) }))
        }
        Answer::List(name) => (
            "200",
            json!({ "description": "One page", "content": json_content(response(&format!("{name}Page"))) }),
        ),
        Answer::Plain(name) => {
            ("200", json!({ "description": "OK", "content": json_content(schema_ref(name)) }))
        }
        Answer::Stream(name) => (
            "200",
            json!({
                "description": "A stream: Server-Sent Events (id, event, data lines), or JSON lines with \
                    Accept: application/x-ndjson. Records lost to a slow reader are reported as \
                    {\"kind\": \"dropped\", \"count\": \"n\"} (Dropped).",
                "content": {
                    "text/event-stream": { "schema": { "type": "string" } },
                    "application/x-ndjson": { "schema": { "oneOf": [schema_ref(name), schema_ref("Dropped")] } },
                },
            }),
        ),
        Answer::DataOrXml(name) => (
            "200",
            json!({
                "description": "JSON, or XML with ?format=xml or Accept: application/xml",
                "content": {
                    "application/json": { "schema": response(name) },
                    "application/xml": { "schema": { "type": "string" } },
                },
            }),
        ),
        Answer::Xml => (
            "200",
            json!({ "description": "XML", "content": { "application/xml": { "schema": { "type": "string" } } } }),
        ),
    }
}

/// The schemas: every message and enumeration of the schema of the API, in their ProtoJSON form (built
/// with the crate `microrti-admin-proto` from its `.proto` files), and this document.
fn schemas() -> Value {
    let mut schemas: Map<String, Value> =
        serde_json::from_str(microrti_admin_proto::JSON_SCHEMAS).unwrap_or_default();
    schemas.insert("OpenApi".to_owned(), json!({ "type": "object", "description": "This document." }));
    Value::Object(schemas)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `$ref` of the document names a schema it defines.
    fn refs(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(target)) = map.get("$ref") {
                    found.push(target.clone());
                }
                map.values().for_each(|inner| refs(inner, found));
            }
            Value::Array(items) => items.iter().for_each(|inner| refs(inner, found)),
            _ => {}
        }
    }

    #[test]
    fn the_document_describes_every_route_and_resolves_every_reference() {
        let document = document();
        assert_eq!(document["openapi"], "3.1.0");
        for route in ROUTES {
            let operation = &document["paths"][route.path][route.method.as_str().to_ascii_lowercase()];
            assert_eq!(operation["operationId"], route.id, "{} {}", route.method, route.path);
            for name in path_parameters(route.path) {
                let declared = operation["parameters"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["name"] == name && p["in"] == "path");
                assert!(declared, "{} lacks the path parameter {name}", route.path);
            }
        }
        let mut found = Vec::new();
        refs(&document, &mut found);
        for target in found {
            let name = target.trim_start_matches("#/components/schemas/");
            assert!(document["components"]["schemas"].get(name).is_some(), "{target} is not defined");
        }
        // The schemas are those of the .proto files in their ProtoJSON form, with their comments.
        let schemas = &document["components"]["schemas"];
        let time_row = &schemas["TimeRow"];
        assert_eq!(time_row["properties"]["grants"]["type"], "string", "64 bits: decimal digits");
        assert_eq!(time_row["properties"]["handle"]["type"], "integer", "32 bits: a number");
        assert!(time_row["description"].as_str().is_some_and(|text| text.contains("/time")), "{time_row}");
        assert!(time_row["required"].as_array().unwrap().contains(&Value::from("regulating")));
        assert!(!time_row["required"].as_array().unwrap().contains(&Value::from("galt")), "with presence");
        assert_eq!(schemas["TimeRow.State"]["enum"], json!(["state_unspecified", "granted", "advancing"]));
        assert_eq!(
            document["paths"]["/v1/federations/{federation}/time"]["get"]["responses"]["200"]["content"]["application/json"]
                ["schema"]["$ref"],
            "#/components/schemas/TimeRowPageResponse"
        );
        let mut ids: Vec<&str> = ROUTES.iter().map(|route| route.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ROUTES.len(), "operation ids are unique");
    }
}
