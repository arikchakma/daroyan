use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::Utc;
use daroyan_core::analytics::services::{
    ServiceDetail, ServiceEdge, ServiceStats, find_service, list_service_edges,
    list_service_stats, to_slot_ms,
};
use daroyan_core::error::{Error, ErrorName, Result};
use serde::Deserialize;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::AppState;
use crate::extract::CurrentUser;

const DEFAULT_WINDOW_MS: i64 = 24 * 3_600_000;
const MINUTE_MS: i64 = 60_000;
const SETTLED_MS: i64 = 2 * MINUTE_MS;
const LIST_POINTS: i64 = 48;
const DETAIL_POINTS: i64 = 120;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_services))
        .routes(routes!(get_service_map))
        .routes(routes!(get_service))
}

#[derive(Deserialize)]
struct RangeQuery {
    since: Option<i64>,
    until: Option<i64>,
}

impl RangeQuery {
    fn to_range(&self) -> (i64, i64) {
        let until = self.until.unwrap_or_else(|| {
            (Utc::now().timestamp_millis() - SETTLED_MS) / MINUTE_MS * MINUTE_MS
        });
        (self.since.unwrap_or(until - DEFAULT_WINDOW_MS), until)
    }
}

#[utoipa::path(
    get,
    path = "/v1/services",
    params(
        ("since" = Option<i64>, Query, description = "Time in ms. Defaults to 24 hours before `until`"),
        ("until" = Option<i64>, Query, description = "Time in ms. Defaults to the last minute that is fully rolled up, about two minutes ago")
    ),
    responses((status = 200, body = Vec<ServiceStats>))
)]
async fn get_services(
    State(state): State<AppState>,
    _user: CurrentUser,
    Query(query): Query<RangeQuery>,
) -> Result<Json<Vec<ServiceStats>>> {
    let (since, until) = query.to_range();
    let slot_ms = to_slot_ms(since, until, LIST_POINTS);
    Ok(Json(list_service_stats(&state.analytics, since, until, slot_ms).await?))
}

#[utoipa::path(
    get,
    path = "/v1/service-map",
    params(
        ("since" = Option<i64>, Query, description = "Time in ms. Defaults to 24 hours before `until`"),
        ("until" = Option<i64>, Query, description = "Time in ms. Defaults to the last minute that is fully rolled up, about two minutes ago")
    ),
    responses((status = 200, body = Vec<ServiceEdge>))
)]
async fn get_service_map(
    State(state): State<AppState>,
    _user: CurrentUser,
    Query(query): Query<RangeQuery>,
) -> Result<Json<Vec<ServiceEdge>>> {
    let (since, until) = query.to_range();
    Ok(Json(list_service_edges(&state.analytics, since, until).await?))
}

#[utoipa::path(
    get,
    path = "/v1/services/{service}",
    params(
        ("service" = String, Path),
        ("since" = Option<i64>, Query, description = "Time in ms. Defaults to 24 hours before `until`"),
        ("until" = Option<i64>, Query, description = "Time in ms. Defaults to the last minute that is fully rolled up, about two minutes ago")
    ),
    responses((status = 200, body = ServiceDetail))
)]
async fn get_service(
    State(state): State<AppState>,
    _user: CurrentUser,
    Path(service): Path<String>,
    Query(query): Query<RangeQuery>,
) -> Result<Json<ServiceDetail>> {
    let (since, until) = query.to_range();
    let slot_ms = to_slot_ms(since, until, DETAIL_POINTS);
    find_service(&state.analytics, service, since, until, slot_ms)
        .await?
        .map(Json)
        .ok_or_else(|| Error::new(ErrorName::NotFound, "Service not found"))
}
