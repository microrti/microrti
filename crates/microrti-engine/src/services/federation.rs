//! Clause 4 handlers: federation management.
//!
//! One function per `CallRequest` alternative. The stubs were generated once by
//! `tools/gen_engine_meta.py`; this file is edited by hand and never overwritten.

use microrti_core::{ExceptionKind, RtiError, RtiResult, TimeKind};
use microrti_fom::{Fdd, FomError, ModuleRole, STANDARD_MIM_DESIGNATOR, parse_module};
use microrti_fom::{FomUrlContents, MAX_URLS_PER_CALL};

use crate::federation::fom::ModuleFailure;
use microrti_proto::call_request::CallRequest as Req;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::*;

use crate::auth;
use crate::conn::{ConnId, Membership};
use crate::convert;
use crate::dispatch::{CallerState, Ctx, precheck};
use crate::federation::fom;
use crate::federation::{Federation, resign};
use crate::handles::FederateHandle;
use crate::meta::meta_of;
use crate::rti::Rti;

/// Connect (4.2).
pub(crate) fn connect(ctx: &mut Ctx<'_>, req: ConnectRequest) -> RtiResult<ConnectResponse> {
    let ConnectRequest {} = req;
    let configuration_result = connect_service(ctx, None, None)?;
    Ok(ConnectResponse { configuration_result: Some(configuration_result) })
}

/// Connect (4.2).
pub(crate) fn connect_with_credentials(
    ctx: &mut Ctx<'_>,
    req: ConnectWithCredentialsRequest,
) -> RtiResult<ConnectWithCredentialsResponse> {
    let configuration_result = connect_service(ctx, None, Some(req.credentials))?;
    Ok(ConnectWithCredentialsResponse { configuration_result: Some(configuration_result) })
}

/// Connect (4.2).
pub(crate) fn connect_with_configuration(
    ctx: &mut Ctx<'_>,
    req: ConnectWithConfigurationRequest,
) -> RtiResult<ConnectWithConfigurationResponse> {
    let configuration = req.rti_configuration.unwrap_or_default();
    let configuration_result = connect_service(ctx, Some(&configuration), None)?;
    Ok(ConnectWithConfigurationResponse { configuration_result: Some(configuration_result) })
}

/// Connect (4.2).
pub(crate) fn connect_with_configuration_and_credentials(
    ctx: &mut Ctx<'_>,
    req: ConnectWithConfigurationAndCredentialsRequest,
) -> RtiResult<ConnectWithConfigurationAndCredentialsResponse> {
    let configuration = req.rti_configuration.unwrap_or_default();
    let configuration_result = connect_service(ctx, Some(&configuration), Some(req.credentials))?;
    Ok(ConnectWithConfigurationAndCredentialsResponse { configuration_result: Some(configuration_result) })
}

/// The Connect service for all its alternatives. The callback model does not exist over the Federate
/// Protocol (12.13.3.2).
///
/// `credentials` is `None` for the alternatives without credentials argument: the authorization service
/// then gets `HLAnoCredentials` (12.5). For the alternatives with the argument it is the field of the
/// request, which is mandatory (12.13.3.3 g): a request without it is answered with `InvalidCredentials`.
///
/// Checks in the precedence of 4.2: already connected, then invalid credentials and unauthorized, which
/// are both the decision of the authorization service. The alternatives without credentials argument do
/// not have the exception `InvalidCredentials`; whatever the authorization service objects to is
/// `Unauthorized` for them.
fn connect_service(
    ctx: &mut Ctx<'_>,
    configuration: Option<&RtiConfiguration>,
    credentials: Option<Option<Credentials>>,
) -> RtiResult<ConfigurationResult> {
    if ctx.connection()?.is_connected() {
        return Err(RtiError::new(
            ExceptionKind::AlreadyConnected,
            "this connection is already connected to the RTI",
        ));
    }
    let credentials = match credentials {
        None => {
            let credentials = auth::no_credentials();
            ctx.rti.authorize_rti_operation(&credentials).map_err(|e| match e.kind {
                ExceptionKind::InvalidCredentials => RtiError::new(ExceptionKind::Unauthorized, e.message),
                _ => e,
            })?;
            credentials
        }
        Some(None) => {
            return Err(RtiError::new(
                ExceptionKind::InvalidCredentials,
                "the credentials argument is missing",
            ));
        }
        Some(Some(credentials)) => {
            ctx.rti.authorize_rti_operation(&credentials)?;
            credentials
        }
    };
    let conn = ctx.conn_id();
    ctx.rti.connect(conn, credentials);
    ctx.connection_mut()?.set_configuration(configuration.cloned()); // MOM (11.5.2): the initial record
    Ok(configuration_result(configuration))
}

