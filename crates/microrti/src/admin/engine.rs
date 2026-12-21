//! The resources of the engine (docs/ADMIN-API.md, 3.4 and 3.5): federation executions, their FOM, time,
//! synchronization points, objects and federates, completed with what the server books itself (creation,
//! joins, grants, lost federates, sessions).
//!
//! Every handler reads in two steps: under the engine lock and the lock of the books, it copies the views
//! it needs ([`EngineService::read`](crate::service::EngineService::read), on a blocking thread); after
//! both locks are released, it builds the messages of the schema and serializes them.

use std::sync::Arc;
use std::time::SystemTime;

use axum::body::Body;
use axum::extract::{FromRequestParts, RawPathParams, RawQuery, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::Response;
use microrti_admin_proto::v1;
use microrti_engine::Rti;
use microrti_engine::handles::{FederateHandle, ObjectClassHandle, ObjectInstanceHandle};
use microrti_engine::inspect::{
    DeclarationScope, FederateIdentity, FederateView, FederationSummary, ObjectSummary, Registrant,
};
use microrti_fom::Fdd;
use serde::Serialize;

use super::AdminState;
use super::api::{
    self, ApiError, Page, Params, Stamp, cursor_after, cursor_after_name, envelope, page_of, parse_cursor,
    parse_name_cursor, rfc3339,
};
use super::convert::{self, count};
use super::digest::ResponseBudget;
use crate::service::{Books, SessionBook};

/// The arguments of the path, decoded.
pub(crate) struct Args(Vec<(String, String)>);

impl<S: Send + Sync> FromRequestParts<S> for Args {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        match RawPathParams::from_request_parts(parts, state).await {
            Ok(params) => {
                Ok(Args(params.iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect()))
            }
            Err(_) => Err(ApiError::bad_request("the path is not valid percent-encoded UTF-8")),
        }
    }
}

impl Args {
    pub(crate) fn get(&self, name: &str) -> &str {
        self.0.iter().find(|(key, _)| key == name).map_or("", |(_, value)| value.as_str())
    }

    pub(crate) fn federation(&self) -> String {
        self.get("federation").to_owned()
    }

    pub(crate) fn federate(&self) -> Result<FederateHandle, ApiError> {
        let text = self.get("federate");
        text.parse::<u32>().map(FederateHandle).map_err(|_| {
            ApiError::invalid_parameter(
                "federate",
                format!("`{}` is not a federate handle", api::printable(text)),
            )
        })
    }

    fn object(&self) -> Result<ObjectInstanceHandle, ApiError> {
        let text = self.get("object");
        text.parse::<u64>().map(ObjectInstanceHandle).map_err(|_| {
            ApiError::invalid_parameter(
                "object",
                format!("`{}` is not an object instance handle", api::printable(text)),
            )
        })
    }
}

/// Reads the engine and the books on a blocking thread, under their locks; the stamp is the moment and
/// the revision of the read.
pub(crate) async fn read<T: Send + 'static>(
    state: &Arc<AdminState>,
    read: impl FnOnce(&Rti, &Books<'_>) -> T + Send + 'static,
) -> Result<(T, Stamp), ApiError> {
    let service = Arc::clone(&state.service);
    let (value, revision) = tokio::task::spawn_blocking(move || service.read(read))
        .await
        .map_err(|_| ApiError::internal("the engine could not be read"))?;
    Ok((value, Stamp { as_of: SystemTime::now(), revision }))
}

pub(crate) fn federation_not_found(name: &str) -> ApiError {
    ApiError::not_found(
        "federation_not_found",
        format!("there is no federation execution named `{}`", api::printable(name)),
    )
    .with_hint("GET /v1/federations lists them; the name is percent-encoded in the path")
}

pub(crate) fn federate_not_found(federation: &str, federate: FederateHandle) -> ApiError {
    ApiError::not_found(
        "federate_not_found",
        format!("no federate with handle {federate} is joined to `{}`", api::printable(federation)),
    )
    .with_hint(format!("GET /v1/federations/{}/federates lists them", api::printable(federation)))
}

/// A lookup that tells an unknown federation from an unknown federate.
fn exists(rti: &Rti, federation: &str) -> bool {
    rti.federation_fdd(federation).is_some()
}

