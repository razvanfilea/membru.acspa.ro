use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult};
use crate::http::pages::AuthSession;
use crate::http::pages::admin::members::debtors::{DebtorItem, compute_debtors};
use crate::http::response::hx_notify;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::global_vars::GlobalVars;
use crate::model::user::User;
use crate::utils::date_formats::{self, DateFormatExt};
use crate::utils::{local_date, local_time};
use askama::Template;
use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::query;
use time::Date;

mod guests;
pub mod members;
mod reservation_history;
mod roles;
pub(crate) mod schedule_overrides;
mod table_tennis;

trait CalendarUrl {
    fn calendar_url(&self) -> String;
}

impl CalendarUrl for Date {
    fn calendar_url(&self) -> String {
        format!(
            "/admin/calendar/{}/{}?day={}",
            self.year(),
            self.month() as u8,
            self.to_iso()
        )
    }
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(admin_page))
        .route("/apply_settings", post(apply_settings))
        .route("/tt", get(table_tennis::open_table_tennis))
        .nest("/members", members::router())
        .nest("/roles", roles::router())
        .nest("/guests", guests::router())
        .nest("/history", reservation_history::router())
        .merge(schedule_overrides::router())
}

#[derive(Deserialize)]
struct AdminQuery {
    year: Option<i32>,
}

async fn admin_page(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Query(query): Query<AdminQuery>,
) -> HttpResult {
    #[derive(Template)]
    #[template(path = "admin/admin_page.html")]
    struct AdminTemplate {
        user: User,
        global_vars: GlobalVars,
        server_time: String,
        selected_year: i32,
        debtors: Vec<DebtorItem>,
    }

    let selected_year = query.year.unwrap_or_else(|| local_date().year());
    let debtors = compute_debtors(&state.read_pool, selected_year).await?;

    AdminTemplate {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        global_vars: GlobalVars::fetch(&state.read_pool).await?,
        server_time: date_formats::as_local(&local_time()),
        selected_year,
        debtors,
    }
    .try_into_response()
}

#[derive(Deserialize)]
struct NewSettings {
    in_maintenance: Option<String>,
    check_payments: Option<String>,
    entrance_code: String,
    homepage_message: String,
}

async fn apply_settings(
    State(state): State<AppState>,
    Form(settings): Form<NewSettings>,
) -> HttpResult {
    let in_maintenance = settings.in_maintenance.is_some();
    let check_payments = settings.check_payments.is_some();
    query!(
        "update global_vars set in_maintenance = $1, entrance_code = $2, homepage_message = $3, check_payments = $4",
        in_maintenance,
        settings.entrance_code,
        settings.homepage_message,
        check_payments
    )
    .execute(&state.write_pool)
    .await?;

    hx_notify("Setările au fost aplicate")
}
