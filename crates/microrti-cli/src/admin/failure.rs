//! Why a command failed, and the exit status that says it.
//!
//! An error of the administration API comes as an HTTP status and an object
//! `{"error": {"code", "message", "hint"}}`. The code decides the exit status. Failures found by the tool
//! itself (no answer, an answer that is not what the API promises, a wrong command line) get a code of
//! their own in the same shape, so that a program reading `--json` errors sees one format.

use std::fmt;
use std::process::ExitCode;

use super::json::Node;

/// The exit status of `microrti-cli`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// 0: the command did what it was asked.
    Success,
    /// 1: any other failure: an error of the server, an answer the tool cannot read, an output it cannot
    /// write.
    Failure,
    /// 2: the command line is wrong, or the API refused one of its values (`bad_request`,
    /// `invalid_parameter`).
    Usage,
    /// 3: what the command names does not exist (`not_found`, `*_not_found`).
    NotFound,
    /// 4: the API refused the caller (`unauthenticated`, `forbidden`, `origin_not_allowed`,
    /// `host_not_allowed`).
    Refused,
    /// 5: the server cannot be reached, or the connection broke.
    Unreachable,
    /// 6: the action conflicts with the state of the server (`federates_currently_joined`, `conflict`).
    Conflict,
}

impl Exit {
    /// Every exit status with its meaning, for the help and for `describe`.
    pub const ALL: [Exit; 7] = [
        Exit::Success,
        Exit::Failure,
        Exit::Usage,
        Exit::NotFound,
        Exit::Refused,
        Exit::Unreachable,
        Exit::Conflict,
    ];

    /// The number the process ends with.
    pub fn code(self) -> u8 {
        match self {
            Exit::Success => 0,
            Exit::Failure => 1,
            Exit::Usage => 2,
            Exit::NotFound => 3,
            Exit::Refused => 4,
            Exit::Unreachable => 5,
            Exit::Conflict => 6,
        }
    }

    /// What the status means, in a few words.
    pub fn meaning(self) -> &'static str {
        match self {
            Exit::Success => "success",
            Exit::Failure => "failure (server error, unreadable answer, output not written)",
            Exit::Usage => "bad command line, or a value the API refused (bad_request, invalid_parameter)",
            Exit::NotFound => "not found (not_found, federation_not_found, federate_not_found, ...)",
            Exit::Refused => "refused (unauthenticated, forbidden, origin_not_allowed, host_not_allowed)",
            Exit::Unreachable => "the server cannot be reached, or the connection broke",
            Exit::Conflict => "conflict (federates_currently_joined, conflict)",
        }
    }

    /// The exit status for an error code of the API, or for its HTTP status when the code is unknown.
    pub fn for_api_error(code: &str, status: u16) -> Exit {
        match code {
            "bad_request" | "invalid_parameter" => Exit::Usage,
            "unauthenticated" | "forbidden" | "origin_not_allowed" | "host_not_allowed" => Exit::Refused,
            "not_found" => Exit::NotFound,
            code if code.ends_with("_not_found") => Exit::NotFound,
            "federates_currently_joined" | "conflict" => Exit::Conflict,
            "rate_limited" | "internal" => Exit::Failure,
            _ => match status {
                400 => Exit::Usage,
                401 | 403 => Exit::Refused,
                404 => Exit::NotFound,
                409 => Exit::Conflict,
                _ => Exit::Failure,
            },
        }
    }
}

impl From<Exit> for ExitCode {
    fn from(exit: Exit) -> Self {
        ExitCode::from(exit.code())
    }
}

/// The codes of the failures the tool finds by itself, in the shape of the errors of the API.
pub mod codes {
    /// The command line is wrong (exit status 2).
    pub const USAGE: &str = "usage";
    /// No connection to the server, or it broke, or no answer in time (exit status 5).
    pub const UNREACHABLE: &str = "unreachable";
    /// The answer is not what the API promises (exit status 1).
    pub const INVALID_RESPONSE: &str = "invalid_response";
    /// A file or the standard output could not be read or written (exit status 1).
    pub const IO: &str = "io";
    /// The RTI refused the Federate Protocol connection of `ping --fedpro` (exit status 4).
    pub const UNAUTHORIZED: &str = "unauthorized";
    /// Another failure of the Federate Protocol connection of `ping --fedpro` (exit status 1).
    pub const FEDPRO: &str = "fedpro_error";
}

/// A failed command: the exit status, and the error as the API gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    /// The exit status.
    pub exit: Exit,
    /// The error code: one of the API, or one of [`codes`].
    pub code: String,
    /// What went wrong.
    pub message: String,
    /// What to do about it, when there is something to say.
    pub hint: Option<String>,
    /// The error object of the API as it came, when the server sent one: `--json` prints it unchanged.
    pub api_error: Option<Node>,
}

