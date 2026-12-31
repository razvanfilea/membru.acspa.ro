use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail};
use crate::http::pages::AuthSession;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::user::User;
use crate::tournament::{Registration, fetch_registrations};
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use crate::utils::local_date;
use askama::Template;
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::get;
use itertools::Itertools;
use sqlx::{SqliteExecutor, query_as};
use time::Date;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tournaments", get(list_page))
        .route("/tournaments/{date}", get(tournament_page))
}

pub struct TournamentDay {
    pub date: Date,
    pub description: String,
    pub start_hour: i64,
    pub start_minute: i64,
    pub capacity: Option<i64>,
}

impl TournamentDay {
    /// The tournaments between two dates, the latest first
    async fn fetch_between(
        executor: impl SqliteExecutor<'_>,
        first: Date,
        last: Date,
    ) -> sqlx::Result<Vec<Self>> {
        query_as!(
            Self,
            r#"select date, coalesce(nullif(description, ''), 'Turneu') as "description!: String",
                slots_start_hour as start_hour, coalesce(slots_start_minute, 0) as "start_minute!: i64",
                slot_capacity as capacity
               from alternative_days where type = 'turneu' and date between $1 and $2 order by date desc"#,
            first,
            last
        )
        .fetch_all(executor)
        .await
    }

    pub async fn fetch(
        executor: impl SqliteExecutor<'_>,
        date: Date,
    ) -> sqlx::Result<Option<Self>> {
        Ok(Self::fetch_between(executor, date, date).await?.pop())
    }

    pub fn start_time(&self) -> String {
        format!("{}:{:02}", self.start_hour, self.start_minute)
    }
}

/// Teams are signed up as "TEAM - Player @ Player", with the separators in any order, or only as
/// "Player @ Player"
struct Name {
    main: String,
    detail: Option<String>,
}

impl Name {
    fn new(full: &str) -> Self {
        const SEPARATORS: [&str; 2] = [" @ ", " - "];

        let first = SEPARATORS
            .iter()
            .filter_map(|separator| full.split_once(separator))
            .min_by_key(|(team, _)| team.len());
        if let Some((team, players)) = first
            && SEPARATORS
                .iter()
                .any(|separator| players.contains(separator))
        {
            return Self {
                main: team.trim().to_string(),
                detail: Some(
                    players
                        .replace(SEPARATORS[0], " · ")
                        .replace(SEPARATORS[1], " · "),
                ),
            };
        }
        Self {
            main: full.replace(SEPARATORS[0], " / "),
            detail: None,
        }
    }
}

async fn tournament_page(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Path(date): Path<IsoDate>,
) -> HttpResult {
    #[derive(Template)]
    #[template(path = "tournaments/tournament_page.html")]
    struct TournamentPage {
        user: User,
        day: TournamentDay,
        registrations: Vec<Registration>,
    }

    let day = TournamentDay::fetch(&state.read_pool, *date)
        .await?
        .or_bail("Nu există acest turneu")?;

    TournamentPage {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        day,
        registrations: fetch_registrations(&state.read_pool, state.location.id, *date).await?,
    }
    .try_into_response()
}

async fn list_page(State(state): State<AppState>, auth_session: AuthSession) -> HttpResult {
    #[derive(Template)]
    #[template(path = "tournaments/list_page.html")]
    struct ListPage {
        user: User,
        upcoming: Vec<TournamentDay>,
        past_count: usize,
        past_years: Vec<(i32, Vec<TournamentDay>)>,
    }

    let today = local_date();
    let (mut upcoming, past): (Vec<_>, Vec<_>) =
        TournamentDay::fetch_between(&state.read_pool, Date::MIN, Date::MAX)
            .await?
            .into_iter()
            .partition(|day| day.date >= today);
    upcoming.reverse();

    ListPage {
        user: auth_session.user().await.ok_or(HttpError::Unauthorized)?,
        upcoming,
        past_count: past.len(),
        past_years: past
            .into_iter()
            .chunk_by(|day| day.date.year())
            .into_iter()
            .map(|(year, days)| (year, days.collect()))
            .collect(),
    }
    .try_into_response()
}

#[cfg(test)]
mod tests {
    use super::Name;

    #[test]
    fn teams_are_split_from_their_players() {
        let name = |full: &str| {
            let name = Name::new(full);
            (name.main, name.detail)
        };

        let team = ("DR. SPIN".to_string(), Some("Negrean · Decean".to_string()));
        assert_eq!(name("DR. SPIN - Negrean @ Decean"), team);
        assert_eq!(name("DR. SPIN @ Negrean - Decean"), team);
        assert_eq!(name("Pop @ Rus"), ("Pop / Rus".to_string(), None));
        assert_eq!(name("Pop - Ion"), ("Pop - Ion".to_string(), None));
        assert_eq!(name("Ana-Maria Pop"), ("Ana-Maria Pop".to_string(), None));
    }
}
