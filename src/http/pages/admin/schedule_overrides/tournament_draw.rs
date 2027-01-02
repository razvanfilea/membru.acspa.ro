use crate::http::AppState;
use crate::http::error::{HttpResult, OrBail, bail};
use crate::http::pages::tournaments::TournamentContent;
use crate::http::response::hx_redirect;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::alternative_day::TournamentDay;
use crate::model::user::User;
use crate::mp::{Directory, Mp, MpRanking};
use crate::tournament::{
    Draw, MatchResult, NewDraw, NewPlayer, Team, Tournament, add_player, check_teams,
    clear_bracket, clear_bracket_b, create_draw, delete_draw, fetch_registrations,
    generate_bracket, generate_bracket_b, move_up_in_tie, record_result, set_withdrawn,
};
use crate::utils::date_formats::{DateFormatExt, IsoDate};
use askama::Template;
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use itertools::Itertools;
use serde::{Deserialize, Serialize};
use time::Date;
use tracing::info;

/// More players than this are split into groups
const MAX_SINGLE_GROUP: usize = 10;
const DEFAULT_GROUP_SIZE: usize = 6;
const DEFAULT_QUALIFIERS: usize = 4;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{date}/mp", post(find_mp))
        .route("/{date}/team", post(find_team))
        .route(
            "/{date}/draw",
            get(draw_page).post(save_draw).delete(remove_draw),
        )
        .route("/{date}/bracket", post(make_bracket).delete(remove_bracket))
        .route(
            "/{date}/bracket_b",
            post(make_bracket_b).delete(remove_bracket_b),
        )
        .route("/{date}/result", post(save_result))
        .route("/{date}/player", post(save_player))
        .route("/{date}/withdrawal", post(save_withdrawal))
        .route("/{date}/tie", post(save_tie))
}

#[derive(Serialize)]
struct RowMp {
    mp: Option<f64>,
    label: String,
}

impl RowMp {
    fn new(mp: Option<Mp>) -> Self {
        Self {
            mp: mp.as_ref().map(Mp::value),
            label: mp.map_or_else(|| "Fără MP".to_string(), |mp| mp.label()),
        }
    }
}

struct PlayerRow {
    name: String,
    user_id: Option<i64>,
    found: RowMp,
}

#[derive(Serialize)]
struct TeamPlayer {
    name: String,
    mp: Option<f64>,
    is_known: bool,
}

#[derive(Serialize)]
struct TeamRow {
    name: String,
    /// Without the missing ones
    players: Vec<TeamPlayer>,
}

impl TeamRow {
    fn new(directory: &Directory, team: Team) -> Self {
        let players = team.players.into_iter().filter(|name| !name.is_empty());
        Self {
            name: team.name,
            players: players
                .map(|name| match directory.find(&name) {
                    Some(person) => TeamPlayer {
                        name: person.name,
                        mp: person.mp.as_ref().map(Mp::value),
                        is_known: true,
                    },
                    None => TeamPlayer {
                        name,
                        mp: None,
                        is_known: false,
                    },
                })
                .collect(),
        }
    }

    /// The average, `None` when a player doesn't have an MP
    fn mp(&self) -> Option<f64> {
        let mps: Vec<f64> = self
            .players
            .iter()
            .map(|player| player.mp)
            .collect::<Option<_>>()?;
        (!mps.is_empty()).then(|| mps.iter().sum::<f64>() / mps.len() as f64)
    }
}

/// Members that signed up alone and guests that are known are players without a partner. The rest
/// are teams with only a name, unless everyone signed up alone.
fn team_of(directory: &Directory, player: &NewPlayer, has_drawn_teams: bool) -> Team {
    let alone = |name: &str| Team::new("", [name, ""]);
    if let Some(team) = Team::parse(&player.name) {
        team
    } else if let Some(name) = player.user_id.and_then(|id| directory.member_name(id)) {
        alone(name)
    } else if has_drawn_teams || directory.find(&player.name).is_some() {
        alone(&player.name)
    } else {
        Team::new(&player.name, ["", ""])
    }
}

