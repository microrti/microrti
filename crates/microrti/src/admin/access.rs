//! Who may call the administration API: tokens and roles, the host a request asks for, browser origins, a
//! rate limit per address (docs/ADMIN-API.md, 2.2 and 2.3).
//!
//! A token is never compared as text: the server keeps the HMAC-SHA-256 of each configured token under a
//! key drawn at start, and verifies the presented token against it with `ring::hmac::verify`, in constant
//! time whatever the length of what was presented. Tokens are never logged.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use axum::http::{HeaderMap, HeaderValue, Uri, header};
use ring::hmac;
use ring::rand::SystemRandom;

use super::api::ApiError;
use super::sign_in::{SignIn, SignedIn};
use crate::settings::AdminSettings;

/// Requests per second accepted from one client address, of each kind ([`RateLimiter`]); the bucket holds
/// as many.
pub(crate) const RATE_LIMIT: u32 = 50;

/// Above this many buckets, those that are full again are forgotten.
const TRACKED_BUCKETS: usize = 4096;

/// What a caller may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    /// Every `GET` and every stream.
    Reader,
    /// Everything, actions included.
    Admin,
}

impl Role {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Role::Reader => "reader",
            Role::Admin => "admin",
        }
    }
}

/// Who makes a request, once its token is verified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Caller {
    pub(crate) role: Role,
    /// The address the request comes from.
    pub(crate) address: IpAddr,
    /// What its token is besides, for a page token.
    pub(crate) page: Option<SignedIn>,
}

/// The checks every request goes through.
pub(crate) struct Access {
    key: hmac::Key,
    reader: Option<hmac::Tag>,
    admin: Option<hmac::Tag>,
    origins: BTreeSet<String>,
    /// `http` or `https`, for the origin of the pages the server serves itself.
    scheme: &'static str,
    /// On a loopback address: the host names a request may ask for, besides `localhost` and any IP
    /// address. `None` on another address: any name.
    hosts: Option<BTreeSet<String>>,
    /// The tickets and the tokens of the page.
    pub(crate) sign_in: Arc<SignIn>,
    limiter: Mutex<RateLimiter>,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("reader_token", &self.reader.is_some())
            .field("admin_token", &self.admin.is_some())
            .field("origins", &self.origins)
            .field("hosts", &self.hosts)
            .finish_non_exhaustive()
    }
}

impl Access {
    /// The checks of these settings. Fails only when the system cannot provide random bytes for the key.
    pub(crate) fn new(settings: &AdminSettings) -> Result<Access, String> {
        let key = hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map_err(|_| "the system provides no random bytes for the key of the tokens".to_owned())?;
        let tag = |token: &Option<crate::settings::AdminToken>| {
            token.as_ref().map(|token| hmac::sign(&key, token.secret().as_bytes()))
        };
        let local = settings.listen.is_some_and(|listen| listen.address.ip().is_loopback());
        let hosts = local.then(|| {
            let origin_host = |origin: &String| host_name(origin.split_once("://")?.1);
            settings.allowed_origins.iter().filter_map(origin_host).collect()
        });
        Ok(Access {
            reader: tag(&settings.reader_token),
            admin: tag(&settings.admin_token),
            sign_in: Arc::new(SignIn::new(key.clone())),
            key,
            origins: settings.allowed_origins.iter().cloned().collect(),
            scheme: settings.listen.map_or("http", |listen| listen.scheme()),
            hosts,
            limiter: Mutex::new(RateLimiter::default()),
        })
    }

    /// Counts a request of `address` against the rate limit of its kind.
    pub(crate) fn admit(&self, address: IpAddr, kind: Kind, now: Instant) -> Result<(), ApiError> {
        let mut limiter = self.limiter.lock().unwrap_or_else(PoisonError::into_inner);
        if limiter.take((address, kind), now) { Ok(()) } else { Err(ApiError::rate_limited(RATE_LIMIT)) }
    }

    /// Checks the host a request asks for ([`asked_host`]) on a listener that only this host reaches. A web
    /// page whose name is made to lead to a loopback address (DNS rebinding) is of the same origin as the
    /// API for the browser, but still asks for its own name. A request that names no host does not come
    /// from a browser.
    pub(crate) fn check_host(&self, asked: Option<&str>) -> Result<(), ApiError> {
        let (Some(hosts), Some(asked)) = (&self.hosts, asked) else { return Ok(()) };
        match host_name(asked) {
            Some(name) if name == "localhost" || name.parse::<IpAddr>().is_ok() || hosts.contains(&name) => {
                Ok(())
            }
            _ => Err(ApiError::host_not_allowed(asked)),
        }
    }

