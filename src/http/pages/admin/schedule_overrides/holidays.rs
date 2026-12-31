use crate::http::AppState;
use crate::http::error::HttpResult;
use crate::http::pages::admin::schedule_overrides::calendar::day_changed;
use crate::http::pages::admin::schedule_overrides::{
    AlternativeDay, AlternativeDayType, DeletingRequest, NewAlternativeDay, add_alternative_day,
    delete_alternative_day, delete_reservations, ensure_not_past, get_alternative_day,
};
use crate::model::day_structure::HOLIDAY_SCHEDULE;
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use axum::extract::{Path, Query, State};
use axum::routing::{delete, put};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::{Error, SqlitePool};
use time::Date;
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", put(create_holiday))
        .route("/{date}", delete(delete_holiday))
}
pub(super) async fn get_holiday(
    pool: &SqlitePool,
    date: Date,
) -> Result<Option<AlternativeDay>, Error> {
    get_alternative_day(pool, AlternativeDayType::Holiday, date).await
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

    let schedule = HOLIDAY_SCHEDULE;
    let day = NewAlternativeDay {
        format: TournamentFormat::Singles,
        date,
        description: new_day.description.clone(),
        start_hour: schedule.start_hour as u8,
        start_minute: 0,
        duration: schedule.slot_duration as u8,
        capacity: None,
        slots_per_day: schedule.slots_per_day as u8,
        consumes_reservation: true,
    };

    let mut tx = state.write_pool.begin().await?;
    add_alternative_day(&mut tx, day, AlternativeDayType::Holiday).await?;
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
        "Added free day with date: {} and description {}",
        date,
        new_day.description.clone().unwrap_or_default()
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
    delete_alternative_day(&mut tx, date, AlternativeDayType::Holiday).await?;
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