fn time(time: Option<SystemTime>) -> Option<String> {
    time.map(rfc3339)
}

/// The transport of a session, from the session layer.
fn transport(state: &AdminState, book: Option<&SessionBook>) -> Option<String> {
    book.and_then(|book| state.sessions.session_info(book.session))
        .map(|info| info.transport.scheme().to_owned())
}

/// The record of a federate in a list.
fn federate_record(
    identity: &FederateIdentity,
    book: Option<&SessionBook>,
    regulating: bool,
    constrained: bool,
) -> v1::FederateSummary {
    v1::FederateSummary {
        handle: identity.handle.0,
        name: identity.name.clone(),
        r#type: identity.federate_type.clone(),
        host: identity.host.clone(),
        session: book.map(|book| book.public.to_string()),
        joined_at: time(book.and_then(|book| book.joined_at)),
        regulating,
        constrained,
    }
}

fn list<T: Serialize>(stamp: Stamp, items: Vec<T>, next_cursor: Option<String>, total: usize) -> Response {
    envelope(stamp, Page { items, next_cursor, total })
}

/// A list in its order (one row per federate, per module, per point...), paginated by position.
fn all<T: Serialize>(stamp: Stamp, params: &Params, items: Vec<T>) -> Result<Response, ApiError> {
    let (limit, after) = (params.limit()?, parse_cursor(params)?);
    let numbered: Vec<(u64, T)> =
        items.into_iter().enumerate().map(|(index, item)| (index as u64, item)).collect();
    let (page, next, total) =
        page_of(numbered, |(index, _)| *index, after, limit, |(index, _)| cursor_after(*index));
    Ok(list(stamp, page.into_iter().map(|(_, item)| item).collect(), next, total))
}

pub(crate) async fn federations(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let (limit, after) = (params.limit()?, parse_name_cursor(&params)?);
    let (federations, stamp) = read(&state, |rti, books| {
        rti.inspect_federations()
            .into_iter()
            .map(|summary| {
                let book = books.federation(&summary.name);
                (summary, book)
            })
            .collect::<Vec<_>>()
    })
    .await?;
    let (page, next, total) = page_of(
        federations,
        |(summary, _)| summary.name.clone(),
        after,
        limit,
        |(summary, _)| cursor_after_name(&summary.name),
    );
    let items = page
        .into_iter()
        .map(|(summary, book)| federation_summary(&summary, book.as_ref()))
        .collect::<Vec<_>>();
    Ok(list(stamp, items, next, total))
}

pub(crate) fn federation_summary(
    summary: &FederationSummary,
    book: Option<&crate::service::FederationBook>,
) -> v1::FederationSummary {
    v1::FederationSummary {
        name: summary.name.clone(),
        time_representation: summary.time_representation.clone(),
        federates: count(summary.federates),
        created_at: time(book.map(|book| book.created_at)),
        created_by: created_by(book),
    }
}

fn created_by(book: Option<&crate::service::FederationBook>) -> Option<v1::Creator> {
    book.and_then(|book| book.created_by).map(|(session, host)| v1::Creator {
        session: session.to_string(),
        host: host.map(|ip| ip.to_string()),
    })
}

pub(crate) async fn federation(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let name = args.federation();
    let lookup = name.clone();
    let (found, stamp) = read(&state, move |rti, books| {
        let view = rti.inspect_federation(&lookup)?;
        let sessions: Vec<Option<SessionBook>> =
            view.federates.iter().map(|identity| books.of_conn(identity.connection)).collect();
        Some((view, books.federation(&lookup), sessions))
    })
    .await?;
    let (view, book, sessions) = found.ok_or_else(|| federation_not_found(&name))?;
    Ok(envelope(stamp, federation_message(&state, &view, book.as_ref(), &sessions)))
}

