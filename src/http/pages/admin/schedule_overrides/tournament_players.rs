use crate::http::AppState;
use crate::http::error::HttpResult;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::mp::{Directory, Person};
use askama::Template;
use axum::Router;
use axum::extract::{Query, State};
use axum::routing::get;
use serde::Deserialize;

pub fn router() -> Router<AppState> {
    Router::new().route("/players", get(search_players))
}

#[derive(Deserialize)]
struct PlayerSearch {
    /// Each input sends its own name
    #[serde(alias = "player_1", alias = "player_2")]
    name: String,
}

/// The players that can be picked for a team
async fn search_players(
    State(state): State<AppState>,
    Query(search): Query<PlayerSearch>,
) -> HttpResult {
    #[derive(Template)]
    #[template(path = "admin/tournaments/player_suggestions.html")]
    struct PlayerSuggestions<'a> {
        name: &'a str,
        picked: Option<Person>,
        found: Vec<Person>,
    }

    let name = search.name.trim();
    let mut conn = state.read_pool.acquire().await?;
    let directory = Directory::fetch(&mut conn).await?;
    PlayerSuggestions {
        name,
        picked: directory.find(name).filter(|person| person.name == name),
        found: directory.search(name),
    }
    .try_into_response()
}