/// Reports which parts of the `RtiConfiguration` argument the RTI used: none. The engine has a single
/// configuration (the one it was created with) and no additional settings.
///
/// The RTI address is how the federate side reaches the RTI (4.2: it locates the other parts of the
/// RTI); the engine has nothing to locate with it, and whether the federate side used it is for the
/// federate side to tell: `microrti-client` completes this result. No note about it, then. For the same
/// reason the settings of the federate side (keys `FED_` and `TLS_`, see `microrti_core::settings`) are
/// not reported as ignored: only the other keys are named, never their values.
fn configuration_result(configuration: Option<&RtiConfiguration>) -> ConfigurationResult {
    let mut notes = Vec::new();
    if let Some(configuration) = configuration {
        if !configuration.configuration_name.is_empty() {
            notes.push(format!(
                "no configuration named '{}': the default configuration is used",
                configuration.configuration_name
            ));
        }
        let ignored: Vec<String> = microrti_core::settings::entries(&configuration.additional_settings)
            .filter(|setting| !setting.is_federate_side())
            .map(|setting| match setting.key {
                Some(key) if !key.is_empty() => key.to_owned(),
                _ => format!("line {}", setting.line),
            })
            .collect();
        if !ignored.is_empty() {
            notes.push(format!("additional settings ignored by the RTI: {}", ignored.join(", ")));
        }
    }
    ConfigurationResult {
        configuration_used: false,
        address_used: false,
        additional_settings_result_code: AdditionalSettingsResultCode::SettingsIgnored as i32,
        message: notes.join("; "),
    }
}

/// Disconnect (4.3).
///
/// The service has no `NotConnected` exception: on a connection that is not connected it succeeds
/// without effect.
pub(crate) fn disconnect(ctx: &mut Ctx<'_>, req: DisconnectRequest) -> RtiResult<DisconnectResponse> {
    let DisconnectRequest {} = req;
    if ctx.connection()?.membership().is_some() {
        return Err(RtiError::new(
            ExceptionKind::FederateIsExecutionMember,
            "the federate is still joined to a federation execution: resign first",
        ));
    }
    let conn = ctx.conn_id();
    ctx.rti.disconnect(conn);
    Ok(DisconnectResponse {})
}

/// Create Federation Execution (4.5) with one FOM module.
pub(crate) fn create_federation_execution(
    ctx: &mut Ctx<'_>,
    req: CreateFederationExecutionRequest,
) -> RtiResult<CreateFederationExecutionResponse> {
    create(ctx, &req.federation_name, one_module(req.fom_module), None, None)?;
    Ok(CreateFederationExecutionResponse {})
}

/// Create Federation Execution (4.5) with one FOM module and a logical time implementation.
pub(crate) fn create_federation_execution_with_time(
    ctx: &mut Ctx<'_>,
    req: CreateFederationExecutionWithTimeRequest,
) -> RtiResult<CreateFederationExecutionWithTimeResponse> {
    let time = Some(req.logical_time_implementation_name.as_str());
    create(ctx, &req.federation_name, one_module(req.fom_module), None, time)?;
    Ok(CreateFederationExecutionWithTimeResponse {})
}

/// Create Federation Execution (4.5) with a set of FOM modules.
pub(crate) fn create_federation_execution_with_modules(
    ctx: &mut Ctx<'_>,
    req: CreateFederationExecutionWithModulesRequest,
) -> RtiResult<CreateFederationExecutionWithModulesResponse> {
    create(ctx, &req.federation_name, module_set(req.fom_modules), None, None)?;
    Ok(CreateFederationExecutionWithModulesResponse {})
}

/// Create Federation Execution (4.5) with a set of FOM modules and a logical time implementation.
pub(crate) fn create_federation_execution_with_modules_and_time(
    ctx: &mut Ctx<'_>,
    req: CreateFederationExecutionWithModulesAndTimeRequest,
) -> RtiResult<CreateFederationExecutionWithModulesAndTimeResponse> {
    let time = Some(req.logical_time_implementation_name.as_str());
    create(ctx, &req.federation_name, module_set(req.fom_modules), None, time)?;
    Ok(CreateFederationExecutionWithModulesAndTimeResponse {})
}

/// Create Federation Execution (4.5) with a set of FOM modules and a user-supplied MIM.
pub(crate) fn create_federation_execution_with_mim(
    ctx: &mut Ctx<'_>,
    req: CreateFederationExecutionWithMimRequest,
) -> RtiResult<CreateFederationExecutionWithMimResponse> {
    create(ctx, &req.federation_name, module_set(req.fom_modules), Some(req.mim_module), None)?;
    Ok(CreateFederationExecutionWithMimResponse {})
}

/// Create Federation Execution (4.5) with a set of FOM modules, a user-supplied MIM and a logical time
/// implementation.
pub(crate) fn create_federation_execution_with_mim_and_time(
    ctx: &mut Ctx<'_>,
    req: CreateFederationExecutionWithMimAndTimeRequest,
) -> RtiResult<CreateFederationExecutionWithMimAndTimeResponse> {
    let time = Some(req.logical_time_implementation_name.as_str());
    create(ctx, &req.federation_name, module_set(req.fom_modules), Some(req.mim_module), time)?;
    Ok(CreateFederationExecutionWithMimAndTimeResponse {})
}

