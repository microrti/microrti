//! Authorization (4.1.7, 12.5) and the predefined authorization service `HLAauthorizer` (12.6).
//!
//! The RTI asks an [`Authorizer`] whether Connect, Create / Destroy Federation Execution and Join
//! Federation Execution are permitted for the credentials a federate gave to the Connect service. The
//! traits mirror `hla.rti1516_2025.auth` of the Java API; credentials are the protobuf
//! [`Credentials`] message (a type name and opaque data).
//!
//! Rules of 12.5 implemented here and in the Connect service:
//!
//! * Connect without credentials passes `HLAnoCredentials` (empty data) to the authorizer.
//! * A credentials type the authorizer does not recognize is unauthorized.
//! * When the RTI is not configured for authorization, any credentials other than `HLAnoCredentials` are
//!   unauthorized.

use std::collections::BTreeMap;

use bytes::{BufMut, Bytes, BytesMut};
use microrti_core::{ExceptionKind, RtiError, RtiResult};
use microrti_proto::Credentials;

/// Name of the predefined authorization service (12.6).
pub const HLA_AUTHORIZER_NAME: &str = "HLAauthorizer";
/// Credentials type of a federate without credentials; its data is empty (12.5).
pub const HLA_NO_CREDENTIALS_TYPE: &str = "HLAnoCredentials";
/// Credentials type of the predefined authorization service; its data is the password as an
/// `HLAunicodeString` (12.6).
pub const HLA_PLAIN_TEXT_PASSWORD_TYPE: &str = "HLAplainTextPassword";

/// Outcome of an authorization request (`AuthorizationResult.Code` of the Java API).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AuthorizationCode {
    /// The operation is permitted.
    Authorized,
    /// The operation is not permitted for these credentials.
    Unauthorized,
    /// The credentials are malformed.
    InvalidCredentials,
    /// The authorization service itself failed.
    AuthorizationError,
}

/// Answer of an [`Authorizer`]: a code and a reason for humans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizationResult {
    /// Whether the operation is permitted.
    pub code: AuthorizationCode,
    /// Reason, may be empty. Never contains secrets.
    pub message: String,
}

impl AuthorizationResult {
    /// The operation is permitted.
    pub fn authorized() -> Self {
        Self { code: AuthorizationCode::Authorized, message: String::new() }
    }

    /// The operation is not permitted.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self { code: AuthorizationCode::Unauthorized, message: message.into() }
    }

    /// The credentials are malformed.
    pub fn invalid_credentials(message: impl Into<String>) -> Self {
        Self { code: AuthorizationCode::InvalidCredentials, message: message.into() }
    }

    /// The authorization service failed.
    pub fn error(message: impl Into<String>) -> Self {
        Self { code: AuthorizationCode::AuthorizationError, message: message.into() }
    }

    /// True when the operation is permitted.
    pub fn is_authorized(&self) -> bool {
        self.code == AuthorizationCode::Authorized
    }

    /// Maps the answer to the exceptions of the Connect service (4.2): `Unauthorized`,
    /// `InvalidCredentials`, and `RTIinternalError` when the authorization service failed.
    pub fn into_result(self) -> RtiResult<()> {
        match self.code {
            AuthorizationCode::Authorized => Ok(()),
            AuthorizationCode::Unauthorized => Err(RtiError::new(ExceptionKind::Unauthorized, self.message)),
            AuthorizationCode::InvalidCredentials => {
                Err(RtiError::new(ExceptionKind::InvalidCredentials, self.message))
            }
            AuthorizationCode::AuthorizationError => {
                Err(RtiError::internal(format!("authorization service failed: {}", self.message)))
            }
        }
    }

    /// Maps the answer to the exceptions of the services after Connect (4.5, 4.6, 4.11), which have no
    /// `InvalidCredentials`: every refusal is `Unauthorized`.
    pub fn into_unauthorized(self) -> RtiResult<()> {
        match self.code {
            AuthorizationCode::InvalidCredentials => Err(RtiError::new(
                ExceptionKind::Unauthorized,
                format!("invalid credentials: {}", self.message),
            )),
            _ => self.into_result(),
        }
    }
}

