//! `GET /v1/server/settings`: one row per effective setting, with its value as JSON and its source. Secrets
//! (the password, the tokens) are `"<redacted>"` when set, `"<generated>"` for the token the server
//! generated because the settings give none; the only setting that can change at run time is
//! `log_level`.

use microrti_admin_proto::v1;
use serde_json::Value;

use crate::settings::{AdminToken, FomUrls, ServerSettings, TlsSettings, TokenOrigin};

/// What stands for a secret that is set.
pub(crate) const REDACTED: &str = "<redacted>";

/// What stands for a token the server generated.
pub(crate) const GENERATED: &str = "<generated>";

/// The rows, in a fixed order. `filter` is the log filter in force; `changed` tells that the API changed
/// it, which is then its source (`api`).
pub(crate) fn rows(settings: &ServerSettings, filter: &str, changed: bool) -> Vec<v1::Setting> {
    let provenance = &settings.provenance;
    let path = |path: &std::path::Path| Value::from(path.display().to_string());
    let optional_path = |path: Option<&std::path::Path>| path.map_or(Value::Null, path_value);
    let secret = |set: bool| if set { Value::from(REDACTED) } else { Value::Null };
    let token = |token: &Option<AdminToken>| match token.as_ref().map(AdminToken::origin) {
        Some(TokenOrigin::Generated) => Value::from(GENERATED),
        Some(_) => Value::from(REDACTED),
        None => Value::Null,
    };
    let (chain, key) = match &settings.tls {
        TlsSettings::PemFiles { certificate_chain, private_key } => {
            (path(certificate_chain), path(private_key))
        }
        TlsSettings::Pem(_) => (Value::from("(held in memory)"), Value::from("(held in memory)")),
        _ => (Value::Null, Value::Null),
    };
    let (fom_urls, fom_url_directory) = match &settings.fom_urls {
        FomUrls::All => (Value::from("all"), Value::Null),
        FomUrls::None => (Value::from("none"), Value::Null),
        FomUrls::Directory(directory) => (Value::Null, path(directory)),
    };
    let authorization = &settings.engine.authorization;
    let admin = &settings.admin;
    let values: Vec<(&str, Value)> = vec![
        ("name", Value::from(settings.name.clone())),
        ("log_level", Value::from(filter)),
        ("listener", settings.listeners.iter().map(|listener| Value::from(listener.url())).collect()),
        ("websocket_allowed_origins", Value::from(settings.websocket_allowed_origins.clone())),
        ("tls_certificate_chain", chain),
        ("tls_private_key", key),
        ("tls_self_signed", Value::from(matches!(settings.tls, TlsSettings::SelfSigned))),
        ("tls_handshakes_per_address", Value::from(settings.tls_handshakes_per_address)),
        ("rti_timeout_heart", Value::from(settings.rti_timeout_heart.as_secs_f64())),
        ("rti_timeout_purge", Value::from(settings.rti_timeout_purge.as_secs_f64())),
        ("max_message_size", Value::from(settings.max_message_size)),
        ("tick_period_ms", Value::from(settings.tick_period.as_millis() as u64)),
        ("service_report_directory", path(&settings.service_report_directory)),
        ("save_directory", optional_path(settings.save_directory.as_deref())),
        ("fom_urls", fom_urls),
        ("fom_url_directory", fom_url_directory),
        ("fom_url_timeout", Value::from(settings.fom_url_timeout.as_secs_f64())),
        ("fom_url_root_certificates", optional_path(settings.fom_url_root_certificates.as_deref())),
        ("federate_host_names", Value::from(settings.federate_host_names.as_str())),
        ("authorization.enabled", Value::from(authorization.enabled)),
        ("authorization.authorizer", Value::from(authorization.authorizer.clone())),
        ("authorization.password", secret(!authorization.password.is_empty())),
        (
            "authorization.federation_passwords",
            Value::Object(
                authorization
                    .federation_passwords
                    .keys()
                    .map(|name| (name.clone(), Value::from(REDACTED)))
                    .collect(),
            ),
        ),
        ("admin.listen", admin.listen.map_or(Value::Null, |listen| Value::from(listen.url()))),
        ("admin.reader_token", token(&admin.reader_token)),
        ("admin.admin_token", token(&admin.admin_token)),
        ("admin.allowed_origins", Value::from(admin.allowed_origins.clone())),
        ("admin.last_values", Value::from(admin.last_values)),
        ("admin.event_log_capacity", Value::from(admin.event_log_capacity)),
        ("admin.event_log_directory", optional_path(admin.event_log_directory.as_deref())),
        ("admin.event_log_files_to_keep", Value::from(admin.event_log_files_to_keep)),
        ("admin.event_log_max_file_size_mb", Value::from(admin.event_log_max_file_size_mb)),
        ("admin.trace_directory", path(&admin.trace_directory)),
        ("admin.page", Value::from(admin.page)),
    ];
    values
        .into_iter()
        .map(|(key, value)| {
            let runtime_changeable = key == "log_level";
            let source = if runtime_changeable && changed { "api" } else { provenance.source(key).as_str() };
            v1::Setting {
                key: key.to_owned(),
                value: setting_value(value),
                source: v1::SettingSource::from_str_name(source).map_or(0, Into::into),
                runtime_changeable,
            }
        })
        .collect()
}