/// The FOM module argument of the alternatives with a single module. The field is mandatory
/// (12.13.3.3 g): a request without it names a module without designator, which cannot be opened.
fn one_module(module: Option<FomModule>) -> Vec<FomModule> {
    vec![module.unwrap_or_default()]
}

/// The FOM module set argument; a missing set is empty.
fn module_set(modules: Option<FomModuleSet>) -> Vec<FomModule> {
    modules.map(|set| set.fom_module).unwrap_or_default()
}

/// The Create Federation Execution service for all its alternatives.
///
/// `mim` is `None` for the alternatives without MIM argument (the standard MIM is used) and the field
/// of the request otherwise. `time` is `None` for the alternatives without logical time implementation
/// name: `HLAfloat64Time` is used.
///
/// Checks in the precedence of 4.5.5: unauthorized; the federation execution exists already; the MIM
/// (could not open, error reading, invalid, designator is `HLAstandardMIM`); the FOM modules (could not
/// open, error reading, invalid, inconsistent, each over all modules); the logical time implementation.
/// Create needs one FOM module or more (4.5): an empty set is answered with `CouldNotOpenFOM`. A module
/// named by URL has the content its host read ([`fom_urls_to_read`]).
fn create(
    ctx: &mut Ctx<'_>,
    name: &str,
    modules: Vec<FomModule>,
    mim: Option<Option<FomModule>>,
    time: Option<&str>,
) -> RtiResult<()> {
    check_create(ctx.rti, ctx.conn_id(), name)?;
    let mut fdd = match mim {
        None => Fdd::with_standard_mim(),
        Some(module) => {
            let fdd = user_mim(&module.unwrap_or_default(), ctx.rti.fom_url_contents());
            fdd.map_err(|failure| ctx.rti.module_failure(failure))?
        }
    };
    if modules.is_empty() {
        return Err(RtiError::new(
            ExceptionKind::CouldNotOpenFOM,
            "no FOM module was supplied: at least one is required to create a federation execution",
        ));
    }
    let parsed = fom::load_fom_modules(&modules, ctx.rti.fom_url_contents())
        .map_err(|failure| ctx.rti.module_failure(failure))?;
    // A conflict may quote a module read by URL: concealed whenever one of them takes part.
    fdd.merge(&parsed).map_err(|error| merge_failure(ctx, error, &modules))?;
    // 4.5.1 d): without a logical time implementation the federation execution uses HLAfloat64Time.
    // The C++ API of the standard has no "not provided": its default argument is the empty string, and
    // a federate library sends it as it is. An empty name therefore means that none was provided.
    let time_kind = match time.filter(|implementation| !implementation.is_empty()) {
        None => TimeKind::Float64,
        Some(implementation) => TimeKind::from_name(implementation).ok_or_else(|| {
            RtiError::new(
                ExceptionKind::CouldNotCreateLogicalTimeFactory,
                format!(
                    "unknown logical time implementation '{implementation}': the RTI provides {} and {}",
                    TimeKind::Float64.name(),
                    TimeKind::Integer64.name()
                ),
            )
        })?,
    };
    let mut federation = Federation::new(name, time_kind, fdd);
    let designators = parsed.iter().map(|module| module.designator().to_owned()).collect();
    federation.set_creator(ctx.conn_id(), designators);
    federation.register_mom_federation();
    ctx.rti.insert_federation(federation).map_err(|_| {
        RtiError::internal(format!("federation execution '{name}' appeared during its creation"))
    })
}

/// Builds the FDD from a user-supplied MIM (4.5), with the precedence of 4.5.5 among the MIM
/// exceptions: could not open, error reading, invalid, and last the designator that is reserved for the
/// standard MIM. For that order a MIM with the reserved designator is validated under another one.
fn user_mim(module: &FomModule, contents: &FomUrlContents) -> Result<Fdd, ModuleFailure> {
    let mut reserved = false;
    let (parsed, from_url) = fom::load(module, ModuleRole::Mim, contents, |designator, content| {
        reserved = designator == STANDARD_MIM_DESIGNATOR;
        let designator = if reserved { "user-supplied MIM" } else { designator };
        parse_module(designator, content).map_err(FomError::into_mim)
    })?;
    let fdd = Fdd::with_mim(parsed).map_err(|error| match from_url {
        true => fom::conceal(error),
        false => error.into(),
    })?;
    if reserved {
        return Err(FomError::DesignatorIsHlaStandardMim.into());
    }
    Ok(fdd)
}