/// An authorization service (`Authorizer` of the Java API).
///
/// Every implementation supports the credentials type `HLAnoCredentials` (whether it authorizes it is its
/// own decision) and answers [`AuthorizationCode::Unauthorized`] for a type it does not recognize.
///
/// The RTI may ask the same question twice for one service invocation: a Create or Join Federation
/// Execution that names FOM modules by URL is authorized before its host reads them
/// ([`Rti::fom_urls_to_read`](crate::Rti::fom_urls_to_read)) and again when it executes. An authorizer
/// decides without side effects.
pub trait Authorizer: Send + Sync {
    /// Name of the authorization service.
    fn name(&self) -> &str;

    /// May a federate with these credentials connect (Connect, 4.2)?
    fn authorize_rti_operation(&self, credentials: &Credentials) -> AuthorizationResult;

    /// May a federate with these credentials create or destroy the named federation execution (4.5, 4.6)?
    fn authorize_federation_operation(
        &self,
        credentials: &Credentials,
        federation_name: &str,
    ) -> AuthorizationResult;

    /// May a federate with these credentials join the named federation execution with this federate
    /// type and, when it supplied one, this federate name (4.11)?
    fn authorize_federate_operation(
        &self,
        credentials: &Credentials,
        federation_name: &str,
        federate_name: Option<&str>,
        federate_type: &str,
    ) -> AuthorizationResult;
}

/// Creates the authorizer of one authorization service (`AuthorizerFactory` of the Java API).
pub trait AuthorizerFactory {
    /// Name of the authorization service.
    fn name(&self) -> &str;

    /// A new authorizer instance.
    fn authorizer(&self) -> Box<dyn Authorizer>;
}

/// Looks an authorization service up by name. The only service of this RTI is `HLAauthorizer`, which
/// takes the global plain text password of the RID.
pub fn authorizer_factory(name: &str, password: &str) -> Option<Box<dyn AuthorizerFactory>> {
    match name {
        HLA_AUTHORIZER_NAME => Some(Box::new(HlaAuthorizerFactory::new(password))),
        _ => None,
    }
}

/// Factory of the predefined authorization service `HLAauthorizer` (12.6).
#[derive(Clone)]
pub struct HlaAuthorizerFactory {
    password: String,
    federation_passwords: BTreeMap<String, String>,
}

impl HlaAuthorizerFactory {
    /// A factory for authorizers that accept the given global password.
    pub fn new(password: impl Into<String>) -> Self {
        Self { password: password.into(), federation_passwords: BTreeMap::new() }
    }

    /// The same with passwords of their own for some federation executions (see
    /// [`HlaAuthorizer::with_federation_passwords`]).
    pub fn with_federation_passwords(mut self, passwords: BTreeMap<String, String>) -> Self {
        self.federation_passwords = passwords;
        self
    }
}

impl AuthorizerFactory for HlaAuthorizerFactory {
    fn name(&self) -> &str {
        HLA_AUTHORIZER_NAME
    }

    fn authorizer(&self) -> Box<dyn Authorizer> {
        Box::new(HlaAuthorizer::with_federation_passwords(&self.password, self.federation_passwords.clone()))
    }
}

/// The predefined authorization service `HLAauthorizer` (12.6): one global plain text password, and
/// optionally passwords of their own for some federation executions.
///
/// * `HLAplainTextPassword` with the matching password is authorized for every operation.
/// * `HLAplainTextPassword` with another password and `HLAnoCredentials` are unauthorized.
/// * Data that is not an `HLAunicodeString` (or non-empty data of `HLAnoCredentials`) is invalid.
/// * Any other credentials type is unauthorized.
/// * With an empty global password nothing is authorized, except what a federation password allows.
///
/// A password of its own for a federation execution is an extension of 12.6, which has one global
/// password: Create, Destroy and Join Federation Execution for that federation execution accept that
/// password and no other, Connect accepts the global password and every federation password (it names
/// no federation execution). Without federation passwords the service is the one of 12.6.
#[derive(Clone)]
pub struct HlaAuthorizer {
    password: String,
    federation_passwords: BTreeMap<String, String>,
}

impl HlaAuthorizer {
    /// An authorizer that accepts the given global password.
    pub fn new(password: impl Into<String>) -> Self {
        Self::with_federation_passwords(password, BTreeMap::new())
    }

    /// An authorizer with a global password and passwords of their own for the federation executions
    /// named in `passwords` (name to password; names are case sensitive).
    pub fn with_federation_passwords(
        password: impl Into<String>,
        passwords: BTreeMap<String, String>,
    ) -> Self {
        Self { password: password.into(), federation_passwords: passwords }
    }

