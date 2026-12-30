use crate::http::AppState;
use crate::http::error::HttpResult;
use crate::mp::{Directory, Mp};
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

pub fn router() -> Router<AppState> {
    Router::new().route("/players", get(search_players))
}

#[derive(Serialize)]
pub(super) struct RowMp {
    pub(super) mp: Option<f64>,
    pub(super) label: String,
}

impl RowMp {
    pub(super) fn new(mp: Option<Mp>) -> Self {
        Self {
            mp: mp.as_ref().map(Mp::value),
            label: mp.map_or_else(|| "Fără MP".to_string(), |mp| mp.label()),
        }
    }
}

#[derive(Deserialize)]
struct PlayerSearch {
    q: String,
}

#[derive(Serialize)]
struct FoundPlayer {
    name: String,
    mp: Option<f64>,
    detail: String,
}

/// The players that can be picked for a team
async fn search_players(
    State(state): State<AppState>,
    Query(search): Query<PlayerSearch>,
) -> HttpResult<Json<Vec<FoundPlayer>>> {
    let mut conn = state.read_pool.acquire().await?;
    let directory = Directory::fetch(&mut conn).await?;
    let found = directory.search(&search.q).into_iter().map(|person| {
        let mp = RowMp::new(person.mp);
        FoundPlayer {
            name: person.name,
            mp: mp.mp,
            detail: if person.user_id.is_some() {
                format!("Membru · {}", mp.label)
            } else {
                mp.label
            },
        }
    });
    Ok(Json(found.collect()))
}