/// The error of a merge, concealed when a module of the invocation was read by URL.
fn merge_failure(ctx: &mut Ctx<'_>, error: FomError, modules: &[FomModule]) -> RtiError {
    let failure = if fom::names_a_url(modules) { fom::conceal(error) } else { error.into() };
    ctx.rti.module_failure(failure)
}

/// The checks of Create Federation Execution that come before its MIM and its FOM modules, in the
/// precedence of 4.5.5: unauthorized, the federation execution exists already.
fn check_create(rti: &Rti, conn: ConnId, name: &str) -> RtiResult<()> {
    let connection = rti.connection(conn).ok_or_else(|| unknown_connection(conn))?;
    rti.authorize_federation_operation(connection.credentials(), name)?;
    if rti.federation(name).is_some() {
        return Err(RtiError::new(
            ExceptionKind::FederationExecutionAlreadyExists,
            format!("a federation execution named '{name}' exists already"),
        ));
    }
    Ok(())
}

/// The checks of Join Federation Execution that come before its FOM modules, in the precedence of
/// 4.11.5: unauthorized; the federate is already joined (to any federation execution: a connection is one
/// federate); restore in progress, save in progress (hooks of the federation execution to join).
fn check_join(
    rti: &Rti,
    conn: ConnId,
    federation_name: &str,
    federate_name: Option<&str>,
    federate_type: &str,
) -> RtiResult<()> {
    let connection = rti.connection(conn).ok_or_else(|| unknown_connection(conn))?;
    let credentials = connection.credentials();
    rti.authorize_federate_operation(credentials, federation_name, federate_name, federate_type)?;
    if let Some(membership) = connection.membership() {
        return Err(RtiError::new(
            ExceptionKind::FederateAlreadyExecutionMember,
            format!(
                "the federate is joined to federation execution '{}' as federate {}",
                membership.federation, membership.federate
            ),
        ));
    }
    if let Some(federation) = rti.federation(federation_name) {
        if federation.restore_in_progress_for_join() {
            return Err(RtiError::new(
                ExceptionKind::RestoreInProgress,
                "a federation restore is in progress",
            ));
        }
        if federation.save_in_progress_for_join() {
            return Err(RtiError::new(ExceptionKind::SaveInProgress, "a federation save is in progress"));
        }
    }
    Ok(())
}

fn unknown_connection(conn: ConnId) -> RtiError {
    RtiError::internal(format!("unknown connection {conn}"))
}

/// The URLs of the MIM and the FOM modules a Create or Join Federation Execution request names, for the
/// host to read before the service executes (`Rti::fom_urls_to_read`): the MIM first, then the modules
/// in their order, each URL once, and at most the first [`MAX_URLS_PER_CALL`] + 1 of them: those a host
/// reads and the one after, whose refusal ranks first among the exceptions of the modules (4.5.5,
/// 4.11.5). Nothing is done for the others, so that the engine lock is not held for each of the URLs a
/// request may carry. None for another service, and none when the service would raise an exception
/// before it uses its modules: the common pre-checks (not connected), then [`check_create`] or
/// [`check_join`], the very checks the services make. Join does not look whether the federation
/// execution exists, which ranks below the exceptions of the modules (4.11.5).
pub(crate) fn fom_urls_to_read(rti: &Rti, conn: ConnId, request: &Req) -> Vec<String> {
    enum Checks<'a> {
        Create(&'a str),
        Join { federation: &'a str, federate: &'a str, federate_type: &'a str },
    }
    type Modules<'a> = Box<dyn Iterator<Item = &'a FomModule> + 'a>;
    fn set(modules: &Option<FomModuleSet>) -> Modules<'_> {
        Box::new(modules.iter().flat_map(|set| &set.fom_module))
    }
    let (modules, checks): (Modules<'_>, Checks<'_>) = match request {
        Req::CreateFederationExecutionRequest(r) => {
            (Box::new(r.fom_module.iter()), Checks::Create(&r.federation_name))
        }
        Req::CreateFederationExecutionWithTimeRequest(r) => {
            (Box::new(r.fom_module.iter()), Checks::Create(&r.federation_name))
        }
        Req::CreateFederationExecutionWithModulesRequest(r) => {
            (set(&r.fom_modules), Checks::Create(&r.federation_name))
        }
        Req::CreateFederationExecutionWithModulesAndTimeRequest(r) => {
            (set(&r.fom_modules), Checks::Create(&r.federation_name))
        }
        Req::CreateFederationExecutionWithMimRequest(r) => {
            (Box::new(r.mim_module.iter().chain(set(&r.fom_modules))), Checks::Create(&r.federation_name))
        }
        Req::CreateFederationExecutionWithMimAndTimeRequest(r) => {
            (Box::new(r.mim_module.iter().chain(set(&r.fom_modules))), Checks::Create(&r.federation_name))
        }
        Req::JoinFederationExecutionWithModulesRequest(r) => (
            set(&r.additional_fom_modules),
            Checks::Join { federation: &r.federation_name, federate: "", federate_type: &r.federate_type },
        ),
        Req::JoinFederationExecutionWithNameAndModulesRequest(r) => (
            set(&r.additional_fom_modules),
            Checks::Join {
                federation: &r.federation_name,
                federate: &r.federate_name,
                federate_type: &r.federate_type,
            },
        ),
        _ => return Vec::new(),
    };
    let mut seen = std::collections::BTreeSet::new();
    let urls: Vec<String> = modules
        .filter_map(|module| match &module.fom_module {
            Some(fom_module::FomModule::Url(url)) if seen.insert(url.as_str()) => Some(url.clone()),
            _ => None,
        })
        .take(MAX_URLS_PER_CALL + 1)
        .collect();
    if urls.is_empty() {
        return urls;
    }
    let ready = CallerState::of(rti, conn).is_some_and(|state| precheck(meta_of(request), state).is_ok())
        && match checks {
            Checks::Create(name) => check_create(rti, conn, name).is_ok(),
            Checks::Join { federation, federate, federate_type } => {
                let federate = Some(federate).filter(|name| !name.is_empty());
                check_join(rti, conn, federation, federate, federate_type).is_ok()
            }
        };
    if ready { urls } else { Vec::new() }
}