async fn draw_page(
    State(state): State<AppState>,
    user: User,
    Path(date): Path<IsoDate>,
) -> HttpResult {
    #[derive(Template)]
    #[template(path = "admin/tournaments/draw_page.html")]
    struct DrawPage {
        user: User,
        day: TournamentDay,
        best_of: i64,
        has_bracket: bool,
        groups: usize,
        qualifiers: usize,
        third_place: bool,
        exists: bool,
        results: usize,
        has_ranking: bool,
        players: Vec<PlayerRow>,
        /// Instead of the players at doubles
        teams: Vec<TeamRow>,
    }

    let date = *date;
    let mut tx = state.read_pool.begin().await?;
    let day = TournamentDay::fetch(tx.as_mut(), date)
        .await?
        .or_bail("Nu există acest turneu")?;

    let old = Tournament::fetch(tx.as_mut(), date).await?;
    let exists = old.is_some();
    let results = old.as_ref().map_or(0, |t| t.progress().0);
    let old_groups = old.as_ref().map_or(0, |t| t.group_count() as usize);
    let (players, draw): (Vec<NewPlayer>, _) = match old {
        Some(t) => (
            t.players
                .into_iter()
                .map(|player| NewPlayer {
                    name: player.name,
                    user_id: player.user_id,
                    partner_id: None,
                })
                .collect(),
            t.draw,
        ),
        None => {
            let registrations = fetch_registrations(tx.as_mut(), state.location.id, date).await?;
            let draw = Draw {
                best_of: 5,
                qualifiers: if registrations.len() > MAX_SINGLE_GROUP {
                    DEFAULT_QUALIFIERS as i64
                } else {
                    0
                },
                third_place: false,
            };
            let players = registrations
                .into_iter()
                .map(|registration| NewPlayer {
                    name: registration.name,
                    user_id: registration.user_id,
                    partner_id: None,
                })
                .collect();
            (players, draw)
        }
    };

    let (has_ranking, mut players, mut teams) = if day.is_doubles() {
        let directory = Directory::fetch(tx.as_mut()).await?;
        let teams = players
            .iter()
            .map(|player| team_of(&directory, player, day.has_drawn_teams()))
            .map(|team| TeamRow::new(&directory, team))
            .collect();
        (directory.has_ranking(), Vec::new(), teams)
    } else {
        let ranking = MpRanking::fetch(tx.as_mut()).await?;
        let found = ranking.find_all(tx.as_mut(), &players).await?;
        let rows: Vec<PlayerRow> = players
            .into_iter()
            .zip(found)
            .map(|(player, mp)| PlayerRow {
                name: player.name,
                user_id: player.user_id,
                found: RowMp::new(mp),
            })
            .collect();
        (!ranking.is_empty(), rows, Vec::new())
    };
    if !exists {
        let order = |a: Option<f64>, b: Option<f64>| {
            let value = |mp: Option<f64>| mp.unwrap_or(f64::NEG_INFINITY);
            value(b).total_cmp(&value(a))
        };
        players.sort_by(|a, b| order(a.found.mp, b.found.mp));
        teams.sort_by(|a: &TeamRow, b: &TeamRow| order(a.mp(), b.mp()));
    }

    // The suggestions are also there when a single group is changed to groups with a bracket
    let has_bracket = draw.qualifiers > 0;
    let (groups, qualifiers) = if exists && has_bracket {
        (old_groups, draw.qualifiers as usize)
    } else {
        // Two players without a partner become a team
        let alone = teams.iter().filter(|team| team.players.len() == 1).count();
        let count = players.len() + teams.len() - alone / 2;
        let groups = count.div_ceil(DEFAULT_GROUP_SIZE).max(2);
        let smallest = count / groups;
        (groups, DEFAULT_QUALIFIERS.min(smallest).max(1))
    };

    DrawPage {
        user,
        day,
        best_of: draw.best_of,
        has_bracket,
        groups,
        qualifiers,
        third_place: draw.third_place,
        exists,
        results,
        has_ranking,
        players,
        teams,
    }
    .try_into_response()
}

