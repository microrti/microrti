//! The text output: aligned tables for lists, `key: value` blocks for records, and attribute or
//! parameter values decoded.

use std::borrow::Cow;

use microrti_admin_proto::v1;
use microrti_encoding::fom::Value;

use super::json::Node;
use crate::output::printable;

/// A column of a table: its header and the path of keys to the value in each item.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    /// The header, in capitals by convention.
    pub header: &'static str,
    /// The keys that lead from an item to the value.
    pub path: &'static [&'static str],
}

/// A column whose value sits at `path`.
pub const fn column(header: &'static str, path: &'static [&'static str]) -> Column {
    Column { header, path }
}

/// Whether `node` is a value of the API, the message `Value`: `raw` (hex octets) with `decoded` or
/// `error`, and nothing else.
pub fn is_value(node: &Node) -> bool {
    node.get("raw").is_some_and(|raw| raw.as_str().is_some())
        && (node.get("decoded").is_some() || node.get("error").is_some())
        && node.as_object().is_some_and(|entries| {
            entries.iter().all(|(key, _)| matches!(key.as_str(), "raw" | "decoded" | "error"))
        })
}

/// A value of the API as text: decoded when the server could decode it, in the notation of the FOM
/// codec (`"text"`, `Cola(101)`, `{EntreeOk: true, ...}`); otherwise the octets and the reason. The
/// decoded value is the message `HlaValue`, read exactly (integers of 64 bits included).
pub fn value_text(value: &Node) -> String {
    let decoded = value.field("decoded");
    if !decoded.is_null() {
        return serde_json::from_str::<v1::HlaValue>(&decoded.to_json())
            .ok()
            .and_then(|message| Value::try_from(&message).ok())
            .map_or_else(|| decoded.to_json(), |value| value.to_string());
    }
    let raw = value.field("raw").as_str().unwrap_or_default();
    match value.field("error").as_str() {
        Some(error) => format!("0x{raw} ({error})"),
        None => format!("0x{raw}"),
    }
}

/// The one member of a message that wraps a single value: a logical time (`{"integer": "10"}`), the
/// value of a setting (`{"text": "info"}`, `{"texts": {"items": [...]}}`), the registrant of an object
/// (`{"rti": true}`, `{"federate": {...}}`). Shown as the value it wraps.
fn wrapped(node: &Node) -> Option<String> {
    let [(key, inner)] = node.as_object()? else { return None };
    Some(match key.as_str() {
        "integer" | "float" | "number" | "text" | "flag" => cell(inner),
        "texts" => cell(inner.field("items")),
        "map" => cell(inner.field("entries")),
        "rti" => "rti".into(),
        "federate" => cell(inner),
        _ => return None,
    })
}

/// Whether an entry says nothing on one line: an empty map or list.
fn empty(node: &Node) -> bool {
    match node {
        Node::Array(items) => items.is_empty(),
        Node::Object(entries) => entries.is_empty(),
        _ => false,
    }
}

/// A value in a table cell or after `key: `: on one line, `-` for `null`, absent and empty.
pub fn cell(node: &Node) -> String {
    match node {
        Node::Null => "-".into(),
        Node::Array(items) if items.is_empty() => "-".into(),
        Node::Array(items) => items.iter().map(cell).collect::<Vec<_>>().join(", "),
        Node::Object(_) if is_value(node) => value_text(node),
        Node::Object(_) if wrapped(node).is_some() => wrapped(node).unwrap_or_default(),
        Node::Object(entries) => {
            if let (Some(name), Some(handle)) = (node.get("name"), node.get("handle"))
                && name.is_scalar()
                && handle.is_scalar()
            {
                return format!("{} ({})", cell(name), cell(handle));
            }
            if entries.is_empty() {
                return "-".into();
            }
            entries
                .iter()
                // Maps and lists with nothing in them (the `values` of an interaction...) say nothing.
                .filter(|(_, value)| !empty(value))
                .filter_map(|(key, value)| match tag_of(key, value) {
                    // An empty tag says nothing on one line, as in the traffic stream.
                    Some(tag) => tag.map(|tag| format!("{key}={tag}")),
                    None => Some(format!("{key}={}", cell(value))),
                })
                .collect::<Vec<_>>()
                .join(" ")
        }
        scalar => scalar.to_string(),
    }
}

/// An aligned table: a header line, then one line per item. Columns are separated by two spaces; the
/// last one is not padded.
pub fn table(columns: &[Column], items: &[Node]) -> Vec<String> {
    let rows: Vec<Vec<String>> =
        std::iter::once(columns.iter().map(|column| column.header.to_owned()).collect())
            .chain(items.iter().map(|item| columns.iter().map(|column| cell(item.at(column.path))).collect()))
            .collect();
    align(&rows)
}

/// Rows of cells, aligned as they are printed.
pub fn align(rows: &[Vec<String>]) -> Vec<String> {
    let rows: Vec<Vec<Cow<'_, str>>> =
        rows.iter().map(|row| row.iter().map(|text| printable(text)).collect()).collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|index| {
            rows.iter().filter_map(|row| row.get(index)).map(|text| text.chars().count()).max().unwrap_or(0)
        })
        .collect();
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (index, text) in row.iter().enumerate() {
                if index + 1 == row.len() {
                    line.push_str(text);
                } else {
                    let padding = widths[index] - text.chars().count();
                    line.push_str(text);
                    line.push_str(&" ".repeat(padding + 2));
                }
            }
            line
        })
        .collect()
}