/// Destroy Federation Execution (4.6).
///
/// Checks in the precedence of 4.6.5: unauthorized, the federation execution does not exist, federates
/// are joined. Everything the federation execution holds goes with it.
pub(crate) fn destroy_federation_execution(
    ctx: &mut Ctx<'_>,
    req: DestroyFederationExecutionRequest,
) -> RtiResult<DestroyFederationExecutionResponse> {
    let name = req.federation_name;
    ctx.authorize_federation_operation(&name)?;
    let Some(federation) = ctx.rti.federation(&name) else {
        return Err(no_such_federation(&name));
    };
    if federation.federate_count() > 0 {
        let joined: Vec<&str> = federation.federates().map(|federate| federate.name()).collect();
        return Err(RtiError::new(
            ExceptionKind::FederatesCurrentlyJoined,
            format!("federation execution '{name}' has joined federates: {}", joined.join(", ")),
        ));
    }
    ctx.rti.remove_federation(&name);
    Ok(DestroyFederationExecutionResponse {})
}

fn no_such_federation(name: &str) -> RtiError {
    RtiError::new(
        ExceptionKind::FederationExecutionDoesNotExist,
        format!("there is no federation execution named '{name}'"),
    )
}

/// List Federation Executions (4.7): the answer comes as Report Federation Executions † (4.8) on the
/// calling connection, with the federation executions in the order of their names.
pub(crate) fn list_federation_executions(
    ctx: &mut Ctx<'_>,
    req: ListFederationExecutionsRequest,
) -> RtiResult<ListFederationExecutionsResponse> {
    let ListFederationExecutionsRequest {} = req;
    let executions = ctx
        .rti
        .federations()
        .map(|federation| FederationExecutionInformation {
            federation_execution_name: federation.name().to_owned(),
            logical_time_implementation_name: federation.time_kind().name().to_owned(),
        })
        .collect();
    let report = FederationExecutionInformationSet { federation_execution_information: executions };
    ctx.emit_to_caller(Callback::ReportFederationExecutions(ReportFederationExecutions {
        report: Some(report),
    }));
    Ok(ListFederationExecutionsResponse {})
}

/// List Federation Execution Members (4.9): the answer comes as Report Federation Execution Members †
/// (4.10) on the calling connection, with the federates in the order they joined, or as the callback
/// that says that the federation execution does not exist.
pub(crate) fn list_federation_execution_members(
    ctx: &mut Ctx<'_>,
    req: ListFederationExecutionMembersRequest,
) -> RtiResult<ListFederationExecutionMembersResponse> {
    let federation_name = req.federation_name;
    let callback = match ctx.rti.federation(&federation_name) {
        Some(federation) => {
            let members = federation
                .federates()
                .map(|federate| FederationExecutionMemberInformation {
                    federate_name: federate.name().to_owned(),
                    federate_type: federate.federate_type().to_owned(),
                })
                .collect();
            let report =
                FederationExecutionMemberInformationSet { federation_execution_member_information: members };
            Callback::ReportFederationExecutionMembers(ReportFederationExecutionMembers {
                federation_name,
                report: Some(report),
            })
        }
        None => Callback::ReportFederationExecutionDoesNotExist(ReportFederationExecutionDoesNotExist {
            federation_name,
        }),
    };
    ctx.emit_to_caller(callback);
    Ok(ListFederationExecutionMembersResponse {})
}

/// Join Federation Execution (4.11) without federate name and without FOM modules.
pub(crate) fn join_federation_execution(
    ctx: &mut Ctx<'_>,
    req: JoinFederationExecutionRequest,
) -> RtiResult<JoinFederationExecutionResponse> {
    let result = join(ctx, None, req.federate_type, req.federation_name, Vec::new())?;
    Ok(JoinFederationExecutionResponse { result: Some(result) })
}

