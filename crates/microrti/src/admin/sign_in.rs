//! Signing in to the administration page (docs/ADMIN-API.md, 2.4).
//!
//! `microrti-cli page`, which has a token, asks for a *ticket* and opens the page with it in the fragment
//! of the address; the page exchanges it for a *page token*. A ticket in the history of a browser or on a
//! screen is worth nothing: it is good once, for a minute. The token of the caller, which is good for as
//! long as the server runs or more, never leaves `microrti-cli`.
//!
//! While the browser starts, the other users of the host can read the ticket on its command line, and be
//! the first to present it. So a ticket presented again, as an authorization code of OAuth (RFC 6749,
//! 4.1.2), withdraws the token it gave, whoever has it, and everything that came of that token.
//!
//! Neither is kept as text, only its HMAC-SHA-256 under a key drawn at start: looking a presented one up
//! by its HMAC tells nothing of those that are kept, whatever the time it takes.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use ring::hmac;
use tokio::sync::watch;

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

/// The page tokens that come of one ticket: the one it gave, those of the tickets that were asked for with
/// that one, and so on. They are withdrawn together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Family(u64);

/// What a page token gives besides its role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SignedIn {
    /// The number of the token.
    id: u64,
    /// When it ends.
    pub(crate) until: Instant,
    /// When it ends, by the clock of the system, as the page is told: never later for a token of a ticket
    /// that this one asked for, whichever moments the two clocks were read at.
    until_wall: SystemTime,
    family: Family,
}

/// A ticket that waits to be exchanged.
struct Ticket {
    tag: hmac::Tag,
    role: Role,
    until: Instant,
    /// The page token it was asked for with, if it was one. What comes of the ticket ends with that token,
    /// so that a page token cannot be made to last.
    of: Option<SignedIn>,
}

/// A page token.
struct Token {
    tag: hmac::Tag,
    role: Role,
    page: SignedIn,
    /// The ticket it was given for, and the one that the family comes from: whichever is presented again,
    /// the family is withdrawn. The second one is here for every member to know it: whoever took it cannot
    /// have it forgotten by asking for more tokens than are kept.
    tickets: [hmac::Tag; 2],
    /// The end of the time its ticket was good for.
    ticket_until: Instant,
    /// Not good any more, before its time.
    withdrawn: bool,
}

impl Token {
    fn is_good(&self, now: Instant) -> bool {
        !self.withdrawn && now < self.page.until
    }
}

/// What has a role and a time.
trait Kept {
    fn role(&self) -> Role;
    /// Whether the server still has a use for it.
    fn serves(&self, now: Instant) -> bool;
}

impl Kept for Ticket {
    fn role(&self) -> Role {
        self.role
    }

    fn serves(&self, now: Instant) -> bool {
        now < self.until
    }
}

impl Kept for Token {
    fn role(&self) -> Role {
        self.role
    }

    /// As long as it is good, and for the time of its ticket, to tell that the ticket has been used.
    fn serves(&self, now: Instant) -> bool {
        self.is_good(now) || now < self.ticket_until
    }
}

#[derive(Default)]
struct Book {
    tickets: Vec<Ticket>,
    tokens: Vec<Token>,
    /// The number of the last token, and of the last family.
    last: u64,
}

impl Book {
    /// A member of `family` that is good; `None` when the family was withdrawn, or has none any more.
    fn good_member(&self, family: Family, now: Instant) -> Option<&Token> {
        self.tokens.iter().find(|token| token.page.family == family && token.is_good(now))
    }

    /// Whether a token is good: not withdrawn, nor gone to make room, and in its time.
    fn is_good(&self, page: SignedIn, now: Instant) -> bool {
        self.tokens.iter().any(|token| token.page.id == page.id && token.is_good(now))
    }

    /// Takes one token back, and the tickets that were asked for with it.
    fn end(&mut self, page: SignedIn) {
        self.tickets.retain(|ticket| ticket.of.is_none_or(|of| of.id != page.id));
        for token in self.tokens.iter_mut().filter(|token| token.page.id == page.id) {
            token.withdrawn = true;
        }
    }

