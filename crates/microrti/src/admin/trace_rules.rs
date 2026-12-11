//! The trace rules (docs/ADMIN-API.md, 3.6): which federates are traced from the moment they join. A
//! federate that is being written fails early, in its join or its declarations, before anybody can ask for
//! the trace of a handle it did not have yet; and a federate that is started again has another handle.
//!
//! The rules are matched under the engine lock, at each Join Federation Execution that succeeds (4.11), in
//! [`super::Taps::joined`]; with no rule, that costs one atomic read per call.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::SystemTime;

use axum::body::Bytes;
use axum::extract::{Extension, RawQuery, State};
use axum::response::Response;
use microrti_admin_proto::v1;

use super::access::Caller;
use super::api::{self, ApiError, Page, Params, cursor_after, envelope, page_of, parse_cursor, rfc3339};
use super::engine::Args;
use super::taps::TraceFilter;
use super::trace::{self, TraceConfig};
use super::{ActionSubject, AdminState};

/// The most rules there can be.
const MOST: usize = 100;

/// Which federates to trace, and how.
#[derive(Clone, Debug)]
pub(crate) struct Rule {
    id: u32,
    which: Which,
    config: TraceConfig,
    filter: TraceFilter,
    created_at: SystemTime,
}

/// The federates a rule is for: those that agree with each of these that is given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Which {
    federation: Option<String>,
    name: Option<String>,
    federate_type: Option<String>,
}

impl Which {
    fn matches(&self, federation: &str, name: &str, federate_type: &str) -> bool {
        let agrees = |given: &Option<String>, value: &str| given.as_ref().is_none_or(|given| given == value);
        agrees(&self.federation, federation)
            && agrees(&self.name, name)
            && agrees(&self.federate_type, federate_type)
    }
}

impl Rule {
    fn message(&self, state: &AdminState) -> v1::TraceRule {
        v1::TraceRule {
            id: self.id,
            federation: self.which.federation.clone(),
            federate_name: self.which.name.clone(),
            federate_type: self.which.federate_type.clone(),
            config: Some(self.config.message(state.traces.default_directory())),
            created_at: rfc3339(self.created_at),
        }
    }
}

/// The rules of one server, for as long as it runs.
#[derive(Debug, Default)]
pub(crate) struct Rules {
    /// There is one at least.
    any: AtomicBool,
    book: RwLock<Book>,
}

#[derive(Debug, Default)]
struct Book {
    /// In the order they were added.
    rules: Vec<Rule>,
    /// The number of the last one.
    last: u32,
}

impl Rules {
    pub(crate) fn any(&self) -> bool {
        self.any.load(Ordering::Acquire)
    }

    /// How to trace a federate that joins, and the number of the rule that says it; `None` not to. Of
    /// several rules that match, the last one added counts.
    pub(crate) fn of(
        &self,
        federation: &str,
        name: &str,
        federate_type: &str,
    ) -> Option<(u32, TraceConfig, TraceFilter)> {
        let book = self.book.read().unwrap_or_else(PoisonError::into_inner);
        let rule =
            book.rules.iter().rev().find(|rule| rule.which.matches(federation, name, federate_type))?;
        Some((rule.id, rule.config.clone(), rule.filter.clone()))
    }

    pub(crate) fn has(&self, id: u32) -> bool {
        self.book.read().unwrap_or_else(PoisonError::into_inner).rules.iter().any(|rule| rule.id == id)
    }

    /// Adds a rule; `None` when there are too many.
    fn add(&self, which: Which, config: TraceConfig, filter: TraceFilter) -> Option<Rule> {
        let mut book = self.book.write().unwrap_or_else(PoisonError::into_inner);
        if book.rules.len() >= MOST {
            return None;
        }
        book.last = book.last.checked_add(1)?;
        let rule = Rule { id: book.last, which, config, filter, created_at: SystemTime::now() };
        book.rules.push(rule.clone());
        self.any.store(true, Ordering::Release);
        Some(rule)
    }

    fn remove(&self, id: u32) -> Option<Rule> {
        let mut book = self.book.write().unwrap_or_else(PoisonError::into_inner);
        let index = book.rules.iter().position(|rule| rule.id == id)?;
        let rule = book.rules.remove(index);
        self.any.store(!book.rules.is_empty(), Ordering::Release);
        Some(rule)
    }

    fn list(&self) -> Vec<Rule> {
        self.book.read().unwrap_or_else(PoisonError::into_inner).rules.clone()
    }
}

pub(crate) async fn list(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let (limit, after) = (params.limit()?, parse_cursor(&params)?);
    let (page, next_cursor, total) = page_of(
        state.taps.rules.list(),
        |rule| rule.id.into(),
        after,
        limit,
        |rule| cursor_after(rule.id.into()),
    );
    let items: Vec<v1::TraceRule> = page.iter().map(|rule| rule.message(&state)).collect();
    Ok(envelope(state.stamp(), Page { items, next_cursor, total }))
}