/// Join Federation Execution (4.11) with additional FOM modules.
pub(crate) fn join_federation_execution_with_modules(
    ctx: &mut Ctx<'_>,
    req: JoinFederationExecutionWithModulesRequest,
) -> RtiResult<JoinFederationExecutionWithModulesResponse> {
    let modules = module_set(req.additional_fom_modules);
    let result = join(ctx, None, req.federate_type, req.federation_name, modules)?;
    Ok(JoinFederationExecutionWithModulesResponse { result: Some(result) })
}

/// Join Federation Execution (4.11) with a federate name.
pub(crate) fn join_federation_execution_with_name(
    ctx: &mut Ctx<'_>,
    req: JoinFederationExecutionWithNameRequest,
) -> RtiResult<JoinFederationExecutionWithNameResponse> {
    let result = join(ctx, Some(req.federate_name), req.federate_type, req.federation_name, Vec::new())?;
    Ok(JoinFederationExecutionWithNameResponse { result: Some(result) })
}

/// Join Federation Execution (4.11) with a federate name and additional FOM modules.
pub(crate) fn join_federation_execution_with_name_and_modules(
    ctx: &mut Ctx<'_>,
    req: JoinFederationExecutionWithNameAndModulesRequest,
) -> RtiResult<JoinFederationExecutionWithNameAndModulesResponse> {
    let modules = module_set(req.additional_fom_modules);
    let result = join(ctx, Some(req.federate_name), req.federate_type, req.federation_name, modules)?;
    Ok(JoinFederationExecutionWithNameAndModulesResponse { result: Some(result) })
}

/// The Join Federation Execution service for all its alternatives.
///
/// An empty federate name counts as no name: the RTI assigns a unique one. The additional FOM modules
/// are merged into the FDD atomically, and only when the whole service succeeds.
///
/// Checks in the precedence of 4.11.5: unauthorized; the federate is already joined (to any federation
/// execution: a connection is one federate); restore in progress, save in progress (hooks of the
/// federation execution to join); the FOM modules (could not open, error reading, invalid, each over
/// all modules, then inconsistent with the current FDD); the federation execution does not exist; the
/// federate name is in use. Whether modules are consistent with the current FDD can only be said for a
/// federation execution that exists. The logical time implementation is the one of the federation
/// execution, so `CouldNotCreateLogicalTimeFactory` is never raised here: it is for the federate side. A
/// module named by URL has the content its host read ([`fom_urls_to_read`]).
fn join(
    ctx: &mut Ctx<'_>,
    federate_name: Option<String>,
    federate_type: String,
    federation_name: String,
    modules: Vec<FomModule>,
) -> RtiResult<JoinResult> {
    let federate_name = federate_name.filter(|name| !name.is_empty());
    check_join(ctx.rti, ctx.conn_id(), &federation_name, federate_name.as_deref(), &federate_type)?;
    let parsed = fom::load_fom_modules(&modules, ctx.rti.fom_url_contents())
        .map_err(|failure| ctx.rti.module_failure(failure))?;
    let conn = ctx.conn_id();
    let origin = ctx.connection()?.origin().clone();
    let Some(federation) = ctx.rti.federation_mut(&federation_name) else {
        return Err(no_such_federation(&federation_name));
    };
    // The modules are merged into a copy: the name check comes after the consistency check, and a
    // refused service must leave the FDD as it was.
    let merged = if parsed.is_empty() {
        None
    } else {
        let mut fdd = federation.fdd().clone();
        match fdd.merge(&parsed) {
            Ok(_) => Some(fdd),
            Err(error) => return Err(merge_failure(ctx, error, &modules)),
        }
    };
    if let Some(name) = &federate_name {
        federation.check_federate_name_free(name)?;
    }
    let designators = parsed.iter().map(|module| module.designator().to_owned()).collect();
    let handle: FederateHandle = federation.add_federate(federate_name, federate_type, conn, designators)?;
    if let Some(fdd) = merged {
        federation.set_fdd(fdd);
    }
    federation.register_mom_federate(handle);
    federation.mom_federate_joined_from(handle, origin);
    let logical_time_implementation_name = federation.time_kind().name().to_owned();
    ctx.connection_mut()?.join(Membership { federation: federation_name, federate: handle });
    Ok(JoinResult { federate_handle: Some(handle.to_proto()), logical_time_implementation_name })
}