/// A federation execution as the API shows it: the view of the engine, what the server booked of its
/// creation, and the session of each joined federate (in the order of `view.federates`).
pub(crate) fn federation_message(
    state: &AdminState,
    view: &microrti_engine::inspect::FederationView,
    book: Option<&crate::service::FederationBook>,
    sessions: &[Option<SessionBook>],
) -> v1::Federation {
    let federates = view
        .federates
        .iter()
        .zip(sessions)
        .map(|(identity, book)| v1::FederationMember {
            handle: identity.handle.0,
            name: identity.name.clone(),
            r#type: identity.federate_type.clone(),
            host: identity.host.clone(),
            session: book.as_ref().map(|book| book.public.to_string()),
            transport: transport(state, book.as_ref()),
        })
        .collect();
    v1::Federation {
        name: view.name.clone(),
        time_representation: view.time_representation.clone(),
        hla_version: view.hla_version.clone(),
        created_at: time(book.map(|book| book.created_at)),
        created_by: created_by(book),
        mim: view.mim.clone(),
        modules: count(view.modules.len()),
        extended_merge: None,
        switches: Some(convert::federation_switches(&view.switches)),
        automatic_resign_action: convert::resign_action(&view.automatic_resign_action),
        federates,
        save: Some(convert::save(&view.save, book)),
        restore: Some(convert::restore(&view.restore, book)),
        sync_points: count(view.sync_points),
        objects: count(view.objects),
        regions: count(view.regions),
    }
}

/// True when the request asks for XML: `?format=xml` or `Accept: application/xml`.
fn wants_xml(params: &Params, headers: &HeaderMap) -> Result<bool, ApiError> {
    match params.get("format")? {
        Some("xml") => return Ok(true),
        Some("json") => return Ok(false),
        Some(other) => {
            return Err(ApiError::invalid_parameter(
                "format",
                format!("`{}`: json or xml", api::printable(other)),
            ));
        }
        None => {}
    }
    Ok(headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.contains("application/xml") && !value.contains("application/json")))
}

fn xml(text: impl Into<Body>) -> Response {
    let mut response = Response::new(text.into());
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/xml"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

pub(crate) async fn fom(
    State(state): State<Arc<AdminState>>,
    args: Args,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["format"])?;
    let name = args.federation();
    let lookup = name.clone();
    if wants_xml(&params, &headers)? {
        let (document, _) = read(&state, move |rti, _| rti.current_fdd_document(&lookup)).await?;
        return Ok(xml(document.ok_or_else(|| federation_not_found(&name))?));
    }
    let (tree, stamp) = read(&state, move |rti, _| rti.federation_fdd(&lookup).map(fdd_tree)).await?;
    Ok(envelope(stamp, tree.ok_or_else(|| federation_not_found(&name))?))
}

