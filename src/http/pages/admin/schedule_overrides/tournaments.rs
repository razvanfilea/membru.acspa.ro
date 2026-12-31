use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail, bail};
use crate::http::pages::AuthSession;
use crate::http::pages::admin::schedule_overrides::{
    AlternativeDay, AlternativeDayType, NewAlternativeDay, add_alternative_day,
    delete_alternative_day, get_alternative_day, get_alternative_days, tournament_players,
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
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Form, Router};
use itertools::Itertools;
use serde::Deserialize;
use sqlx::{Error, SqliteConnection, SqliteExecutor, SqlitePool, query};
use time::Date;
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(tournaments_page))
        .route("/new", get(new_tournament_page))
        .route("/new", post(create_tournament))
        .route("/edit/{date}", get(edit_tournament_page))
        .route("/edit/{date}", post(update_tournament))
        .route("/{date}", delete(delete_tournament))
        .merge(tournament_players::router())
}

pub(super) async fn get_tournament_day(
    executor: impl SqliteExecutor<'_>,
    date: Date,
) -> Result<Option<AlternativeDay>, Error> {
    get_alternative_day(executor, AlternativeDayType::Tournament, date).await
}

async fn get_tournament_days(pool: &SqlitePool) -> Result<Vec<AlternativeDay>, Error> {
    get_alternative_days(pool, AlternativeDayType::Tournament).await
}

async fn tournaments_page(
    State(state): State<AppState>,
    auth_session: AuthSession,
) -> impl IntoResponse {
    #[derive(Template)]
    #[template(path = "admin/tournaments/list_page.html")]
    struct TournamentsTemplate {
        user: User,
        current_date: Date,
        upcoming: Vec<AlternativeDay>,
        past: Vec<AlternativeDay>,
    }

    let today = local_date();
    let (upcoming, past) = get_tournament_days(&state.read_pool)
        .await?
        .into_iter()
        .partition(|t| t.date >= today);

    TournamentsTemplate {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        current_date: today,
        upcoming,
        past,
    }
    .try_into_response()
}

#[derive(Template)]
#[template(path = "admin/tournaments/new_edit_page.html")]
struct NewOrEditTournamentTemplate {
    user: User,
    format: TournamentFormat,
    current: Option<AlternativeDay>,
    current_date: Date,
}

async fn new_tournament_page(auth_session: AuthSession) -> HttpResult {
    NewOrEditTournamentTemplate {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        format: TournamentFormat::Singles,
        current: None,
        current_date: local_date(),
    }
    .try_into_response()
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

/// Updates the reservations after the tournament was changed inside `tx`.
/// If that deletes a different number of them than was confirmed, it returns a confirmation prompt
/// instead, and the caller must drop the transaction.
async fn apply_to_reservations(
    tx: &mut SqliteConnection,
    state: &AppState,
    date: Date,
    old: &DayStructure,
    confirmed_deletions: Option<i64>,
    url: &str,
) -> HttpResult<Option<Response>> {
    #[derive(Template)]
    #[template(path = "admin/tournaments/confirm_deletions.html")]
    struct ConfirmDeletionsTemplate<'a> {
        message: String,
        total: i64,
        total_label: String,
        url: &'a str,
    }

    let new = DayStructure::fetch_or_default(&mut *tx, date, &state.location).await?;
    let deleted = count_deleted_reservations(&mut *tx, &state.location, date, old, &new).await?;
    let total = deleted.iter().map(|(_, count)| count).sum();

    if total != 0 && confirmed_deletions != Some(total) {
        let message = deleted
            .iter()
            .map(|(slot, count)| format!("{} de la ora {}", count_label(*count), slot.start_time()))
            .join(", ");

        return ConfirmDeletionsTemplate {
            message,
            total,
            total_label: count_label(total),
            url,
        }
        .try_into_response()
        .map(Some);
    }

    reschedule_day(tx, &state.location, date, old, &new).await?;
    Ok(None)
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

    if date < local_date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }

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

    if let Some(confirmation) = apply_to_reservations(
        &mut tx,
        &state,
        date,
        &old_structure,
        tournament.confirmed_deletions,
        "/admin/tournaments/new",
    )
    .await?
    {
        return Ok(confirmation);
    }

    tx.commit().await?;

    info!(
        "Added tournament with date: {} and description {}",
        date,
        tournament.description.clone().unwrap_or_default()
    );

    let _ = state.reservation_notifier.send(());
    Ok(hx_redirect("/admin/tournaments"))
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

    if date < local_date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }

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

    if let Some(confirmation) = apply_to_reservations(
        &mut tx,
        &state,
        date,
        &old_structure,
        updated.confirmed_deletions,
        &format!("/admin/tournaments/edit/{}", date.to_iso()),
    )
    .await?
    {
        return Ok(confirmation);
    }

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
    Ok(hx_redirect("/admin/tournaments"))
}

async fn delete_tournament(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let date = *date;

    if date < local_date() {
        return Err(bail("Nu se pot modifica datele din trecut"));
    }

    delete_alternative_day(&state, date, AlternativeDayType::Tournament).await?;
    let _ = state.reservation_notifier.send(());
    Ok(().into_response())
}