    /// Takes back every token of `family`, and the tickets that would give others.
    fn withdraw(&mut self, family: Family) {
        self.tickets.retain(|ticket| ticket.of.is_none_or(|of| of.family != family));
        for token in self.tokens.iter_mut().filter(|token| token.page.family == family) {
            token.withdrawn = true;
        }
    }
}

/// What is given once: the text, which the server does not keep, and how long it is good for.
#[derive(Debug)]
pub(crate) struct Secret {
    pub(crate) text: String,
    pub(crate) role: Role,
    pub(crate) life: Duration,
    /// The end of `life`, by the clock of the system.
    pub(crate) expires_at: SystemTime,
}

/// What a ticket is worth.
#[derive(Debug)]
pub(crate) enum Exchange {
    /// A page token.
    Token(Secret),
    /// Nothing: it was never given, or its time has passed.
    Unknown,
    /// It was exchanged before. What it gave is withdrawn.
    Reused,
}

pub(crate) struct SignIn {
    key: hmac::Key,
    book: Mutex<Book>,
    /// Changes each time a token ends before its time.
    ends: watch::Sender<u64>,
}

impl SignIn {
    /// `key` is the one of the tokens of the settings.
    pub(crate) fn new(key: hmac::Key) -> SignIn {
        SignIn { key, book: Mutex::default(), ends: watch::Sender::new(0) }
    }

    /// A ticket for a caller of this role, signed in with a page token or not; `None` when that token has
    /// just been withdrawn.
    pub(crate) fn ticket(
        &self,
        role: Role,
        of: Option<SignedIn>,
        now: Instant,
    ) -> Result<Option<Secret>, String> {
        let text = random()?;
        let ticket = Ticket { tag: self.tag(&text), role, until: now + TICKET_LIFE, of };
        let mut book = self.book();
        if of.is_some_and(|of| !book.is_good(of, now)) {
            return Ok(None);
        }
        keep(&mut book.tickets, ticket, TICKETS, now);
        Ok(Some(Secret { text, role, life: TICKET_LIFE, expires_at: SystemTime::now() + TICKET_LIFE }))
    }

    /// The page token for a ticket, which is good no more. One that was exchanged before withdraws what it
    /// gave.
    pub(crate) fn exchange(&self, ticket: &str, now: Instant) -> Result<Exchange, String> {
        let text = random()?;
        let tag = self.tag(ticket);
        let mut book = self.book();
        // Under one lock: of two that present it at once, one finds it, and the other finds it used.
        let Some(index) = book.tickets.iter().position(|ticket| same(&ticket.tag, &tag)) else {
            let used =
                |token: &&Token| token.serves(now) && token.tickets.iter().any(|ticket| same(ticket, &tag));
            let Some(family) = book.tokens.iter().find(used).map(|token| token.page.family) else {
                return Ok(Exchange::Unknown);
            };
            book.withdraw(family);
            drop(book);
            self.tell();
            return Ok(Exchange::Reused);
        };
        let ticket = book.tickets.remove(index);
        if ticket.until <= now {
            return Ok(Exchange::Unknown);
        }
        let (longest, longest_wall) = (now + TOKEN_LIFE, SystemTime::now() + TOKEN_LIFE);
        let id = book.last + 1;
        let (family, first, until, until_wall) = match ticket.of {
            None => (Family(id), ticket.tag, longest, longest_wall),
            Some(of) => {
                // Its family has a member that is good, or the ticket is worth nothing either.
                let Some(member) = book.good_member(of.family, now) else { return Ok(Exchange::Unknown) };
                (of.family, member.tickets[1], longest.min(of.until), longest_wall.min(of.until_wall))
            }
        };
        let life = until.saturating_duration_since(now);
        if life.is_zero() {
            return Ok(Exchange::Unknown);
        }
        book.last = id;
        let token = Token {
            tag: self.tag(&text),
            role: ticket.role,
            page: SignedIn { id, until, until_wall, family },
            tickets: [ticket.tag, first],
            ticket_until: ticket.until,
            withdrawn: false,
        };
        let made_room = keep(&mut book.tokens, token, TOKENS, now);
        drop(book);
        if made_room {
            self.tell();
        }
        Ok(Exchange::Token(Secret { text, role: ticket.role, life, expires_at: until_wall }))
    }

