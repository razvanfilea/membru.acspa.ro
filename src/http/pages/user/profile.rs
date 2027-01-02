use crate::http::AppState;
use crate::http::error::HttpResult;
use crate::http::pages::admin::members::payments_summary::{
    StatusGridTemplate, build_status_grid_response,
};
use crate::http::response::hx_refresh;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::day_structure::{DayStructure, Slot};
use crate::model::member_payments::MemberPayments;
use crate::model::role::UserRole;
use crate::model::user::{User, UserDetails};
use crate::model::user_reservation::{GroupedUserReservations, ReservationsCount, UserReservation};
use crate::mp::{Mp, MpRanking};
use crate::utils::date_formats::DateFormatExt;
use crate::utils::{date_formats, local_date, local_time, non_empty};
use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use serde::Deserialize;
use sqlx::query;

struct Upcoming {
    reservation: UserReservation,
    hours: String,
    tournament: Option<String>,
}

pub async fn profile_page(auth_user: User, State(state): State<AppState>) -> HttpResult {
    #[derive(Template)]
    #[template(path = "user/profile_page.html")]
    struct ProfileTemplate<'a> {
        user: &'a UserDetails,
        mp: Option<Mp>,
        upcoming: Vec<Upcoming>,
        reservations: Vec<GroupedUserReservations>,
        show_cancelled: bool,
        this_weeks_reservations: ReservationsCount,
        max_reservations: ReservationsCount,
        current_year: i32,
        status_grid: Option<StatusGridTemplate<'a>>,
    }

    let user = UserDetails::fetch(&state.read_pool, auth_user.id).await?;

    let role = UserRole::fetch_by_user_id(&state.read_pool, user.id).await?;

    let current_date = local_date();
    let this_weeks_reservations =
        ReservationsCount::fetch_user_week(&state.read_pool, &auth_user, current_date).await?;

    let current_year = current_date.year();
    let payments = MemberPayments::fetch(&mut *state.read_pool.acquire().await?, user.id).await?;

    let mut upcoming = Vec::new();
    for reservation in
        UserReservation::fetch_upcoming(&state.read_pool, user.id, local_time()).await?
    {
        let day =
            DayStructure::fetch_or_default(&state.read_pool, reservation.date, &state.location)
                .await?;
        let slot = day.slot_at(reservation.hour as u8);
        upcoming.push(Upcoming {
            hours: slot.map_or_else(|| reservation.start_time(), Slot::hours),
            tournament: slot
                .filter(|slot| slot.is_tournament())
                .and(day.description.clone()),
            reservation,
        });
    }

    ProfileTemplate {
        upcoming,
        reservations: GroupedUserReservations::fetch_past(
            &state.read_pool,
            user.id,
            false,
            current_year,
        )
        .await?,
        mp: MpRanking::fetch(&state.read_pool).await?.find_member(&user),
        user: &user,
        show_cancelled: false,
        this_weeks_reservations,
        max_reservations: ReservationsCount {
            member: role.reservations,
            guest: role.guest_reservations,
        },
        current_year,
        status_grid: user
            .pays_monthly_fee()
            .then(|| StatusGridTemplate::new(&user, &payments, current_year, false)),
    }
    .try_into_response()
}

#[derive(Deserialize)]
pub struct ReservationsQuery {
    show_cancelled: bool,
}

#[derive(Template)]
#[template(path = "components/reservations_with_year_selector.html")]
pub struct ReservationsTemplate {
    pub member: UserDetails,
    pub reservations: Vec<GroupedUserReservations>,
    pub current_year: i32,
    pub selected_year: i32,
    pub show_cancelled: bool,
    pub admin_reservations_view: bool,
}

pub async fn profile_reservations_year(
    auth_user: User,
    State(state): State<AppState>,
    Path(year): Path<i32>,
    Query(query): Query<ReservationsQuery>,
) -> HttpResult {
    let user = UserDetails::fetch(&state.read_pool, auth_user.id).await?;
    let current_year = local_date().year();

    ReservationsTemplate {
        reservations: GroupedUserReservations::fetch_past(
            &state.read_pool,
            user.id,
            query.show_cancelled,
            year,
        )
        .await?,
        member: user,
        show_cancelled: query.show_cancelled,
        current_year,
        selected_year: year,
        admin_reservations_view: false,
    }
    .try_into_response()
}

pub async fn payment_status_partial(
    auth_user: User,
    State(state): State<AppState>,
    Path(year): Path<i32>,
) -> HttpResult {
    let user = UserDetails::fetch(&state.read_pool, auth_user.id).await?;
    build_status_grid_response(&state.read_pool, &user, year, false).await
}

#[derive(Deserialize)]
pub struct UpdateContactForm {
    pub nickname: Option<String>,
    pub phone_number: Option<String>,
    pub emergency_contact_phone_number: Option<String>,
}

pub async fn update_profile_contact(
    auth_user: User,
    State(state): State<AppState>,
    Form(form): Form<UpdateContactForm>,
) -> HttpResult {
    let nickname = non_empty(form.nickname.as_deref());
    let phone_number = non_empty(form.phone_number.as_deref());
    let emergency_contact_phone_number = non_empty(form.emergency_contact_phone_number.as_deref());

    query!(
        "update users set nickname = $1, phone_number = $2, emergency_contact_phone_number = $3 where id = $4",
        nickname,
        phone_number,
        emergency_contact_phone_number,
        auth_user.id
    )
    .execute(&state.write_pool)
    .await?;

    Ok(hx_refresh())
}
