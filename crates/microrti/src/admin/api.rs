//! What every resource of the administration API shares: the envelope, the coded errors, timestamps,
//! query parameters and cursor pagination (docs/ADMIN-API.md, 2.3). Every document is ProtoJSON of a
//! message of `microrti-admin-proto` (`responses.proto` declares the envelopes and the pages).

use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use microrti_admin_proto::v1;
use serde::Serialize;
use serde_json::Value;

/// Default page size.
pub(crate) const DEFAULT_LIMIT: usize = 100;

/// Largest page size.
pub(crate) const MAX_LIMIT: usize = 1000;

/// The moment and the revision of the server a response describes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stamp {
    pub(crate) as_of: SystemTime,
    pub(crate) revision: u64,
}

/// A JSON response: `{"as_of": ..., "revision": ..., "data": ...}`, serialized when the response is built,
/// after every lock is released. `data` is a message of the schema; the envelope is the ProtoJSON of its
/// `…Response` message: the revision, 64 bits wide, is a string of decimal digits.
pub(crate) fn envelope(stamp: Stamp, data: impl Serialize) -> Response {
    enveloped(StatusCode::OK, stamp, data)
}

/// [`envelope`] with another status (`202 Accepted`).
pub(crate) fn enveloped(status: StatusCode, stamp: Stamp, data: impl Serialize) -> Response {
    #[derive(Serialize)]
    struct Envelope<T> {
        as_of: String,
        revision: String,
        data: T,
    }
    let body = Envelope { as_of: rfc3339(stamp.as_of), revision: stamp.revision.to_string(), data };
    match serde_json::to_vec(&body) {
        Ok(bytes) => json_response(status, bytes),
        Err(error) => {
            ApiError::internal(format!("the response cannot be written as JSON: {error}")).into_response()
        }
    }
}

/// A JSON document as it is, without envelope (the health probe, the OpenAPI document).
pub(crate) fn plain_json(value: &Value) -> Response {
    match serde_json::to_vec(value) {
        Ok(bytes) => json_response(StatusCode::OK, bytes),
        Err(error) => {
            ApiError::internal(format!("the response cannot be written as JSON: {error}")).into_response()
        }
    }
}

fn json_response(status: StatusCode, bytes: Vec<u8>) -> Response {
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = status;
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// An error of the API: a status, a stable snake-case code, a message and a hint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) hint: Option<String>,
    /// The command of `microrti-cli` that does what the hint says.
    pub(crate) command: Option<&'static str>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError { status, code, message: message.into(), hint: None, command: None }
    }

    pub(crate) fn with_hint(mut self, hint: impl Into<String>) -> ApiError {
        self.hint = Some(hint.into());
        self
    }

    pub(crate) fn with_command(mut self, command: &'static str) -> ApiError {
        self.command = Some(command);
        self
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    pub(crate) fn invalid_parameter(name: &str, message: impl Into<String>) -> ApiError {
        let message = message.into();
        ApiError::new(StatusCode::BAD_REQUEST, "invalid_parameter", format!("`{name}`: {message}"))
    }

    pub(crate) fn unauthenticated(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::UNAUTHORIZED, "unauthenticated", message).with_hint(
            "send the header `Authorization: Bearer <token>` with the reader or the admin token; an RTI \
                 whose settings give none generates one at its start and logs the path of its file",
        )
    }

    pub(crate) fn forbidden(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub(crate) fn origin_not_allowed(origin: &str) -> ApiError {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            format!("the origin `{}` is not allowed to call the API", printable(origin)),
        )
        .with_hint("add the origin to allowed_origins in the [admin] table of the RID")
    }

    pub(crate) fn host_not_allowed(host: &str) -> ApiError {
        ApiError::new(
            StatusCode::FORBIDDEN,
            "host_not_allowed",
            format!("the API does not answer to the host `{}`", printable(host)),
        )
        .with_hint(
            "ask for localhost or the IP address; for a reverse proxy, add the origin of its pages to \
             allowed_origins in the [admin] table of the RID",
        )
    }

    pub(crate) fn not_found(code: &'static str, message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, code, message)
    }

    pub(crate) fn rate_limited(limit: u32) -> ApiError {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!("more than {limit} requests per second from this address"),
        )
        .with_hint("slow down; poll less often or follow a stream instead")
    }

    pub(crate) fn internal(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
            .with_hint("see the log of the server")
    }

    pub(crate) fn not_implemented(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::NOT_IMPLEMENTED, "not_implemented", message)
    }

    pub(crate) fn method_not_allowed() -> ApiError {
        ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "this method is not allowed on this path",
        )
        .with_hint("GET /v1/openapi.json lists the operations of every path")
    }

    /// The body: the message `ErrorBody`, `{"error": {"code", "message", "hint", "command"}}`; the last two
    /// are absent when there are none.
    pub(crate) fn message(&self) -> v1::ErrorBody {
        v1::ErrorBody {
            error: Some(v1::Error {
                code: v1::error::Code::from_str_name(self.code).unwrap_or(v1::error::Code::Internal) as i32,
                message: self.message.clone(),
                hint: self.hint.clone(),
                command: self.command.map(str::to_owned),
            }),
        }
    }

    /// The JSON body.
    #[cfg(test)]
    pub(crate) fn body(&self) -> Value {
        serde_json::to_value(self.message()).unwrap_or(Value::Null)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let bytes = serde_json::to_vec(&self.message()).unwrap_or_default();
        json_response(self.status, bytes)
    }
}

