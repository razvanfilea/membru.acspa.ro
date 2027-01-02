use crate::http::AppState;
use crate::http::error::{HttpResult, bail};
use crate::http::response::hx_notify_oob;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::member_payments::{MemberPayments, MonthStatus};
use crate::model::payment::{PaymentBreak, PaymentWithAllocations, format_amount};
use crate::model::user::UserDetails;
use crate::utils::date_formats::DateFormatExt;
use crate::utils::dates::{YearMonth, YearMonthIter};
use crate::utils::{date_formats, local_date};
use askama::Template;
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::IntoResponse;
use itertools::Itertools;
use serde::Deserialize;
use sqlx::SqlitePool;
use std::collections::BTreeSet;
use time::Date;

#[derive(Template)]
#[template(path = "components/payments_status_grid.html")]
pub struct StatusGridTemplate<'a> {
    member: &'a UserDetails,
    payments: &'a MemberPayments,
    current_date: Date,
    selected_year: i32,
    admin_payments_status_grid: bool,
    oob: bool,
}

impl<'a> StatusGridTemplate<'a> {
    pub fn new(
        member: &'a UserDetails,
        payments: &'a MemberPayments,
        selected_year: i32,
        admin_payments_status_grid: bool,
    ) -> Self {
        Self {
            member,
            payments,
            current_date: local_date(),
            selected_year,
            admin_payments_status_grid,
            oob: false,
        }
    }

    /// Payments with at least one month in the selected year, a payment spanning two years is in both
    fn year_payments(&self) -> Vec<&PaymentWithAllocations> {
        let in_year = |month: &YearMonth| month.year == self.selected_year;
        self.payments
            .payments
            .iter()
            .filter(|payment| payment.allocations.iter().any(in_year))
            .collect()
    }

    /// The months that can't be paid anymore, for the payment dialog
    fn paid_months_json(&self) -> String {
        let paid = self.payments.payments.iter().flat_map(|p| &p.allocations);
        let breaks = self.payments.breaks.iter().flat_map(|b| {
            YearMonthIter::new(YearMonth::from(b.start_date), YearMonth::from(b.end_date))
        });
        let months: BTreeSet<String> = paid
            .copied()
            .chain(breaks)
            .map(|month| format!("{}-{:04}", month.month as u8, month.year))
            .collect();
        serde_json::to_string(&months).expect("Failed to serialize")
    }
}

pub async fn build_status_grid_response(
    pool: &SqlitePool,
    member: &UserDetails,
    year: i32,
    admin_payments_status_grid: bool,
) -> HttpResult {
    let payments = MemberPayments::fetch(&mut *pool.acquire().await?, member.id).await?;
    StatusGridTemplate::new(member, &payments, year, admin_payments_status_grid).try_into_response()
}

#[derive(Template)]
#[template(path = "admin/members/breaks_section.html")]
struct BreaksSectionTemplate<'a> {
    breaks: &'a [PaymentBreak],
    oob: bool,
}

/// Event the member view listens to, to close the payment and break modals
const PAYMENTS_CHANGED_EVENT: &str = "paymentsChanged";

pub(super) fn view_year_or_current(view_year: Option<i32>) -> i32 {
    view_year.unwrap_or_else(|| local_date().year())
}

#[derive(Deserialize)]
pub(super) struct ViewYear {
    view_year: Option<i32>,
}

impl ViewYear {
    pub(super) fn year(&self) -> i32 {
        view_year_or_current(self.view_year)
    }
}

pub(super) async fn payments_changed_response(
    pool: &SqlitePool,
    member_id: i64,
    year: i32,
    message: &str,
) -> HttpResult {
    let member = UserDetails::fetch(pool, member_id).await?;
    let payments = MemberPayments::fetch(&mut *pool.acquire().await?, member_id).await?;

    let mut status_grid = StatusGridTemplate::new(&member, &payments, year, true);
    status_grid.oob = true;
    let breaks_section = BreaksSectionTemplate {
        breaks: &payments.breaks,
        oob: true,
    };

    let response = hx_notify_oob(status_grid.render()? + &breaks_section.render()?, message)?;
    Ok(([("HX-Trigger", PAYMENTS_CHANGED_EVENT)], response).into_response())
}

