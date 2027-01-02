mod directory;
mod import;
#[cfg(test)]
mod test;

pub use directory::{Directory, Person};
pub use import::keep_updated;

use crate::model::user::UserDetails;
use crate::tournament::NewPlayer;
use sqlx::{SqliteConnection, SqliteExecutor, query, query_as};
use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Preferred when more players have the same name
const HOME_COUNTY: &str = "SB";
/// Longer names are usually teams, where a part of the name would match only one of the players
const MAX_PARTIAL_WORDS: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct MpPlayer {
    pub id: i64,
    pub name: String,
    pub town: String,
    pub county: String,
    pub mp: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mp {
    Ranked(MpPlayer),
    /// Entered by an admin, for members that aren't in the ranking
    Manual(f64),
}

impl Mp {
    pub fn value(&self) -> f64 {
        match self {
            Self::Ranked(player) => player.mp,
            Self::Manual(mp) => *mp,
        }
    }

    pub fn label(&self) -> String {
        format!("MP {} · {}", self.formatted(), self.source())
    }

    pub fn formatted(&self) -> String {
        format!("{:.2}", self.value())
    }

    /// The name and the town, so a wrong match can be noticed
    pub fn source(&self) -> String {
        match self {
            Self::Ranked(player) => format!("{}, {}", player.name, player.town),
            Self::Manual(_) => "manual".to_string(),
        }
    }
}

/// The words of a name without diacritics, in the same order no matter which name is first
fn name_words(name: &str) -> Vec<String> {
    let plain: String = name
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect();
    let mut words: Vec<String> = plain
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    words.sort_unstable();
    words
}

fn is_partial_match(a: &[String], b: &[String]) -> bool {
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    short.len() >= 2
        && long.len() <= MAX_PARTIAL_WORDS
        && short.iter().all(|word| long.contains(word))
}

pub struct MpRanking {
    players: Vec<(Vec<String>, MpPlayer)>,
}

impl MpRanking {
    fn new(players: Vec<MpPlayer>) -> Self {
        Self {
            players: players
                .into_iter()
                .map(|player| (name_words(&player.name), player))
                .collect(),
        }
    }

    pub async fn fetch(executor: impl SqliteExecutor<'_>) -> sqlx::Result<Self> {
        let players = query_as!(
            MpPlayer,
            "select id, name, town, county, mp from amatur_players"
        )
        .fetch_all(executor)
        .await?;
        Ok(Self::new(players))
    }

    pub fn is_empty(&self) -> bool {
        self.players.is_empty()
    }

    /// `None` also when it isn't clear which one of the players it is
    pub fn find(&self, name: &str) -> Option<&MpPlayer> {
        let words = name_words(name);
        let only = |matches: &dyn Fn(&[String], &MpPlayer) -> bool| {
            let mut found = self.players.iter().filter(|(w, p)| matches(w, p));
            let (_, player) = found.next()?;
            found.next().is_none().then_some(player)
        };

        only(&|w, p| p.county == HOME_COUNTY && w == words)
            .or_else(|| only(&|w, p| p.county == HOME_COUNTY && is_partial_match(w, &words)))
            .or_else(|| only(&|w, _| w == words))
    }

    pub fn find_member(&self, member: &UserDetails) -> Option<Mp> {
        self.find_mp(&member.name, member.nickname.as_deref(), member.manual_mp)
    }

    fn find_mp(&self, name: &str, nickname: Option<&str>, manual_mp: Option<f64>) -> Option<Mp> {
        self.find(name)
            .or_else(|| self.find(nickname?))
            .cloned()
            .map(Mp::Ranked)
            .or(manual_mp.map(Mp::Manual))
    }

    /// Members are searched by their full name, because the tournament may have their nickname
    pub async fn find_all(
        &self,
        conn: &mut SqliteConnection,
        players: &[NewPlayer],
    ) -> sqlx::Result<Vec<Option<Mp>>> {
        let members: HashMap<i64, (String, Option<f64>)> =
            query!("select id, name, manual_mp from users where is_deleted = false")
                .fetch_all(conn)
                .await?
                .into_iter()
                .map(|user| (user.id, (user.name, user.manual_mp)))
                .collect();

        Ok(players
            .iter()
            .map(|player| {
                let member = player.user_id.and_then(|id| members.get(&id));
                member
                    .and_then(|(name, _)| self.find(name))
                    .or_else(|| self.find(&player.name))
                    .cloned()
                    .map(Mp::Ranked)
                    .or_else(|| member?.1.map(Mp::Manual))
            })
            .collect())
    }
}