#[derive(Deserialize)]
struct DrawForm {
    players: String,
    /// One line for each player, empty for the ones without an account
    user_ids: String,
    best_of: i64,
    /// The next ones are missing when everyone plays everyone
    #[serde(default = "single_group")]
    groups: usize,
    #[serde(default)]
    qualifiers: usize,
    third_place: Option<String>,
    known_results: usize,
}

fn clean_name(name: &str) -> String {
    name.split_whitespace().join(" ")
}

fn parse_players(names: &str, user_ids: &str) -> Vec<NewPlayer> {
    names
        .lines()
        .zip(user_ids.lines().chain(std::iter::repeat("")))
        .map(|(name, user_id)| NewPlayer {
            name: clean_name(name),
            user_id: user_id.trim().parse().ok(),
            partner_id: None,
        })
        .filter(|player| !player.name.is_empty())
        .collect()
}

/// Each line has the name of the team and the two players, separated by tabs
fn parse_teams(lines: &str) -> Vec<Team> {
    lines
        .lines()
        .map(|line| {
            let mut parts = line.split('\t');
            let mut next = || parts.next().unwrap_or_default();
            Team::new(next(), [next(), next()])
        })
        .filter(|team| !team.is_empty())
        .collect()
}

fn team_player(directory: &Directory, team: &Team) -> Result<(Team, NewPlayer), String> {
    let (team, [user_id, partner_id]) = directory.resolve(team)?;
    let player = NewPlayer {
        name: team.to_string(),
        user_id,
        partner_id,
    };
    Ok((team, player))
}

fn team_players(directory: &Directory, teams: &[Team]) -> Result<Vec<NewPlayer>, String> {
    let (teams, players): (Vec<Team>, Vec<NewPlayer>) = teams
        .iter()
        .map(|team| team_player(directory, team))
        .process_results(|resolved| resolved.unzip())?;
    check_teams(&teams)?;
    Ok(players)
}

#[derive(Deserialize)]
struct MpForm {
    players: String,
    user_ids: String,
}

/// The MP of each player, at singles
async fn find_mp(
    State(state): State<AppState>,
    Form(form): Form<MpForm>,
) -> HttpResult<Json<Vec<RowMp>>> {
    let mut conn = state.read_pool.acquire().await?;
    let players = parse_players(&form.players, &form.user_ids);
    let ranking = MpRanking::fetch(&mut *conn).await?;
    let found = ranking.find_all(&mut conn, &players).await?;
    Ok(Json(found.into_iter().map(RowMp::new).collect()))
}

#[derive(Deserialize)]
struct TeamForm {
    team_name: String,
    player_1: String,
    player_2: String,
}

/// The full names of the players of a team that isn't saved yet, and their MP
async fn find_team(
    State(state): State<AppState>,
    Form(form): Form<TeamForm>,
) -> HttpResult<Json<TeamRow>> {
    let mut conn = state.read_pool.acquire().await?;
    let directory = Directory::fetch(&mut conn).await?;
    let team = Team::new(&form.team_name, [&form.player_1, &form.player_2]);
    Ok(Json(TeamRow::new(&directory, team)))
}

fn single_group() -> usize {
    1
}

async fn save_draw(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<DrawForm>,
) -> HttpResult {
    let date = *date;
    let mut tx = state.write_pool.begin().await?;
    let day = TournamentDay::fetch(tx.as_mut(), date)
        .await?
        .or_bail("Nu există acest turneu")?;
    let players = if day.is_doubles() {
        let directory = Directory::fetch(&mut tx).await?;
        team_players(&directory, &parse_teams(&form.players)).map_err(bail)?
    } else {
        parse_players(&form.players, &form.user_ids)
    };
    let new = NewDraw {
        players,
        best_of: form.best_of,
        groups: form.groups,
        qualifiers: form.qualifiers,
        third_place: form.third_place.is_some(),
    };
    create_draw(&mut tx, date, new, form.known_results).await?;
    tx.commit().await?;

    info!("The draw of the tournament on {date} was made");
    state.tournament_changed();
    Ok(hx_redirect(format!("/tournaments/{}", date.to_iso())))
}

