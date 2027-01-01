use crate::http::AppState;
use crate::http::error::{HttpError, HttpResult, OrBail};
use crate::http::pages::AuthSession;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::user::User;
use crate::tournament::{
    Match, Registration, Standing, Tournament, TournamentFormat, fetch_registrations,
};
use crate::utils::date_formats::{DateFormatExt, IsoDate, month_as_str, weekday_as_str};
use crate::utils::local_date;
use askama::Template;
use axum::Router;
use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path, State, WebSocketUpgrade};
use axum::routing::get;
use itertools::Itertools;
use sqlx::{SqliteExecutor, query_as};
use time::Date;
use tracing::error;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tournaments", get(list_page))
        .route("/tournaments/{date}", get(tournament_page))
        .route("/tournaments/{date}/ws", get(handle_ws))
}

pub struct TournamentDay {
    pub date: Date,
    pub description: String,
    pub start_hour: i64,
    pub start_minute: i64,
    pub capacity: Option<i64>,
    pub format: TournamentFormat,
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
                slot_capacity as capacity, tournament_format as "format: TournamentFormat"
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

    pub fn is_doubles(&self) -> bool {
        self.format.is_doubles()
    }

    pub fn has_formed_teams(&self) -> bool {
        self.format == TournamentFormat::Teams
    }

    pub fn has_drawn_teams(&self) -> bool {
        self.format == TournamentFormat::DrawnTeams
    }

    pub fn start_time(&self) -> String {
        format!("{}:{:02}", self.start_hour, self.start_minute)
    }

    fn short_weekday(&self) -> String {
        weekday_as_str(self.date.weekday())
            .chars()
            .take(3)
            .collect()
    }