/// Resign Federation Execution (4.12).
///
/// Checks: the resign action is one of the six directives (`InvalidResignAction`; it comes first
/// because the other preconditions depend on the directive), then, in the precedence of 4.12.5, the
/// federate owns instance attributes the directive does not settle, and the federate has pending
/// ownership acquisitions the directive does not cancel. See `federation::resign` for what the
/// directives do.
pub(crate) fn resign_federation_execution(
    ctx: &mut Ctx<'_>,
    req: ResignFederationExecutionRequest,
) -> RtiResult<ResignFederationExecutionResponse> {
    let directive = convert::resign_action_from_proto(convert::resign_action(req.resign_action)?);
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    resign::check_preconditions(federation, federate, directive)?;
    resign::resign(federation, federate, directive);
    ctx.connection_mut()?.leave();
    Ok(ResignFederationExecutionResponse {})
}

/// Register Federation Synchronization Point (4.14) without a set of federates: the synchronization set
/// is every joined federate, and a federate that joins while the point is pending enters it (4.16).
///
/// The outcome comes as Confirm Synchronization Point Registration † (4.15): a label in use is not an
/// exception. Announce Synchronization Point † (4.16) follows a successful registration.
pub(crate) fn register_federation_synchronization_point(
    ctx: &mut Ctx<'_>,
    req: RegisterFederationSynchronizationPointRequest,
) -> RtiResult<RegisterFederationSynchronizationPointResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let label = req.synchronization_point_label;
    federation.register_synchronization_point(federate, &label, req.user_supplied_tag, None)?;
    Ok(RegisterFederationSynchronizationPointResponse {})
}

/// Register Federation Synchronization Point (4.14) with a set of federates; an empty set is the same
/// as none.
///
/// `InvalidFederateHandle` for a designator that is malformed or never designated a federate of the
/// federation execution. A member that has resigned is not an exception: the registration fails through
/// Confirm Synchronization Point Registration † (4.15).
pub(crate) fn register_federation_synchronization_point_with_set(
    ctx: &mut Ctx<'_>,
    req: RegisterFederationSynchronizationPointWithSetRequest,
) -> RtiResult<RegisterFederationSynchronizationPointWithSetResponse> {
    let set =
        convert::decode_handle_set(req.synchronization_set.as_ref(), ExceptionKind::InvalidFederateHandle)?;
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    let label = req.synchronization_point_label;
    federation.register_synchronization_point(federate, &label, req.user_supplied_tag, Some(&set))?;
    Ok(RegisterFederationSynchronizationPointWithSetResponse {})
}

/// Synchronization Point Achieved (4.17) with its synchronization-success indicator.
///
/// `SynchronizationPointLabelNotAnnounced` when the label is not registered, was not announced to the
/// federate or was already achieved by it. Federation Synchronized † (4.18) follows when the federate
/// was the last one of the synchronization set.
pub(crate) fn synchronization_point_achieved(
    ctx: &mut Ctx<'_>,
    req: SynchronizationPointAchievedRequest,
) -> RtiResult<SynchronizationPointAchievedResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    federation.synchronization_point_achieved(
        federate,
        &req.synchronization_point_label,
        req.successfully,
    )?;
    Ok(SynchronizationPointAchievedResponse {})
}

/// Request Federation Save (4.19) without timestamp: every federate that may be instructed gets
/// Initiate Federate Save † (4.20) at once.
///
/// `SaveInProgress` also when another federate has been instructed to save: the request can only
/// replace a save nobody was instructed for.
pub(crate) fn request_federation_save(
    ctx: &mut Ctx<'_>,
    req: RequestFederationSaveRequest,
) -> RtiResult<RequestFederationSaveResponse> {
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.request_federation_save(federate, &req.label, None)?;
    Ok(RequestFederationSaveResponse {})
}

/// Request Federation Save (4.19) with a timestamp.
///
/// Checks in the precedence of 4.19.5: a save is in progress, the federate cannot use time (it is not
/// time-regulating and has no GALT), the timestamp is not a value of the time representation, the
/// timestamp has passed.
pub(crate) fn request_federation_save_with_time(
    ctx: &mut Ctx<'_>,
    req: RequestFederationSaveWithTimeRequest,
) -> RtiResult<RequestFederationSaveWithTimeResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.federation_mut()?;
    // Not answered here: the exceptions of higher precedence are checked with the save state.
    let time = convert::decode_time(federation.time_kind(), req.time.as_ref());
    federation.request_federation_save(federate, &req.label, Some(time))?;
    Ok(RequestFederationSaveWithTimeResponse {})
}

/// Federate Save Begun (4.21): `SaveNotInitiated` unless the federate was instructed to save and has not
/// begun yet.
pub(crate) fn federate_save_begun(
    ctx: &mut Ctx<'_>,
    req: FederateSaveBegunRequest,
) -> RtiResult<FederateSaveBegunResponse> {
    let FederateSaveBegunRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.federate_save_begun(federate)?;
    Ok(FederateSaveBegunResponse {})
}

/// Federate Save Complete (4.22), save-success indicator "successful": `FederateHasNotBegunSave` unless
/// the federate is saving. When it was the last report, the RTI writes its own state and Federation
/// Saved † (4.23) follows.
pub(crate) fn federate_save_complete(
    ctx: &mut Ctx<'_>,
    req: FederateSaveCompleteRequest,
) -> RtiResult<FederateSaveCompleteResponse> {
    let FederateSaveCompleteRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.federate_save_complete(federate, true)?;
    Ok(FederateSaveCompleteResponse {})
}

