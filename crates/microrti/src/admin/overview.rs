//! `GET /v1/overview` (docs/ADMIN-API.md, 3.1): what an operator wants to see first, in one answer: every
//! federation execution with the time of its federates, what they wait for, and the load of each.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::response::Response;
use microrti_admin_proto::v1;
use microrti_engine::inspect::{FederationSummary, RestoreView, SaveView, SyncPointView, TimeRow};
use microrti_fedpro::{SessionId, SessionInfo};

use super::AdminState;
use super::api::{ApiError, Params, envelope};
use super::convert::{self, count};
use super::engine::{federation_summary, read};
use crate::service::{FederationBook, SessionBook, StatusSnapshot};

/// What the engine and the books know of one federation execution.
struct Found {
    summary: FederationSummary,
    time: Vec<TimeRow>,
    sync_points: Vec<SyncPointView>,
    save: SaveView,
    restore: RestoreView,
    book: Option<FederationBook>,
    sessions: BTreeMap<u32, SessionBook>,
}

pub(crate) async fn overview(
    State(state): State<Arc<AdminState>>,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    Params::parse(query.as_deref())?.allow(&[])?;
    let ((status, federations), stamp) = read(&state, |rti, books| {
        let federations: Vec<Found> = rti
            .inspect_federations()
            .into_iter()
            .filter_map(|summary| {
                let name = summary.name.as_str();
                let (save, restore) = rti.inspect_save_and_restore(name)?;
                Some(Found {
                    time: rti.inspect_time(name)?,
                    sync_points: rti.inspect_sync_points(name)?,
                    save,
                    restore,
                    book: books.federation(name),
                    sessions: books.of_federation(name),
                    summary,
                })
            })
            .collect();
        (books.status(), federations)
    })
    .await?;
    // The session layer is asked once, not once per federate.
    let infos: BTreeMap<SessionId, SessionInfo> =
        state.sessions.session_infos().into_iter().map(|info| (info.id, info)).collect();
    let federations = federations.iter().map(|found| message(&state, found, &infos)).collect();
    Ok(envelope(stamp, v1::Overview { counts: Some(counts(&status)), federations }))
}

pub(crate) fn counts(status: &StatusSnapshot) -> v1::ServerCounts {
    v1::ServerCounts {
        sessions: count(status.sessions),
        connected: count(status.connected),
        federates: count(status.federates),
        federations: count(status.federations.len()),
    }
}

fn message(
    state: &AdminState,
    found: &Found,
    infos: &BTreeMap<SessionId, SessionInfo>,
) -> v1::FederationOverview {
    let book = found.book.as_ref();
    let session = |row: &TimeRow| found.sessions.get(&row.handle.0);
    let load = found.time.iter().map(|row| {
        let session = session(row);
        let info = session.and_then(|book| infos.get(&book.session));
        state.performance.load(row.handle.0, session.map(|book| book.session), info)
    });
    v1::FederationOverview {
        federation: Some(federation_summary(&found.summary, book)),
        time: found.time.iter().map(|row| convert::time_row(row, session(row))).collect(),
        sync_points: found
            .sync_points
            .iter()
            .filter(|point| !point.pending.is_empty())
            .map(convert::sync_point)
            .collect(),
        save: found.save.in_progress.as_ref().map(|save| convert::save_in_progress(save, book)),
        restore: found
            .restore
            .in_progress
            .as_ref()
            .map(|restore| convert::restore_in_progress(restore, book)),
        lost_federates: count(book.map_or(0, |book| book.lost.len())),
        load: load.collect(),
    }
}
