//! Signing in to the administration page (docs/ADMIN-API.md, 2.4).
//!
//! `microrti-cli page`, which has a token, asks for a *ticket* and opens the page with it in the fragment
//! of the address; the page exchanges it for a *page token*. A ticket in the history of a browser or on a
//! screen is worth nothing: it is good once, for a minute. The token of the caller, which is good for as
//! long as the server runs or more, never leaves `microrti-cli`.
//!
//! Neither is kept as text, only its HMAC-SHA-256 under a key drawn at start: looking a presented one up
//! by its HMAC tells nothing of those that are kept, whatever the time it takes.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use ring::hmac;

use super::access::Role;
use crate::settings::AdminToken;

/// How long a ticket is good for.
pub(crate) const TICKET_LIFE: Duration = Duration::from_secs(60);

/// How long a page token is good for.
pub(crate) const TOKEN_LIFE: Duration = Duration::from_secs(12 * 60 * 60);

/// Tickets and page tokens kept of each role. Beyond, the oldest of the role goes: a reader cannot sign an
/// administrator out.
const TICKETS: usize = 8;
const TOKENS: usize = 32;

/// A ticket or a page token that was given.
struct Given {
    tag: hmac::Tag,
    role: Role,
    until: Instant,
    /// For a ticket: the end of the token it was asked with, when that is a page token. What comes of the
    /// ticket ends then too, so that a page token cannot be made to last.
    token_until: Option<Instant>,
}

#[derive(Default)]
struct Kept {
    tickets: Vec<Given>,
    tokens: Vec<Given>,
}

/// What is given once: the text, which the server does not keep, and how long it is good for.
pub(crate) struct Secret {
    pub(crate) text: String,
    pub(crate) role: Role,
    pub(crate) life: Duration,
}

pub(crate) struct SignIn {
    key: hmac::Key,
    kept: Mutex<Kept>,
}

impl SignIn {
    /// `key` is the one of the tokens of the settings.
    pub(crate) fn new(key: hmac::Key) -> SignIn {
        SignIn { key, kept: Mutex::new(Kept::default()) }
    }

    /// A ticket for a caller of this role, whose own token ends at `token_until` if it is a page token.
    pub(crate) fn ticket(
        &self,
        role: Role,
        token_until: Option<Instant>,
        now: Instant,
    ) -> Result<Secret, String> {
        let text = random()?;
        let given = Given { tag: self.tag(&text), role, until: now + TICKET_LIFE, token_until };
        let mut kept = self.kept();
        keep(&mut kept.tickets, given, TICKETS, now);
        Ok(Secret { text, role, life: TICKET_LIFE })
    }

    /// The page token for a ticket, which is good no more; `None` for one that is not good, or not any more.
    pub(crate) fn exchange(&self, ticket: &str, now: Instant) -> Result<Option<Secret>, String> {
        let text = random()?;
        let tag = self.tag(ticket);
        let mut kept = self.kept();
        // Taken out before anything else is done with it: of two that present it at once, one finds it.
        let Some(index) = kept.tickets.iter().position(|given| same(&given.tag, &tag)) else {
            return Ok(None);
        };
        let ticket = kept.tickets.swap_remove(index);
        if ticket.until <= now {
            return Ok(None);
        }
        let until = (now + TOKEN_LIFE).min(ticket.token_until.unwrap_or(now + TOKEN_LIFE));
        let life = until.saturating_duration_since(now);
        if life.is_zero() {
            return Ok(None);
        }
        let given = Given { tag: self.tag(&text), role: ticket.role, until, token_until: None };
        keep(&mut kept.tokens, given, TOKENS, now);
        Ok(Some(Secret { text, role: ticket.role, life }))
    }

    /// The role of a page token, and when it ends.
    pub(crate) fn role_of(&self, token: &str, now: Instant) -> Option<(Role, Instant)> {
        let tag = self.tag(token);
        let kept = self.kept();
        let given = kept.tokens.iter().find(|given| given.until > now && same(&given.tag, &tag))?;
        Some((given.role, given.until))
    }

