//! Who may call the administration API: tokens and roles, browser origins, a rate limit per address
//! (docs/ADMIN-API.md, 2.2 and 2.3).
//!
//! A token is never compared as text: the server keeps the HMAC-SHA-256 of each configured token under a
//! key drawn at start, and verifies the presented token against it with `ring::hmac::verify`, in constant
//! time whatever the length of what was presented. Tokens are never logged.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use axum::http::{HeaderMap, HeaderValue, header};
use ring::hmac;
use ring::rand::SystemRandom;

use super::api::ApiError;
use crate::settings::AdminSettings;

/// Requests per second accepted from one client address; the bucket holds as many.
pub(crate) const RATE_LIMIT: u32 = 50;

/// Above this many addresses, the buckets that are full again are forgotten.
const TRACKED_ADDRESSES: usize = 4096;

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

/// The checks every request goes through.
pub(crate) struct Access {
    key: hmac::Key,
    reader: Option<hmac::Tag>,
    admin: Option<hmac::Tag>,
    origins: BTreeSet<String>,
    limiter: Mutex<RateLimiter>,
}

impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Access")
            .field("reader_token", &self.reader.is_some())
            .field("admin_token", &self.admin.is_some())
            .field("origins", &self.origins)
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
        Ok(Access {
            reader: tag(&settings.reader_token),
            admin: tag(&settings.admin_token),
            key,
            origins: settings.allowed_origins.iter().cloned().collect(),
            limiter: Mutex::new(RateLimiter::default()),
        })
    }

    /// Counts a request of `address` against the rate limit.
    pub(crate) fn admit(&self, address: IpAddr, now: Instant) -> Result<(), ApiError> {
        let mut limiter = self.limiter.lock().unwrap_or_else(PoisonError::into_inner);
        if limiter.take(address, now) { Ok(()) } else { Err(ApiError::rate_limited(RATE_LIMIT)) }
    }

    /// The `Origin` of a browser request, when it is allowed; `Ok(None)` without the header.
    pub(crate) fn origin(&self, headers: &HeaderMap) -> Result<Option<HeaderValue>, ApiError> {
        let Some(origin) = headers.get(header::ORIGIN) else { return Ok(None) };
        match origin.to_str() {
            Ok(text) if self.origins.contains(text) => Ok(Some(origin.clone())),
            Ok(text) => Err(ApiError::origin_not_allowed(text)),
            Err(_) => Err(ApiError::origin_not_allowed("(not text)")),
        }
    }

    /// The role of the caller. Without any token configured, every caller is admin (the listener is then
    /// on a loopback address).
    pub(crate) fn authenticate(&self, headers: &HeaderMap) -> Result<Role, ApiError> {
        if self.reader.is_none() && self.admin.is_none() {
            return Ok(Role::Admin);
        }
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
        if admin {
            Ok(Role::Admin)
        } else if reader {
            Ok(Role::Reader)
        } else {
            Err(ApiError::unauthenticated("the token is not valid"))
        }
    }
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

/// A token bucket per client address: [`RATE_LIMIT`] requests at once, refilled at [`RATE_LIMIT`] per
/// second.
#[derive(Default)]
struct RateLimiter {
    buckets: BTreeMap<IpAddr, Bucket>,
}

struct Bucket {
    tokens: f64,
    updated: Instant,
}

impl RateLimiter {
    fn take(&mut self, address: IpAddr, now: Instant) -> bool {
        let capacity = f64::from(RATE_LIMIT);
        if self.buckets.len() >= TRACKED_ADDRESSES && !self.buckets.contains_key(&address) {
            self.buckets.retain(|_, bucket| refill(bucket, now, capacity) < capacity);
            // Still full (many addresses at once): the address heard from longest ago goes.
            if self.buckets.len() >= TRACKED_ADDRESSES
                && let Some(oldest) =
                    self.buckets.iter().min_by_key(|(_, bucket)| bucket.updated).map(|(address, _)| *address)
            {
                self.buckets.remove(&oldest);
            }
        }
        let bucket = self.buckets.entry(address).or_insert(Bucket { tokens: capacity, updated: now });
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

    use super::*;
    use crate::settings::AdminToken;

    fn headers(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn access(reader: Option<&str>, admin: Option<&str>, origins: &[&str]) -> Access {
        let settings = AdminSettings {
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
        assert_eq!(access.authenticate(&bearer("read-me")), Ok(Role::Reader));
        assert_eq!(access.authenticate(&bearer("run-me")), Ok(Role::Admin));
        assert_eq!(
            access.authenticate(&headers(&[(header::AUTHORIZATION, "bearer run-me")])),
            Ok(Role::Admin)
        );
        for refused in [
            bearer("read-me2"),
            bearer(""),
            bearer("run"),
            headers(&[]),
            headers(&[(header::AUTHORIZATION, "Basic run-me")]),
        ] {
            let error = access.authenticate(&refused).unwrap_err();
            assert_eq!((error.status.as_u16(), error.code), (401, "unauthenticated"));
            assert!(!error.message.contains("run-me") && !error.message.contains("read-me"), "{error:?}");
        }
        assert!(require(Role::Reader, Role::Admin).is_err_and(|error| error.code == "forbidden"));
        assert!(require(Role::Admin, Role::Reader).is_ok());
        assert!(!format!("{access:?}").contains("run-me"));
        // Without any token every caller is admin.
        assert_eq!(super::tests::access(None, None, &[]).authenticate(&headers(&[])), Ok(Role::Admin));
        // A single token: the other role cannot be reached, and nothing passes without a token.
        let reader_only = super::tests::access(Some("only"), None, &[]);
        assert_eq!(reader_only.authenticate(&bearer("only")), Ok(Role::Reader));
        assert!(reader_only.authenticate(&headers(&[])).is_err());
    }

    #[test]
    fn origins_must_be_allowed() {
        let access = access(None, None, &["https://console.example"]);
        assert_eq!(access.origin(&headers(&[])), Ok(None));
        let allowed = headers(&[(header::ORIGIN, "https://console.example")]);
        assert_eq!(access.origin(&allowed).unwrap().unwrap(), "https://console.example");
        let refused = access.origin(&headers(&[(header::ORIGIN, "https://evil.example")])).unwrap_err();
        assert_eq!((refused.status.as_u16(), refused.code), (403, "origin_not_allowed"));
    }

    #[test]
    fn the_rate_limit_is_per_address_and_refills() {
        let access = access(None, None, &[]);
        let start = Instant::now();
        let one: IpAddr = [192, 0, 2, 1].into();
        let other: IpAddr = [192, 0, 2, 2].into();
        for _ in 0..RATE_LIMIT {
            assert!(access.admit(one, start).is_ok());
        }
        let limited = access.admit(one, start).unwrap_err();
        assert_eq!((limited.status.as_u16(), limited.code), (429, "rate_limited"));
        assert!(access.admit(other, start).is_ok(), "another address has its own bucket");
        assert!(access.admit(one, start + Duration::from_millis(100)).is_ok(), "refilled at 50 per second");
        // Many addresses: the full buckets are forgotten, the others kept.
        let mut limiter = RateLimiter::default();
        for index in 0..TRACKED_ADDRESSES as u32 + 1 {
            assert!(limiter.take(IpAddr::from(index.to_be_bytes()), start + Duration::from_secs(1)));
        }
        assert_eq!(limiter.buckets.len(), TRACKED_ADDRESSES, "bounded");
    }
}
