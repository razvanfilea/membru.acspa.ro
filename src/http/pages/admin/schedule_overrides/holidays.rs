use crate::http::AppState;
use crate::http::error::{HttpResult, bail};
use crate::http::pages::admin::schedule_overrides::calendar::day_details_response;
use crate::http::pages::admin::schedule_overrides::{
    AlternativeDay, AlternativeDayType, NewAlternativeDay, add_alternative_day,
    delete_alternative_day, get_alternative_day,
};
use crate::model::day_structure::HOLIDAY_SCHEDULE;
use crate::model::user_reservation::UserReservation;
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::IsoDate;
use crate::utils::local_date;
use axum::extract::{Path, State};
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
}

async fn create_holiday(
    State(state): State<AppState>,
    Form(new_day): Form<NewHoliday>,
) -> HttpResult {
    let date = *new_day.date;

    if date < local_date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }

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
    UserReservation::delete_on_day(tx.as_mut(), date, None).await?;
    tx.commit().await?;

    info!(
        "Added free day with date: {} and description {}",
        date,
        new_day.description.clone().unwrap_or_default()
    );

    day_details_response(state, date).await
}

async fn delete_holiday(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let date = *date;

    if date < local_date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }

    delete_alternative_day(&state, date, AlternativeDayType::Holiday).await?;
    day_details_response(state, date).await
}
