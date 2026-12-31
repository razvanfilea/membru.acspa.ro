use crate::http::AppState;
use crate::http::error::{HttpResult, bail};
use crate::http::pages::admin::schedule_overrides::calendar::day_changed;
use crate::http::pages::admin::schedule_overrides::{
    DeletingRequest, delete_reservations, ensure_not_past,
};
use crate::model::day_structure::DayStructure;
use crate::model::restriction::Restriction;
use crate::utils::date_formats::IsoDate;
use axum::Router;
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse};
use axum::routing::{delete, put};
use axum_extra::extract::Form as AxumExtraForm;
use serde::Deserialize;
use sqlx::{Error, SqlitePool, query, query_as, query_scalar};
use time::Date;
use tracing::info;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", put(create_restriction))
        .route("/", delete(delete_restriction))
}

pub(super) async fn get_restrictions_for_day(
    pool: &SqlitePool,
    date: Date,
) -> Result<Vec<Restriction>, Error> {
    query_as!(
        Restriction,
        "select hour, message, trainer_id from restrictions where date = $1 order by hour",
        date
    )
    .fetch_all(pool)
    .await
}

#[derive(Deserialize)]
struct NewRestriction {
    date: IsoDate,
    #[serde(default)]
    hour: Vec<u8>,
    all_day: Option<String>,
    message: String,
    confirmed_deletions: Option<i64>,
}

impl NewRestriction {
    /// The hours to block, or `None` for the whole day
    fn hours(&self) -> Result<Option<&[u8]>, &'static str> {
        match (self.all_day.is_some(), self.hour.as_slice()) {
            (true, _) => Ok(None),
            (false, []) => Err("Alege orele pe care vrei să le blochezi"),
            (false, hours) => Ok(Some(hours)),
        }
    }
}

async fn create_restriction(
    State(state): State<AppState>,
    AxumExtraForm(restriction): AxumExtraForm<NewRestriction>,
) -> HttpResult {
    let hours = match restriction.hours() {
        Ok(hours) => hours,
        // Under the button, a bubble would cover it on a phone
        Err(message) => {
            return Ok(Html(format!(
                r#"<p class="confirmation-prompt text-error">{message}</p>"#
            ))
            .into_response());
        }
    };
    let message = restriction.message.trim();
    let date = *restriction.date;

    ensure_not_past(date)?;

    let day_structure =
        DayStructure::fetch_or_default(&state.read_pool, date, &state.location).await?;
    let mut tx = state.write_pool.begin().await?;

    let day_blocked = query_scalar!(
        "select exists(select 1 from restrictions where date = $1 and location = $2 and hour is null)",
        date,
        state.location.id
    )
    .fetch_one(tx.as_mut())
    .await?;
    if day_blocked != 0 {
        return Err(bail("Ziua este deja blocată în întregime"));
    }

    let request = DeletingRequest {
        method: "put",
        url: "/admin/restrictions",
    };
    delete_reservations(
        &mut tx,
        &state,
        date,
        hours,
        restriction.confirmed_deletions,
        request,
    )
    .await?;

    if let Some(hours) = hours {
        for &hour in hours {
            if day_structure.slot_at(hour).is_none() {
                continue;
            }

            query!(
                "insert or replace into restrictions (date, hour, location, message) values ($1, $2, $3, $4)",
                date,
                hour,
                state.location.id,
                message,
            )
                .execute(tx.as_mut())
                .await?;
        }
    } else {
        query!(
            "insert into restrictions (date, location, message) values ($1, $2, $3)",
            date,
            state.location.id,
            message,
        )
        .execute(tx.as_mut())
        .await?;

        info!("Add restriction with date: {date}, for the entire day and message: {message}");
    };

    tx.commit().await?;

    day_changed(&state, "Orele au fost blocate")
}

#[derive(Deserialize)]
struct HourQuery {
    date: Date,
    hour: Option<u8>,
}

async fn delete_restriction(
    State(state): State<AppState>,
    Query(query): Query<HourQuery>,
) -> HttpResult {
    let date = query.date;

    ensure_not_past(date)?;

    if let Some(hour) = query.hour {
        query!(
            "delete from restrictions where date = $1 and hour = $2",
            date,
            hour
        )
        .execute(&state.write_pool)
        .await?;
    } else {
        // The trainings are listed separately, so they stay
        query!(
            "delete from restrictions where date = $1 and trainer_id is null",
            date
        )
        .execute(&state.write_pool)
        .await?;
    }

    day_changed(&state, "Orele au fost deblocate")
}

#[cfg(test)]
mod tests {
    use super::NewRestriction;
    use crate::utils::date_formats::IsoDate;
    use time::macros::date;

    fn form(hour: &[u8], all_day: bool) -> NewRestriction {
        NewRestriction {
            date: IsoDate(date!(2027 - 01 - 08)),
            hour: hour.to_vec(),
            all_day: all_day.then(|| "on".to_string()),
            message: String::new(),
            confirmed_deletions: None,
        }
    }

    #[test]
    fn whole_day_is_blocked_only_when_asked() {
        assert!(form(&[], false).hours().is_err());
        assert_eq!(form(&[], true).hours().unwrap(), None);
        assert_eq!(form(&[18, 20], false).hours().unwrap(), Some(&[18, 20][..]));
    }
}
