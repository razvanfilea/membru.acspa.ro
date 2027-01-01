use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail};
use crate::http::pages::AuthSession;
use crate::http::pages::admin::schedule_overrides::{
    AlternativeDay, AlternativeDayType, DeletingRequest, NewAlternativeDay, add_alternative_day,
    alt_day_exists, check_deletions, delete_alternative_day, ensure_not_past, get_alternative_day,
    tournament_draw, tournament_players,
};
use crate::http::response::hx_redirect;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::day_structure::DayStructure;
use crate::model::user::User;
use crate::reservation::{count_deleted_reservations, promote_waiting, reschedule_day};
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use crate::utils::local_date;
use askama::Template;
use axum::extract::{Path, State};
use axum::response::Redirect;
use axum::routing::{delete, get, post};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::{Error, SqliteConnection, SqliteExecutor, query};
use time::{Date, Duration, Weekday};
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(|| async { Redirect::to("/tournaments") }))
        .route("/new", get(new_tournament_page))
        .route("/new", post(create_tournament))
        .route("/edit/{date}", get(edit_tournament_page))
        .route("/edit/{date}", post(update_tournament))
        .route("/{date}", delete(delete_tournament))
        .merge(tournament_draw::router())
        .merge(tournament_players::router())
}

pub(super) async fn get_tournament_day(
    executor: impl SqliteExecutor<'_>,
    date: Date,
) -> Result<Option<AlternativeDay>, Error> {
    get_alternative_day(executor, AlternativeDayType::Tournament, date).await
}

#[derive(Template)]
#[template(path = "admin/tournaments/new_edit_page.html")]
struct NewOrEditTournamentTemplate {
    user: User,
    format: TournamentFormat,
    current: Option<AlternativeDay>,
    current_date: Date,
    /// Filled in by the Thursday button of the list
    free_thursday: Option<Date>,
}

/// The first Thursday after `date` without a tournament or a holiday
async fn next_free_thursday(conn: &mut SqliteConnection, date: Date) -> sqlx::Result<Date> {
    let mut thursday = date.next_occurrence(Weekday::Thursday);
    while alt_day_exists(conn, thursday).await? {
        thursday += Duration::WEEK;
    }
    Ok(thursday)
}

async fn new_tournament_page(
    State(state): State<AppState>,
    auth_session: AuthSession,
) -> HttpResult {
    let mut conn = state.read_pool.acquire().await?;
    NewOrEditTournamentTemplate {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        format: TournamentFormat::Singles,
        current: None,
        current_date: local_date(),
        free_thursday: Some(next_free_thursday(&mut conn, local_date()).await?),
    }
    .try_into_response()
}

/// Updates the reservations after the tournament was changed inside `tx`.
/// Fails with a confirmation prompt if that deletes reservations and their number wasn't confirmed.
async fn apply_to_reservations(
    tx: &mut SqliteConnection,
    state: &AppState,
    date: Date,
    old: &DayStructure,
    confirmed_deletions: Option<i64>,
    url: &str,
) -> HttpResult<()> {
    let new = DayStructure::fetch_or_default(&mut *tx, date, &state.location).await?;
    let deleted = count_deleted_reservations(&mut *tx, &state.location, date, old, &new).await?;
    let deleted: Vec<_> = deleted
        .into_iter()
        .map(|(slot, count)| (slot.start_time(), count))
        .collect();
    let request = DeletingRequest {
        method: "post",
        url,
    };
    check_deletions(request, &deleted, confirmed_deletions)?;

    reschedule_day(tx, &state.location, date, old, &new).await?;
    Ok(())
}

/// Teams are signed up by an admin, so they would use the admin's own weekly limit
fn consumes_reservation(format: TournamentFormat, checkbox: Option<&str>) -> bool {
    format != TournamentFormat::Teams && checkbox == Some("on")
}

#[derive(Deserialize)]
struct NewTournament {
    date: IsoDate,
    description: Option<String>,
    start_hour: u8,
    #[serde(default)]
    start_minute: u8,
    duration: u8,
    capacity: Option<String>,
    consumes_reservation: Option<String>,
    #[serde(default)]
    format: TournamentFormat,
    confirmed_deletions: Option<i64>,
}