    /// The passwords that authorize an operation on `federation`, or on no federation execution
    /// (Connect); empty ones authorize nothing and are left out.
    fn accepted(&self, federation: Option<&str>) -> Vec<&str> {
        let accepted: Vec<&str> = match federation {
            Some(name) => match self.federation_passwords.get(name) {
                Some(own) => vec![own.as_str()],
                None => vec![self.password.as_str()],
            },
            None => std::iter::once(self.password.as_str())
                .chain(self.federation_passwords.values().map(String::as_str))
                .collect(),
        };
        accepted.into_iter().filter(|password| !password.is_empty()).collect()
    }

    fn check(&self, credentials: &Credentials, federation: Option<&str>) -> AuthorizationResult {
        match credentials.r#type.as_str() {
            HLA_NO_CREDENTIALS_TYPE if !credentials.data.is_empty() => {
                AuthorizationResult::invalid_credentials("HLAnoCredentials shall have empty data")
            }
            HLA_NO_CREDENTIALS_TYPE => AuthorizationResult::unauthorized("this RTI requires credentials"),
            HLA_PLAIN_TEXT_PASSWORD_TYPE => match decode_unicode_string(&credentials.data) {
                None => AuthorizationResult::invalid_credentials(
                    "the data of HLAplainTextPassword credentials is not an HLAunicodeString",
                ),
                Some(given) => {
                    let accepted = self.accepted(federation);
                    // Every candidate is compared, so that the time taken does not tell which matched.
                    let matched =
                        accepted.iter().fold(false, |matched, password| matched | same(&given, password));
                    if accepted.is_empty() {
                        AuthorizationResult::unauthorized("no password is configured for the HLAauthorizer")
                    } else if matched {
                        AuthorizationResult::authorized()
                    } else {
                        AuthorizationResult::unauthorized("wrong password")
                    }
                }
            },
            other => AuthorizationResult::unauthorized(format!("unrecognized credentials type '{other}'")),
        }
    }
}

impl Authorizer for HlaAuthorizer {
    fn name(&self) -> &str {
        HLA_AUTHORIZER_NAME
    }

    fn authorize_rti_operation(&self, credentials: &Credentials) -> AuthorizationResult {
        self.check(credentials, None)
    }

    fn authorize_federation_operation(
        &self,
        credentials: &Credentials,
        federation_name: &str,
    ) -> AuthorizationResult {
        self.check(credentials, Some(federation_name))
    }

    fn authorize_federate_operation(
        &self,
        credentials: &Credentials,
        federation_name: &str,
        _federate_name: Option<&str>,
        _federate_type: &str,
    ) -> AuthorizationResult {
        self.check(credentials, Some(federation_name))
    }
}

/// Stands in for an authorization service that is configured but does not exist: every request fails
/// with [`AuthorizationCode::AuthorizationError`], so nobody gets in by a typing error in the RID.
pub(crate) struct UnavailableAuthorizer {
    name: String,
}

impl UnavailableAuthorizer {
    pub(crate) fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    fn fail(&self) -> AuthorizationResult {
        AuthorizationResult::error(format!("authorization service '{}' is not available", self.name))
    }
}

impl Authorizer for UnavailableAuthorizer {
    fn name(&self) -> &str {
        &self.name
    }

    fn authorize_rti_operation(&self, _credentials: &Credentials) -> AuthorizationResult {
        self.fail()
    }

    fn authorize_federation_operation(
        &self,
        _credentials: &Credentials,
        _federation_name: &str,
    ) -> AuthorizationResult {
        self.fail()
    }

    fn authorize_federate_operation(
        &self,
        _credentials: &Credentials,
        _federation_name: &str,
        _federate_name: Option<&str>,
        _federate_type: &str,
    ) -> AuthorizationResult {
        self.fail()
    }
}

/// The decision of an RTI that is not configured for authorization (12.5): only a federate without
/// credentials is accepted.
pub(crate) fn without_authorization(credentials: &Credentials) -> AuthorizationResult {
    if credentials.r#type != HLA_NO_CREDENTIALS_TYPE {
        AuthorizationResult::unauthorized(
            "this RTI is not configured for authorization but credentials were supplied",
        )
    } else if !credentials.data.is_empty() {
        AuthorizationResult::invalid_credentials("HLAnoCredentials shall have empty data")
    } else {
        AuthorizationResult::authorized()
    }
}