/// The body of a request, read as ProtoJSON of the message `T`: the names of the schema or their
/// lowerCamelCase form, integers of 64 bits as numbers or strings; unknown fields are refused.
pub(crate) fn read_body<T: serde::de::DeserializeOwned + Default>(bytes: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(bytes).map_err(|error| {
        ApiError::bad_request(format!("the body is not what this operation takes: {error}"))
            .with_hint("GET /v1/openapi.json gives the schema of every body")
    })
}

/// A text from a request, made safe to quote in a message: control characters replaced, at most 200
/// characters.
pub(crate) fn printable(text: &str) -> String {
    let mut shown: String =
        text.chars().take(200).map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect();
    if text.chars().count() > 200 {
        shown.push_str("...");
    }
    shown
}

/// RFC 3339 in UTC with milliseconds, for example `2026-12-08T10:15:30.123Z`.
pub(crate) fn rfc3339(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let rest = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        since.subsec_millis()
    )
}

/// The same instant in a form that fits in a file name: `20261208T101530Z`.
pub(crate) fn compact_utc(time: SystemTime) -> String {
    let seconds = time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    let rest = seconds % 86_400;
    format!("{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// Days since 1970-01-01 to a date of the proleptic Gregorian calendar (the algorithm of H. Hinnant).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The query parameters of a request, decoded, in their order.
#[derive(Clone, Debug, Default)]
pub(crate) struct Params {
    pairs: Vec<(String, String)>,
}

impl Params {
    /// Decodes a query string (`a=1&b=x%20y`). Text that is not UTF-8 once decoded is an error.
    pub(crate) fn parse(query: Option<&str>) -> Result<Params, ApiError> {
        let mut pairs = Vec::new();
        for piece in query.unwrap_or_default().split('&').filter(|piece| !piece.is_empty()) {
            let (name, value) = piece.split_once('=').unwrap_or((piece, ""));
            let name =
                percent_decode(name).ok_or_else(|| ApiError::bad_request("the query string is not valid"))?;
            let value = percent_decode(value).ok_or_else(|| {
                ApiError::invalid_parameter(&name, "the value is not valid percent-encoded UTF-8")
            })?;
            pairs.push((name, value));
        }
        Ok(Params { pairs })
    }

    /// Refuses a parameter that is not in `known`, so that a misspelt filter is not silently ignored.
    pub(crate) fn allow(&self, known: &[&str]) -> Result<(), ApiError> {
        for (name, _) in &self.pairs {
            if !known.contains(&name.as_str()) {
                let expected = if known.is_empty() { "none".to_owned() } else { known.join(", ") };
                return Err(ApiError::invalid_parameter(
                    &printable(name),
                    format!("unknown parameter (accepted: {expected})"),
                ));
            }
        }
        Ok(())
    }

    /// The value of a parameter given once; an error when it is given twice.
    pub(crate) fn get(&self, name: &str) -> Result<Option<&str>, ApiError> {
        let mut values = self.pairs.iter().filter(|(key, _)| key == name).map(|(_, value)| value.as_str());
        let first = values.next();
        if values.next().is_some() {
            return Err(ApiError::invalid_parameter(name, "given more than once"));
        }
        Ok(first)
    }

    /// Every value of a repeatable parameter, each split at commas.
    pub(crate) fn all(&self, name: &str) -> Vec<&str> {
        self.pairs
            .iter()
            .filter(|(key, _)| key == name)
            .flat_map(|(_, value)| value.split(','))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect()
    }

    /// A non-negative integer.
    pub(crate) fn u64(&self, name: &str) -> Result<Option<u64>, ApiError> {
        self.get(name)?
            .map(|value| {
                value.trim().parse::<u64>().map_err(|_| {
                    ApiError::invalid_parameter(
                        name,
                        format!("`{}` is not a non-negative integer", printable(value)),
                    )
                })
            })
            .transpose()
    }

    /// A number of seconds greater than zero, fractions accepted.
    pub(crate) fn seconds(&self, name: &str) -> Result<Option<f64>, ApiError> {
        self.get(name)?
            .map(|value| match value.trim().parse::<f64>() {
                Ok(seconds) if seconds.is_finite() && seconds > 0.0 => Ok(seconds),
                _ => Err(ApiError::invalid_parameter(
                    name,
                    format!("`{}` is not a number of seconds greater than zero", printable(value)),
                )),
            })
            .transpose()
    }

    /// `?limit=`: default [`DEFAULT_LIMIT`], from 1 to [`MAX_LIMIT`].
    pub(crate) fn limit(&self) -> Result<usize, ApiError> {
        match self.u64("limit")? {
            None => Ok(DEFAULT_LIMIT),
            Some(limit) if (1..=MAX_LIMIT as u64).contains(&limit) => Ok(limit as usize),
            Some(limit) => Err(ApiError::invalid_parameter(
                "limit",
                format!("{limit} is out of range: 1 to {MAX_LIMIT}"),
            )),
        }
    }
}

/// Decodes `%XX` and `+` (a space, as in HTML forms); `None` for a broken escape or text that is not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                let hex = text.get(index + 1..index + 3)?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                index += 3;
            }
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).ok()
}