    fn short_month(&self) -> String {
        month_as_str(&self.date.month()).chars().take(3).collect()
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

/// Each group keeps its color on all the page
const GROUP_COLORS: [&str; 4] = ["primary", "info", "secondary", "success"];
const BRACKET_COLOR: &str = "warning";
const BRACKET_B_COLOR: &str = "base-content";

struct Label {
    text: String,
    color: &'static str,
}

impl Label {
    fn group(group_no: i64) -> Self {
        Self {
            text: format!("Grupa {}", (b'A' + group_no as u8) as char),
            color: GROUP_COLORS[group_no as usize % GROUP_COLORS.len()],
        }
    }
}

struct MatchView {
    id: i64,
    /// The group or the round, `None` when there is a single group
    label: Option<Label>,
    a: Option<Name>,
    b: Option<Name>,
    player_a: Option<i64>,
    player_b: Option<i64>,
    is_bye: bool,
    is_void: bool,
    is_bracket: bool,
    has_later_result: bool,
    score: Option<(i64, i64)>,
    walkover: bool,
    /// As it is sent back by the result dialog, empty when it wasn't played
    result: String,
}

impl MatchView {
    fn new(t: &Tournament, m: &Match) -> Self {
        let name = |id: Option<i64>| id.map(|id| Name::new(t.player_name(id)));
        let label = match m.group_no {
            Some(group_no) => (t.draw.qualifiers > 0).then(|| Label::group(group_no)),
            None if m.bracket_b => Some(Label {
                text: format!("{} B", round_title(t.rounds_left(m))),
                color: BRACKET_B_COLOR,
            }),
            None => Some(Label {
                text: if t.is_third_place(m) {
                    "Finala mică".to_string()
                } else {
                    round_title(t.rounds_left(m)).to_string()
                },
                color: BRACKET_COLOR,
            }),
        };
        Self {
            id: m.id,
            label,
            player_a: m.player_a,
            player_b: m.player_b,
            is_bye: t.is_bye(m),
            is_void: t.is_void(m),
            is_bracket: m.group_no.is_none(),
            has_later_result: t.has_later_result(m),
            a: name(m.player_a),
            b: name(m.player_b),
            score: m.score(),
            walkover: m.walkover,
            result: m.result().map(|r| r.to_string()).unwrap_or_default(),
        }
    }

    /// The sets won by a player and by the other one
    fn side(&self, is_a: bool) -> Option<Side> {
        let (a, b) = self.score?;
        Some(Side::new(if is_a { (a, b) } else { (b, a) }, self.walkover))
    }
}

/// A result as seen by one of the players
struct Side {
    won: bool,
    lost: bool,
    own: String,
    other: i64,
}

impl Side {
    fn new((own, other): (i64, i64), walkover: bool) -> Self {
        let won = own > other;
        Self {
            won,
            lost: own < other,
            own: if walkover && !won {
                "w.o.".to_string()
            } else {
                own.to_string()
            },
            other,
        }
    }
}

struct Cell {
    /// The match against another player of the group, `None` for the player's own column
    played: Option<(i64, Option<Side>)>,
    /// Between two players with the same wins
    is_tied: bool,
}

impl Cell {
    fn new(matches: &[&Match], player: i64, other: i64, is_tied: bool) -> Self {
        let m = matches
            .iter()
            .find(|m| player != other && m.has_player(player) && m.has_player(other));
        Self {
            is_tied: is_tied && m.is_some_and(|m| m.score().is_some()),
            played: m.map(|m| {
                let side = m.score().map(|(a, b)| {
                    let score = if m.player_a == Some(player) {
                        (a, b)
                    } else {
                        (b, a)
                    };
                    Side::new(score, m.walkover)
                });
                (m.id, side)
            }),
        }
    }
}

/// The color of each player that has the same wins as someone else, like in the organizer's Excel:
/// the ties take the colors in the order of the rows. The wins are `None` before the first result.
fn tie_colors(wins: &[Option<i64>]) -> Vec<Option<usize>> {
    const COLORS: usize = 5;

    let mut ties: Vec<i64> = Vec::new();
    wins.iter()
        .map(|&own| {
            let own = own?;
            if wins.iter().filter(|&&other| other == Some(own)).count() < 2 {
                return None;
            }
            let index = ties.iter().position(|&tie| tie == own).unwrap_or_else(|| {
                ties.push(own);
                ties.len() - 1
            });
            Some(index % COLORS + 1)
        })
        .collect()
}

struct GroupRow {
    player_id: i64,
    withdrawn: bool,
    name: Name,
    qualifies: bool,
    wins: i64,
    tie_color: Option<usize>,
    /// Shown once the player has a result
    place: Option<usize>,
    cells: Vec<Cell>,
}

struct TieView {
    /// The results between the tied players, then the ones in the whole group
    rows: Vec<(Name, Standing, Standing)>,
    /// An admin chose the order
    is_manual: bool,
}

struct GroupView {
    group_no: i64,
    label: Label,
    /// In seed order, so the rows don't move when a result is added
    rows: Vec<GroupRow>,
    /// Players with the same wins, shown when all the matches were played
    ties: Vec<TieView>,
}

impl GroupView {
    fn new(t: &Tournament, group_no: i64) -> Self {
        let standings = t.standings(group_no);
        let qualified = t.qualified(group_no);
        let matches: Vec<&Match> = t.group_matches(group_no).collect();
        let wins: Vec<Option<i64>> = t
            .group_players(group_no)
            .map(|player| {
                standings
                    .iter()
                    .find(|row| row.player == player.id && row.won + row.lost > 0)
                    .map(|row| row.won)
            })
            .collect();
        let rows = t
            .group_players(group_no)
            .zip(tie_colors(&wins))
            .enumerate()
            .map(|(position, (player, tie_color))| {
                let index = standings.iter().position(|row| row.player == player.id);
                let row = index.map(|index| &standings[index]);
                GroupRow {
                    player_id: player.id,
                    withdrawn: player.withdrawn,
                    name: Name::new(&player.name),
                    qualifies: qualified.contains(&player.id),
                    wins: row.map_or(0, |row| row.won),
                    tie_color,
                    place: index
                        .filter(|_| row.is_some_and(|row| row.won + row.lost > 0))
                        .map(|index| index + 1),
                    cells: t
                        .group_players(group_no)
                        .zip(&wins)
                        .map(|(other, &other_wins)| {
                            let is_tied = tie_color.is_some() && other_wins == wins[position];
                            Cell::new(&matches, player.id, other.id, is_tied)
                        })
                        .collect(),
                }
            })
            .collect();
        let ties = if t.is_group_complete(group_no) {
            t.ties(group_no)
        } else {
            Vec::new()
        };

        Self {
            group_no,
            label: if t.draw.qualifiers > 0 {
                Label::group(group_no)
            } else {
                Label {
                    text: "Rezultate".to_string(),
                    color: GROUP_COLORS[0],
                }
            },
            rows,
            ties: ties
                .into_iter()
                .map(|tied| TieView {
                    is_manual: tied.iter().all(|row| t.tie_order(row.player).is_some()),
                    rows: tied
                        .into_iter()
                        .filter_map(|row| {
                            let in_group = standings.iter().find(|r| r.player == row.player)?;
                            Some((Name::new(t.player_name(row.player)), row, in_group.clone()))
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

struct BracketMatch {
    view: MatchView,
    /// The first grid row, a match spans the rows of the first round's matches that lead to it
    row: usize,
    span: usize,
}

struct BracketRound {
    title: &'static str,
    matches: Vec<BracketMatch>,
}

struct BracketView {
    is_b: bool,
    label: Label,
    rounds: Vec<BracketRound>,
    third_place: Option<MatchView>,
}

impl BracketView {
    fn new(t: &Tournament, is_b: bool) -> Self {
        let (text, color) = match (is_b, t.has_bracket_b()) {
            (true, _) => ("Tabloul B · Necalificații din grupe", BRACKET_B_COLOR),
            (false, true) => ("Tabloul A", BRACKET_COLOR),
            (false, false) => ("Tablou", BRACKET_COLOR),
        };
        let third_place = t
            .matches
            .iter()
            .find(|m| m.bracket_b == is_b && t.is_third_place(m));
        Self {
            is_b,
            label: Label {
                text: text.to_string(),
                color,
            },
            rounds: bracket_rounds(t, is_b),
            third_place: third_place.map(|m| MatchView::new(t, m)),
        }
    }
}

fn round_title(rounds_left: i64) -> &'static str {
    match rounds_left {
        1 => "Finala",
        2 => "Semifinale",
        3 => "Sferturi",
        4 => "Optimi",
        5 => "Șaisprezecimi",
        _ => "Turul 1",
    }
}

fn bracket_rounds(t: &Tournament, is_b: bool) -> Vec<BracketRound> {
    let matches: Vec<&Match> = t
        .matches
        .iter()
        .filter(|m| m.group_no.is_none() && m.bracket_b == is_b && !t.is_third_place(m))
        .collect();
    matches
        .chunk_by(|a, b| a.round == b.round)
        .map(|round| BracketRound {
            title: round_title(t.rounds_left(round[0])),
            matches: round
                .iter()
                .enumerate()
                .map(|(position, m)| {
                    let span = 1 << m.round;
                    BracketMatch {
                        view: MatchView {
                            label: None,
                            ..MatchView::new(t, m)
                        },
                        // The titles are on the first row
                        row: position * span + 2,
                        span,
                    }
                })
                .collect(),
        })
        .collect()
}

struct DrawView {
    /// The place, name and won matches of everyone, once the tournament is over
    ranking: Vec<(usize, Name, usize)>,
    played: usize,
    total: usize,
    sets_to_win: i64,
    next: Vec<MatchView>,
    later: Vec<MatchView>,
    /// The last ones first
    finished: Vec<MatchView>,
    groups: Vec<GroupView>,
    /// The main one, then the bracket B
    brackets: Vec<BracketView>,
    awaits_bracket: bool,
    can_make_bracket: bool,
    can_make_bracket_b: bool,
}

impl DrawView {
    fn new(t: &Tournament) -> Self {
        const NEXT_MATCHES: usize = 6;

        let (finished, mut next): (Vec<&Match>, Vec<&Match>) = t
            .matches
            .iter()
            .filter(|m| m.player_a.is_some() && m.player_b.is_some())
            .partition(|m| m.score().is_some());
        let later = next.split_off(next.len().min(NEXT_MATCHES));
        let view = |m: &Match| MatchView::new(t, m);
        let (played, total) = t.progress();

        Self {
            ranking: t
                .ranking()
                .into_iter()
                .map(|(place, id)| (place, Name::new(t.player_name(id)), t.wins(id)))
                .collect(),
            played,
            total,
            sets_to_win: t.sets_to_win(),
            next: next.into_iter().map(view).collect(),
            later: later.into_iter().map(view).collect(),
            finished: finished.into_iter().rev().map(view).collect(),
            groups: (0..t.group_count())
                .map(|group_no| GroupView::new(t, group_no))
                .collect(),
            brackets: [(false, t.has_bracket()), (true, t.has_bracket_b())]
                .into_iter()
                .filter(|&(_, exists)| exists)
                .map(|(is_b, _)| BracketView::new(t, is_b))
                .collect(),
            awaits_bracket: t.awaits_bracket(),
            can_make_bracket: t.awaits_bracket() && played == total,
            can_make_bracket_b: t.can_make_bracket_b(),
        }
    }
}

/// The part of the page that is replaced on every change
#[derive(Template)]
#[template(path = "tournaments/content.html")]
pub struct TournamentContent {
    date: Date,
    is_admin: bool,
    is_doubles: bool,
    is_past: bool,
    draw: Option<DrawView>,
    registrations: Vec<Registration>,
}

impl TournamentContent {
    pub async fn fetch(state: &AppState, date: Date, is_admin: bool) -> sqlx::Result<Self> {
        let mut tx = state.read_pool.begin().await?;
        let day = TournamentDay::fetch(tx.as_mut(), date).await?;
        let draw = Tournament::fetch(tx.as_mut(), date).await?;
        let registrations = if draw.is_none() {
            fetch_registrations(tx.as_mut(), state.location.id, date).await?
        } else {
            Vec::new()
        };

        Ok(Self {
            date,
            is_admin,
            is_doubles: day.is_some_and(|day| day.is_doubles()),
            is_past: date < local_date(),
            draw: draw.map(|t| DrawView::new(&t)),
            registrations,
        })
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
        content: TournamentContent,
    }

    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let day = TournamentDay::fetch(&state.read_pool, *date)
        .await?
        .or_bail("Nu există acest turneu")?;
    let content = TournamentContent::fetch(&state, *date, user.admin_panel_access).await?;

    TournamentPage { user, day, content }.try_into_response()
}

struct SignUps {
    count: usize,
    capacity: i64,
    has_user: bool,
}

impl SignUps {
    fn is_full(&self) -> bool {
        self.count as i64 >= self.capacity
    }
}

/// With the winner, if it was played here
type PastTournament = (TournamentDay, Option<Name>);

async fn list_page(State(state): State<AppState>, auth_session: AuthSession) -> HttpResult {
    #[derive(Template)]
    #[template(path = "tournaments/list_page.html")]
    struct ListPage {
        user: User,
        upcoming: Vec<(TournamentDay, SignUps)>,
        past_count: usize,
        past_years: Vec<(i32, Vec<PastTournament>)>,
    }

    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    let today = local_date();
    let mut tx = state.read_pool.begin().await?;
    let (upcoming_days, past_days): (Vec<_>, Vec<_>) =
        TournamentDay::fetch_between(tx.as_mut(), Date::MIN, Date::MAX)
            .await?
            .into_iter()
            .partition(|day| day.date >= today);

    let mut upcoming = Vec::new();
    for day in upcoming_days.into_iter().rev() {
        let registrations = fetch_registrations(tx.as_mut(), state.location.id, day.date).await?;
        let sign_ups = SignUps {
            count: registrations.len(),
            capacity: day.capacity.unwrap_or(state.location.slot_capacity),
            has_user: registrations.iter().any(|r| r.user_id == Some(user.id)),
        };
        upcoming.push((day, sign_ups));
    }

    let mut past = Vec::new();
    for day in past_days {
        let winner = Tournament::fetch(tx.as_mut(), day.date)
            .await?
            .and_then(|t| match t.ranking()[..] {
                // Nobody won a final that wasn't played
                [(1, _), (1, _), ..] | [] => None,
                [(_, id), ..] => Some(Name::new(t.player_name(id))),
            });
        past.push((day, winner));
    }

    ListPage {
        user,
        upcoming,
        past_count: past.len(),
        past_years: past
            .into_iter()
            .chunk_by(|(day, _)| day.date.year())
            .into_iter()
            .map(|(year, days)| (year, days.collect()))
            .collect(),
    }
    .try_into_response()
}

async fn handle_ws(
    State(state): State<AppState>,
    auth_session: AuthSession,
    Path(date): Path<IsoDate>,
    ws: WebSocketUpgrade,
) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;
    Ok(ws.on_upgrade(move |socket| handle_socket(socket, state, *date, user.admin_panel_access)))
}

/// Sends the tournament on every change, and once at the start for what was missed while disconnected
async fn handle_socket(mut socket: WebSocket, state: AppState, date: Date, is_admin: bool) {
    let mut changes = state.tournament_notifier.subscribe();
    changes.mark_changed();

    loop {
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                match TournamentContent::fetch(&state, date, is_admin).await {
                    Ok(content) => {
                        let message = format!(
                            r##"<hx-partial hx-target="#tournament" hx-swap="outerMorph">{content}</hx-partial>"##
                        );
                        if socket.send(Message::Text(message.into())).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => error!("Database error fetching the tournament on {date}: {e}"),
                }
            }
            message = socket.recv() => {
                if !matches!(message, Some(Ok(_))) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Name, tie_colors};

    #[test]
    fn players_with_the_same_wins_share_a_color() {
        let wins = [3, 6, 1, 3, 0, 1].map(Some);
        assert_eq!(
            tie_colors(&wins),
            [Some(1), None, Some(2), Some(1), None, Some(2)]
        );
        assert_eq!(tie_colors(&[None, None, Some(0)]), [None, None, None]);
    }

    #[test]
    fn teams_are_split_from_their_players() {
        let name = |full: &str| {
            let name = Name::new(full);
            (name.main, name.detail)
        };

        let team = ("DR. SPIN".to_string(), Some("Negrean · Decean".to_string()));
        assert_eq!(name("DR. SPIN - Negrean @ Decean"), team);
        assert_eq!(name("DR. SPIN @ Negrean - Decean"), team);
        assert_eq!(
            name("Ion Pop @ Dan Rus"),
            ("Ion Pop / Dan Rus".to_string(), None)
        );
        assert_eq!(name("Pop - Ion"), ("Pop - Ion".to_string(), None));
        assert_eq!(name("Ana-Maria Pop"), ("Ana-Maria Pop".to_string(), None));
    }
}