    /// The `Origin` of a request of another page, when it is allowed. `Ok(None)` without the header, and
    /// for a page the API serves itself, from the host `asked` for: no CORS header is needed then.
    pub(crate) fn origin(
        &self,
        headers: &HeaderMap,
        asked: Option<&str>,
    ) -> Result<Option<HeaderValue>, ApiError> {
        let Some(origin) = headers.get(header::ORIGIN) else { return Ok(None) };
        let own = asked.map(|host| format!("{}://{host}", self.scheme));
        match origin.to_str() {
            Ok(text) if self.origins.contains(text) => Ok(Some(origin.clone())),
            Ok(text) if own.as_deref() == Some(text) => Ok(None),
            Ok(text) => Err(ApiError::origin_not_allowed(text)),
            Err(_) => Err(ApiError::origin_not_allowed("(not text)")),
        }
    }

    /// Who makes a request from `address`, by its token.
    pub(crate) fn authenticate(
        &self,
        headers: &HeaderMap,
        address: IpAddr,
        now: Instant,
    ) -> Result<Caller, ApiError> {
        let Some(value) = headers.get(header::AUTHORIZATION) else {
            return Err(ApiError::unauthenticated("this request needs a token"));
        };
        let presented = value
            .to_str()
            .ok()
            .and_then(|text| {
                let (scheme, token) = text.trim().split_once(' ')?;
                scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
            })
            .ok_or_else(|| ApiError::unauthenticated("the Authorization header is not `Bearer <token>`"))?;
        let matches = |tag: &Option<hmac::Tag>| {
            tag.as_ref()
                .is_some_and(|tag| hmac::verify(&self.key, presented.as_bytes(), tag.as_ref()).is_ok())
        };
        // Both are verified, so that the time taken does not tell which one matched.
        let (admin, reader) = (matches(&self.admin), matches(&self.reader));
        let (role, page) = if admin {
            (Role::Admin, None)
        } else if reader {
            (Role::Reader, None)
        } else if let Some((role, page)) = self.sign_in.role_of(presented, now) {
            (role, Some(page))
        } else {
            return Err(ApiError::unauthenticated("the token is not valid"));
        };
        Ok(Caller { role, address, page })
    }
}

/// The host a request asks for, as `host[:port]`: the one of its target when that is a whole URI, else its
/// `Host` header. `None` when it names none.
pub(crate) fn asked_host(uri: &Uri, headers: &HeaderMap) -> Option<String> {
    let asked = match uri.authority() {
        Some(authority) => authority.as_str().to_owned(),
        None => {
            // More than one is not a host, nor is what is not text.
            let named: Vec<_> = headers
                .get_all(header::HOST)
                .iter()
                .map(|host| String::from_utf8_lossy(host.as_bytes()).into_owned())
                .collect();
            if named.is_empty() {
                return None;
            }
            named.join(", ")
        }
    };
    // Credentials before the host are no part of it, and are not for the event log.
    Some(asked.rsplit('@').next().unwrap_or_default().to_owned())
}

/// The host of a `host[:port]`, to compare: in lower case, an IPv6 address without its brackets, a name
/// without its final dot. `None` when the text is not of that form.
fn host_name(authority: &str) -> Option<String> {
    let is_port = |port: &str| port.bytes().all(|byte| byte.is_ascii_digit());
    if let Some(rest) = authority.strip_prefix('[') {
        let (address, after) = rest.split_once(']')?;
        let port = if after.is_empty() { after } else { after.strip_prefix(':')? };
        let address: Ipv6Addr = address.parse().ok()?;
        return is_port(port).then(|| address.to_string());
    }
    let (name, port) = authority.split_once(':').unwrap_or((authority, ""));
    let name = name.strip_suffix('.').unwrap_or(name);
    (is_port(port) && !name.is_empty()).then(|| name.to_ascii_lowercase())
}

/// Checks that `role` is enough for an operation that needs `needed`.
pub(crate) fn require(role: Role, needed: Role) -> Result<(), ApiError> {
    if role >= needed {
        Ok(())
    } else {
        Err(ApiError::forbidden(format!(
            "this operation needs the role {}, the token gives the role {}",
            needed.as_str(),
            role.as_str()
        ))
        .with_hint("use the admin token"))
    }
}