/// The merged FDD as trees of classes. Built under the lock: it is a copy of names and numbers.
fn fdd_tree(fdd: &Fdd) -> v1::Fom {
    fn object_class(fdd: &Fdd, id: microrti_fom::ObjectClassId) -> Option<v1::ObjectClass> {
        let class = fdd.object_class(id)?;
        let attributes = class
            .declared_attributes
            .iter()
            .filter_map(|attribute| fdd.attribute(*attribute))
            .map(|attribute| v1::AttributeDefinition {
                handle: attribute.id.0,
                name: attribute.name.clone(),
                data_type: attribute.data_type.clone(),
                order: format!("{:?}", attribute.order),
                transportation: fdd
                    .transportation_name(attribute.transportation)
                    .unwrap_or_default()
                    .to_owned(),
                update_type: attribute.update_type.map(|update| format!("{update:?}")),
                update_condition: attribute.update_condition.clone(),
            })
            .collect();
        Some(v1::ObjectClass {
            handle: class.id.0,
            name: class.name.clone(),
            qualified_name: class.qualified_name.clone(),
            attributes,
            children: class.children.iter().filter_map(|child| object_class(fdd, *child)).collect(),
        })
    }
    fn interaction_class(fdd: &Fdd, id: microrti_fom::InteractionClassId) -> Option<v1::InteractionClass> {
        let class = fdd.interaction_class(id)?;
        let parameters = class
            .declared_parameters
            .iter()
            .filter_map(|parameter| fdd.parameter(*parameter))
            .map(|parameter| v1::ParameterDefinition {
                handle: parameter.id.0,
                name: parameter.name.clone(),
                data_type: parameter.data_type.clone(),
            })
            .collect();
        Some(v1::InteractionClass {
            handle: class.id.0,
            name: class.name.clone(),
            qualified_name: class.qualified_name.clone(),
            parameters,
            order: format!("{:?}", class.order),
            transportation: fdd.transportation_name(class.transportation).unwrap_or_default().to_owned(),
            children: class.children.iter().filter_map(|child| interaction_class(fdd, *child)).collect(),
        })
    }
    let switches = fdd.switches();
    v1::Fom {
        object_classes: object_class(fdd, fdd.object_root()),
        interaction_classes: interaction_class(fdd, fdd.interaction_root()),
        dimensions: fdd
            .dimensions()
            .iter()
            .map(|dimension| v1::Dimension {
                handle: dimension.id.0,
                name: dimension.name.clone(),
                upper_bound: dimension.upper_bound,
            })
            .collect(),
        transportation_types: fdd
            .transportations()
            .iter()
            .map(|transportation| v1::TransportationType {
                name: transportation.name.clone(),
                reliable: transportation.reliable,
            })
            .collect(),
        update_rates: fdd
            .update_rates()
            .iter()
            .map(|rate| v1::UpdateRate { name: rate.name.clone(), rate: rate.rate })
            .collect(),
        switches: Some(v1::FomSwitches {
            auto_provide: switches.auto_provide,
            convey_region_designator_sets: switches.convey_region_designator_sets,
            attribute_scope_advisory: switches.attribute_scope_advisory,
            attribute_relevance_advisory: switches.attribute_relevance_advisory,
            object_class_relevance_advisory: switches.object_class_relevance_advisory,
            interaction_relevance_advisory: switches.interaction_relevance_advisory,
            service_reporting: switches.service_reporting,
            exception_reporting: switches.exception_reporting,
            delay_subscription_evaluation: switches.delay_subscription_evaluation,
            non_regulated_grant: switches.non_regulated_grant,
            automatic_resign_action: resign_action_of(switches.automatic_resign_action),
            allow_relaxed_ddm: switches.allow_relaxed_ddm,
            advisories_use_known_class: switches.advisories_use_known_class,
            send_service_reports_to_file: switches.send_service_reports_to_file,
        }),
        data_types: fdd
            .data_types()
            .iter()
            .map(|data_type| v1::DataTypeSummary {
                name: data_type.name().to_owned(),
                kind: format!("{:?}", data_type.kind()),
            })
            .collect(),
        modules: count(fdd.modules().len()),
    }
}

/// The Automatic Resign Directive of the FDD as a value of the schema.
fn resign_action_of(action: microrti_fom::ResignAction) -> i32 {
    use microrti_fom::ResignAction as Fom;
    match action {
        Fom::UnconditionallyDivestAttributes => v1::ResignAction::UnconditionallyDivestAttributes,
        Fom::DeleteObjects => v1::ResignAction::DeleteObjects,
        Fom::CancelPendingOwnershipAcquisitions => v1::ResignAction::CancelPendingOwnershipAcquisitions,
        Fom::DeleteObjectsThenDivest => v1::ResignAction::DeleteObjectsThenDivest,
        Fom::CancelThenDeleteThenDivest => v1::ResignAction::CancelThenDeleteThenDivest,
        Fom::NoAction => v1::ResignAction::NoAction,
    }
    .into()
}

pub(crate) async fn modules(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let name = args.federation();
    let lookup = name.clone();
    let (view, stamp) = read(&state, move |rti, _| rti.inspect_federation(&lookup)).await?;
    let view = view.ok_or_else(|| federation_not_found(&name))?;
    let items: Vec<v1::Module> = view.modules.iter().map(convert::module).collect();
    all(stamp, &params, items)
}

pub(crate) async fn module(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let name = args.federation();
    let text = args.get("index");
    let index: usize = text.parse().map_err(|_| {
        ApiError::invalid_parameter(
            "index",
            format!("`{}` is not the index of a module", api::printable(text)),
        )
    })?;
    let lookup = name.clone();
    let (found, _) =
        read(&state, move |rti, _| (exists(rti, &lookup), rti.fom_module(&lookup, index))).await?;
    match found {
        (false, _) => Err(federation_not_found(&name)),
        (true, None) => {
            Err(ApiError::not_found("module_not_found", format!("no module has the index {index}"))
                .with_hint(format!("GET /v1/federations/{}/fom/modules lists them", api::printable(&name))))
        }
        (true, Some(content)) => Ok(xml(content)),
    }
}

