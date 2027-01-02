use crate::http::AppState;
use crate::http::error::{HttpResult, OrBail};
use crate::http::pages::admin::schedule_overrides::{
    DeletingRequest, check_deletions, ensure_not_past, ensure_regular_day, tournament_draw,
    tournament_players,
};
use crate::http::response::hx_redirect;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::alternative_day::{DayType, TournamentDay};
use crate::model::day_structure::DayStructure;
use crate::model::user::User;
use crate::reservation::{count_deleted_reservations, promote_waiting, reschedule_day};
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use crate::utils::local_date;
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::Redirect;
use axum::routing::{delete, get, post};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::{SqliteConnection, SqliteTransaction};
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

#[derive(Template)]
#[template(path = "admin/tournaments/new_edit_page.html")]
struct NewOrEditTournamentTemplate {
    user: User,
    is_new: bool,
    date: Option<Date>,
    /// The values of the form, `None` for an empty one
    day: Option<TournamentDay>,
    format: TournamentFormat,
    current_date: Date,
}

/// The first Thursday after `date` without a tournament or a holiday
async fn next_free_thursday(conn: &mut SqliteConnection, date: Date) -> sqlx::Result<Date> {
    let mut thursday = date.next_occurrence(Weekday::Thursday);
    while DayType::exists_on(&mut *conn, thursday).await? {
        thursday += Duration::WEEK;
    }
    Ok(thursday)
}

/// The tournament that is usually played on Thursdays
fn thursday_tournament(date: Date) -> TournamentDay {
    TournamentDay {
        date,
        description: Some("Turneu Joi".to_string()),
        start_hour: 18,
        start_minute: 0,
        duration: 4,
        capacity: Some(14),
        consumes_reservation: false,
        format: TournamentFormat::Singles,
    }
}

#[derive(Deserialize)]
struct NewTournamentQuery {
    date: Option<IsoDate>,
    #[serde(default)]
    thursday: bool,
}

async fn new_tournament_page(
    State(state): State<AppState>,
    user: User,
    Query(query): Query<NewTournamentQuery>,
) -> HttpResult {
    let current_date = local_date();
    let day = if query.thursday {
        let mut conn = state.read_pool.acquire().await?;
        let thursday = next_free_thursday(&mut conn, current_date).await?;
        Some(thursday_tournament(thursday))
    } else {
        None
    };

    NewOrEditTournamentTemplate {
        user,
        is_new: true,
        date: day
            .as_ref()
            .map(|day| day.date)
            .or(query.date.map(|date| *date)),
        day,
        format: TournamentFormat::Singles,
        current_date,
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

#[derive(Deserialize)]
struct TournamentForm {
    /// Only sent when it is created
    date: Option<IsoDate>,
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

impl TournamentForm {
    fn into_day(self, date: Date) -> TournamentDay {
        TournamentDay {
            date,
            description: self.description,
            start_hour: self.start_hour.into(),
            start_minute: self.start_minute.into(),
            duration: self.duration.into(),
            capacity: self
                .capacity
                .and_then(|capacity| capacity.parse::<u8>().ok())
                .map(i64::from),
            // Teams are signed up by an admin, so they would use the admin's own weekly limit
            consumes_reservation: self.format != TournamentFormat::Teams
                && self.consumes_reservation.is_some(),
            format: self.format,
        }
    }
}

/// Saves the tournament and updates the reservations of the day. `url` is where the form was sent.
async fn save_tournament(
    mut tx: SqliteTransaction<'_>,
    state: &AppState,
    day: &TournamentDay,
    confirmed_deletions: Option<i64>,
    url: &str,
) -> HttpResult<()> {
    let old = DayStructure::fetch_or_default(tx.as_mut(), day.date, &state.location).await?;
    day.save(tx.as_mut()).await?;
    apply_to_reservations(&mut tx, state, day.date, &old, confirmed_deletions, url).await?;
    // The capacity may have been raised
    promote_waiting(&mut tx, &state.location, day.date, day.start_hour as u8).await?;
    tx.commit().await?;

    info!("Tournament was saved: {day:?}");
    state.reservations_changed();
    Ok(())
}

async fn create_tournament(
    State(state): State<AppState>,
    Form(form): Form<TournamentForm>,
) -> HttpResult {
    let IsoDate(date) = form.date.or_bail("Alege data turneului")?;
    ensure_not_past(date)?;

    let mut tx = state.write_pool.begin().await?;
    ensure_regular_day(&mut tx, date).await?;
    let confirmed = form.confirmed_deletions;
    let url = "/admin/tournaments/new";
    save_tournament(tx, &state, &form.into_day(date), confirmed, url).await?;

    Ok(hx_redirect("/tournaments"))
}

async fn edit_tournament_page(
    State(state): State<AppState>,
    user: User,
    Path(date): Path<IsoDate>,
) -> HttpResult {
    let date = *date;
    let day = TournamentDay::fetch(&state.read_pool, date)
        .await?
        .or_bail("Nu există acest turneu")?;

    NewOrEditTournamentTemplate {
        user,
        is_new: false,
        date: Some(date),
        format: day.format,
        day: Some(day),
        current_date: local_date(),
    }
    .try_into_response()
}

async fn update_tournament(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<TournamentForm>,
) -> HttpResult {
    let date = *date;
    ensure_not_past(date)?;

    let mut tx = state.write_pool.begin().await?;
    TournamentDay::fetch(tx.as_mut(), date)
        .await?
        .or_bail("Nu există acest turneu")?;
    let confirmed = form.confirmed_deletions;
    let url = format!("/admin/tournaments/edit/{}", date.to_iso());
    save_tournament(tx, &state, &form.into_day(date), confirmed, &url).await?;

    Ok(hx_redirect(format!("/tournaments/{}", date.to_iso())))
}

async fn delete_tournament(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let date = *date;

    ensure_not_past(date)?;

    let mut tx = state.write_pool.begin().await?;
    let old_structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;
    DayType::Tournament.delete(tx.as_mut(), date).await?;
    let structure = DayStructure::fetch_or_default(tx.as_mut(), date, &state.location).await?;
    reschedule_day(&mut tx, &state.location, date, &old_structure, &structure).await?;
    tx.commit().await?;

    state.reservations_changed();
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