async fn remove_draw(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let mut tx = state.write_pool.begin().await?;
    delete_draw(&mut tx, *date).await?;
    tx.commit().await?;

    info!("The draw of the tournament on {} was deleted", *date);
    state.tournament_changed();
    Ok(hx_redirect(format!("/tournaments/{}", date.to_iso())))
}

async fn changed(state: &AppState, date: Date) -> HttpResult {
    state.tournament_changed();
    TournamentContent::fetch(state, date, true)
        .await?
        .try_into_response()
}

#[derive(Deserialize)]
struct BracketForm {
    /// Also makes the bracket B
    with_b: bool,
}

async fn make_bracket(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<BracketForm>,
) -> HttpResult {
    let mut tx = state.write_pool.begin().await?;
    generate_bracket(&mut tx, *date).await?;
    if form.with_b {
        generate_bracket_b(&mut tx, *date).await?;
    }
    tx.commit().await?;
    changed(&state, *date).await
}

async fn make_bracket_b(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let mut tx = state.write_pool.begin().await?;
    generate_bracket_b(&mut tx, *date).await?;
    tx.commit().await?;
    changed(&state, *date).await
}

async fn remove_bracket_b(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let mut tx = state.write_pool.begin().await?;
    clear_bracket_b(&mut tx, *date).await?;
    tx.commit().await?;
    changed(&state, *date).await
}

async fn remove_bracket(State(state): State<AppState>, Path(date): Path<IsoDate>) -> HttpResult {
    let mut tx = state.write_pool.begin().await?;
    clear_bracket(&mut tx, *date).await?;
    tx.commit().await?;
    changed(&state, *date).await
}

#[derive(Deserialize)]
struct ResultForm {
    match_id: i64,
    /// The players when the dialog was opened, other ones may have reached the match since
    player_a: i64,
    player_b: i64,
    /// The result when the dialog was opened, empty when there was none
    old_result: String,
    /// Empty to delete the result
    result: String,
}

fn parse_result(text: &str) -> HttpResult<Option<MatchResult>> {
    if text.is_empty() {
        return Ok(None);
    }
    MatchResult::parse(text)
        .map(Some)
        .ok_or_else(|| bail("Scorul este invalid"))
}

async fn save_result(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<ResultForm>,
) -> HttpResult {
    let date = *date;
    let old = parse_result(&form.old_result)?;
    let result = parse_result(&form.result)?;

    let mut tx = state.write_pool.begin().await?;
    record_result(
        &mut tx,
        date,
        form.match_id,
        (form.player_a, form.player_b),
        old,
        result,
    )
    .await?;
    tx.commit().await?;

    info!(
        "Result of match {} on {date}: {}",
        form.match_id, form.result
    );
    changed(&state, date).await
}

#[derive(Deserialize)]
struct PlayerForm {
    group_no: i64,
    /// The name of the team at doubles
    name: String,
    #[serde(default)]
    player_1: String,
    #[serde(default)]
    player_2: String,
}

async fn save_player(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<PlayerForm>,
) -> HttpResult {
    let date = *date;
    let mut tx = state.write_pool.begin().await?;
    let day = TournamentDay::fetch(tx.as_mut(), date)
        .await?
        .or_bail("Nu există acest turneu")?;
    let player = if day.is_doubles() {
        let team = Team::new(&form.name, [&form.player_1, &form.player_2]);
        let directory = Directory::fetch(&mut tx).await?;
        let mut teams: Vec<Team> = Tournament::fetch(&mut tx, date)
            .await?
            .into_iter()
            .flat_map(|t| t.players)
            .filter_map(|player| Team::parse(&player.name))
            .collect();
        let (team, player) = team_player(&directory, &team).map_err(bail)?;
        teams.push(team);
        check_teams(&teams).map_err(bail)?;
        player
    } else {
        let name = clean_name(&form.name);
        let user_id = fetch_registrations(tx.as_mut(), state.location.id, date)
            .await?
            .into_iter()
            .find(|registration| registration.name == name)
            .and_then(|registration| registration.user_id);
        NewPlayer {
            name,
            user_id,
            partner_id: None,
        }
    };
    add_player(&mut tx, date, form.group_no, player).await?;
    tx.commit().await?;

    info!("A player was added to the tournament on {date}");
    let content = changed(&state, date).await?;
    Ok(([("HX-Trigger", "player-added")], content).into_response())
}