    /// The role of a page token, and what else it gives.
    pub(crate) fn role_of(&self, token: &str, now: Instant) -> Option<(Role, SignedIn)> {
        let tag = self.tag(token);
        let book = self.book();
        let token = book.tokens.iter().find(|token| token.is_good(now) && same(&token.tag, &tag))?;
        Some((token.role, token.page))
    }

    /// Ends a page token.
    pub(crate) fn end(&self, page: SignedIn) {
        self.book().end(page);
        self.tell();
    }

    /// Waits until a page token is good no more: its time has passed, it was ended or withdrawn, or it went
    /// to make room for another.
    pub(crate) async fn ended(&self, page: SignedIn) {
        // From before the first look: no end is missed.
        let mut ends = self.ends.subscribe();
        let mut time = std::pin::pin!(tokio::time::sleep_until(page.until.into()));
        while self.book().is_good(page, Instant::now()) {
            tokio::select! {
                () = &mut time => return,
                changed = ends.changed() => if changed.is_err() { return },
            }
        }
    }

    /// Tells those that wait in [`Self::ended`] to look again.
    fn tell(&self) {
        self.ends.send_modify(|count| *count = count.wrapping_add(1));
    }

    fn tag(&self, text: &str) -> hmac::Tag {
        hmac::sign(&self.key, text.as_bytes())
    }

    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 256 random bits in hexadecimal, as the token a server generates.
fn random() -> Result<String, String> {
    AdminToken::generate().map(|token| token.secret().to_owned()).map_err(|error| error.to_string())
}

fn same(one: &hmac::Tag, other: &hmac::Tag) -> bool {
    one.as_ref() == other.as_ref()
}

/// Adds `one`, without those that serve no more, nor more than `most` of its role: whether another one had
/// to make room.
fn keep<T: Kept>(all: &mut Vec<T>, one: T, most: usize, now: Instant) -> bool {
    all.retain(|other| other.serves(now));
    let of_role = all.iter().filter(|other| other.role() == one.role()).count();
    // In the order they were given.
    let oldest = all.iter().position(|other| other.role() == one.role()).filter(|_| of_role >= most);
    if let Some(oldest) = oldest {
        all.remove(oldest);
    }
    all.push(one);
    oldest.is_some()
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use ring::rand::SystemRandom;

    use super::*;

    fn sign_in() -> SignIn {
        SignIn::new(hmac::Key::generate(hmac::HMAC_SHA256, &SystemRandom::new()).unwrap())
    }

    /// A ticket, asked for with a page token or not.
    fn ticket(sign_in: &SignIn, role: Role, of: Option<SignedIn>, now: Instant) -> String {
        sign_in.ticket(role, of, now).unwrap().expect("a ticket").text
    }

    /// The token of a ticket.
    fn token(exchange: Result<Exchange, String>) -> Secret {
        match exchange.unwrap() {
            Exchange::Token(token) => token,
            other => panic!("no token: {other:?}"),
        }
    }

    /// A page token, with what it gives.
    fn signed_in(sign_in: &SignIn, ticket: &str, now: Instant) -> (String, SignedIn) {
        let token = token(sign_in.exchange(ticket, now)).text;
        let (_, page) = sign_in.role_of(&token, now).expect("a good token");
        (token, page)
    }

    fn is_unknown(exchange: Result<Exchange, String>) -> bool {
        matches!(exchange, Ok(Exchange::Unknown))
    }

    fn is_reused(exchange: Result<Exchange, String>) -> bool {
        matches!(exchange, Ok(Exchange::Reused))
    }

    /// The end that a page is told for a token of a ticket it asked for is never later than its own, even
    /// when the clock of the system is read later than the one that times the tokens (a loaded host).
    #[test]
    fn a_token_of_a_page_is_never_told_to_end_later_than_the_page() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let first = sign_in.ticket(Role::Admin, None, now).unwrap().expect("a ticket");
        let parent = token(sign_in.exchange(&first.text, now));
        let (_, page) = sign_in.role_of(&parent.text, now).expect("a good token");
        // The next exchange is timed a little earlier than the clock of the system says.
        std::thread::sleep(Duration::from_millis(5));
        let second = sign_in.ticket(Role::Admin, Some(page), now).unwrap().expect("a ticket");
        let child = token(sign_in.exchange(&second.text, now));
        assert!(child.expires_at <= parent.expires_at, "{:?} {:?}", child.expires_at, parent.expires_at);
        assert_eq!(child.life, parent.life);
    }