/// Federate Save Complete (4.22), save-success indicator "failure": the federation save fails with the
/// reason that a federate reported a failure, once every instructed federate has reported.
pub(crate) fn federate_save_not_complete(
    ctx: &mut Ctx<'_>,
    req: FederateSaveNotCompleteRequest,
) -> RtiResult<FederateSaveNotCompleteResponse> {
    let FederateSaveNotCompleteRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.federate_save_complete(federate, false)?;
    Ok(FederateSaveNotCompleteResponse {})
}

/// Abort Federation Save (4.24): `SaveNotInProgress` unless the federate is in the save state. Every
/// instructed federate gets Federation Saved † (4.23) with the reason that the save was aborted.
pub(crate) fn abort_federation_save(
    ctx: &mut Ctx<'_>,
    req: AbortFederationSaveRequest,
) -> RtiResult<AbortFederationSaveResponse> {
    let AbortFederationSaveRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.abort_federation_save(federate)?;
    Ok(AbortFederationSaveResponse {})
}

/// Query Federation Save Status (4.25): the answer comes as Federation Save Status Response † (4.26),
/// with every joined federate in the order of the handles.
pub(crate) fn query_federation_save_status(
    ctx: &mut Ctx<'_>,
    req: QueryFederationSaveStatusRequest,
) -> RtiResult<QueryFederationSaveStatusResponse> {
    let QueryFederationSaveStatusRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.query_federation_save_status(federate)?;
    Ok(QueryFederationSaveStatusResponse {})
}

/// Request Federation Restore (4.27). The answer comes as Confirm Federation Restoration Request †
/// (4.28): failure when the federation execution has no save with this label, when its FDD or its
/// joined federates (number of each type) are not the saved ones, or when a save or a restore is in
/// progress for another federate.
///
/// On success the state of the federation execution is replaced by the saved one within this service,
/// every connection is joined as the saved federate it takes over from now on, and Federation Restore
/// Begun † (4.29) and Initiate Federate Restore † (4.30) follow.
pub(crate) fn request_federation_restore(
    ctx: &mut Ctx<'_>,
    req: RequestFederationRestoreRequest,
) -> RtiResult<RequestFederationRestoreResponse> {
    let federate = ctx.federate_handle()?;
    let federation = ctx.membership()?.federation.clone();
    crate::federation::coordination::request_federation_restore(ctx.rti, &federation, federate, &req.label)?;
    Ok(RequestFederationRestoreResponse {})
}

/// Federate Restore Complete (4.31), restore-success indicator "successful": `RestoreNotRequested`
/// unless the federate is restoring. Federation Restored † (4.32) follows the last report.
pub(crate) fn federate_restore_complete(
    ctx: &mut Ctx<'_>,
    req: FederateRestoreCompleteRequest,
) -> RtiResult<FederateRestoreCompleteResponse> {
    let FederateRestoreCompleteRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.federate_restore_complete(federate, true)?;
    Ok(FederateRestoreCompleteResponse {})
}

/// Federate Restore Complete (4.31), restore-success indicator "failure": the federation restore fails
/// with the reason that a federate reported a failure, once every federate has reported.
pub(crate) fn federate_restore_not_complete(
    ctx: &mut Ctx<'_>,
    req: FederateRestoreNotCompleteRequest,
) -> RtiResult<FederateRestoreNotCompleteResponse> {
    let FederateRestoreNotCompleteRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.federate_restore_complete(federate, false)?;
    Ok(FederateRestoreNotCompleteResponse {})
}

/// Abort Federation Restore (4.33): `RestoreNotInProgress` unless the federate takes part in a restore.
/// Every federate gets Federation Restored † (4.32) with the reason that the restore was aborted.
pub(crate) fn abort_federation_restore(
    ctx: &mut Ctx<'_>,
    req: AbortFederationRestoreRequest,
) -> RtiResult<AbortFederationRestoreResponse> {
    let AbortFederationRestoreRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.abort_federation_restore(federate)?;
    Ok(AbortFederationRestoreResponse {})
}

/// Query Federation Restore Status (4.34): the answer comes as Federation Restore Status Response †
/// (4.35), with every joined federate in the order of the current handles.
pub(crate) fn query_federation_restore_status(
    ctx: &mut Ctx<'_>,
    req: QueryFederationRestoreStatusRequest,
) -> RtiResult<QueryFederationRestoreStatusResponse> {
    let QueryFederationRestoreStatusRequest {} = req;
    let federate = ctx.federate_handle()?;
    ctx.federation_mut()?.query_federation_restore_status(federate)?;
    Ok(QueryFederationRestoreStatusResponse {})
}