/// A record as `key: value` lines, in the order of the server. Nested objects are indented blocks;
/// arrays of objects are indented tables with a column per key.
pub fn record(node: &Node) -> Vec<String> {
    let mut lines = Vec::new();
    record_into(node, 0, &mut lines);
    lines
}

fn record_into(node: &Node, indent: usize, lines: &mut Vec<String>) {
    let pad = " ".repeat(indent);
    let Some(entries) = node.as_object() else {
        lines.push(format!("{pad}{}", cell(node)));
        return;
    };
    for (key, value) in entries {
        match value {
            Node::Object(inner) if !inner.is_empty() && !inline(value) && wrapped(value).is_none() => {
                lines.push(format!("{pad}{key}:"));
                record_into(value, indent + 2, lines);
            }
            Node::Array(items)
                if items
                    .iter()
                    .any(|item| item.as_object().is_some_and(|o| !o.is_empty()) && !inline(item)) =>
            {
                lines.push(format!("{pad}{key}:"));
                let rows = generic_table(items);
                lines.extend(rows.into_iter().map(|row| format!("{pad}  {row}")));
            }
            _ => {
                let shown = match tag_of(key, value) {
                    Some(tag) => tag.unwrap_or_else(|| "-".into()),
                    None => cell(value),
                };
                lines.push(format!("{pad}{key}: {shown}"));
            }
        }
    }
}

/// A user-supplied tag, which the API gives in hex under the key `tag` (traffic, trace, synchronization
/// points), read as [`tag_text`] reads it: `Some(None)` when it is empty, `None` when this is no tag.
fn tag_of(key: &str, value: &Node) -> Option<Option<String>> {
    (key == "tag").then(|| value.as_str().map(tag_text))?
}

/// Whether an object reads well on one line without losing anything: a value, a wrapper of one value,
/// or a reference that is only `{handle, name}`.
fn inline(node: &Node) -> bool {
    is_value(node)
        || wrapped(node).is_some()
        || node.as_object().is_some_and(|entries| {
            entries.len() == 2
                && node.get("name").is_some_and(Node::is_scalar)
                && node.get("handle").is_some_and(Node::is_scalar)
        })
}

/// A table of objects with a column per key, in the order the keys first appear.
pub fn generic_table(items: &[Node]) -> Vec<String> {
    let mut keys: Vec<&str> = Vec::new();
    for item in items {
        for (key, _) in item.as_object().unwrap_or_default() {
            if !keys.contains(&key.as_str()) {
                keys.push(key);
            }
        }
    }
    let header = keys.iter().map(|key| key.to_ascii_uppercase()).collect();
    let rows: Vec<Vec<String>> = std::iter::once(header)
        .chain(items.iter().map(|item| keys.iter().map(|key| cell(item.field(key))).collect()))
        .collect();
    align(&rows)
}

