mod bracket;
mod draw;
mod format;
mod ranking;
mod registrations;
mod standings;
mod store;
mod team;
#[cfg(test)]
mod test;
mod withdrawal;

pub use draw::{NewDraw, NewPlayer};
pub use format::TournamentFormat;
pub use registrations::{Registration, fetch_registrations};
pub use standings::Standing;
pub use store::{
    add_player, clear_bracket, clear_bracket_b, create_draw, delete_draw, generate_bracket,
    generate_bracket_b, move_up_in_tie, record_result, set_withdrawn,
};
pub use team::{Team, check_teams};

use bracket::has_closed_seat;
use sqlx::{SqliteConnection, query_as};
use standings::{direct_standings, group_standings};
use std::cmp::Ordering;
use std::fmt::{Display, Formatter};
use time::Date;

#[derive(Debug, Clone)]
pub struct Draw {
    pub best_of: i64,
    /// How many go from each group to the bracket, 0 when there is no bracket
    pub qualifiers: i64,
    pub third_place: bool,
}

#[derive(Debug, Clone)]
pub struct Player {
    pub id: i64,
    pub user_id: Option<i64>,
    pub name: String,
    pub group_no: i64,
    pub withdrawn: bool,
    /// The place an admin chose between the players with the same wins
    pub tie_order: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MatchResult {
    /// 0-0 is a match that wasn't played and nobody won
    Score(i64, i64),
    /// Won because the other player didn't come
    Walkover { to_a: bool },
}

impl MatchResult {
    /// The opposite of `to_string`
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "wo-a" => Some(Self::Walkover { to_a: true }),
            "wo-b" => Some(Self::Walkover { to_a: false }),
            _ => {
                let (a, b) = text.split_once('-')?;
                Some(Self::Score(a.parse().ok()?, b.parse().ok()?))
            }
        }
    }
}

impl Display for MatchResult {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Score(a, b) => write!(f, "{a}-{b}"),
            Self::Walkover { to_a: true } => f.write_str("wo-a"),
            Self::Walkover { to_a: false } => f.write_str("wo-b"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Match {
    pub id: i64,
    /// `None` for the bracket
    pub group_no: Option<i64>,
    pub round: i64,
    pub position: i64,
    pub player_a: Option<i64>,
    pub player_b: Option<i64>,
    pub score_a: Option<i64>,
    pub score_b: Option<i64>,
    pub walkover: bool,
    /// In the bracket of the players that didn't qualify from the groups
    pub bracket_b: bool,
}

impl Match {
    pub fn score(&self) -> Option<(i64, i64)> {
        self.score_a.zip(self.score_b)
    }

    pub fn result(&self) -> Option<MatchResult> {
        let (a, b) = self.score()?;
        Some(if self.walkover {
            MatchResult::Walkover { to_a: a > b }
        } else {
            MatchResult::Score(a, b)
        })
    }

    pub fn has_player(&self, player: i64) -> bool {
        self.player_a == Some(player) || self.player_b == Some(player)
    }

    /// `None` until it is played, and for a match that nobody won
    pub fn winner(&self) -> Option<i64> {
        let (a, b) = self.score()?;
        match a.cmp(&b) {
            Ordering::Greater => self.player_a,
            Ordering::Less => self.player_b,
            Ordering::Equal => None,
        }
    }

    pub fn loser(&self) -> Option<i64> {
        let (a, b) = self.score()?;
        match a.cmp(&b) {
            Ordering::Greater => self.player_b,
            Ordering::Less => self.player_a,
            Ordering::Equal => None,
        }
    }
}

/// A drawn tournament, with the players in seed order and the matches in playing order
#[derive(Debug, Clone)]
pub struct Tournament {
    pub draw: Draw,
    pub players: Vec<Player>,
    pub matches: Vec<Match>,
}

impl Tournament {
    pub async fn fetch(conn: &mut SqliteConnection, date: Date) -> sqlx::Result<Option<Self>> {
        let Some(draw) = query_as!(
            Draw,
            "select best_of, qualifiers, third_place from tournament_draws where date = $1",
            date
        )
        .fetch_optional(&mut *conn)
        .await?
        else {
            return Ok(None);
        };

        let players = query_as!(
            Player,
            "select id, user_id, name, group_no, withdrawn, tie_order from tournament_players where date = $1 order by seed",
            date
        )
        .fetch_all(&mut *conn)
        .await?;

        let matches = query_as!(
            Match,
            "select id, group_no, round, position, player_a, player_b, score_a, score_b, walkover, bracket_b
             from tournament_matches where date = $1 order by group_no is null, round, bracket_b, position, group_no",
            date
        )
        .fetch_all(&mut *conn)
        .await?;

        Ok(Some(Self {
            draw,
            players,
            matches,
        }))
    }

    pub fn group_count(&self) -> i64 {
        let last = self.players.iter().map(|player| player.group_no).max();
        last.map_or(0, |last| last + 1)
    }

    pub fn group_players(&self, group_no: i64) -> impl Iterator<Item = &Player> {
        self.players
            .iter()
            .filter(move |player| player.group_no == group_no)
    }

    pub fn group_matches(&self, group_no: i64) -> impl Iterator<Item = &Match> {
        self.matches
            .iter()
            .filter(move |m| m.group_no == Some(group_no))
    }

    pub fn is_group_complete(&self, group_no: i64) -> bool {
        self.group_matches(group_no).all(|m| m.score().is_some())
    }

    pub fn standings(&self, group_no: i64) -> Vec<Standing> {
        let players: Vec<i64> = self.group_players(group_no).map(|p| p.id).collect();
        let matches: Vec<&Match> = self.group_matches(group_no).collect();
        let mut standings = group_standings(&players, &matches);

        for tied in standings.chunk_by_mut(|a, b| a.won == b.won) {
            if tied.iter().all(|row| self.tie_order(row.player).is_some()) {
                tied.sort_by_key(|row| self.tie_order(row.player));
            }
        }
        standings
    }

    pub fn tie_order(&self, id: i64) -> Option<i64> {
        self.players
            .iter()
            .find(|player| player.id == id)?
            .tie_order
    }

    /// The players of a group that have the same wins, with the results between them
    pub fn ties(&self, group_no: i64) -> Vec<Vec<Standing>> {
        let matches: Vec<&Match> = self.group_matches(group_no).collect();
        self.standings(group_no)
            .chunk_by(|a, b| a.won == b.won)
            .filter(|tied| tied.len() > 1)
            .map(|tied| {
                let players: Vec<i64> = tied.iter().map(|row| row.player).collect();
                direct_standings(&players, &matches)
            })
            .collect()
    }

    /// The matches played and all of them, without the ones that lack a player
    pub fn progress(&self) -> (usize, usize) {
        let played = self.matches.iter().filter(|m| m.score().is_some()).count();
        let total = self
            .matches
            .iter()
            .filter(|m| !has_closed_seat(&self.matches, m))
            .count();
        (played, total)
    }

    /// The groups are played before the bracket is made
    pub fn awaits_bracket(&self) -> bool {
        self.draw.qualifiers > 0 && !self.has_bracket()
    }

    pub fn player_name(&self, id: i64) -> &str {
        self.players
            .iter()
            .find(|player| player.id == id)
            .map_or("?", |player| player.name.as_str())
    }

    /// The sets needed to win a match
    pub fn sets_to_win(&self) -> i64 {
        self.draw.best_of / 2 + 1
    }
}
