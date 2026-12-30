use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail, OrBailWith, bail};
use crate::http::pages::AuthSession;
use crate::http::response::hx_notify;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::day_structure::DayStructure;
use crate::model::user::User;
use crate::mp::Directory;
use crate::reservation::{self, ReservationSuccess};
use crate::tournament::Team;
use crate::utils::date_formats::{self, DateFormatExt, IsoDate};
use crate::utils::{local_date, local_time};
use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post, put};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::{SqlitePool, query, query_as};
use time::{Date, OffsetDateTime};
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(guests_page))
        .route("/", put(create_guest))
        .route("/team", put(create_team))
        .route("/list", get(guests_list))
        .route("/{rowid}", delete(delete_guest))
        .route("/select_hour", post(select_hour))
}

/// Pages showing guests reload them when this event is sent
const GUESTS_CHANGED_EVENT: &str = "guests-changed";

const MIN_GUEST_NAME_LEN: usize = 3;
const MAX_GUEST_NAME_LEN: usize = 60;
const MAX_TEAM_LEN: usize = 100;

pub(super) struct GuestDto {
    pub(super) rowid: i64,
    pub(super) name: String,
    pub(super) date: Date,
    pub(super) hour: i64,
    pub(super) as_guest: bool,
    pub(super) in_waiting: bool,
    pub(super) created_by: String,
    pub(super) created_at: OffsetDateTime,
}

impl GuestDto {
    pub(super) fn is_cancellable(&self) -> bool {
        is_guest_editable_at(self.date, local_time())
    }

    pub(super) async fn fetch(pool: &SqlitePool, date: Option<Date>) -> sqlx::Result<Vec<Self>> {
        query_as!(
            GuestDto,
            r#"select r._rowid_ as 'rowid!', r.created_for 'name!', r.date, r.hour, r.as_guest, r.in_waiting, r.created_at, u.name as created_by
            from reservations r
            inner join users u on r.user_id = u.id
            where r.created_for is not null and ($1 is null or r.date = $1)
            order by r.date desc, r.hour, r.created_at desc"#,
            date
        )
        .fetch_all(pool)
        .await
    }
}

#[derive(Template)]
#[template(path = "admin/guests/guests_page.html", block = "list")]
struct GuestsListTemplate {
    guests: Vec<GuestDto>,
}

async fn guests_page(State(state): State<AppState>, auth_session: AuthSession) -> HttpResult {
    #[derive(Template)]
    #[template(path = "admin/guests/guests_page.html")]
    struct GuestsTemplate {
        user: User,
        current_date: Date,
        guests: Vec<GuestDto>,
    }

    GuestsTemplate {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        guests: GuestDto::fetch(&state.read_pool, None).await?,
        current_date: local_date(),
    }
    .try_into_response()
}

async fn guests_list(State(state): State<AppState>) -> HttpResult {
    GuestsListTemplate {
        guests: GuestDto::fetch(&state.read_pool, None).await?,
    }
    .try_into_response()
}

#[derive(Deserialize)]
struct SelectDateForm {
    date: IsoDate,
}

async fn select_hour(
    State(state): State<AppState>,
    Form(form): Form<SelectDateForm>,
) -> HttpResult {
    #[derive(Template)]
    #[template(path = "admin/guests/select_hour.html")]
    struct SelectHourTemplate {
        hours: Vec<u8>,
    }

    SelectHourTemplate {
        hours: guest_hours(&state, *form.date).await?,
    }
    .try_into_response()
}

fn is_guest_editable_at(date: Date, now: OffsetDateTime) -> bool {
    date >= now.date()
}

pub(super) async fn guest_hours(state: &AppState, date: Date) -> sqlx::Result<Vec<u8>> {
    if !is_guest_editable_at(date, local_time()) {
        return Ok(Vec::new());
    }
    let structure = DayStructure::fetch_or_default(&state.read_pool, date, &state.location).await?;
    Ok(structure.iter().collect())
}

fn guests_changed(message: &str) -> HttpResult {
    Ok(([("HX-Trigger", GUESTS_CHANGED_EVENT)], hx_notify(message)?).into_response())
}

#[derive(Deserialize)]
struct NewGuestForm {
    name: String,
    date: IsoDate,
    hour: u8,
    special: Option<String>,
}