pub(crate) async fn time_rows(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let name = args.federation();
    let lookup = name.clone();
    let (found, stamp) =
        read(&state, move |rti, books| Some((rti.inspect_time(&lookup)?, books.of_federation(&lookup))))
            .await?;
    let (rows, sessions) = found.ok_or_else(|| federation_not_found(&name))?;
    let rows: Vec<v1::TimeRow> =
        rows.iter().map(|row| convert::time_row(row, sessions.get(&row.handle.0))).collect();
    all(stamp, &params, rows)
}

pub(crate) async fn sync_points(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let name = args.federation();
    let lookup = name.clone();
    let (points, stamp) = read(&state, move |rti, _| rti.inspect_sync_points(&lookup)).await?;
    let points = points.ok_or_else(|| federation_not_found(&name))?;
    let points: Vec<v1::SyncPoint> = points.iter().map(convert::sync_point).collect();
    all(stamp, &params, points)
}

/// The class a filter names: a handle, or a qualified name with or without `HLAobjectRoot.`.
fn object_class_filter(fdd: &Fdd, text: &str) -> Option<ObjectClassHandle> {
    if let Ok(handle) = text.parse::<u32>() {
        return fdd.object_class(microrti_fom::ObjectClassId(handle)).map(|_| ObjectClassHandle(handle));
    }
    fdd.object_class_by_name(text)
        .or_else(|| fdd.object_class_by_name(&format!("HLAobjectRoot.{text}")))
        .map(|id| ObjectClassHandle(id.0))
}

pub(crate) async fn objects(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["class", "registered_by", "limit", "cursor"])?;
    let (limit, after) = (params.limit()?, parse_cursor(&params)?);
    let class = params.get("class")?.map(str::to_owned);
    let registered_by = match params.get("registered_by")? {
        None => None,
        Some("rti") => Some(None),
        Some(text) => Some(Some(
            text.parse::<u32>()
                .map_err(|_| ApiError::invalid_parameter("registered_by", "a federate handle, or rti"))?,
        )),
    };
    let name = args.federation();
    let lookup = name.clone();
    let (found, stamp) = read(&state, move |rti, _| {
        let fdd = rti.federation_fdd(&lookup)?;
        let ancestor = class.as_ref().map(|text| object_class_filter(fdd, text).ok_or(()));
        let mut objects = rti.inspect_objects(&lookup)?;
        let ancestor = match ancestor {
            Some(Err(())) => return Some(Err(class.unwrap_or_default())),
            Some(Ok(ancestor)) => Some(ancestor),
            None => None,
        };
        objects.retain(|object: &ObjectSummary| {
            ancestor.is_none_or(|ancestor| {
                fdd.is_object_class_or_subclass(object.class.handle.into(), ancestor.into())
            }) && registered_by.is_none_or(|wanted| match (&object.registered_by, wanted) {
                (Registrant::Rti, None) => true,
                (Registrant::Federate { handle, .. }, Some(wanted)) => handle.0 == wanted,
                _ => false,
            })
        });
        Some(Ok(objects))
    })
    .await?;
    let objects = match found {
        None => return Err(federation_not_found(&name)),
        Some(Err(class)) => {
            return Err(ApiError::invalid_parameter(
                "class",
                format!("`{}` is not an object class of the FOM", api::printable(&class)),
            ));
        }
        Some(Ok(objects)) => objects,
    };
    let (page, next, total) =
        page_of(objects, |object| object.handle.0, after, limit, |object| cursor_after(object.handle.0));
    let items: Vec<v1::ObjectSummary> = page.iter().map(convert::object_summary).collect();
    Ok(list(stamp, items, next, total))
}

pub(crate) async fn object(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let name = args.federation();
    let handle = args.object()?;
    let lookup = name.clone();
    let (found, stamp) =
        read(&state, move |rti, _| (exists(rti, &lookup), rti.inspect_object(&lookup, handle))).await?;
    let view = match found {
        (false, _) => return Err(federation_not_found(&name)),
        (true, None) => {
            return Err(ApiError::not_found(
                "object_not_found",
                format!("no object instance has the handle {handle}"),
            )
            .with_hint(format!("GET /v1/federations/{}/objects lists them", api::printable(&name))));
        }
        (true, Some(view)) => view,
    };
    // One response: its decoded values share one budget.
    let mut last_values = state.last_values(&name, handle.0, &mut ResponseBudget::new());
    Ok(envelope(stamp, convert::object_detail(&view, |attribute| last_values.remove(&attribute))))
}