/// The predefined credentials of a federate without credentials: type `HLAnoCredentials`, empty data.
pub fn no_credentials() -> Credentials {
    Credentials { r#type: HLA_NO_CREDENTIALS_TYPE.to_owned(), data: Bytes::new() }
}

/// The predefined password credentials: type `HLAplainTextPassword`, the password as `HLAunicodeString`.
pub fn plain_text_password(password: &str) -> Credentials {
    Credentials { r#type: HLA_PLAIN_TEXT_PASSWORD_TYPE.to_owned(), data: encode_unicode_string(password) }
}

/// Encodes a string as `HLAunicodeString`: the number of UTF-16 code units as a 4-byte big-endian
/// integer, followed by the code units, each big-endian.
pub fn encode_unicode_string(text: &str) -> Bytes {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = BytesMut::with_capacity(4 + 2 * units.len());
    // A string of 2^32 code units does not fit in memory: the count always fits.
    out.put_u32(u32::try_from(units.len()).unwrap_or(u32::MAX));
    for unit in units {
        out.put_u16(unit);
    }
    out.freeze()
}

/// Decodes an `HLAunicodeString`. `None` when the count is negative, the length does not match the count
/// exactly, or the code units are not valid UTF-16.
pub fn decode_unicode_string(data: &[u8]) -> Option<String> {
    let (count, units) = data.split_first_chunk::<4>()?;
    let count = usize::try_from(i32::from_be_bytes(*count)).ok()?;
    if units.len() != count.checked_mul(2)? {
        return None;
    }
    let units: Vec<u16> = units.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
    String::from_utf16(&units).ok()
}

/// Compares two passwords without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_string_layout() {
        assert_eq!(encode_unicode_string("").as_ref(), [0, 0, 0, 0]);
        assert_eq!(encode_unicode_string("Ab").as_ref(), [0, 0, 0, 2, 0, b'A', 0, b'b']);
        // U+00E9 is one code unit, U+1F600 is a surrogate pair.
        assert_eq!(encode_unicode_string("é").as_ref(), [0, 0, 0, 1, 0x00, 0xE9]);
        assert_eq!(encode_unicode_string("😀").as_ref(), [0, 0, 0, 2, 0xD8, 0x3D, 0xDE, 0x00]);
    }

    #[test]
    fn unicode_string_roundtrip() {
        for text in ["", "secret", "pässwörd", "密码", "a😀b"] {
            assert_eq!(decode_unicode_string(&encode_unicode_string(text)).as_deref(), Some(text));
        }
    }

    #[test]
    fn unicode_string_rejects_malformed_data() {
        assert_eq!(decode_unicode_string(&[]), None);
        assert_eq!(decode_unicode_string(&[0, 0, 0]), None);
        assert_eq!(decode_unicode_string(&[0, 0, 0, 1]), None, "count without code units");
        assert_eq!(decode_unicode_string(&[0, 0, 0, 1, 0]), None, "half a code unit");
        assert_eq!(decode_unicode_string(&[0, 0, 0, 1, 0, b'a', 0, b'b']), None, "trailing code unit");
        assert_eq!(decode_unicode_string(&[0xFF, 0xFF, 0xFF, 0xFF]), None, "negative count");
        assert_eq!(decode_unicode_string(&[0x7F, 0xFF, 0xFF, 0xFF, 0, b'a']), None, "huge count");
        assert_eq!(decode_unicode_string(&[0, 0, 0, 1, 0xD8, 0x3D]), None, "lone surrogate");
    }

    #[test]
    fn predefined_credentials() {
        let none = no_credentials();
        assert_eq!((none.r#type.as_str(), none.data.len()), ("HLAnoCredentials", 0));
        let password = plain_text_password("pw");
        assert_eq!(password.r#type, "HLAplainTextPassword");
        assert_eq!(password.data.as_ref(), [0, 0, 0, 2, 0, b'p', 0, b'w']);
    }

    #[test]
    fn factory_by_name() {
        let factory = authorizer_factory("HLAauthorizer", "pw").expect("predefined service");
        assert_eq!(factory.name(), "HLAauthorizer");
        let authorizer = factory.authorizer();
        assert_eq!(authorizer.name(), "HLAauthorizer");
        assert!(authorizer.authorize_rti_operation(&plain_text_password("pw")).is_authorized());
        assert!(authorizer_factory("hlaauthorizer", "pw").is_none(), "names are case-sensitive");
        assert!(authorizer_factory("", "pw").is_none());
    }

    #[test]
    fn hla_authorizer_decisions() {
        let a = HlaAuthorizer::new("secret");
        let code = |c: &Credentials| a.authorize_rti_operation(c).code;
        assert_eq!(code(&plain_text_password("secret")), AuthorizationCode::Authorized);
        assert_eq!(code(&plain_text_password("Secret")), AuthorizationCode::Unauthorized);
        assert_eq!(code(&plain_text_password("secret ")), AuthorizationCode::Unauthorized);
        assert_eq!(code(&plain_text_password("")), AuthorizationCode::Unauthorized);
        assert_eq!(code(&no_credentials()), AuthorizationCode::Unauthorized);
        let unknown = Credentials { r#type: "X509".into(), data: Bytes::from_static(b"cert") };
        assert_eq!(code(&unknown), AuthorizationCode::Unauthorized);
        let malformed =
            Credentials { r#type: HLA_PLAIN_TEXT_PASSWORD_TYPE.into(), data: Bytes::from_static(b"secret") };
        assert_eq!(code(&malformed), AuthorizationCode::InvalidCredentials);
        let noisy = Credentials { r#type: HLA_NO_CREDENTIALS_TYPE.into(), data: Bytes::from_static(b"x") };
        assert_eq!(code(&noisy), AuthorizationCode::InvalidCredentials);
    }

    #[test]
    fn hla_authorizer_uses_the_global_password_for_every_operation() {
        let a = HlaAuthorizer::new("secret");
        let (good, bad) = (plain_text_password("secret"), plain_text_password("guess"));
        assert!(a.authorize_federation_operation(&good, "F").is_authorized());
        assert!(!a.authorize_federation_operation(&bad, "F").is_authorized());
        assert!(a.authorize_federate_operation(&good, "F", Some("name"), "type").is_authorized());
        assert!(a.authorize_federate_operation(&good, "F", None, "type").is_authorized());
        assert!(!a.authorize_federate_operation(&bad, "F", None, "type").is_authorized());
    }

    #[test]
    fn hla_authorizer_without_password_authorizes_nothing() {
        let a = HlaAuthorizer::new("");
        assert_eq!(a.authorize_rti_operation(&plain_text_password("")).code, AuthorizationCode::Unauthorized);
        assert_eq!(a.authorize_rti_operation(&no_credentials()).code, AuthorizationCode::Unauthorized);
    }

    #[test]
    fn results_map_to_exceptions() {
        assert_eq!(AuthorizationResult::authorized().into_result(), Ok(()));
        let kind = |r: AuthorizationResult| r.into_result().unwrap_err().kind;
        assert_eq!(kind(AuthorizationResult::unauthorized("no")), ExceptionKind::Unauthorized);
        assert_eq!(kind(AuthorizationResult::invalid_credentials("bad")), ExceptionKind::InvalidCredentials);
        assert_eq!(kind(AuthorizationResult::error("down")), ExceptionKind::RTIinternalError);
        let later = |r: AuthorizationResult| r.into_unauthorized().unwrap_err().kind;
        assert_eq!(later(AuthorizationResult::unauthorized("no")), ExceptionKind::Unauthorized);
        assert_eq!(later(AuthorizationResult::invalid_credentials("bad")), ExceptionKind::Unauthorized);
        assert_eq!(later(AuthorizationResult::error("down")), ExceptionKind::RTIinternalError);
        assert_eq!(AuthorizationResult::authorized().into_unauthorized(), Ok(()));
    }

    #[test]
    fn without_authorization_only_no_credentials_pass() {
        assert!(without_authorization(&no_credentials()).is_authorized());
        assert_eq!(without_authorization(&plain_text_password("pw")).code, AuthorizationCode::Unauthorized);
        let noisy = Credentials { r#type: HLA_NO_CREDENTIALS_TYPE.into(), data: Bytes::from_static(b"x") };
        assert_eq!(without_authorization(&noisy).code, AuthorizationCode::InvalidCredentials);
    }

    #[test]
    fn unavailable_service_fails_closed() {
        let a = UnavailableAuthorizer::new("Kerberos");
        assert_eq!(a.name(), "Kerberos");
        assert_eq!(a.authorize_rti_operation(&no_credentials()).code, AuthorizationCode::AuthorizationError);
        assert_eq!(
            a.authorize_federation_operation(&no_credentials(), "F").code,
            AuthorizationCode::AuthorizationError
        );
        let join = a.authorize_federate_operation(&no_credentials(), "F", None, "t");
        assert_eq!(join.code, AuthorizationCode::AuthorizationError);
    }
}
