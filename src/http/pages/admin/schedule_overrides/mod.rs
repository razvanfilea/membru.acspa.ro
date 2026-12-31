use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, bail};
use crate::model::day_structure::DayStructure;
use crate::model::user_reservation::UserReservation;
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::DateFormatExt;
use crate::utils::local_date;
use askama::Template;
use axum::Router;
use itertools::Itertools;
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
    tx: &mut SqliteConnection,
    date: Date,
    day_type: AlternativeDayType,
) -> sqlx::Result<()> {
    let type_name = day_type.as_ref();
    query!(
        "delete from alternative_days where date = $1 and type = $2",
        date,
        type_name
    )
    .execute(tx)
    .await?;
    Ok(())
}

fn ensure_not_past(date: Date) -> HttpResult<()> {
    if date < local_date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }
    Ok(())
}

/// The form or button that deletes reservations, sent again once that is confirmed
struct DeletingRequest<'a> {
    method: &'a str,
    url: &'a str,
}

/// Fails with a confirmation prompt if a different number of reservations would be deleted than was
/// confirmed. They are given as the start time and the count of each slot.
fn check_deletions(
    request: DeletingRequest,
    deleted: &[(String, i64)],
    confirmed_deletions: Option<i64>,
) -> HttpResult<()> {
    #[derive(Template)]
    #[template(path = "admin/confirm_deletions.html")]
    struct ConfirmDeletionsTemplate<'a> {
        request: DeletingRequest<'a>,
        message: String,
        total: i64,
        total_label: String,
    }

    let total = deleted.iter().map(|(_, count)| count).sum();
    if total == 0 || confirmed_deletions == Some(total) {
        return Ok(());
    }

    let prompt = ConfirmDeletionsTemplate {
        request,
        message: deleted
            .iter()
            .map(|(start_time, count)| format!("{} de la ora {start_time}", count_label(*count)))
            .join(", "),
        total,
        total_label: count_label(total),
    }
    .render()?;
    Err(HttpError::Confirmation(prompt))
}

/// "1 rezervare", "5 rezervări", "20 de rezervări"
fn count_label(count: i64) -> String {
    let noun = match count {
        1 => "rezervare",
        2..20 => "rezervări",
        _ => "de rezervări",
    };
    format!("{count} {noun}")
}

/// Deletes the reservations of a day, or only the ones at `hours`.
/// Fails with a confirmation prompt if their number wasn't confirmed.
async fn delete_reservations(
    tx: &mut SqliteConnection,
    state: &AppState,
    date: Date,
    hours: Option<&[u8]>,
    confirmed_deletions: Option<i64>,
    request: DeletingRequest<'_>,
) -> HttpResult<()> {
    // Outside of the transaction, so it's still the day that people made reservations for
    let structure = DayStructure::fetch_or_default(&state.read_pool, date, &state.location).await?;
    let deleted: Vec<_> = query!(
        r#"select hour as "hour!: u8", count(*) as "count!: i64" from reservations
           where date = $1 and location = $2 and not cancelled
           group by hour order by hour"#,
        date,
        state.location.id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .filter(|row| hours.is_none_or(|hours| hours.contains(&row.hour)))
    .map(|row| {
        let start_time = structure
            .slot_at(row.hour)
            .map_or_else(|| format!("{}:00", row.hour), |slot| slot.start_time());
        (start_time, row.count)
    })
    .collect();

    check_deletions(request, &deleted, confirmed_deletions)?;

    match hours {
        Some(hours) => {
            for hour in hours {
                UserReservation::delete_on_day(&mut *tx, date, Some(*hour)).await?;
            }
        }
        None => {
            UserReservation::delete_on_day(tx, date, None).await?;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[sqlx::test]
    async fn reservations_are_deleted_only_when_their_number_is_confirmed(pool: SqlitePool) {
        let date = date!(2027 - 01 - 08);
        let state = AppState::new(pool.clone(), pool.clone()).await;
        for (user, hour, cancelled) in [(0, 18, false), (0, 20, false), (0, 16, true)] {
            query!(
                "insert into reservations (user_id, date, hour, location, cancelled) values ($1, $2, $3, $4, $5)",
                user, date, hour, state.location.id, cancelled
            )
            .execute(&pool)
            .await
            .unwrap();
        }

        let delete = async |hours: Option<&[u8]>, confirmed| {
            let request = DeletingRequest {
                method: "put",
                url: "/",
            };
            let mut conn = pool.acquire().await.unwrap();
            match delete_reservations(&mut conn, &state, date, hours, confirmed, request).await {
                Ok(()) => true,
                Err(HttpError::Confirmation(_)) => false,
                Err(e) => panic!("{e}"),
            }
        };

        // The cancelled one doesn't count
        assert!(delete(Some(&[16]), None).await);
        assert!(!delete(None, None).await);
        // One more was made since
        assert!(!delete(None, Some(1)).await);
        assert!(delete(Some(&[18]), Some(1)).await);
        assert!(delete(None, Some(1)).await);
        assert!(delete(None, None).await);
    }

    #[test]
    fn counts_are_worded() {
        assert_eq!(
            [1, 5, 20].map(count_label),
            ["1 rezervare", "5 rezervări", "20 de rezervări"]
        );
    }
}