pub(crate) async fn lost_federates(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let name = args.federation();
    let lookup = name.clone();
    let (found, stamp) =
        read(&state, move |rti, books| (exists(rti, &lookup), books.federation(&lookup))).await?;
    if !found.0 {
        return Err(federation_not_found(&name));
    }
    let items = found
        .1
        .map(|book| {
            book.lost
                .iter()
                .rev()
                .map(|lost| v1::LostFederate {
                    handle: lost.handle,
                    name: lost.name.clone(),
                    r#type: lost.federate_type.clone(),
                    host: lost.host.map(|ip| ip.to_string()),
                    lost_at: rfc3339(lost.lost_at),
                    cause: lost.cause.clone(),
                })
                .collect()
        })
        .unwrap_or_default();
    all(stamp, &params, items)
}

pub(crate) async fn federates(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let (limit, after) = (params.limit()?, parse_cursor(&params)?);
    let name = args.federation();
    let lookup = name.clone();
    let (found, stamp) = read(&state, move |rti, books| {
        let federates = rti.inspect_federates(&lookup)?;
        Some(
            federates
                .into_iter()
                .map(|summary| {
                    let book = books.of_conn(summary.identity.connection);
                    (summary, book)
                })
                .collect::<Vec<_>>(),
        )
    })
    .await?;
    let federates = found.ok_or_else(|| federation_not_found(&name))?;
    let (page, next, total) = page_of(
        federates,
        |(summary, _)| u64::from(summary.identity.handle.0),
        after,
        limit,
        |(summary, _)| cursor_after(u64::from(summary.identity.handle.0)),
    );
    let items: Vec<v1::FederateSummary> = page
        .iter()
        .map(|(summary, book)| {
            federate_record(&summary.identity, book.as_ref(), summary.regulating, summary.constrained)
        })
        .collect();
    Ok(list(stamp, items, next, total))
}

/// The detail of a federate (also in the dump).
pub(crate) fn federate_detail(
    state: &AdminState,
    view: &FederateView,
    book: Option<&SessionBook>,
) -> v1::FederateDetail {
    let identity = &view.identity;
    v1::FederateDetail {
        handle: identity.handle.0,
        name: identity.name.clone(),
        r#type: identity.federate_type.clone(),
        host: identity.host.clone(),
        session: book.map(|book| book.public.to_string()),
        joined_at: time(book.and_then(|book| book.joined_at)),
        regulating: view.time.regulating,
        constrained: view.time.constrained,
        peer: book.and_then(|book| book.peer).map(|peer| peer.to_string()),
        transport: transport(state, book),
        modules: view.modules.clone(),
        counters: Some(convert::federate_counters(&view.counters)),
        time: Some(convert::time_row(&view.time, book)),
        switches: Some(convert::federate_switches(&view.switches)),
        federate_state: convert::federate_state(view.federate_state),
        save_state: convert::save_status(&view.save_state),
        restore_state: convert::restore_status(&view.restore_state),
        sync_points: view.sync_points.iter().map(convert::federate_sync_point).collect(),
    }
}

async fn one_federate<T: Send + 'static>(
    state: &Arc<AdminState>,
    args: &Args,
    view: impl FnOnce(&Rti, &str, FederateHandle) -> Option<T> + Send + 'static,
) -> Result<(T, Option<SessionBook>, Stamp), ApiError> {
    let name = args.federation();
    let handle = args.federate()?;
    let lookup = name.clone();
    let (found, stamp) = read(state, move |rti, books| {
        (exists(rti, &lookup), view(rti, &lookup, handle), books.of_federate(&lookup, handle.0))
    })
    .await?;
    match found {
        (false, _, _) => Err(federation_not_found(&name)),
        (true, None, _) => Err(federate_not_found(&name, handle)),
        (true, Some(view), book) => Ok((view, book, stamp)),
    }
}