/// Octets given in hex as text: quoted when they are printable UTF-8, `0x...` otherwise, nothing when
/// empty.
pub fn tag_text(hex: &str) -> Option<String> {
    if hex.is_empty() {
        return None;
    }
    let octets: Option<Vec<u8>> = (0..hex.len())
        .step_by(2)
        .map(|index| hex.get(index..index + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()))
        .collect();
    match octets.and_then(|octets| String::from_utf8(octets).ok()) {
        Some(text) if !text.chars().any(char::is_control) => Some(format!("{text:?}")),
        _ => Some(format!("0x{hex}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(text: &str) -> Node {
        Node::parse(text).unwrap()
    }

    #[test]
    fn values_are_shown_decoded_or_as_octets_with_the_reason() {
        // The decoded value is the message `HlaValue` in ProtoJSON.
        let soda = node(r#"{"raw":"00000065","decoded":{"enumerator":{"name":"Cola","int32":101}}}"#);
        assert_eq!(value_text(&soda), "Cola(101)");
        let record = node(
            r#"{"raw":"01","decoded":{"record":{"fields":[{"name":"EntreeOk","value":{"boolean":true}},
                {"name":"Veggy1Ok","value":{"boolean":false}}]}}}"#,
        );
        assert_eq!(value_text(&record), "{EntreeOk: true, Veggy1Ok: false}");
        let text = node(r#"{"raw":"00","decoded":{"text":"lunch is ready"}}"#);
        assert_eq!(value_text(&text), "\"lunch is ready\"");
        let raw = node(r#"{"raw":"0a0b","error":"2 octets left over"}"#);
        assert_eq!(value_text(&raw), "0x0a0b (2 octets left over)");
        assert_eq!(cell(&raw), "0x0a0b (2 octets left over)");
        // Integers of 32 bits come as numbers; those of 64 bits as decimal digits, exact beyond 2^53. All
        // are shown as numbers.
        let ticks = node(r#"{"raw":"fffffff9","decoded":{"int32":-7}}"#);
        assert_eq!(value_text(&ticks), "-7");
        let cups = node(r#"{"raw":"ffffffff","decoded":{"uint32":4294967295}}"#);
        assert_eq!(value_text(&cups), "4294967295");
        let now = node(r#"{"raw":"0020000000000001","decoded":{"int64":"9007199254740993"}}"#);
        assert_eq!(value_text(&now), "9007199254740993");
        let top = node(r#"{"raw":"ffffffffffffffff","decoded":{"uint64":"18446744073709551615"}}"#);
        assert_eq!(value_text(&top), "18446744073709551615");
        let far = r#"{"raw":"0020000000000001","decoded":{"enumerator":{"name":"Far","uint64":"9007199254740993"}}}"#;
        assert_eq!(value_text(&node(far)), "Far(9007199254740993)");
        // What is no value of the codec is shown as the server wrote it.
        let odd = node(r#"{"raw":"00","decoded":{"octet":300}}"#);
        assert_eq!(value_text(&odd), r#"{"octet":300}"#);
    }

    #[test]
    fn wrappers_of_one_value_show_the_value() {
        assert_eq!(cell(&node(r#"{"integer":"9007199254740993"}"#)), "9007199254740993");
        assert_eq!(cell(&node(r#"{"float":0.5}"#)), "0.5");
        assert_eq!(cell(&node(r#"{"text":"info"}"#)), "info");
        assert_eq!(cell(&node(r#"{"number":45.0}"#)), "45.0");
        assert_eq!(cell(&node(r#"{"flag":true}"#)), "true");
        assert_eq!(cell(&node(r#"{"texts":{"items":["a","b"]}}"#)), "a, b");
        assert_eq!(cell(&node(r#"{"map":{"entries":{"Lunch":"<redacted>"}}}"#)), "Lunch=<redacted>");
        assert_eq!(cell(&node(r#"{"rti":true}"#)), "rti");
        assert_eq!(cell(&node(r#"{"federate":{"handle":1,"name":"A"}}"#)), "A (1)");
        assert_eq!(
            record(&node(r#"{"logical_time":{"integer":"10"},"galt":null}"#)),
            ["logical_time: 10", "galt: -"]
        );
        // Any other object of one member is not a wrapper.
        assert_eq!(cell(&node(r#"{"kind":"tar"}"#)), "kind=tar");
    }

    #[test]
    fn cells_are_one_line() {
        assert_eq!(cell(&Node::Null), "-");
        assert_eq!(cell(&node("[]")), "-");
        assert_eq!(cell(&node("[1,2]")), "1, 2");
        assert_eq!(cell(&node(r#"{"handle":2,"name":"Waiter"}"#)), "Waiter (2)");
        assert_eq!(cell(&node(r#"{"kind":"tar","time":{"integer":"12"}}"#)), "kind=tar time=12");
        assert_eq!(
            cell(&node(r#"{"kind":"tar","values":{},"parameters":{}}"#)),
            "kind=tar",
            "empty maps say nothing"
        );
        assert_eq!(cell(&node(r#""text""#)), "text");
    }

    #[test]
    fn tables_are_aligned() {
        let items =
            [node(r#"{"name":"Restaurant","federates":3}"#), node(r#"{"name":"Chat","federates":12}"#)];
        let lines = table(&[column("NAME", &["name"]), column("FEDERATES", &["federates"])], &items);
        assert_eq!(lines, ["NAME        FEDERATES", "Restaurant  3", "Chat        12"]);
    }

    #[test]
    fn records_keep_the_order_and_indent_what_nests() {
        let server = node(
            r#"{"name":"microrti","version":"0.6.0","commit":null,
                "listeners":[{"transport":"tcp","endpoint":"tcp://127.0.0.1:15164"},
                             {"transport":"admin","endpoint":"http://127.0.0.1:15170"}],
                "counts":{"sessions":3,"federates":2},
                "federate":{"handle":2,"name":"Waiter"},"modules":["a.xml","b.xml"],"empty":[],
                "dimensions":[{"handle":1,"name":"Table","upper_bound":10}]}"#,
        );
        assert_eq!(
            record(&server),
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
                "federate: Waiter (2)",
                "modules: a.xml, b.xml",
                "empty: -",
                "dimensions:",
                "  HANDLE  NAME   UPPER_BOUND",
                "  1       Table  10",
            ]
        );
    }

    #[test]
    fn a_tag_reads_the_same_in_a_record_and_on_one_line() {
        let call = node(
            r#"{"object":{"handle":"101","class":"Food.Drink.Soda"},"tag":"726f756e642033","values":{},"parameters":{}}"#,
        );
        assert_eq!(cell(&call), r#"object=handle=101 class=Food.Drink.Soda tag="round 3""#);
        let binary = node(r#"{"tag":"00ff","label":"go"}"#);
        assert_eq!(cell(&binary), "tag=0x00ff label=go");
        assert_eq!(record(&binary), ["tag: 0x00ff", "label: go"]);
        let empty = node(r#"{"tag":"","label":"go"}"#);
        assert_eq!(cell(&empty), "label=go", "an empty tag is left out on one line");
        assert_eq!(record(&empty), ["tag: -", "label: go"]);
        assert_eq!(record(&node(r#"{"tag":"676f"}"#)), [r#"tag: "go""#]);
        // Only the key `tag` is a tag.
        assert_eq!(cell(&node(r#"{"raw_tag":"676f"}"#)), "raw_tag=676f");
    }

    #[test]
    fn tags_are_text_when_they_can_be() {
        assert_eq!(tag_text(""), None);
        assert_eq!(tag_text("726f756e642033").as_deref(), Some("\"round 3\""));
        assert_eq!(tag_text("00ff").as_deref(), Some("0x00ff"));
        assert_eq!(tag_text("abc").as_deref(), Some("0xabc"));
    }
}
