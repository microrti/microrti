//! `GET /v1/openapi.json`: an OpenAPI 3.1 document of the whole API, built from the table of operations the
//! router is built from, so that the two cannot differ. Each operation carries `x-role` (the role it
//! needs) and `x-available` (false for an operation this version declares but does not serve: it answers
//! `501 not_implemented`).

use serde_json::{Map, Value, json};

use super::access::Role;
use super::events::EventKind;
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
                never joins a federation execution. Every JSON response but /healthz, this document and the \
                errors is an envelope {as_of, revision, data}. Errors are {error: {code, message, hint}}.",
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
                        Without any token configured, the listener is on a loopback address and needs none.",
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
    let error = |description: &str| json!({ "description": description, "content": { "application/json": { "schema": schema_ref("Error") } } });
    if route.body.is_some() || !route.params.is_empty() || !path_parameters(route.path).is_empty() {
        responses.insert("400".to_owned(), error("bad_request, invalid_parameter"));
    }
    if route.role.is_some() {
        responses.insert("401".to_owned(), error("unauthenticated: no token, or not a valid one"));
    }
    responses
        .insert("403".to_owned(), error("forbidden (the token gives too low a role), origin_not_allowed"));
    if !path_parameters(route.path).is_empty() {
        responses.insert("404".to_owned(), error("not found"));
    }
    responses
        .insert("429".to_owned(), error("rate_limited: more than 50 requests per second from one address"));
    if !route.available() {
        responses.insert("501".to_owned(), error("not_implemented by this version of the server"));
    }
    let mut operation = json!({
        "operationId": route.id,
        "summary": route.summary,
        "tags": [route.tag],
        "parameters": parameters,
        "responses": responses,
        "x-role": route.role.map_or("none", Role::as_str),
        "x-available": route.available(),
    });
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
        "object" => "The handle of the object instance.",
        "id" => "The session id: 16 lowercase hexadecimal digits.",
        "seq" => "The sequence number of the event.",
        "index" => "The position of the module in merge order, from 0.",
        _ => "",
    }
}

