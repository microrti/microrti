//! Compiles the schema of the administration API with `protox` (no system `protoc` needed): `prost` types,
//! `pbjson` serde implementations that write and read ProtoJSON, the JSON mapping of protobuf, and the
//! JSON Schema of every message in its ProtoJSON form, for the OpenAPI document of the server.

use std::collections::BTreeMap;
use std::path::PathBuf;

use prost::Message;
use prost_types::field_descriptor_proto::{Label, Type};
use prost_types::{DescriptorProto, EnumDescriptorProto, FieldDescriptorProto, FileDescriptorProto};
use serde_json::{Map, Value, json};

const PACKAGE: &str = "microrti.admin.v1";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("proto");
    let dir = root.join("microrti/admin/v1");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "proto") {
            println!("cargo:rerun-if-changed={}", path.display());
            files.push(path);
        }
    }
    files.sort();
    let descriptors = protox::compile(&files, [&root])?;
    let encoded = descriptors.encode_to_vec();
    let out = PathBuf::from(std::env::var("OUT_DIR")?);
    std::fs::write(out.join("descriptors.bin"), &encoded)?;
    let mut schemas = Map::new();
    for file in descriptors.file.iter().filter(|file| file.package() == PACKAGE) {
        json_schemas(file, &mut schemas);
    }
    std::fs::write(out.join("schemas.json"), serde_json::to_string(&Value::Object(schemas))?)?;
    // Maps are written in key order, so that a response does not change between two runs.
    prost_build::Config::new().btree_map(["."]).compile_fds(descriptors)?;
    pbjson_build::Builder::new()
        .register_descriptors(&encoded)?
        // The names of the schema (`logical_time`), not lowerCamelCase, and every field, zeros included:
        // both are options of the ProtoJSON writer, and every ProtoJSON reader accepts the result.
        // pbjson 0.9 writes a `double` that is not finite as `null`, not as "NaN" or "Infinity"
        // (influxdata/pbjson#106, fix proposed in influxdata/pbjson#165): a known issue of the API until
        // a release of pbjson has the fix (see values.proto).
        .preserve_proto_field_names()
        .emit_fields()
        .btree_map(["."])
        .build(&[".microrti.admin.v1"])?;
    Ok(())
}

/// The comments of a file, by the path of the element they precede (see `SourceCodeInfo`).
fn comments(file: &FileDescriptorProto) -> BTreeMap<Vec<i32>, String> {
    let mut found = BTreeMap::new();
    for location in file.source_code_info.iter().flat_map(|info| &info.location) {
        let text = location.leading_comments().trim();
        if !text.is_empty() {
            let text: Vec<&str> = text.lines().map(str::trim).collect();
            found.insert(location.path.clone(), text.join(" "));
        }
    }
    found
}

/// The name a schema of the OpenAPI document gives a message or an enumeration: its name inside the
/// package, `TimeRow.State` for a nested one.
fn schema_name(full: &str) -> String {
    full.trim_start_matches('.').trim_start_matches(PACKAGE).trim_start_matches('.').to_owned()
}

fn reference(full: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{}", schema_name(full)) })
}

fn json_schemas(file: &FileDescriptorProto, schemas: &mut Map<String, Value>) {
    let comments = comments(file);
    for (index, message) in file.message_type.iter().enumerate() {
        message_schema(message, PACKAGE, &[4, index as i32], &comments, schemas);
    }
    for (index, enumeration) in file.enum_type.iter().enumerate() {
        enum_schema(enumeration, PACKAGE, &[5, index as i32], &comments, schemas);
    }
}

fn described(mut schema: Value, comments: &BTreeMap<Vec<i32>, String>, path: &[i32]) -> Value {
    if let (Some(text), Value::Object(map)) = (comments.get(path), &mut schema) {
        map.insert("description".to_owned(), Value::from(text.clone()));
    }
    schema
}

fn enum_schema(
    enumeration: &EnumDescriptorProto,
    scope: &str,
    path: &[i32],
    comments: &BTreeMap<Vec<i32>, String>,
    schemas: &mut Map<String, Value>,
) {
    let full = format!("{scope}.{}", enumeration.name());
    let values: Vec<&str> = enumeration.value.iter().map(|value| value.name()).collect();
    let schema = described(json!({ "type": "string", "enum": values }), comments, path);
    schemas.insert(schema_name(&full), schema);
}