/// One page of a list: `{"items": [...], "next_cursor": "...", "total": n}`, the ProtoJSON of a `…Page`
/// message: `next_cursor` is absent on the last page.
#[derive(Debug)]
pub(crate) struct Page<T> {
    pub(crate) items: Vec<T>,
    pub(crate) next_cursor: Option<String>,
    pub(crate) total: usize,
}

impl<T: Serialize> Serialize for Page<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut page = serializer.serialize_struct("Page", 3)?;
        page.serialize_field("items", &self.items)?;
        if let Some(cursor) = &self.next_cursor {
            page.serialize_field("next_cursor", cursor)?;
        }
        page.serialize_field("total", &u32::try_from(self.total).unwrap_or(u32::MAX))?;
        page.end()
    }
}

/// The opaque cursor of a list ordered by a number (a sequence number, a handle): the page after it starts
/// past that number. Written so that clients do not take it for the number itself.
pub(crate) fn cursor_after(key: u64) -> String {
    format!("c{key:x}")
}

/// The opaque cursor of a list ordered by a name: the page after it starts past that name.
pub(crate) fn cursor_after_name(name: &str) -> String {
    let hex: String = name.bytes().map(|byte| format!("{byte:02x}")).collect();
    format!("n{hex}")
}

/// Reads `?cursor=` for a list ordered by a name.
pub(crate) fn parse_name_cursor(params: &Params) -> Result<Option<String>, ApiError> {
    let invalid =
        || ApiError::invalid_parameter("cursor", "not a cursor of this list: pass the next_cursor of a page");
    let Some(text) = params.get("cursor")? else { return Ok(None) };
    let hex = text.strip_prefix('n').ok_or_else(invalid)?;
    if hex.len() % 2 != 0 {
        return Err(invalid());
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|index| hex.get(index..index + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()))
        .collect::<Option<Vec<u8>>>()
        .ok_or_else(invalid)?;
    String::from_utf8(bytes).map(Some).map_err(|_| invalid())
}

/// One page of `items` sorted by `key`, after the key of the cursor, with the cursor of the next page.
pub(crate) fn page_of<T, K: PartialOrd>(
    items: Vec<T>,
    key: impl Fn(&T) -> K,
    after: Option<K>,
    limit: usize,
    cursor: impl Fn(&T) -> String,
) -> (Vec<T>, Option<String>, usize) {
    let total = items.len();
    let mut page: Vec<T> = items
        .into_iter()
        .filter(|item| after.as_ref().is_none_or(|after| key(item) > *after))
        .take(limit + 1)
        .collect();
    let next = if page.len() > limit {
        page.truncate(limit);
        page.last().map(cursor)
    } else {
        None
    };
    (page, next, total)
}

