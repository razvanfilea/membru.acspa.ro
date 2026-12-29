use crate::http::AppState;
use crate::http::error::{HttpResult, bail};
use crate::model::day_structure::DayStructure;
use crate::model::user_reservation::UserReservation;
use crate::reservation::reschedule_day;
use crate::utils::date_formats::DateFormatExt;
use axum::Router;
use sqlx::{SqliteConnection, SqliteExecutor, SqlitePool, query, query_as, query_scalar};
use time::{Date, OffsetDateTime};
use tracing::info;

pub(crate) mod calendar;
mod holidays;
mod restrictions;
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
}

async fn add_alternative_day(
    state: &AppState,
    day: NewAlternativeDay,
    day_type: AlternativeDayType,
) -> HttpResult<()> {
    let mut tx = state.write_pool.begin().await?;

    if alt_day_exists(tx.as_mut(), day.date).await? {
        return Err(bail(format!(
            "Deja exists o zi libera/turneu pe data de {}",
            day.date.to_readable()
        )));
    }

    let old_structure =
        DayStructure::fetch_or_default(tx.as_mut(), day.date, &state.location).await?;

    let type_name = day_type.as_ref();
    let description = day
        .description
        .map(|description| description.trim().to_string())
        .filter(|description| !description.is_empty());
    let start_minute = Some(day.start_minute).filter(|minute| *minute > 0 && *minute < 60);

    query!(
        "insert into alternative_days (type, date, description, slots_start_hour, slots_start_minute,
         slot_duration, slot_capacity, slots_per_day, consumes_reservation)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        type_name,
        day.date,
        description,
        day.start_hour,
        start_minute,
        day.duration,
        day.capacity,
        day.slots_per_day,
        day.consumes_reservation
    )
    .execute(tx.as_mut())
    .await?;

    update_reservations(&mut tx, state, day.date, day_type, &old_structure).await?;

    tx.commit().await?;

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
        slots_start_hour as 'start_hour', slot_duration as 'duration', slot_capacity, consumes_reservation, slots_start_minute as 'start_minute', created_at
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
        slots_start_hour as 'start_hour', slot_duration as 'duration', slot_capacity, consumes_reservation, slots_start_minute as 'start_minute', created_at
        from alternative_days where type = $1
        order by date desc, created_at", day_type)
        .fetch_all(pool)
        .await
}

/// Brings the reservations in line with the day's new structure
async fn update_reservations(
    tx: &mut SqliteConnection,
    state: &AppState,
    date: Date,
    day_type: AlternativeDayType,
    old_structure: &DayStructure,
) -> sqlx::Result<()> {
    match day_type {
        AlternativeDayType::Holiday => {
            let deleted = UserReservation::delete_on_day(&mut *tx, date, None).await?;
            if deleted != 0 {
                info!("{deleted} reservations were deleted when changing the holiday on {date}");
            }
        }
        AlternativeDayType::Tournament => {
            let structure = DayStructure::fetch_or_default(&mut *tx, date, &state.location).await?;
            reschedule_day(tx, &state.location, date, old_structure, &structure).await?;
        }
    }

    Ok(())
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

    update_reservations(&mut tx, state, date, day_type, &old_structure).await?;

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
