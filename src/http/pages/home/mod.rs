use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail, bail};
use crate::http::pages::AuthSession;
use crate::http::pages::admin::members::debtors::check_user_has_paid;
use crate::http::pages::home::panels::{BannerTemplate, CalendarTemplate, DayPanelTemplate};
use crate::http::pages::home::socket::handle_ws;
use crate::http::response::hx_refresh;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::day_structure::{DayStructure, Slot};
use crate::model::global_vars::GlobalVars;
use crate::model::role::UserRole;
use crate::model::user::User;
use crate::reservation;
use crate::reservation::{
    ReservationError, ReservationSuccess, create_reservation, is_reservation_possible,
};
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use crate::utils::{CssColor, get_reservation_result_color, local_date, local_time};
use askama::Template;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::query;
use time::Date;
use tracing::{error, info};

mod panels;
pub mod reservation_hours;
pub mod socket;
mod training;

const DAYS_AHEAD_ALLOWED: time::Duration = time::Duration::days(14);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(index))
        .route("/ws", get(handle_ws))
        .route("/choose_hour", post(hour_picker))
        .route("/reservation", post(confirm_reservation))
        .route("/reservation", delete(cancel_reservation))
        .merge(training::router())
}

async fn index(State(state): State<AppState>, auth_session: AuthSession) -> HttpResult {
    const VERSION: &str = env!("CARGO_PKG_VERSION");

    struct RoleColor {
        name: String,
        color: CssColor,
    }

    #[derive(Template)]
    #[template(path = "home/home_page.html")]
    struct HomeTemplate {
        user: User,
        banner: String,
        calendar: String,
        day_panel: String,
        global_vars: GlobalVars,
        role_colors: Vec<RoleColor>,
        /// The user's own limits for a week
        role: UserRole,
        has_paid: bool,
    }

    let current_date = local_date();

    let role_colors = query!(
        "select name, color from user_roles ur where exists
            (select 1 from users where role_id = ur.id and is_active = true and is_deleted = false)
        order by id"
    )
    .map(|role| RoleColor {
        name: role.name,
        color: CssColor::parse_or_none(role.color.as_deref()),
    })
    .fetch_all(&state.read_pool)
    .await?;

    let auth_user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let has_paid = check_user_has_paid(&state.read_pool, &auth_user).await?;
    let banner = BannerTemplate::render(&state, &auth_user).await?;
    let calendar = CalendarTemplate::render(&state, &auth_user, current_date, current_date).await?;
    let day_panel = DayPanelTemplate::render(&state, current_date, &auth_user, has_paid)
        .await
        .or_bail("Orele nu au putut fi încărcate")?;

    HomeTemplate {
        role: UserRole::fetch_by_user_id(&state.read_pool, auth_user.id).await?,
        user: auth_user,
        banner,
        calendar,
        day_panel,
        global_vars: GlobalVars::fetch(&state.read_pool).await?,
        role_colors,
        has_paid,
    }
    .try_into_response()
}

#[derive(Deserialize)]
struct HourQuery {
    selected_date: IsoDate,
    hour: u8,
}

#[derive(Template)]
#[template(path = "home/reservation_confirmed.html")]
struct ConfirmedTemplate {
    message_color: CssColor,
    message: String,
}

async fn hour_picker(
    auth_session: AuthSession,
    State(state): State<AppState>,
    Form(query): Form<HourQuery>,
) -> HttpResult {
    #[derive(Template)]
    #[template(path = "home/reservation_confirm_card.html")]
    struct ConfirmationPromptTemplate {
        selected_date: Date,
        slot: Slot,
        in_waiting: bool,
    }

    impl ConfirmationPromptTemplate {
        /// The title, the note and the label of the button
        fn texts(&self) -> (&'static str, &'static str, &'static str) {
            if self.in_waiting {
                (
                    "Intri în așteptare?",
                    "Vei primi un loc dacă se eliberează unul.",
                    "Intră în așteptare",
                )
            } else if self.slot.is_tournament() {
                ("Te înscrii la turneu?", "", "Confirmă înscrierea")
            } else {
                ("Confirmi rezervarea?", "", "Confirmă rezervarea")
            }
        }
    }

    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let selected_date = *query.selected_date;

    let mut tx = state.read_pool.begin().await?;

    let is_possible = is_reservation_possible(
        tx.as_mut(),
        &state.location,
        local_time(),
        &user,
        selected_date,
        query.hour,
        None,
    )
    .await;

    if let Err(e) = is_possible.as_ref() {
        ConfirmedTemplate {
            message: e.to_string(),
            message_color: get_reservation_result_color(&is_possible),
        }
        .try_into_response()
    } else {
        let structure =
            DayStructure::fetch_or_default(&state.read_pool, selected_date, &state.location)
                .await?;
        let slot = structure
            .slot_at(query.hour)
            .or_bail("Ora selectată nu mai este disponibilă")?
            .clone();

        let prompt = ConfirmationPromptTemplate {
            selected_date,
            slot,
            in_waiting: matches!(is_possible, Ok(ReservationSuccess::InWaiting { .. })),
        }
        .try_into_response()?;
        // The errors stay in the hour
        Ok(([("HX-Retarget", "#reservation_dialog_content")], prompt).into_response())
    }
}