pub(crate) async fn federate(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (view, book, stamp) =
        one_federate(&state, &args, |rti, name, handle| rti.inspect_federate(name, handle)).await?;
    Ok(envelope(stamp, federate_detail(&state, &view, book.as_ref())))
}

pub(crate) async fn declarations(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["scope"])?;
    let scope = match params.get("scope")? {
        None => DeclarationScope::All,
        Some(text) => DeclarationScope::from_name(text)
            .ok_or_else(|| ApiError::invalid_parameter("scope", "user, mom or all"))?,
    };
    let (view, _, stamp) =
        one_federate(&state, &args, move |rti, name, handle| rti.inspect_declarations(name, handle, scope))
            .await?;
    Ok(envelope(stamp, convert::declarations(&view)))
}

pub(crate) async fn ddm(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (view, _, stamp) =
        one_federate(&state, &args, |rti, name, handle| rti.inspect_ddm(name, handle)).await?;
    Ok(envelope(stamp, convert::ddm(&view)))
}

pub(crate) async fn known_objects(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let (limit, after) = (params.limit()?, parse_cursor(&params)?);
    let (objects, _, stamp) =
        one_federate(&state, &args, |rti, name, handle| rti.inspect_known_objects(name, handle)).await?;
    let (page, next, total) =
        page_of(objects, |object| object.handle.0, after, limit, |object| cursor_after(object.handle.0));
    let items: Vec<v1::KnownObject> = page.iter().map(convert::known_object).collect();
    Ok(list(stamp, items, next, total))
}

/// Reads what the books and the engine tell of one federate: whether the federation and the federate exist,
/// its session and its exceptions.
async fn federate_books(
    state: &Arc<AdminState>,
    args: &Args,
) -> Result<(SessionBook, Vec<crate::service::ExceptionRecord>, u64, Stamp), ApiError> {
    let name = args.federation();
    let handle = args.federate()?;
    let lookup = name.clone();
    let (found, stamp) = read(state, move |rti, books| {
        let joined = rti.inspect_federate(&lookup, handle).is_some();
        (
            exists(rti, &lookup),
            joined,
            books.of_federate(&lookup, handle.0),
            books.exceptions(&lookup, handle.0),
        )
    })
    .await?;
    match found {
        (false, ..) => Err(federation_not_found(&name)),
        (true, true, Some(book), exceptions) => {
            let (records, count) = exceptions.unwrap_or_default();
            Ok((book, records, count, stamp))
        }
        _ => Err(federate_not_found(&name, handle)),
    }
}

pub(crate) async fn performance(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let (book, _, exceptions, stamp) = federate_books(&state, &args).await?;
    let info = state.sessions.session_info(book.session);
    let queue_mean = state.performance.queue_mean_10s(book.session);
    let data = v1::Performance {
        windows: state.performance.windows(book.session),
        queue: Some(v1::PerformanceQueue {
            callbacks_waiting: info.as_ref().map(|info| info.queue.callbacks_waiting),
            callbacks_awaiting_response: info.as_ref().map(|info| info.queue.callbacks_awaiting_response),
        }),
        totals: Some(v1::PerformanceTotals {
            calls: info.as_ref().map(|info| info.counters.calls),
            callbacks: info.as_ref().map(|info| info.counters.callbacks),
            exceptions,
        }),
        status: Some(super::performance::status(info.as_ref(), queue_mean)),
    };
    Ok(envelope(stamp, data))
}

pub(crate) async fn exceptions(
    State(state): State<Arc<AdminState>>,
    args: Args,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    let params = Params::parse(query.as_deref())?;
    params.allow(&["limit", "cursor"])?;
    let (_, records, _, stamp) = federate_books(&state, &args).await?;
    let items = records
        .iter()
        .map(|record| {
            let hint = super::exception_hint(&record.exception);
            v1::RaisedException {
                time: rfc3339(record.time),
                service: record.service.clone(),
                exception: record.exception.clone(),
                message: record.message.clone(),
                hint: hint.map(|hint| hint.text.to_owned()),
                command: hint.and_then(|hint| hint.command).map(str::to_owned),
            }
        })
        .collect::<Vec<_>>();
    all(stamp, &params, items)
}