    fn tag(&self, text: &str) -> hmac::Tag {
        hmac::sign(&self.key, text.as_bytes())
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 256 random bits in hexadecimal, as the token a server generates.
fn random() -> Result<String, String> {
    AdminToken::generate().map(|token| token.secret().to_owned()).map_err(|error| error.to_string())
}

fn same(one: &hmac::Tag, other: &hmac::Tag) -> bool {
    one.as_ref() == other.as_ref()
}

/// Adds `given`, without those whose time has passed, nor more than `most` of its role.
fn keep(all: &mut Vec<Given>, given: Given, most: usize, now: Instant) {
    all.retain(|other| other.until > now);
    let of_role = all.iter().filter(|other| other.role == given.role).count();
    if of_role >= most
        && let Some(oldest) = all.iter().position(|other| other.role == given.role)
    {
        // In the order they were given.
        all.remove(oldest);
    }
    all.push(given);
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use ring::rand::SystemRandom;

    use super::*;

    fn sign_in() -> SignIn {
        SignIn::new(hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).unwrap())
    }

    #[test]
    fn a_ticket_is_good_once() {
        let (sign_in, now) = (sign_in(), Instant::now());
        for role in [Role::Reader, Role::Admin] {
            let ticket = sign_in.ticket(role, None, now).unwrap();
            assert_eq!((ticket.text.len(), ticket.role, ticket.life), (64, role, TICKET_LIFE));
            // Neither is the other.
            assert_eq!(sign_in.role_of(&ticket.text, now), None);
            let token = sign_in.exchange(&ticket.text, now).unwrap().expect("a token");
            assert_eq!((token.text.len(), token.role, token.life), (64, role, TOKEN_LIFE));
            assert_ne!(token.text, ticket.text);
            assert!(sign_in.exchange(&ticket.text, now).unwrap().is_none(), "used");
            assert!(sign_in.exchange(&token.text, now).unwrap().is_none(), "not a ticket");
            assert_eq!(sign_in.role_of(&token.text, now), Some((role, now + TOKEN_LIFE)));
        }
        assert!(sign_in.exchange("", now).unwrap().is_none());
        assert_eq!(sign_in.role_of("", now), None);
    }

    #[test]
    fn of_those_who_present_a_ticket_at_once_one_gets_a_token() {
        const CALLERS: usize = 8;
        let sign_in = Arc::new(sign_in());
        for _ in 0..200 {
            let ticket = sign_in.ticket(Role::Admin, None, Instant::now()).unwrap().text;
            let barrier = Arc::new(Barrier::new(CALLERS));
            let callers: Vec<_> = (0..CALLERS)
                .map(|_| {
                    let (sign_in, barrier, ticket) =
                        (Arc::clone(&sign_in), Arc::clone(&barrier), ticket.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        sign_in.exchange(&ticket, Instant::now()).unwrap().is_some()
                    })
                })
                .collect();
            let got = callers.into_iter().map(|caller| caller.join().unwrap()).filter(|got| *got).count();
            assert_eq!(got, 1);
        }
    }

    #[test]
    fn both_have_their_time() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let late = |life: Duration| now + life;
        let early = |life: Duration| now + life - Duration::from_millis(1);
        let ticket = sign_in.ticket(Role::Reader, None, now).unwrap().text;
        assert!(sign_in.exchange(&ticket, late(TICKET_LIFE)).unwrap().is_none());
        assert!(sign_in.exchange(&ticket, now).unwrap().is_none(), "it was given up");
        let ticket = sign_in.ticket(Role::Reader, None, now).unwrap().text;
        assert!(sign_in.exchange(&ticket, early(TICKET_LIFE)).unwrap().is_some());

        let ticket = sign_in.ticket(Role::Reader, None, now).unwrap().text;
        let token = sign_in.exchange(&ticket, now).unwrap().unwrap().text;
        assert!(sign_in.role_of(&token, early(TOKEN_LIFE)).is_some());
        assert!(sign_in.role_of(&token, late(TOKEN_LIFE)).is_none());
    }

    #[test]
    fn a_page_token_cannot_be_made_to_last() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let end = now + TOKEN_LIFE;
        // A ticket asked for with a page token, an hour before that one ends.
        let later = end - Duration::from_secs(3600);
        let ticket = sign_in.ticket(Role::Admin, Some(end), later).unwrap().text;
        let token = sign_in.exchange(&ticket, later).unwrap().unwrap();
        assert_eq!(token.life, Duration::from_secs(3600));
        assert_eq!(sign_in.role_of(&token.text, later), Some((Role::Admin, end)));
        assert_eq!(sign_in.role_of(&token.text, end), None);
        // And one exchanged after it ended.
        let last = end - Duration::from_secs(1);
        let ticket = sign_in.ticket(Role::Admin, Some(end), last).unwrap().text;
        assert!(sign_in.exchange(&ticket, end).unwrap().is_none());
    }

    #[test]
    fn they_are_bounded_and_a_reader_does_not_sign_an_administrator_out() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let token = |role: Role| {
            let ticket = sign_in.ticket(role, None, now).unwrap().text;
            sign_in.exchange(&ticket, now).unwrap().unwrap().text
        };
        let administrator = token(Role::Admin);
        let ticket = sign_in.ticket(Role::Admin, None, now).unwrap().text;
        let readers: Vec<String> = (0..10 * TOKENS).map(|_| token(Role::Reader)).collect();
        let waiting: Vec<String> =
            (0..10 * TICKETS).map(|_| sign_in.ticket(Role::Reader, None, now).unwrap().text).collect();
        {
            let kept = sign_in.kept();
            assert_eq!((kept.tickets.len(), kept.tokens.len()), (TICKETS + 1, TOKENS + 1));
        }
        assert!(sign_in.role_of(&administrator, now).is_some());
        assert!(sign_in.exchange(&ticket, now).unwrap().is_some());
        // The last ones are those that are kept.
        assert!(sign_in.role_of(&readers[0], now).is_none());
        assert!(sign_in.role_of(readers.last().unwrap(), now).is_some());
        assert!(sign_in.exchange(&waiting[0], now).unwrap().is_none());
        assert!(sign_in.exchange(waiting.last().unwrap(), now).unwrap().is_some());
        // Those whose time has passed make room.
        sign_in.ticket(Role::Reader, None, now + TICKET_LIFE).unwrap();
        assert_eq!(sign_in.kept().tickets.len(), 1);
    }
}
