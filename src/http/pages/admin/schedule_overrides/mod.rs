use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, bail};
use crate::model::alternative_day::DayType;
use crate::model::day_structure::DayStructure;
use crate::model::user_reservation::UserReservation;
use crate::utils::date_formats::DateFormatExt;
use crate::utils::local_date;
use askama::Template;
use axum::Router;
use itertools::Itertools;
use sqlx::{SqliteConnection, query};
use time::Date;

pub(crate) mod calendar;
mod holidays;
mod restrictions;
mod tournament_draw;
mod tournament_players;
mod tournaments;

pub fn router() -> Router<AppState> {
    Router::new()
        .nest("/calendar", calendar::router())
        .nest("/tournaments", tournaments::router())
        .nest("/holiday", holidays::router())
        .nest("/restrictions", restrictions::router())
}

async fn ensure_regular_day(tx: &mut SqliteConnection, date: Date) -> HttpResult<()> {
    if DayType::exists_on(tx, date).await? {
        return Err(bail(format!(
            "Există deja o zi liberă sau un turneu pe data de {}",
            date.to_readable()
        )));
    }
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
pub fn count_label(count: i64) -> String {
    let noun = match count {
        1 => "rezervare",
        0 | 2..20 => "rezervări",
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

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlitePool;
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