/// The requests that are counted together against the rate limit. One of a kind uses up nothing of the
/// others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// For the administration page: its files, and the exchange of a ticket. So whoever was the first to
    /// present the ticket of another cannot keep that other from presenting it too, which withdraws what
    /// the first one got, by sending requests of another kind.
    Page,
    /// With a token.
    Token,
    /// The rest.
    Other,
}

impl Kind {
    /// The kind of a request, which is for the administration page or not.
    pub(crate) fn of(for_page: bool, headers: &HeaderMap) -> Kind {
        // What a web page of another site has a browser of this host send, as that browser says; not an
        // address that somebody opens there, from the file of `microrti-cli page` for example.
        let is = |name: &str, values: &[&str]| {
            headers.get(name).is_some_and(|value| values.iter().any(|expected| value == expected))
        };
        let elsewhere = headers.contains_key("sec-fetch-site")
            && !is("sec-fetch-site", &["none", "same-origin"])
            && !is("sec-fetch-dest", &["document"]);
        if for_page && !elsewhere {
            Kind::Page
        } else if headers.contains_key(header::AUTHORIZATION) {
            Kind::Token
        } else {
            Kind::Other
        }
    }
}

/// A token bucket per client address and [`Kind`], of [`RATE_LIMIT`] requests at once, refilled at
/// [`RATE_LIMIT`] per second. Any web page open in a browser of this host can send requests of the last
/// kind as fast as it likes, from the address of whoever runs `microrti-cli`, but none with a token: a
/// browser asks the server before it sends an `Authorization` header to another origin. A token is guessed
/// at no more than the limit either way.
#[derive(Default)]
struct RateLimiter {
    buckets: BTreeMap<Source, Bucket>,
}

type Source = (IpAddr, Kind);

struct Bucket {
    tokens: f64,
    updated: Instant,
}