async fn create_tournament(
    State(state): State<AppState>,
    Form(tournament): Form<NewTournament>,
) -> HttpResult {
    let date = *tournament.date;

    ensure_not_past(date)?;

    let capacity = tournament
        .capacity
        .and_then(|capacity| capacity.parse::<u8>().ok());

    let day = NewAlternativeDay {
        date,
        description: tournament.description.clone(),
        start_hour: tournament.start_hour,
        start_minute: tournament.start_minute,
        duration: tournament.duration,
        slots_per_day: 1,
        capacity,
        consumes_reservation: consumes_reservation(
            tournament.format,
            tournament.consumes_reservation.as_deref(),
        ),
        format: tournament.format,
    };

    let mut tx = state.write_pool.begin().await?;
    let old_structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;

    add_alternative_day(&mut tx, day, AlternativeDayType::Tournament).await?;

    apply_to_reservations(
        &mut tx,
        &state,
        date,
        &old_structure,
        tournament.confirmed_deletions,
        "/admin/tournaments/new",
    )
    .await?;

    tx.commit().await?;

    info!(
        "Added tournament with date: {} and description {}",
        date,
        tournament.description.clone().unwrap_or_default()
    );

    let _ = state.reservation_notifier.send(());
    Ok(hx_redirect("/tournaments"))
}

async fn edit_tournament_page(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Path(date): Path<IsoDate>,
) -> HttpResult {
    let date = *date;
    let current = get_tournament_day(&state.read_pool, date)
        .await?
        .or_bail("Nu exista acest turneu")?;

    NewOrEditTournamentTemplate {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        format: current.format,
        current: Some(current),
        current_date: local_date(),
        free_thursday: None,
    }
    .try_into_response()
}

#[derive(Deserialize, Debug)]
struct UpdatedTournament {
    description: String,
    start_hour: i64,
    #[serde(default)]
    start_minute: u8,
    duration: u8,
    capacity: Option<String>,
    consumes_reservation: Option<String>,
    #[serde(default)]
    format: TournamentFormat,
    confirmed_deletions: Option<i64>,
}

async fn update_tournament(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(updated): Form<UpdatedTournament>,
) -> HttpResult {
    let date = *date;

    ensure_not_past(date)?;

    let capacity = updated
        .capacity
        .as_ref()
        .and_then(|capacity| capacity.parse::<u8>().ok());

    let mut tx = state.write_pool.begin().await?;

    get_tournament_day(tx.as_mut(), date)
        .await?
        .or_bail("Nu exista acest turneu")?;
    let old_structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;

    let consumes_reservation =
        consumes_reservation(updated.format, updated.consumes_reservation.as_deref());
    let start_minute = Some(updated.start_minute).filter(|minute| (1..60).contains(minute));

    query!(
        "update alternative_days
          set description = $2, slots_start_hour = $3, slots_start_minute = $4, slot_duration = $5,
           slot_capacity = $6, consumes_reservation = $7, tournament_format = $8
          where date = $1",
        date,
        updated.description,
        updated.start_hour,
        start_minute,
        updated.duration,
        capacity,
        consumes_reservation,
        updated.format
    )
    .execute(&mut *tx)
    .await?;

    apply_to_reservations(
        &mut tx,
        &state,
        date,
        &old_structure,
        updated.confirmed_deletions,
        &format!("/admin/tournaments/edit/{}", date.to_iso()),
    )
    .await?;

    // The capacity may have been raised
    promote_waiting(
        &mut tx,
        &state.location,
        date,
        updated.start_hour as u8,
        capacity.map_or(state.location.slot_capacity, i64::from),
    )
    .await?;

    tx.commit().await?;

    info!("Tournament at date {date} was updated: {updated:?}");

    let _ = state.reservation_notifier.send(());
    Ok(hx_redirect(format!("/tournaments/{}", date.to_iso())))
}

async fn delete_tournament(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let date = *date;

    ensure_not_past(date)?;

    let mut tx = state.write_pool.begin().await?;
    let old_structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;
    delete_alternative_day(&mut tx, date, AlternativeDayType::Tournament).await?;
    let structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;
    reschedule_day(&mut tx, &state.location, date, &old_structure, &structure).await?;
    tx.commit().await?;

    let _ = state.reservation_notifier.send(());
    let _ = state.tournament_notifier.send(());
    Ok(hx_redirect("/tournaments"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlitePool;
    use time::macros::date;

    #[sqlx::test]
    async fn the_suggested_thursday_is_free(pool: SqlitePool) {
        let mut conn = pool.acquire().await.unwrap();
        let today = date!(2027 - 01 - 07);
        let suggested = next_free_thursday(&mut conn, today).await.unwrap();
        assert_eq!(suggested, date!(2027 - 01 - 14));

        sqlx::query("insert into alternative_days (type, date, slots_start_hour, slot_duration, slots_per_day) values ('holiday', '2027-01-14', 7, 3, 5)")
            .execute(&mut *conn)
            .await
            .unwrap();
        let suggested = next_free_thursday(&mut conn, today).await.unwrap();
        assert_eq!(suggested, date!(2027 - 01 - 21));
    }
}