pub(super) async fn payments_status_partial(
    State(state): State<AppState>,
    Path((user_id, year)): Path<(i64, i32)>,
) -> HttpResult {
    let member = UserDetails::fetch(&state.read_pool, user_id).await?;
    build_status_grid_response(&state.read_pool, &member, year, true).await
}

pub(super) async fn payments_csv_export(
    State(state): State<AppState>,
    Path(year): Path<i32>,
) -> HttpResult {
    if !(1900..=9999).contains(&year) {
        return Err(bail(format!("Anul {year} nu este valid")));
    }

    let members = UserDetails::fetch_all(&state.read_pool).await?;
    let mut all_payments =
        MemberPayments::fetch_all(&mut *state.read_pool.acquire().await?).await?;
    let today = local_date();

    let mut header = vec![
        "Nume".to_string(),
        "Porecla".to_string(),
        "Rol".to_string(),
        "Activ".to_string(),
        "Membru din".to_string(),
        "Cotizatie lunara".to_string(),
    ];
    header.extend(
        YearMonthIter::for_year(year).map(|ym| date_formats::month_as_str(&ym.month).to_string()),
    );
    header.push(format!("Total platit {year}"));
    header.push("Luni neplatite".to_string());

    let mut rows = vec![header];
    let mut inactive_rows = Vec::new();

    for member in members.into_iter().filter(UserDetails::pays_monthly_fee) {
        let payments = all_payments.remove(&member.id).unwrap_or_default();
        let statuses = payments.year_status(&member, year, today).collect_vec();

        let mut row = vec![
            defuse_formula(&member.name),
            defuse_formula(member.nickname.as_deref().unwrap_or_default()),
            defuse_formula(&member.role),
            if member.is_active { "da" } else { "nu" }.to_string(),
            member.member_since.to_iso(),
            member.monthly_fee_amount().unwrap_or_default(),
        ];
        row.extend(statuses.iter().map(|(_, status)| match status {
            MonthStatus::Paid(payment) => format_amount(payment.amount_per_month()),
            MonthStatus::Break(_) => "pauza".to_string(),
            MonthStatus::Unpaid => "neplatit".to_string(),
            MonthStatus::NotJoined => "-".to_string(),
            MonthStatus::Future => String::new(),
        }));
        row.push(format_amount(payments.total_for_year(year)));
        let unpaid = statuses
            .iter()
            .filter(|(_, status)| matches!(status, MonthStatus::Unpaid))
            .count();
        row.push(unpaid.to_string());

        if member.is_active {
            rows.push(row);
        } else {
            inactive_rows.push(row);
        }
    }
    rows.extend(inactive_rows);

    let mut body = String::from('\u{FEFF}');
    for row in rows {
        let line: Vec<_> = row.iter().map(|field| csv_field(field)).collect();
        body.push_str(&line.join(","));
        body.push_str("\r\n");
    }

    Ok((
        [
            (CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"cotizatii_{year}.csv\""),
            ),
        ],
        body,
    )
        .into_response())
}

fn defuse_formula(field: &str) -> String {
    if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{field}")
    } else {
        field.to_string()
    }
}

fn csv_field(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_field_quotes_special_characters() {
        assert_eq!(csv_field("Ion"), "Ion");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn defuse_formula_prefixes_formula_starts() {
        assert_eq!(defuse_formula("=HYPERLINK(\"x\")"), "'=HYPERLINK(\"x\")");
        assert_eq!(defuse_formula("@cmd"), "'@cmd");
        assert_eq!(defuse_formula("Ana-Maria"), "Ana-Maria");
    }
}