fn schema_ref(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

fn enveloped(data: Value) -> Value {
    json!({
        "type": "object",
        "required": ["as_of", "revision", "data"],
        "properties": {
            "as_of": { "type": "string", "format": "date-time" },
            "revision": { "type": "integer" },
            "data": data,
        },
    })
}

fn success(answer: Answer) -> (&'static str, Value) {
    let json_content = |schema: Value| json!({ "application/json": { "schema": schema } });
    match answer {
        Answer::Data(name) => {
            ("200", json!({ "description": "OK", "content": json_content(enveloped(schema_ref(name))) }))
        }
        Answer::Accepted(name) => (
            "202",
            json!({ "description": "Accepted", "content": json_content(enveloped(schema_ref(name))) }),
        ),
        Answer::List(name) => (
            "200",
            json!({
                "description": "One page",
                "content": json_content(enveloped(json!({
                    "type": "object",
                    "required": ["items", "next_cursor", "total"],
                    "properties": {
                        "items": { "type": "array", "items": schema_ref(name) },
                        "next_cursor": { "type": ["string", "null"] },
                        "total": { "type": "integer" },
                    },
                }))),
            }),
        ),
        Answer::Plain(name) => {
            ("200", json!({ "description": "OK", "content": json_content(schema_ref(name)) }))
        }
        Answer::Stream(name) => (
            "200",
            json!({
                "description": "A stream: Server-Sent Events (id, event, data lines), or JSON lines with \
                    Accept: application/x-ndjson. Records lost to a slow reader are reported as \
                    {\"kind\": \"dropped\", \"count\": n}.",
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
                    "application/json": { "schema": enveloped(schema_ref(name)) },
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

/// An object schema with these properties, all required.
fn object(properties: Value) -> Value {
    let required: Vec<String> =
        properties.as_object().map(|map| map.keys().cloned().collect()).unwrap_or_default();
    json!({ "type": "object", "required": required, "properties": properties })
}

/// A resource this version does not serve yet: described by the contract, in docs/ADMIN-API.md.
fn later(section: &str) -> Value {
    json!({ "type": "object", "description": format!("See docs/ADMIN-API.md, {section}.") })
}

fn schemas() -> Value {
    let nullable_string = json!({ "type": ["string", "null"] });
    let kinds: Vec<&str> = EventKind::ALL.iter().map(|kind| kind.as_str()).collect();
    json!({
        "Error": object(json!({
            "error": object(json!({
                "code": { "type": "string" },
                "message": { "type": "string" },
                "hint": nullable_string,
            })),
        })),
        "Health": object(json!({ "status": { "const": "ok" } })),
        "OpenApi": { "type": "object", "description": "This document." },
        "Listener": object(json!({
            "transport": { "enum": ["tcp", "tls", "ws", "wss", "admin", "admin-tls"] },
            "endpoint": { "type": "string" },
        })),
        "Server": object(json!({
            "name": { "type": "string" },
            "version": { "type": "string" },
            "commit": nullable_string,
            "started_at": { "type": "string", "format": "date-time" },
            "uptime_seconds": { "type": "number" },
            "listeners": { "type": "array", "items": schema_ref("Listener") },
            "authorization": object(json!({ "enabled": { "type": "boolean" }, "authorizer": { "type": "string" } })),
            "counts": object(json!({
                "sessions": { "type": "integer" }, "connected": { "type": "integer" },
                "federates": { "type": "integer" }, "federations": { "type": "integer" },
            })),
            "totals": object(json!({
                "sessions_opened": { "type": "integer" }, "sessions_lost": { "type": "integer" },
                "calls": { "type": "integer" }, "callbacks": { "type": "integer" },
            })),
            "log_level": { "type": "string" },
            "license": { "type": "string" },
        })),
        "Settings": object(json!({
            "rid_file": nullable_string,
            "settings": { "type": "array", "items": object(json!({
                "key": { "type": "string" },
                "value": {},
                "source": { "enum": ["default", "rid", "environment", "command_line", "api"] },
                "runtime_changeable": { "type": "boolean" },
            })) },
        })),
        "Environment": object(json!({
            "host": object(json!({
                "name": { "type": "string" }, "os": { "type": "string" }, "arch": { "type": "string" },
                "cpus": { "type": "integer" }, "memory_bytes": { "type": ["integer", "null"] },
                "addresses": { "type": "array", "items": { "type": "string" } },
            })),
            "process": object(json!({
                "pid": { "type": "integer" }, "executable": nullable_string, "working_directory": nullable_string,
                "user": nullable_string, "resident_memory_bytes": { "type": ["integer", "null"] },
            })),
            "build": object(json!({
                "rustc": nullable_string, "target": { "type": "string" },
                "features": { "type": "array", "items": { "type": "string" } },
            })),
        })),
        "LogFilter": object(json!({ "filter": { "type": "string", "description": "The syntax of RUST_LOG." } })),
        "Shutdown": { "type": "object", "properties": { "grace_seconds": { "type": "number", "minimum": 0, "maximum": 3600 } } },
        "ShuttingDown": object(json!({ "shutting_down": { "const": true } })),
        "Event": object(json!({
            "seq": { "type": "integer" },
            "time": { "type": "string", "format": "date-time" },
            "level": { "enum": ["info", "warn", "error"] },
            "kind": { "enum": kinds },
            "message": { "type": "string" },
            "host": nullable_string,
            "session": { "type": ["string", "null"], "pattern": "^[0-9a-f]{16}$" },
            "federation": nullable_string,
            "federate": { "oneOf": [ { "type": "null" }, object(json!({ "handle": { "type": ["integer", "null"] }, "name": { "type": "string" } })) ] },
            "details": { "type": "object" },
            "hint": nullable_string,
        })),
        "Dropped": object(json!({ "kind": { "const": "dropped" }, "count": { "type": "integer" } })),
        "Authorization": later("3.1"),
        "Dump": later("3.1"),
        "Session": later("3.3"),
        "SessionDetail": later("3.3"),
        "Closed": later("3.3"),
        "FederationSummary": later("3.4"),
        "Federation": later("3.4"),
        "Destroyed": later("3.4"),
        "Fdd": later("3.4"),
        "FomModule": later("3.4"),
        "TimeRow": later("3.4"),
        "SyncPoint": later("3.4"),
        "ObjectSummary": later("3.4"),
        "Object": later("3.4"),
        "LostFederate": later("3.4"),
        "DiagnosticReport": later("3.4"),
        "Traffic": later("3.4"),
        "FederateSummary": later("3.5"),
        "Federate": later("3.5"),
        "Declarations": later("3.5"),
        "Ddm": later("3.5"),
        "KnownObject": later("3.5"),
        "Performance": later("3.5"),
        "ServiceException": later("3.5"),
        "Trace": later("3.5"),
        "TraceRecord": later("3.5"),
        "Resign": later("3.5"),
        "Resigned": later("3.5"),
    })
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
            assert_eq!(operation["x-available"], route.available());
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
        let mut ids: Vec<&str> = ROUTES.iter().map(|route| route.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), ROUTES.len(), "operation ids are unique");
    }
}