#[derive(Deserialize)]
struct WithdrawalForm {
    player_id: i64,
    withdrawn: bool,
}

async fn save_withdrawal(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<WithdrawalForm>,
) -> HttpResult {
    let date = *date;
    let mut tx = state.write_pool.begin().await?;
    set_withdrawn(&mut tx, date, form.player_id, form.withdrawn).await?;
    tx.commit().await?;

    info!(
        "Player {} of the tournament on {date}: withdrawn = {}",
        form.player_id, form.withdrawn
    );
    changed(&state, date).await
}

#[derive(Deserialize)]
struct TieForm {
    player_id: i64,
}

async fn save_tie(
    State(state): State<AppState>,
    Path(date): Path<IsoDate>,
    Form(form): Form<TieForm>,
) -> HttpResult {
    let mut tx = state.write_pool.begin().await?;
    move_up_in_tie(&mut tx, *date, form.player_id).await?;
    tx.commit().await?;
    changed(&state, *date).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlitePool;

    #[sqlx::test]
    async fn teams_have_the_average_mp(pool: SqlitePool) -> sqlx::Result<()> {
        sqlx::query(
            "insert into users (id, email, name, password_hash, role_id, birthday, member_since, manual_mp) values
             (10, 'a@acspa.ro', 'Ion Pop', '', 1, '1995-05-10', '2024-01-01', 10),
             (11, 'b@acspa.ro', 'Dan Rus', '', 1, '1995-05-10', '2024-01-01', null)",
        )
        .execute(&pool)
        .await?;
        sqlx::query("insert into amatur_players values (1, 'Rus Dan', 'Sibiu', 'SB', 25)")
            .execute(&pool)
            .await?;
        let mut conn = pool.acquire().await?;
        let directory = Directory::fetch(&mut conn).await?;

        let teams = parse_teams("A\tPop\tRus\n\tDan Rus\tNimeni\nB\n\t\tRus\n\t\t\n");
        assert_eq!(teams.len(), 4);
        let mps: Vec<_> = teams
            .iter()
            .map(|team| TeamRow::new(&directory, team.clone()).mp())
            .collect();
        assert_eq!(mps, [Some(17.5), None, None, Some(25.0)]);
        let unknown = &TeamRow::new(&directory, teams[1].clone()).players[1];
        assert_eq!((unknown.name.as_str(), unknown.is_known), ("Nimeni", false));

        let players = team_players(&directory, &teams[..1]).unwrap();
        assert_eq!(players[0].name, "A - Ion Pop @ Dan Rus");
        assert_eq!(
            (players[0].user_id, players[0].partner_id),
            (Some(10), Some(11))
        );
        // An unknown player, a team without players and a player without a partner
        for team in &teams[1..] {
            assert!(team_players(&directory, std::slice::from_ref(team)).is_err());
        }
        // The same member under two names
        let twice = parse_teams("\tPop\tRus\n\tIon Pop\tRus D");
        assert!(team_players(&directory, &twice).is_err());

        let sign_up = |name: &str, user_id| NewPlayer {
            name: name.to_string(),
            user_id,
            partner_id: None,
        };
        let team = |player| team_of(&directory, &player, false);
        assert_eq!(
            team(sign_up("Porecla", Some(10))),
            Team::new("", ["Ion Pop", ""])
        );
        assert_eq!(
            team(sign_up("Rus Dan", None)),
            Team::new("", ["Rus Dan", ""])
        );
        assert_eq!(team(sign_up("HIDRO", None)), Team::new("HIDRO", ["", ""]));
        assert_eq!(
            team_of(&directory, &sign_up("Vasile", None), true),
            Team::new("", ["Vasile", ""])
        );
        Ok(())
    }
}