/// A value of the table as the schema writes it; `None` for a setting without value.
fn setting_value(value: Value) -> Option<v1::SettingValue> {
    use v1::setting_value::Value as Kind;
    let kind = match value {
        Value::Null => return None,
        Value::Bool(flag) => Kind::Flag(flag),
        Value::Number(number) => match number.as_u64() {
            Some(integer) => Kind::Integer(integer),
            None => Kind::Number(number.as_f64().unwrap_or_default()),
        },
        Value::String(text) => Kind::Text(text),
        Value::Array(items) => Kind::Texts(v1::TextList {
            items: items
                .into_iter()
                .map(|item| item.as_str().map(str::to_owned).unwrap_or_else(|| item.to_string()))
                .collect(),
        }),
        Value::Object(entries) => Kind::Map(v1::TextMap {
            entries: entries
                .into_iter()
                .map(|(key, value)| {
                    (key, value.as_str().map(str::to_owned).unwrap_or_else(|| value.to_string()))
                })
                .collect(),
        }),
    };
    Some(v1::SettingValue { value: Some(kind) })
}

fn path_value(path: &std::path::Path) -> Value {
    Value::from(path.display().to_string())
}

/// The keys of the rows, for the tests that compare them with the RID.
#[cfg(test)]
pub(crate) fn keys(settings: &ServerSettings) -> Vec<String> {
    rows(settings, "info", false).into_iter().map(|row| row.key).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::settings::AdminListen;

    #[test]
    fn every_setting_of_the_rid_has_a_row_and_secrets_are_redacted() {
        let mut settings = ServerSettings::from_toml(
            "save_directory = \"/srv/saves\"\n[authorization]\nenabled = true\npassword = \"pass-word\"",
        )
        .unwrap();
        settings.admin.listen = Some(AdminListen::loopback());
        settings.admin.admin_token = Some(AdminToken::new("token-value").unwrap());
        let rows = serde_json::to_value(rows(&settings, "debug", true)).unwrap();
        let rows = rows.as_array().unwrap();
        let text = serde_json::to_string(&rows).unwrap();
        assert!(!text.contains("pass-word") && !text.contains("token-value"), "{text}");
        let row = |key: &str| rows.iter().find(|row| row["key"] == key).cloned().unwrap();
        // ProtoJSON of the message `Setting`: the value is a `SettingValue`, absent when there is none.
        assert_eq!(row("authorization.password")["value"], serde_json::json!({"text": REDACTED}));
        assert_eq!(row("admin.admin_token")["value"]["text"], REDACTED);
        assert_eq!(row("admin.reader_token").get("value"), None);
        assert_eq!(row("save_directory")["value"]["text"], "/srv/saves");
        assert_eq!(row("save_directory")["source"], "rid");
        assert_eq!(row("rti_timeout_heart")["source"], "default");
        assert_eq!(row("rti_timeout_heart")["value"], serde_json::json!({"number": 180.0}));
        assert_eq!(row("max_message_size")["value"]["integer"], (64 * 1024 * 1024).to_string());
        assert_eq!(row("tls_self_signed")["value"], serde_json::json!({"flag": false}));
        assert_eq!(row("admin.allowed_origins")["value"], serde_json::json!({"texts": {"items": []}}));
        assert_eq!(
            row("authorization.federation_passwords")["value"],
            serde_json::json!({"map": {"entries": {}}})
        );
        assert_eq!(row("log_level")["value"]["text"], "debug");
        assert_eq!(row("log_level")["source"], "api");
        let changeable: Vec<&Value> = rows.iter().filter(|row| row["runtime_changeable"] == true).collect();
        assert_eq!(changeable.len(), 1);
        assert_eq!(changeable[0]["key"], "log_level");

        // The token of a server whose settings give none.
        let mut generated = settings.clone();
        generated.admin.admin_token = Some(AdminToken::generate().unwrap());
        let shown = serde_json::to_string(&super::rows(&generated, "info", false)).unwrap();
        assert!(!shown.contains(generated.admin.admin_token.as_ref().unwrap().secret()), "{shown}");
        assert!(shown.contains(r#""key":"admin.admin_token","value":{"text":"<generated>"}"#), "{shown}");

        // Every key the effective settings print in RID syntax has a row (the sources of a secret are one
        // row: the secret).
        let printed: toml::Table = toml::from_str(&settings.to_string()).unwrap();
        let mut rid_keys = BTreeSet::new();
        for (key, value) in &printed {
            match value {
                toml::Value::Table(table) => {
                    rid_keys.extend(table.keys().map(|inner| format!("{key}.{inner}")));
                }
                _ => {
                    rid_keys.insert(key.clone());
                }
            }
        }
        let row_keys: BTreeSet<String> = keys(&settings).into_iter().collect();
        for key in &rid_keys {
            let key = key.replace("_token_file", "_token").replace("_token_env", "_token");
            assert!(row_keys.contains(&key), "no row for {key}: {row_keys:?}");
        }
        assert!(row_keys.contains("authorization.password") && row_keys.contains("admin.reader_token"));
    }
}
