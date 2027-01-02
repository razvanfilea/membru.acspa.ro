use crate::http::AppState;
use crate::http::error::HttpResult;
use crate::http::pages::admin::schedule_overrides::calendar::day_changed;
use crate::http::pages::admin::schedule_overrides::{
    DeletingRequest, delete_reservations, ensure_not_past, ensure_regular_day,
};
use crate::model::alternative_day::{DayType, insert_holiday};
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use axum::extract::{Path, Query, State};
use axum::routing::{delete, put};
use axum::{Form, Router};
use serde::Deserialize;
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", put(create_holiday))
        .route("/{date}", delete(delete_holiday))
}

#[derive(Deserialize)]
struct NewHoliday {
    date: IsoDate,
    description: Option<String>,
    confirmed_deletions: Option<i64>,
}

async fn create_holiday(
    State(state): State<AppState>,
    Form(new_day): Form<NewHoliday>,
) -> HttpResult {
    let date = *new_day.date;

    ensure_not_past(date)?;

    let mut tx = state.write_pool.begin().await?;
    ensure_regular_day(&mut tx, date).await?;
    insert_holiday(tx.as_mut(), date, new_day.description.as_deref()).await?;
    let request = DeletingRequest {
        method: "put",
        url: "/admin/holiday",
    };
    delete_reservations(
        &mut tx,
        &state,
        date,
        None,
        new_day.confirmed_deletions,
        request,
    )
    .await?;
    tx.commit().await?;

    info!(
        "Added free day with date: {date} and description {}",
        new_day.description.unwrap_or_default()
    );

    day_changed(&state, "Ziua a fost marcată ca liberă")
}

#[derive(Deserialize)]
struct DeleteHolidayQuery {
    confirmed_deletions: Option<i64>,
}

async fn delete_holiday(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Query(query): Query<DeleteHolidayQuery>,
) -> HttpResult {
    let date = *date;

    ensure_not_past(date)?;

    // The hours of a holiday are different, so its reservations have no place in the usual schedule
    let mut tx = state.write_pool.begin().await?;
    DayType::Holiday.delete(tx.as_mut(), date).await?;
    let request = DeletingRequest {
        method: "delete",
        url: &format!("/admin/holiday/{}", date.to_iso()),
    };
    delete_reservations(
        &mut tx,
        &state,
        date,
        None,
        query.confirmed_deletions,
        request,
    )
    .await?;
    tx.commit().await?;

    day_changed(&state, "Ziua liberă a fost ștearsă")
}