/// Reads `?cursor=`.
pub(crate) fn parse_cursor(params: &Params) -> Result<Option<u64>, ApiError> {
    params
        .get("cursor")?
        .map(|text| {
            text.strip_prefix('c').and_then(|hex| u64::from_str_radix(hex, 16).ok()).ok_or_else(|| {
                ApiError::invalid_parameter(
                    "cursor",
                    "not a cursor of this API: pass the next_cursor of a page",
                )
            })
        })
        .transpose()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn timestamps_are_rfc_3339_in_utc() {
        assert_eq!(rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let time = UNIX_EPOCH + Duration::from_millis(1_796_724_930_123);
        assert_eq!(rfc3339(time), "2026-12-08T10:15:30.123Z");
        assert_eq!(compact_utc(time), "20261208T101530Z");
        // A leap day, and the end of a century that is not a leap year.
        assert_eq!(rfc3339(UNIX_EPOCH + Duration::from_secs(951_782_400)), "2000-02-29T00:00:00.000Z");
        assert_eq!(rfc3339(UNIX_EPOCH + Duration::from_secs(4_107_542_400)), "2100-03-01T00:00:00.000Z");
    }

    #[test]
    fn query_parameters_are_decoded_and_checked() {
        let params = Params::parse(Some("kind=a,b&kind=c&federation=Lunch%20Room&x=1+2&limit=5")).unwrap();
        assert_eq!(params.all("kind"), ["a", "b", "c"]);
        assert_eq!(params.get("federation").unwrap(), Some("Lunch Room"));
        assert_eq!(params.get("x").unwrap(), Some("1 2"));
        assert_eq!(params.limit().unwrap(), 5);
        assert_eq!(params.get("kind").unwrap_err().code, "invalid_parameter");
        let unknown = params.allow(&["kind", "federation", "limit"]).unwrap_err();
        assert_eq!((unknown.status, unknown.code), (StatusCode::BAD_REQUEST, "invalid_parameter"));
        assert!(unknown.message.contains("`x`"), "{}", unknown.message);
        assert!(Params::parse(Some("a=%zz")).is_err());
        assert!(Params::parse(Some("a=%ff")).is_err(), "not UTF-8");
        assert_eq!(Params::parse(None).unwrap().limit().unwrap(), DEFAULT_LIMIT);
        for wrong in ["limit=0", "limit=1001", "limit=-1", "limit=x"] {
            assert_eq!(Params::parse(Some(wrong)).unwrap().limit().unwrap_err().code, "invalid_parameter");
        }
        let seconds = Params::parse(Some("max_seconds=0.5&bad=0")).unwrap();
        assert_eq!(seconds.seconds("max_seconds").unwrap(), Some(0.5));
        assert!(seconds.seconds("bad").is_err());
    }

    #[test]
    fn cursors_round_trip_and_refuse_anything_else() {
        let params = Params::parse(Some(&format!("cursor={}", cursor_after(17)))).unwrap();
        assert_eq!(parse_cursor(&params).unwrap(), Some(17));
        for wrong in ["cursor=17", "cursor=c", "cursor=czz"] {
            assert_eq!(
                parse_cursor(&Params::parse(Some(wrong)).unwrap()).unwrap_err().code,
                "invalid_parameter"
            );
        }
    }

    #[test]
    fn name_cursors_and_pages() {
        let cursor = cursor_after_name("Lunch Été");
        let params = Params::parse(Some(&format!("cursor={cursor}"))).unwrap();
        assert_eq!(parse_name_cursor(&params).unwrap().as_deref(), Some("Lunch Été"));
        for wrong in ["cursor=c17", "cursor=n1", "cursor=nzz", "cursor=nff"] {
            assert!(parse_name_cursor(&Params::parse(Some(wrong)).unwrap()).is_err(), "{wrong}");
        }
        let (page, next, total) = page_of((1..=5).collect(), |n: &u32| *n, Some(1), 2, |n| n.to_string());
        assert_eq!((page, next.as_deref(), total), (vec![2, 3], Some("3"), 5));
        let (page, next, _) = page_of((1..=5).collect(), |n: &u32| *n, Some(3), 2, |n| n.to_string());
        assert_eq!((page, next), (vec![4, 5], None));
    }

    #[test]
    fn errors_have_a_code_a_message_and_a_hint() {
        let error = ApiError::origin_not_allowed("https://evil.example\n");
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let body = error.body();
        assert_eq!(body["error"]["code"], "origin_not_allowed");
        assert!(body["error"]["message"].as_str().unwrap().contains("https://evil.example\u{fffd}"));
        assert!(body["error"]["hint"].as_str().unwrap().contains("allowed_origins"));
        assert_eq!(ApiError::bad_request("x").body()["error"]["hint"], Value::Null);
    }
}
