//! Public session ids.
//!
//! The session identifier of the Federate Protocol (12.13.4.3) is enough to resume a session, or to have
//! it deleted by a resume that fails (12.13.4.6): it never leaves the session layer. Everything the server
//! shows (its log, the administration API, the event log and its files) names a session by a public id
//! instead: the first 64 bits of the HMAC-SHA-256 of the protocol identifier, under a key drawn at random
//! when the server starts, written as 16 lowercase hexadecimal digits. It is stable for the life of the
//! session, the same everywhere, and tells nothing about the protocol identifier.

use std::fmt;

use microrti_fedpro::SessionId;
use ring::hmac;
use ring::rand::SystemRandom;

/// The key of the public ids of one server.
pub(crate) struct SessionIds {
    key: hmac::Key,
}

impl fmt::Debug for SessionIds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionIds")
    }
}

impl SessionIds {
    /// A key drawn at random. Fails only when the system provides no random bytes.
    pub(crate) fn new() -> Result<SessionIds, String> {
        hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new())
            .map(|key| SessionIds { key })
            .map_err(|_| "the system provides no random bytes for the key of the session ids".to_owned())
    }

    /// The public id of a session.
    pub(crate) fn public(&self, session: SessionId) -> PublicSession {
        let tag = hmac::sign(&self.key, &session.get().to_be_bytes());
        let mut first = [0u8; 8];
        first.copy_from_slice(&tag.as_ref()[..8]);
        PublicSession(u64::from_be_bytes(first))
    }
}

/// The public id of a session: 16 lowercase hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct PublicSession(u64);

impl PublicSession {
    /// Reads 1 to 16 hexadecimal digits, of either case.
    pub(crate) fn parse(text: &str) -> Option<PublicSession> {
        let digits = text.trim();
        let valid =
            !digits.is_empty() && digits.len() <= 16 && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !valid {
            return None;
        }
        u64::from_str_radix(digits, 16).ok().map(PublicSession)
    }

    /// The number, for ordering and cursors.
    pub(crate) const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for PublicSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_ids_are_stable_distinct_and_unrelated_to_the_protocol_ids() {
        let ids = SessionIds::new().unwrap();
        let session = SessionId::new(0x0123_4567_89ab_cdef).unwrap();
        let public = ids.public(session);
        assert_eq!(public, ids.public(session), "stable");
        assert_ne!(public.get(), session.get());
        assert_ne!(public, ids.public(SessionId::new(0x0123_4567_89ab_cdee).unwrap()));
        assert_ne!(public, SessionIds::new().unwrap().public(session), "a key per server");
        let text = public.to_string();
        assert_eq!(text.len(), 16);
        assert!(text.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        assert_eq!(PublicSession::parse(&text), Some(public));
        assert_eq!(PublicSession::parse(&text.to_ascii_uppercase()), Some(public));
        assert_eq!(PublicSession::parse("ff"), Some(PublicSession(255)));
        for wrong in ["", "x", "0123456789abcdef0", "+1", " "] {
            assert_eq!(PublicSession::parse(wrong), None, "{wrong:?}");
        }
    }
}