impl RateLimiter {
    fn take(&mut self, source: Source, now: Instant) -> bool {
        let capacity = f64::from(RATE_LIMIT);
        if self.buckets.len() >= TRACKED_BUCKETS && !self.buckets.contains_key(&source) {
            self.buckets.retain(|_, bucket| refill(bucket, now, capacity) < capacity);
            // Still full (many addresses at once): the one heard from longest ago goes.
            if self.buckets.len() >= TRACKED_BUCKETS
                && let Some(oldest) =
                    self.buckets.iter().min_by_key(|(_, bucket)| bucket.updated).map(|(source, _)| *source)
            {
                self.buckets.remove(&oldest);
            }
        }
        let bucket = self.buckets.entry(source).or_insert(Bucket { tokens: capacity, updated: now });
        refill(bucket, now, capacity);
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

fn refill(bucket: &mut Bucket, now: Instant, capacity: f64) -> f64 {
    let elapsed = now.saturating_duration_since(bucket.updated).as_secs_f64();
    bucket.tokens = (bucket.tokens + elapsed * capacity).min(capacity);
    bucket.updated = now;
    bucket.tokens
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::sign_in::{Exchange, Secret};
    use super::*;
    use crate::settings::{AdminListen, AdminToken};

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn access(reader: Option<&str>, admin: Option<&str>, origins: &[&str]) -> Access {
        access_on(AdminListen::loopback(), reader, admin, origins)
    }

    fn access_on(listen: AdminListen, reader: Option<&str>, admin: Option<&str>, origins: &[&str]) -> Access {
        let settings = AdminSettings {
            listen: Some(listen),
            reader_token: reader.map(|token| AdminToken::new(token).unwrap()),
            admin_token: admin.map(|token| AdminToken::new(token).unwrap()),
            allowed_origins: origins.iter().map(|origin| (*origin).to_owned()).collect(),
            ..AdminSettings::default()
        };
        Access::new(&settings).unwrap()
    }

    #[test]
    fn tokens_give_roles() {
        let access = access(Some("read-me"), Some("run-me"), &[]);
        let bearer = |token: &str| headers(&[(header::AUTHORIZATION, &format!("Bearer {token}"))]);
        let role = |access: &Access, headers: &HeaderMap| {
            access.authenticate(headers, [127, 0, 0, 1].into(), Instant::now()).map(|caller| caller.role)
        };
        assert_eq!(role(&access, &bearer("read-me")), Ok(Role::Reader));
        assert_eq!(role(&access, &bearer("run-me")), Ok(Role::Admin));
        assert_eq!(role(&access, &headers(&[(header::AUTHORIZATION, "bearer run-me")])), Ok(Role::Admin));
        // The token of a page, which a ticket gives.
        let now = Instant::now();
        let ticket = access.sign_in.ticket(Role::Reader, None, now).unwrap().expect("a ticket").text;
        assert!(role(&access, &bearer(&ticket)).is_err(), "a ticket is not a token");
        let Exchange::Token(Secret { text: token, .. }) = access.sign_in.exchange(&ticket, now).unwrap()
        else {
            panic!("no token");
        };
        assert_eq!(role(&access, &bearer(&token)), Ok(Role::Reader));
        for refused in [
            bearer("read-me2"),
            bearer(""),
            bearer("run"),
            headers(&[]),
            headers(&[(header::AUTHORIZATION, "Basic run-me")]),
        ] {
            let error = role(&access, &refused).unwrap_err();
            assert_eq!((error.status.as_u16(), error.code), (401, "unauthenticated"));
            assert!(!error.message.contains("run-me") && !error.message.contains("read-me"), "{error:?}");
        }
        assert!(require(Role::Reader, Role::Admin).is_err_and(|error| error.code == "forbidden"));
        assert!(require(Role::Admin, Role::Reader).is_ok());
        assert!(!format!("{access:?}").contains("run-me"));
        // Without any token nobody passes.
        let closed = super::tests::access(None, None, &[]);
        for refused in [headers(&[]), bearer(""), bearer("run-me")] {
            assert_eq!(role(&closed, &refused).unwrap_err().code, "unauthenticated");
        }
        // A single token: the other role cannot be reached, and nothing passes without a token.
        let reader_only = super::tests::access(Some("only"), None, &[]);
        assert_eq!(role(&reader_only, &bearer("only")), Ok(Role::Reader));
        assert!(role(&reader_only, &headers(&[])).is_err());
    }

    #[test]
    fn origins_must_be_allowed() {
        let access = access(None, None, &["https://console.example"]);
        let own = Some("127.0.0.1:15170");
        assert_eq!(access.origin(&headers(&[]), own), Ok(None));
        let origin = |text: &str| headers(&[(header::ORIGIN, text)]);
        assert_eq!(
            access.origin(&origin("https://console.example"), own).unwrap().unwrap(),
            "https://console.example"
        );
        // The pages of the API itself: the scheme of the listener and the host asked for, to the letter.
        assert_eq!(access.origin(&origin("http://127.0.0.1:15170"), own), Ok(None));
        for refused in [
            "https://evil.example",
            "null",
            "https://127.0.0.1:15170",
            "http://127.0.0.1:15171",
            "http://127.0.0.1",
            "http://127.0.0.1:15170.evil.example",
            "http://localhost:15170",
        ] {
            let refused = access.origin(&origin(refused), own).unwrap_err();
            assert_eq!((refused.status.as_u16(), refused.code), (403, "origin_not_allowed"));
        }
        assert!(access.origin(&origin("http://127.0.0.1:15170"), None).is_err(), "no host is asked for");
        let https = access_on(AdminListen::https(([127, 0, 0, 1], 0).into()), None, None, &[]);
        assert_eq!(https.origin(&origin("https://127.0.0.1:15170"), own), Ok(None));
        assert!(https.origin(&origin("http://127.0.0.1:15170"), own).is_err());
    }

    #[test]
    fn a_loopback_listener_answers_to_the_names_of_this_host_only() {
        let access = access(None, None, &["https://console.example:8443", "http://[2001:DB8::1]"]);
        for allowed in [
            None,
            Some("127.0.0.1:15170"),
            Some("127.0.0.1"),
            Some("[::1]:15170"),
            Some("[::1]"),
            Some("192.0.2.1:80"),
            Some("localhost:15170"),
            Some("LocalHost"),
            Some("localhost.:15170"),
            Some("console.example"),
            Some("Console.Example.:1"),
            Some("[2001:db8::1]:9"),
        ] {
            assert_eq!(access.check_host(allowed), Ok(()), "{allowed:?}");
        }
        for refused in [
            "evil.example",
            "evil.example:15170",
            "console.example.evil.example",
            "evil-console.example",
            "localhost.evil.example:15170",
            "127.0.0.1.evil.example",
            "127.0.0.1:evil.example",
            "[::1].evil.example",
            "[::1",
            "[localhost]",
            "::1",
            "",
            ":15170",
            ".",
            "localhost..",
            "127.0.0.1, evil.example",
            "\u{fffd}",
        ] {
            let error = access.check_host(Some(refused)).expect_err(refused);
            assert_eq!((error.status.as_u16(), error.code), (403, "host_not_allowed"), "{refused}");
        }
        // Other hosts reach this one, under names it does not know.
        let open = access_on(AdminListen::http(([192, 0, 2, 1], 0).into()), None, Some("token"), &[]);
        assert_eq!(open.check_host(Some("rti.example:15170")), Ok(()));
    }

    #[test]
    fn the_host_a_request_asks_for() {
        let asked = |uri: &str, pairs: &[(header::HeaderName, &str)]| {
            asked_host(&uri.parse::<Uri>().unwrap(), &headers(pairs))
        };
        assert_eq!(asked("/v1/server", &[]), None);
        assert_eq!(asked("/v1/server", &[(header::HOST, "Rti:15170")]).as_deref(), Some("Rti:15170"));
        // The target of the request wins over the header (RFC 9112, 3.2.2).
        let both = asked("http://evil.example/v1/server", &[(header::HOST, "127.0.0.1")]);
        assert_eq!(both.as_deref(), Some("evil.example"));
        assert_eq!(asked("http://me:secret@evil.example:1/", &[]).as_deref(), Some("evil.example:1"));
        assert_eq!(asked("/", &[(header::HOST, "me:secret@evil.example")]).as_deref(), Some("evil.example"));
        let mut twice = headers(&[(header::HOST, "127.0.0.1")]);
        twice.append(header::HOST, HeaderValue::from_static("evil.example"));
        let twice = asked_host(&"/".parse().unwrap(), &twice).unwrap();
        assert!(access(None, None, &[]).check_host(Some(&twice)).is_err(), "{twice}");
    }

    #[test]
    fn the_rate_limit_is_per_address_and_refills() {
        let access = access(None, None, &[]);
        let start = Instant::now();
        let other: IpAddr = [192, 0, 2, 2].into();
        // A bucket for each kind.
        let kinds = [Kind::Page, Kind::Token, Kind::Other];
        for spent in kinds {
            let one: IpAddr = [192, 0, 3, spent as u8].into();
            for _ in 0..RATE_LIMIT {
                assert!(access.admit(one, spent, start).is_ok());
            }
            let limited = access.admit(one, spent, start).unwrap_err();
            assert_eq!((limited.status.as_u16(), limited.code), (429, "rate_limited"));
            for full in kinds.into_iter().filter(|kind| *kind != spent) {
                assert!(access.admit(one, full, start).is_ok(), "the other kinds have their own buckets");
            }
            assert!(access.admit(other, spent, start).is_ok(), "another address has its own bucket");
            let later = start + Duration::from_millis(100);
            assert!(access.admit(one, spent, later).is_ok(), "refilled at 50 per second");
        }
        let with = headers(&[(header::AUTHORIZATION, "Bearer some-token")]);
        for (for_page, headers, kind) in [
            (true, headers(&[]), Kind::Page),
            (true, with.clone(), Kind::Page),
            (false, with, Kind::Token),
            (false, headers(&[]), Kind::Other),
        ] {
            assert_eq!(Kind::of(for_page, &headers), kind);
            // What another site has the browser ask for does not count as of the page.
            let site = |site: &'static str| {
                let mut headers = headers.clone();
                headers.insert("sec-fetch-site", HeaderValue::from_static(site));
                Kind::of(for_page, &headers)
            };
            assert_eq!((site("none"), site("same-origin")), (kind, kind));
            let other = Kind::of(false, &headers);
            assert_eq!((site("cross-site"), site("same-site")), (other, other));
            let mut opened = headers.clone();
            opened.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
            opened.insert("sec-fetch-dest", HeaderValue::from_static("document"));
            assert_eq!(Kind::of(for_page, &opened), kind);
        }
        // Many addresses: the full buckets are forgotten, the others kept.
        let mut limiter = RateLimiter::default();
        for index in 0..TRACKED_BUCKETS as u32 + 1 {
            let source = (IpAddr::from(index.to_be_bytes()), Kind::Token);
            assert!(limiter.take(source, start + Duration::from_secs(1)));
        }
        assert_eq!(limiter.buckets.len(), TRACKED_BUCKETS, "bounded");
    }
}