pub(crate) async fn add(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    if body.iter().all(u8::is_ascii_whitespace) {
        return Err(ApiError::bad_request("the body is empty: give a trace rule"));
    }
    let request: v1::TraceRuleRequest = api::read_body(&body)?;
    let which = Which {
        federation: request.federation,
        name: request.federate_name,
        federate_type: request.federate_type,
    };
    for (key, given) in [
        ("federation", &which.federation),
        ("federate_name", &which.name),
        ("federate_type", &which.federate_type),
    ] {
        if given.as_deref() == Some("") {
            return Err(ApiError::invalid_parameter(key, "empty: leave it out for any"));
        }
    }
    let mut config = request.config.unwrap_or_default();
    if config.enabled == Some(false) {
        return Err(ApiError::invalid_parameter(
            "config.enabled",
            "a rule traces: leave it out, or give true",
        ));
    }
    if config.federate_name.is_some() {
        return Err(ApiError::invalid_parameter(
            "config.federate_name",
            "a rule has a federate_name of its own",
        ));
    }
    config.enabled = Some(true);
    let checked = trace::check(&state, config).await?;
    let rule = state.taps.rules.add(which, checked.config, checked.filter).ok_or_else(|| {
        ApiError::new(
            axum::http::StatusCode::CONFLICT,
            "conflict",
            format!("there are {MOST} trace rules already, the most there can be"),
        )
        .with_hint("remove one first")
        .with_command("microrti-cli trace-rules list")
    })?;
    record(&state, "add_trace_rule", &rule, caller);
    Ok(envelope(state.stamp(), rule.message(&state)))
}

pub(crate) async fn remove(
    State(state): State<Arc<AdminState>>,
    Extension(caller): Extension<Caller>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let text = args.get("rule");
    let id: u32 = text.parse().map_err(|_| {
        ApiError::invalid_parameter(
            "rule",
            format!("`{}` is not the number of a trace rule", api::printable(text)),
        )
    })?;
    let rule = state.taps.rules.remove(id).ok_or_else(|| {
        ApiError::not_found("trace_rule_not_found", format!("there is no trace rule {id}"))
            .with_hint("GET /v1/trace-rules lists them")
    })?;
    record(&state, "remove_trace_rule", &rule, caller);
    Ok(envelope(state.stamp(), v1::TraceRuleRemoved { removed: true }))
}

fn record(state: &AdminState, action: &str, rule: &Rule, caller: Caller) {
    let subject = match &rule.which.federation {
        Some(federation) => ActionSubject::federation(federation),
        None => ActionSubject::default(),
    };
    state.record_action(action, &format!("trace rule {}", rule.id), caller, subject, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn which(federation: Option<&str>, name: Option<&str>, federate_type: Option<&str>) -> Which {
        let text = |given: Option<&str>| given.map(str::to_owned);
        Which { federation: text(federation), name: text(name), federate_type: text(federate_type) }
    }

    #[test]
    fn a_rule_is_for_those_that_agree_with_all_it_gives() {
        let matches = |rule: &Which| rule.matches("Lunch", "Waiter", "Server");
        for rule in [
            which(None, None, None),
            which(Some("Lunch"), None, None),
            which(None, Some("Waiter"), None),
            which(None, None, Some("Server")),
            which(Some("Lunch"), Some("Waiter"), Some("Server")),
        ] {
            assert!(matches(&rule), "{rule:?}");
        }
        for rule in [
            which(Some("lunch"), None, None),
            which(Some("Lunch "), None, None),
            which(None, Some("Wait"), None),
            which(None, Some("*"), None),
            which(Some("Lunch"), Some("Waiter"), Some("Cook")),
        ] {
            assert!(!matches(&rule), "{rule:?}");
        }
    }

    #[test]
    fn the_last_rule_that_matches_counts_and_there_are_a_hundred_at_most() {
        let rules = Rules::default();
        assert!(!rules.any());
        let config = |callbacks: bool| TraceConfig { enabled: true, callbacks, ..TraceConfig::default() };
        let first = rules.add(which(None, None, None), config(true), TraceFilter::default()).unwrap();
        let second =
            rules.add(which(None, Some("Waiter"), None), config(false), TraceFilter::default()).unwrap();
        assert_eq!((first.id, second.id, rules.any()), (1, 2, true));
        let callbacks = |name: &str| rules.of("Lunch", name, "Server").map(|(_, config, _)| config.callbacks);
        assert_eq!((callbacks("Waiter"), callbacks("Cook")), (Some(false), Some(true)));
        assert_eq!(rules.remove(2).unwrap().id, 2);
        assert!(rules.remove(2).is_none());
        assert_eq!(callbacks("Waiter"), Some(true));
        // A number is not given twice.
        for id in 3..=101 {
            assert_eq!(rules.add(Which::default(), config(true), TraceFilter::default()).unwrap().id, id);
        }
        assert!(rules.add(Which::default(), config(true), TraceFilter::default()).is_none());
        assert_eq!(rules.list().len(), MOST);
        for rule in rules.list() {
            rules.remove(rule.id);
        }
        assert!(!rules.any() && rules.of("Lunch", "Waiter", "Server").is_none());
    }
}
