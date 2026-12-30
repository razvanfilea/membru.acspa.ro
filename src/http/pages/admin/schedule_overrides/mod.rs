use crate::http::AppState;
use crate::http::error::{HttpResult, bail};
use crate::model::day_structure::DayStructure;
use crate::model::user_reservation::UserReservation;
use crate::reservation::reschedule_day;
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::DateFormatExt;
use axum::Router;
use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool, query, query_as, query_scalar};
use time::{Date, OffsetDateTime};

pub(crate) mod calendar;
mod holidays;
mod restrictions;
mod tournament_players;
mod tournaments;

pub fn router() -> Router<AppState> {
    Router::new()
        .nest("/calendar", calendar::router())
        .nest("/tournaments", tournaments::router())
        .nest("/holiday", holidays::router())
        .nest("/restrictions", restrictions::router())
}

struct NewAlternativeDay {
    date: Date,
    description: Option<String>,
    start_hour: u8,
    start_minute: u8,
    duration: u8,
    slots_per_day: u8,
    capacity: Option<u8>,
    consumes_reservation: bool,
    format: TournamentFormat,
}

async fn add_alternative_day(
    tx: &mut SqliteConnection,
    day: NewAlternativeDay,
    day_type: AlternativeDayType,
) -> HttpResult<()> {
    if alt_day_exists(&mut *tx, day.date).await? {
        return Err(bail(format!(
            "Deja exists o zi libera/turneu pe data de {}",
            day.date.to_readable()
        )));
    }

    let type_name = day_type.as_ref();
    let description = day
        .description
        .map(|description| description.trim().to_string())
        .filter(|description| !description.is_empty());
    let start_minute = Some(day.start_minute).filter(|minute| *minute > 0 && *minute < 60);

    query!(
        "insert into alternative_days (type, date, description, slots_start_hour, slots_start_minute,
         slot_duration, slot_capacity, slots_per_day, consumes_reservation, tournament_format)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        type_name,
        day.date,
        description,
        day.start_hour,
        start_minute,
        day.duration,
        day.capacity,
        day.slots_per_day,
        day.consumes_reservation,
        day.format
    )
    .execute(tx)
    .await?;

    Ok(())
}

#[derive(Clone)]
struct AlternativeDay {
    date: Date,
    description: String,
    start_hour: i64,
    start_minute: Option<i64>,
    duration: i64,
    slot_capacity: Option<i64>,
    consumes_reservation: bool,
    format: TournamentFormat,
    created_at: OffsetDateTime,
}

#[derive(Clone, Copy)]
enum AlternativeDayType {
    Holiday,
    Tournament,
}

impl AsRef<str> for AlternativeDayType {
    fn as_ref(&self) -> &str {
        match self {
            AlternativeDayType::Holiday => "holiday",
            AlternativeDayType::Tournament => "turneu",
        }
    }
}

async fn get_alternative_day(
    executor: impl SqliteExecutor<'_>,
    day_type: AlternativeDayType,
    date: Date,
) -> sqlx::Result<Option<AlternativeDay>> {
    let day_type = day_type.as_ref();
    query_as!(AlternativeDay, "select date, COALESCE(description, '') as 'description!: String',
        slots_start_hour as 'start_hour', slot_duration as 'duration', slot_capacity, consumes_reservation, tournament_format as 'format: TournamentFormat', slots_start_minute as 'start_minute', created_at
        from alternative_days where type = $1 and date = $2", day_type, date)
        .fetch_optional(executor)
        .await
}

async fn get_alternative_days(
    pool: &SqlitePool,
    day_type: AlternativeDayType,
) -> sqlx::Result<Vec<AlternativeDay>> {
    let day_type = day_type.as_ref();
    query_as!(AlternativeDay, "select date, COALESCE(description, '') as 'description',
        slots_start_hour as 'start_hour', slot_duration as 'duration', slot_capacity, consumes_reservation, tournament_format as 'format: TournamentFormat', slots_start_minute as 'start_minute', created_at
        from alternative_days where type = $1
        order by date desc, created_at", day_type)
        .fetch_all(pool)
        .await
}

async fn delete_alternative_day(
    state: &AppState,
    date: Date,
    day_type: AlternativeDayType,
) -> HttpResult<()> {
    let mut tx = state.write_pool.begin().await?;

    let old_structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;

    let type_name = day_type.as_ref();
    query!(
        "delete from alternative_days where date = $1 and type = $2",
        date,
        type_name
    )
    .execute(tx.as_mut())
    .await?;

    match day_type {
        AlternativeDayType::Holiday => {
            UserReservation::delete_on_day(tx.as_mut(), date, None).await?;
        }
        AlternativeDayType::Tournament => {
            let structure =
                DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;
            reschedule_day(&mut tx, &state.location, date, &old_structure, &structure).await?;
        }
    }

    tx.commit().await?;

    Ok(())
}

async fn alt_day_exists(conn: &mut SqliteConnection, date: Date) -> sqlx::Result<bool> {
    Ok(query_scalar!(
        "select exists (select 1 from alternative_days where date = $1) as 'exists!'",
        date
    )
    .fetch_one(conn)
    .await?
        != 0)
}