    #[test]
    fn a_ticket_is_good_once() {
        let (sign_in, now) = (sign_in(), Instant::now());
        for role in [Role::Reader, Role::Admin] {
            let ticket = sign_in.ticket(role, None, now).unwrap().expect("a ticket");
            assert_eq!((ticket.text.len(), ticket.role, ticket.life), (64, role, TICKET_LIFE));
            // Neither is the other.
            assert_eq!(sign_in.role_of(&ticket.text, now), None);
            let token = token(sign_in.exchange(&ticket.text, now));
            assert_eq!((token.text.len(), token.role, token.life), (64, role, TOKEN_LIFE));
            assert_ne!(token.text, ticket.text);
            assert!(is_unknown(sign_in.exchange(&token.text, now)), "not a ticket");
            let (given, page) = sign_in.role_of(&token.text, now).expect("a good token");
            assert_eq!((given, page.until), (role, now + TOKEN_LIFE));
            assert!(is_reused(sign_in.exchange(&ticket.text, now)), "used");
        }
        assert!(is_unknown(sign_in.exchange("", now)));
        assert_eq!(sign_in.role_of("", now), None);
    }

    #[test]
    fn a_ticket_presented_again_withdraws_what_came_of_it() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let good = |token: &str, at: Instant| sign_in.role_of(token, at).is_some();
        // Within the minute of the ticket, just after it, and when the token is about to end.
        for at in [now, now + TICKET_LIFE, now + TOKEN_LIFE - Duration::from_millis(1)] {
            let stolen = ticket(&sign_in, Role::Admin, None, now);
            let other = ticket(&sign_in, Role::Admin, None, now);
            let (token, page) = signed_in(&sign_in, &stolen, now);
            let (other_token, _) = signed_in(&sign_in, &other, now);
            // What the token was used for: another token, and a ticket for the next one.
            let (second, second_page) =
                signed_in(&sign_in, &ticket(&sign_in, Role::Admin, Some(page), now), now);
            assert_eq!(page.family, second_page.family);
            let waiting = ticket(&sign_in, Role::Admin, Some(second_page), at);
            assert!(good(&token, at) && good(&second, at));

            assert!(is_reused(sign_in.exchange(&stolen, at)));
            assert!(!good(&token, at) && !good(&second, at), "{:?}", at - now);
            assert!(is_unknown(sign_in.exchange(&waiting, at)));
            for page in [page, second_page] {
                assert!(sign_in.ticket(Role::Admin, Some(page), at).unwrap().is_none(), "no way back");
            }
            assert!(good(&other_token, at), "the one of another ticket");
            // A third time: it is said again for the minute of the ticket, then forgotten.
            assert!(is_reused(sign_in.exchange(&stolen, now)));
            assert!(good(&other_token, at));
            if at > now {
                assert!(is_unknown(sign_in.exchange(&stolen, at)));
            }
        }
    }

    #[test]
    fn any_ticket_of_a_family_withdraws_it() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let (first, page) = signed_in(&sign_in, &ticket(&sign_in, Role::Reader, None, now), now);
        let next = ticket(&sign_in, Role::Reader, Some(page), now);
        let (second, _) = signed_in(&sign_in, &next, now);
        assert!(is_reused(sign_in.exchange(&next, now)));
        assert_eq!((sign_in.role_of(&first, now), sign_in.role_of(&second, now)), (None, None));
    }

    #[test]
    fn only_a_ticket_that_was_exchanged_withdraws_anything() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let (token, page) = signed_in(&sign_in, &ticket(&sign_in, Role::Admin, None, now), now);
        let of_page = ticket(&sign_in, Role::Admin, Some(page), now);
        let late = ticket(&sign_in, Role::Admin, None, now);
        let then = now + TICKET_LIFE;
        // Never given, or presented for the first time when it is too late, and again.
        for presented in ["", &"0".repeat(64), &token, &late, &late, &of_page, &of_page] {
            assert!(is_unknown(sign_in.exchange(presented, then)), "{presented}");
            assert_eq!(sign_in.role_of(&token, then), Some((Role::Admin, page)));
        }
    }

    #[test]
    fn whoever_took_a_ticket_cannot_have_it_forgotten() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let stolen = ticket(&sign_in, Role::Admin, None, now);
        let (token, mut page) = signed_in(&sign_in, &stolen, now);
        // As many tokens as it takes for the first one to make room, each asked for with the one before.
        let mut others = Vec::new();
        for _ in 0..2 * TOKENS {
            let next;
            (next, page) = signed_in(&sign_in, &ticket(&sign_in, Role::Admin, Some(page), now), now);
            others.push(next);
        }
        assert_eq!(sign_in.role_of(&token, now), None);
        assert!(sign_in.role_of(others.last().unwrap(), now).is_some());
        assert!(is_reused(sign_in.exchange(&stolen, now)));
        assert!(others.iter().all(|token| sign_in.role_of(token, now).is_none()));
    }

    #[tokio::test]
    async fn the_end_of_a_token_is_told() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let (stolen, other) =
            (ticket(&sign_in, Role::Admin, None, now), ticket(&sign_in, Role::Admin, None, now));
        let (_, page) = signed_in(&sign_in, &stolen, now);
        let (_, other_page) = signed_in(&sign_in, &other, now);
        let mut told = Box::pin(sign_in.ended(page));
        let mut not_told = Box::pin(sign_in.ended(other_page));
        let moment = Duration::from_millis(20);
        assert!(tokio::time::timeout(moment, &mut told).await.is_err());
        assert!(tokio::time::timeout(moment, &mut not_told).await.is_err());
        assert!(is_reused(sign_in.exchange(&stolen, now)));
        tokio::time::timeout(Duration::from_secs(10), told).await.expect("told");
        assert!(tokio::time::timeout(moment, &mut not_told).await.is_err());
        // And one that asks too late is told at once.
        tokio::time::timeout(Duration::from_secs(10), sign_in.ended(page)).await.expect("told");

        // One that goes to make room for another.
        for _ in 0..TOKENS {
            signed_in(&sign_in, &ticket(&sign_in, Role::Admin, None, now), now);
        }
        tokio::time::timeout(Duration::from_secs(10), not_told).await.expect("told");

        // One whose time has passed.
        let (_, page) = signed_in(&sign_in, &ticket(&sign_in, Role::Reader, None, now), now);
        let end = Instant::now() + Duration::from_millis(40);
        let short = ticket(&sign_in, Role::Reader, Some(SignedIn { until: end, ..page }), now);
        let (_, short) = signed_in(&sign_in, &short, now);
        tokio::time::timeout(Duration::from_secs(10), sign_in.ended(short)).await.expect("told");
        assert!(Instant::now() >= end);
        assert!(tokio::time::timeout(moment, sign_in.ended(page)).await.is_err());
    }

    #[test]
    fn a_token_that_is_ended_takes_its_tickets_along() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let (ended, page) = signed_in(&sign_in, &ticket(&sign_in, Role::Admin, None, now), now);
        let (other, other_page) = signed_in(&sign_in, &ticket(&sign_in, Role::Admin, Some(page), now), now);
        let of_page = ticket(&sign_in, Role::Admin, Some(page), now);
        let of_other = ticket(&sign_in, Role::Admin, Some(other_page), now);
        sign_in.end(page);
        assert_eq!(sign_in.role_of(&ended, now), None);
        assert!(is_unknown(sign_in.exchange(&of_page, now)));
        assert!(sign_in.ticket(Role::Admin, Some(page), now).unwrap().is_none());
        // The page that signed in with it is another one.
        assert_eq!(sign_in.role_of(&other, now), Some((Role::Admin, other_page)));
        token(sign_in.exchange(&of_other, now));
    }

    #[test]
    fn of_those_who_present_a_ticket_at_once_none_is_left_with_a_token() {
        const CALLERS: usize = 8;
        let sign_in = Arc::new(sign_in());
        for _ in 0..200 {
            let ticket = ticket(&sign_in, Role::Admin, None, Instant::now());
            let barrier = Arc::new(Barrier::new(CALLERS));
            let callers: Vec<_> = (0..CALLERS)
                .map(|_| {
                    let (sign_in, barrier, ticket) =
                        (Arc::clone(&sign_in), Arc::clone(&barrier), ticket.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        match sign_in.exchange(&ticket, Instant::now()).unwrap() {
                            Exchange::Token(token) => Some(token.text),
                            Exchange::Reused => None,
                            Exchange::Unknown => panic!("it was given"),
                        }
                    })
                })
                .collect();
            let got: Vec<String> = callers.into_iter().filter_map(|caller| caller.join().unwrap()).collect();
            assert_eq!(got.len(), 1);
            assert_eq!(sign_in.role_of(&got[0], Instant::now()), None);
        }
    }

    #[test]
    fn both_have_their_time() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let late = |life: Duration| now + life;
        let early = |life: Duration| now + life - Duration::from_millis(1);
        let first = ticket(&sign_in, Role::Reader, None, now);
        assert!(is_unknown(sign_in.exchange(&first, late(TICKET_LIFE))));
        assert!(is_unknown(sign_in.exchange(&first, now)), "it was given up");
        let second = ticket(&sign_in, Role::Reader, None, now);
        token(sign_in.exchange(&second, early(TICKET_LIFE)));

        let third = ticket(&sign_in, Role::Reader, None, now);
        let token = token(sign_in.exchange(&third, now)).text;
        assert!(sign_in.role_of(&token, early(TOKEN_LIFE)).is_some());
        assert!(sign_in.role_of(&token, late(TOKEN_LIFE)).is_none());
    }

    #[test]
    fn a_page_token_cannot_be_made_to_last() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let end = now + TOKEN_LIFE;
        let (_, page) = signed_in(&sign_in, &ticket(&sign_in, Role::Admin, None, now), now);
        assert_eq!(page.until, end);
        // A ticket asked for with a page token, an hour before that one ends.
        let later = end - Duration::from_secs(3600);
        let next = ticket(&sign_in, Role::Admin, Some(page), later);
        let token = token(sign_in.exchange(&next, later));
        assert_eq!(token.life, Duration::from_secs(3600));
        let (_, next_page) = sign_in.role_of(&token.text, later).expect("a good token");
        assert_eq!((next_page.until, next_page.family), (end, page.family));
        assert_eq!(sign_in.role_of(&token.text, end), None);
        // And one exchanged after it ended.
        let last = end - Duration::from_secs(1);
        let next = ticket(&sign_in, Role::Admin, Some(page), last);
        assert!(is_unknown(sign_in.exchange(&next, end)));
        assert!(sign_in.ticket(Role::Admin, Some(page), end).unwrap().is_none());
    }

    #[test]
    fn they_are_bounded_and_a_reader_does_not_sign_an_administrator_out() {
        let (sign_in, now) = (sign_in(), Instant::now());
        let page_token = |role: Role| signed_in(&sign_in, &ticket(&sign_in, role, None, now), now).0;
        let administrator = page_token(Role::Admin);
        let of_administrator = ticket(&sign_in, Role::Admin, None, now);
        let readers: Vec<String> = (0..10 * TOKENS).map(|_| page_token(Role::Reader)).collect();
        let waiting: Vec<String> =
            (0..10 * TICKETS).map(|_| ticket(&sign_in, Role::Reader, None, now)).collect();
        {
            let book = sign_in.book();
            assert_eq!((book.tickets.len(), book.tokens.len()), (TICKETS + 1, TOKENS + 1));
        }
        assert!(sign_in.role_of(&administrator, now).is_some());
        token(sign_in.exchange(&of_administrator, now));
        // The last ones are those that are kept.
        assert!(sign_in.role_of(&readers[0], now).is_none());
        assert!(sign_in.role_of(readers.last().unwrap(), now).is_some());
        assert!(is_unknown(sign_in.exchange(&waiting[0], now)));
        token(sign_in.exchange(waiting.last().unwrap(), now));
        // Those whose time has passed make room, used tickets too.
        ticket(&sign_in, Role::Reader, None, now + TICKET_LIFE);
        assert_eq!(sign_in.book().tickets.len(), 1);
        let much_later = now + TOKEN_LIFE;
        signed_in(&sign_in, &ticket(&sign_in, Role::Reader, None, much_later), much_later);
        let book = sign_in.book();
        assert_eq!((book.tickets.len(), book.tokens.len()), (0, 1));
    }
}