/// The JSON form of a field in ProtoJSON: integers of 64 bits are strings of decimal digits.
fn field_type(field: &FieldDescriptorProto, maps: &BTreeMap<String, (Value, Value)>) -> Value {
    let single = match field.r#type() {
        Type::Double | Type::Float => json!({ "type": "number" }),
        Type::Int32 | Type::Sint32 | Type::Sfixed32 => json!({ "type": "integer", "format": "int32" }),
        Type::Uint32 | Type::Fixed32 => {
            json!({ "type": "integer", "minimum": 0, "maximum": 4_294_967_295_u64 })
        }
        Type::Int64 | Type::Sint64 | Type::Sfixed64 => {
            json!({ "type": "string", "format": "int64", "pattern": "^-?[0-9]+$" })
        }
        Type::Uint64 | Type::Fixed64 => {
            json!({ "type": "string", "format": "uint64", "pattern": "^[0-9]+$" })
        }
        Type::Bool => json!({ "type": "boolean" }),
        Type::String => json!({ "type": "string" }),
        Type::Bytes => json!({ "type": "string", "contentEncoding": "base64" }),
        Type::Enum => reference(field.type_name()),
        Type::Message | Type::Group => match maps.get(field.type_name()) {
            Some((_, value)) if field.label() == Label::Repeated => {
                return json!({ "type": "object", "additionalProperties": value });
            }
            _ => reference(field.type_name()),
        },
    };
    if field.label() == Label::Repeated { json!({ "type": "array", "items": single }) } else { single }
}

fn message_schema(
    message: &DescriptorProto,
    scope: &str,
    path: &[i32],
    comments: &BTreeMap<Vec<i32>, String>,
    schemas: &mut Map<String, Value>,
) {
    let full = format!("{scope}.{}", message.name());
    // The entries of the map fields, which are messages of their own in the descriptors.
    let mut maps = BTreeMap::new();
    for nested in &message.nested_type {
        if nested.options.as_ref().is_some_and(|options| options.map_entry()) {
            let value = nested.field.iter().find(|field| field.number() == 2);
            let value = value.map(|field| field_type(field, &BTreeMap::new())).unwrap_or(json!({}));
            maps.insert(format!(".{full}.{}", nested.name()), (json!({ "type": "string" }), value));
        }
    }
    let mut properties = Map::new();
    let mut required = Vec::new();
    let mut members: BTreeMap<i32, Vec<String>> = BTreeMap::new();
    for (index, field) in message.field.iter().enumerate() {
        let mut path = path.to_vec();
        path.extend([2, index as i32]);
        let schema = described(field_type(field, &maps), comments, &path);
        properties.insert(field.name().to_owned(), schema);
        let presence = field.proto3_optional()
            || field.oneof_index.is_some()
            || (field.r#type() == Type::Message && field.label() != Label::Repeated);
        if !presence {
            required.push(field.name().to_owned());
        }
        if let Some(oneof) = field.oneof_index
            && !field.proto3_optional()
        {
            members.entry(oneof).or_default().push(field.name().to_owned());
        }
    }
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    });
    if !members.is_empty() {
        // At most one member of each oneof is present: said in `x-oneof`, one entry per oneof.
        let notes: Vec<String> =
            members.values().map(|names| format!("at most one of {}", names.join(", "))).collect();
        if let Value::Object(map) = &mut schema {
            map.insert("x-oneof".to_owned(), Value::from(notes));
        }
    }
    schemas.insert(schema_name(&full), described(schema, comments, path));
    for (index, nested) in message.nested_type.iter().enumerate() {
        if !nested.options.as_ref().is_some_and(|options| options.map_entry()) {
            let mut nested_path = path.to_vec();
            nested_path.extend([3, index as i32]);
            message_schema(nested, &full, &nested_path, comments, schemas);
        }
    }
    for (index, enumeration) in message.enum_type.iter().enumerate() {
        let mut nested_path = path.to_vec();
        nested_path.extend([4, index as i32]);
        enum_schema(enumeration, &full, &nested_path, comments, schemas);
    }
}