async fn create_guest(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Form(guest): Form<NewGuestForm>,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let name = guest.name.trim();

    let name_len = name.chars().count();
    if !(MIN_GUEST_NAME_LEN..=MAX_GUEST_NAME_LEN).contains(&name_len) {
        return Err(bail(format!(
            "Numele invitatului trebuie să aibă între {MIN_GUEST_NAME_LEN} și {MAX_GUEST_NAME_LEN} caractere"
        )));
    }

    let is_special = guest.special.is_some();
    let in_waiting = add_guest(&state, &user, name, *guest.date, guest.hour, is_special).await?;
    guests_changed(if in_waiting {
        "Ora este plină, invitatul este în așteptare"
    } else {
        "Invitatul a fost adăugat"
    })
}

#[derive(Deserialize)]
struct NewTeamForm {
    player_1: String,
    player_2: String,
    team_name: String,
    date: IsoDate,
    hour: u8,
}

/// A doubles team takes a single place, like a guest
async fn create_team(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Form(form): Form<NewTeamForm>,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let team = Team::new(&form.team_name, [&form.player_1, &form.player_2]);
    let mut conn = state.read_pool.acquire().await?;
    let directory = Directory::fetch(&mut conn).await?;
    drop(conn);
    let (team, _) = directory.resolve(&team).map_err(bail)?;
    let name = team.to_string();
    if name.chars().count() > MAX_TEAM_LEN {
        return Err(bail(format!(
            "Numele echipei și ale jucătorilor pot avea împreună cel mult {MAX_TEAM_LEN} caractere"
        )));
    }

    let structure =
        DayStructure::fetch_or_default(&state.read_pool, *form.date, &state.location).await?;
    if !structure.is_for_teams(form.hour) {
        return Err(bail("La această oră nu se pot înscrie echipe"));
    }

    let in_waiting = add_guest(&state, &user, &name, *form.date, form.hour, false).await?;
    guests_changed(if in_waiting {
        "Turneul este plin, echipa este în așteptare"
    } else {
        "Echipa a fost adăugată"
    })
}

/// Returns whether the guest is on the waiting list
async fn add_guest(
    state: &AppState,
    user: &User,
    name: &str,
    date: Date,
    hour: u8,
    is_special: bool,
) -> HttpResult<bool> {
    if !is_guest_editable_at(date, local_time()) {
        return Err(bail("Nu se pot adăuga invitați în zilele trecute"));
    }

    let referral = reservation::Referral {
        is_special,
        created_for: name,
    };
    let success = reservation::create_reservation(
        &state.write_pool,
        &state.location,
        local_time(),
        user,
        date,
        hour,
        Some(referral),
    )
    .await
    .or_bail_with(|e| format!("Nu s-a putut adăuga invitatul: {e}"))?;

    info!("Add guest with date: {date}, hour: {hour}: {referral:?}");
    let _ = state.reservation_notifier.send(());

    Ok(matches!(success, ReservationSuccess::InWaiting { .. }))
}

#[derive(Deserialize)]
struct DeleteGuestQuery {
    name: String,
}

async fn delete_guest(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Path(rowid): Path<i64>,
    Query(query): Query<DeleteGuestQuery>,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;

    let mut tx = state.write_pool.begin().await?;

    // Rowids are reused after deleting the newest row, the name makes sure a stale page
    // doesn't delete a guest added since
    let guest = query!(
        r#"select date as "date: Date", hour as "hour: u8", user_id, created_for as "created_for!"
        from reservations where _rowid_ = $1 and created_for = $2 and location = $3"#,
        rowid,
        query.name,
        state.location.id
    )
    .fetch_optional(tx.as_mut())
    .await?
    .or_bail("Invitatul nu există")?;

    if !is_guest_editable_at(guest.date, local_time()) {
        return Err(bail("Invitații din zilele trecute nu mai pot fi șterși"));
    }

    let cancelled = reservation::cancel_reservation(
        tx,
        &state.location,
        guest.date,
        guest.hour,
        guest.user_id,
        Some(&guest.created_for),
        user.id,
    )
    .await?;
    if !cancelled {
        return Err(bail("Invitatul nu există"));
    }

    info!(
        "Delete guest {} on {} hour {}",
        guest.created_for, guest.date, guest.hour
    );
    let _ = state.reservation_notifier.send(());

    guests_changed("Invitatul a fost șters")
}

#[cfg(test)]
mod tests {
    use super::is_guest_editable_at;
    use time::macros::{date, datetime};

    #[test]
    fn guests_editable_today_and_later_only() {
        let now = datetime!(2026-11-21 19:30 +2);
        assert!(is_guest_editable_at(date!(2026 - 11 - 21), now));
        assert!(is_guest_editable_at(date!(2026 - 11 - 22), now));
        assert!(!is_guest_editable_at(date!(2026 - 11 - 20), now));

        let next_morning = datetime!(2026-11-22 00:00 +2);
        assert!(!is_guest_editable_at(date!(2026 - 11 - 21), next_morning));
    }
}