impl Failure {
    /// A failure found by the tool.
    pub fn new(exit: Exit, code: &str, message: impl Into<String>) -> Failure {
        Failure { exit, code: code.to_owned(), message: message.into(), hint: None, api_error: None }
    }

    /// A wrong command line (exit status 2).
    pub fn usage(message: impl Into<String>) -> Failure {
        Failure::new(Exit::Usage, codes::USAGE, message)
    }

    /// No connection, or a broken one (exit status 5).
    pub fn unreachable(message: impl Into<String>) -> Failure {
        Failure::new(Exit::Unreachable, codes::UNREACHABLE, message)
    }

    /// An answer that is not what the API promises (exit status 1).
    pub fn invalid_response(message: impl Into<String>) -> Failure {
        Failure::new(Exit::Failure, codes::INVALID_RESPONSE, message)
    }

    /// A file or the standard output that could not be used (exit status 1).
    pub fn io(message: impl Into<String>) -> Failure {
        Failure::new(Exit::Failure, codes::IO, message)
    }

    /// The same failure with a hint.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Failure {
        self.hint = Some(hint.into());
        self
    }

    /// The failure an error answer of the API stands for. `error` is the value of the key `error` of the
    /// body, when the body has one.
    pub fn from_api(status: u16, error: Option<&Node>) -> Failure {
        let code = error.and_then(|error| error.field("code").as_str());
        let message = error.and_then(|error| error.field("message").as_str());
        let hint = error.and_then(|error| error.field("hint").as_str());
        let code = code.map_or_else(|| default_code(status).to_owned(), str::to_owned);
        Failure {
            exit: Exit::for_api_error(&code, status),
            message: message.map_or_else(|| format!("the server answered HTTP {status}"), str::to_owned),
            hint: hint.map(str::to_owned),
            api_error: error.filter(|error| error.as_object().is_some()).cloned(),
            code,
        }
    }

    /// The command of this tool that does what the hint says, when the API names one.
    pub fn command(&self) -> Option<&str> {
        self.api_error.as_ref()?.field("command").as_str()
    }

    /// The error object printed with `--json`: the one of the API unchanged, or one in the same shape.
    pub fn to_json(&self) -> Node {
        let error = self.api_error.clone().unwrap_or_else(|| {
            Node::Object(vec![
                ("code".into(), Node::from(self.code.as_str())),
                ("message".into(), Node::from(self.message.as_str())),
                ("hint".into(), self.hint.as_deref().map_or(Node::Null, Node::from)),
            ])
        });
        Node::Object(vec![("error".into(), error)])
    }
}

/// The error code of an HTTP status, for an error answer without an error object.
fn default_code(status: u16) -> &'static str {
    match status {
        400 => "bad_request",
        401 => "unauthenticated",
        403 => "forbidden",
        404 => "not_found",
        409 => "conflict",
        429 => "rate_limited",
        _ => "internal",
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_codes_choose_the_exit_status() {
        for (code, exit) in [
            ("bad_request", 2),
            ("invalid_parameter", 2),
            ("unauthenticated", 4),
            ("forbidden", 4),
            ("origin_not_allowed", 4),
            ("host_not_allowed", 4),
            ("not_found", 3),
            ("federation_not_found", 3),
            ("federate_not_found", 3),
            ("object_not_found", 3),
            ("session_not_found", 3),
            ("event_not_found", 3),
            ("module_not_found", 3),
            ("federates_currently_joined", 6),
            ("conflict", 6),
            ("rate_limited", 1),
            ("internal", 1),
        ] {
            assert_eq!(Exit::for_api_error(code, 500).code(), exit, "{code}");
        }
        // An unknown code falls back on the HTTP status.
        assert_eq!(Exit::for_api_error("something_new", 404), Exit::NotFound);
        assert_eq!(Exit::for_api_error("something_new", 403), Exit::Refused);
        assert_eq!(Exit::for_api_error("something_new", 502), Exit::Failure);
    }

    #[test]
    fn an_api_error_keeps_its_object_for_json() {
        let body = Node::parse(
            r#"{"error":{"code":"federate_not_found","message":"no federate 9","hint":"list them","extra":1}}"#,
        )
        .unwrap();
        let failure = Failure::from_api(404, body.get("error"));
        assert_eq!(failure.exit, Exit::NotFound);
        assert_eq!((failure.message.as_str(), failure.hint.as_deref()), ("no federate 9", Some("list them")));
        assert_eq!(failure.to_json().to_json(), body.to_json());
    }

    #[test]
    fn an_error_answer_without_an_object_is_described_by_its_status() {
        let failure = Failure::from_api(503, None);
        assert_eq!((failure.exit, failure.code.as_str()), (Exit::Failure, "internal"));
        assert_eq!(failure.message, "the server answered HTTP 503");
        assert_eq!(
            failure.to_json().to_json(),
            r#"{"error":{"code":"internal","message":"the server answered HTTP 503","hint":null}}"#
        );
    }
}