async fn confirm_reservation(
    auth_session: AuthSession,
    State(state): State<AppState>,
    Form(query): Form<HourQuery>,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let selected_date = *query.selected_date;
    let selected_hour = query.hour;

    let result = create_reservation(
        &state.write_pool,
        &state.location,
        local_time(),
        &user,
        selected_date,
        selected_hour,
        None,
    )
    .await;

    let message = match result.as_ref() {
        Ok(success) => {
            let _ = state.reservation_notifier.send(());

            let start_time =
                DayStructure::fetch_or_default(&state.read_pool, selected_date, &state.location)
                    .await
                    .ok()
                    .and_then(|day| day.slot_at(selected_hour).cloned())
                    .map(|slot| slot.start_time())
                    .unwrap_or_else(|| format!("{selected_hour}:00"));

            match success {
                ReservationSuccess::Reservation { .. } => format!(
                    "Ai rezervare pe data de <b>{}</b> de la ora <b>{start_time}</b>",
                    selected_date.to_readable()
                ),
                ReservationSuccess::Guest => format!(
                    "Ai fost înscris ca invitat pe data de <b>{}</b> de la ora <b>{start_time}</b>",
                    selected_date.to_readable()
                ),
                ReservationSuccess::InWaiting { as_guest } => format!(
                    "Ești in așteptare{} pentru data de <b>{}</b> de la ora <b>{start_time}</b>",
                    if *as_guest { " ca și invitat" } else { "" },
                    selected_date.to_readable()
                ),
            }
        }
        Err(e) => {
            if let ReservationError::DatabaseError(e) = &e {
                error!(
                    "Database error when creating reservation on {selected_date} hour {selected_hour} for user {}: {e}",
                    user.email
                );
            }
            e.to_string()
        }
    };

    ConfirmedTemplate {
        message_color: get_reservation_result_color(&result),
        message,
    }
    .try_into_response()
}

#[derive(Deserialize)]
struct CancelReservationQuery {
    date: IsoDate,
    hour: u8,
    user_id: Option<i64>,
    created_for: Option<String>,
    /// The user was told that they only leave the waiting list
    #[serde(default)]
    in_waiting: bool,
    /// The profile isn't redrawn by the socket
    #[serde(default)]
    refresh: bool,
}

async fn cancel_reservation(
    auth_session: AuthSession,
    State(state): State<AppState>,
    Query(query): Query<CancelReservationQuery>,
) -> HttpResult {
    let date = *query.date;
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let user_id = query.user_id.unwrap_or(user.id);

    if (user_id != user.id || query.created_for.is_some()) && !user.admin_panel_access {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }

    let structure = DayStructure::fetch_or_default(&state.read_pool, date, &state.location).await?;
    let start_minute = structure
        .slot_at(query.hour)
        .map(|slot| slot.start_minute());
    if !reservation::is_cancellable_at(date, query.hour, start_minute, local_time()) {
        return Err(bail(
            "Rezervările începute sau trecute nu mai pot fi anulate",
        ));
    }

    let mut tx = state.write_pool.begin().await?;
    if query.in_waiting
        && !reservation::is_in_waiting(tx.as_mut(), &state.location, date, query.hour, user_id)
            .await?
    {
        return Err(bail("Rezervarea nu mai este în așteptare"));
    }

    let reservation_cancelled = reservation::cancel_reservation(
        tx,
        &state.location,
        date,
        query.hour,
        user_id,
        query.created_for.as_deref(),
        user.id,
    )
    .await?;

    info!(
        "Cancel request by user {} for reservation of user {user_id} on {date} hour {} (created_for: {:?}): {}",
        user.id,
        query.hour,
        query.created_for,
        if reservation_cancelled {
            "cancelled"
        } else {
            "not found"
        }
    );

    if !reservation_cancelled {
        return Err(bail("Rezervarea a fost deja anulată"));
    }

    let _ = state.reservation_notifier.send(());

    Ok(if query.refresh {
        hx_refresh()
    } else {
        ().into_response()
    })
}
