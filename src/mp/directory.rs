use super::{HOME_COUNTY, Mp, MpRanking, name_words};
use crate::tournament::{NewPlayer, Team};
use itertools::Itertools;
use sqlx::{SqliteConnection, query};

struct Member {
    id: i64,
    name: String,
    nickname: Option<String>,
    manual_mp: Option<f64>,
    name_words: Vec<String>,
    nickname_words: Vec<String>,
}

#[derive(Debug, PartialEq)]
pub struct Person {
    /// The full name, also when only a part of it was searched
    pub name: String,
    pub user_id: Option<i64>,
    pub mp: Option<Mp>,
}

impl Person {
    /// Tells apart the players with similar names
    pub fn detail(&self) -> String {
        let mp = self.mp.as_ref().map_or("Fără MP".to_string(), Mp::label);
        match self.user_id {
            Some(_) => format!("Membru · {mp}"),
            None => mp,
        }
    }
}

/// Finds the players of doubles teams, where often only the last name is written
pub struct Directory {
    ranking: MpRanking,
    members: Vec<Member>,
}

/// "Popa M" is a short form of "Mihai Popa"
fn is_short_form(short: &[String], full: &[String]) -> bool {
    short.iter().any(|word| word.chars().count() > 2)
        && short.iter().all(|word| {
            full.iter()
                .any(|other| other == word || word.chars().count() == 1 && other.starts_with(word))
        })
}

fn only<T>(mut found: impl Iterator<Item = T>) -> Option<T> {
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

impl Directory {
    pub async fn fetch(conn: &mut SqliteConnection) -> sqlx::Result<Self> {
        let ranking = MpRanking::fetch(&mut *conn).await?;
        let members = query!(
            "select id, name, nickname, manual_mp from users where is_deleted = false order by name"
        )
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|user| Member {
            id: user.id,
            name_words: name_words(&user.name),
            nickname_words: name_words(user.nickname.as_deref().unwrap_or_default()),
            name: user.name,
            nickname: user.nickname,
            manual_mp: user.manual_mp,
        })
        .collect();
        Ok(Self { ranking, members })
    }

    pub fn has_ranking(&self) -> bool {
        !self.ranking.is_empty()
    }

    fn member(&self, id: i64) -> Option<&Member> {
        self.members.iter().find(|member| member.id == id)
    }

    pub fn member_name(&self, id: i64) -> Option<&str> {
        Some(&self.member(id)?.name)
    }

    /// Members are searched first by their full name, because the tournament may have their nickname
    pub fn player_mp(&self, player: &NewPlayer) -> Option<Mp> {
        match player.user_id.and_then(|id| self.member(id)) {
            Some(member) => {
                self.ranking
                    .find_mp(&member.name, Some(&player.name), member.manual_mp)
            }
            None => self.ranking.find_mp(&player.name, None, None),
        }
    }

    /// Members come first. Nothing is found when it isn't clear who it is, unless it is the full
    /// name of more players.
    pub fn find(&self, name: &str) -> Option<Person> {
        let words = name_words(name);
        if words.is_empty() {
            return None;
        }

        let members = || self.members.iter();
        let is_full_name = |m: &Member| m.name_words == words || m.nickname_words == words;
        let member = only(members().filter(|m| is_full_name(m))).or_else(|| {
            only(members().filter(|m| {
                is_short_form(&words, &m.name_words) || is_short_form(&words, &m.nickname_words)
            }))
        });
        if let Some(member) = member {
            return Some(Person {
                name: member.name.clone(),
                user_id: Some(member.id),
                mp: self.ranking.find_mp(
                    &member.name,
                    member.nickname.as_deref(),
                    member.manual_mp,
                ),
            });
        }

        // When it is a part of more members, one of them is meant and not someone else
        if !members().any(|m| is_short_form(&words, &m.name_words)) {
            let player = self.ranking.find(name).or_else(|| {
                let home = self.ranking.players.iter().filter(|(full, player)| {
                    player.county == HOME_COUNTY && is_short_form(&words, full)
                });
                only(home).map(|(_, player)| player)
            });
            if let Some(player) = player {
                return Some(Person {
                    name: player.name.clone(),
                    user_id: None,
                    mp: Some(Mp::Ranked(player.clone())),
                });
            }
        }

        let mut ranked = self.ranking.players.iter();
        let same_name = members()
            .find(|m| m.name_words == words)
            .map(|m| &m.name)
            .or_else(|| Some(&ranked.find(|(full, _)| *full == words)?.1.name));
        same_name.map(|name| Person {
            name: name.clone(),
            user_id: None,
            mp: None,
        })
    }

    /// The ones that have a name starting with each of the words: the members, then the players
    /// from the home county and the other ones
    pub fn search(&self, text: &str) -> Vec<Person> {
        const MAX_RESULTS: usize = 8;

        let words = name_words(text);
        if words.is_empty() {
            return Vec::new();
        }
        let matches = |full: &[String]| {
            words
                .iter()
                .all(|word| full.iter().any(|other| other.starts_with(word)))
        };
        let members = self
            .members
            .iter()
            .filter(|m| matches(&m.name_words) || matches(&m.nickname_words))
            .map(|m| m.name.as_str());
        let ranked = self
            .ranking
            .players
            .iter()
            .filter(|(full, _)| matches(full))
            .map(|(_, player)| player)
            .sorted_by_key(|player| (player.county != HOME_COUNTY, &player.name))
            .map(|player| player.name.as_str());
        members
            .chain(ranked)
            .filter_map(|name| self.find(name))
            .unique_by(|person| name_words(&person.name))
            .take(MAX_RESULTS)
            .collect()
    }

    /// The team with the full names of its players, and their accounts. Both must be known.
    pub fn resolve(&self, team: &Team) -> Result<(Team, [Option<i64>; 2]), String> {
        team.validate()?;
        let find = |name: &str| {
            self.find(name).ok_or_else(|| {
                format!("„{name}” nu este în baza de date, alege un jucător din listă")
            })
        };
        let [a, b] = [find(&team.players[0])?, find(&team.players[1])?];
        let resolved = Team::new(&team.name, [&a.name, &b.name]);
        // The same player may be written in two ways
        resolved.validate()?;
        Ok((resolved, [a.user_id, b.user_id]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp::MpPlayer;

    fn directory() -> Directory {
        let member = |id: i64, name: &str, nickname: &str, manual_mp| Member {
            id,
            name: name.to_string(),
            nickname: Some(nickname.to_string()),
            manual_mp,
            name_words: name_words(name),
            nickname_words: name_words(nickname),
        };
        let player = |id: i64, name: &str, county: &str| MpPlayer {
            id,
            name: name.to_string(),
            town: String::new(),
            county: county.to_string(),
            mp: id as f64,
        };
        Directory {
            ranking: MpRanking::new(vec![
                player(20, "Popa Mihai", "SB"),
                player(30, "Negrean Alin", "SB"),
                player(40, "Rosu Ioan", "CJ"),
                player(50, "Matei Dan", "SB"),
                player(60, "Matei Emil", "SB"),
                player(70, "Albu Dan", "CJ"),
                player(80, "Albu Dan", "BV"),
            ]),
            members: vec![
                member(1, "Mihai POPA", "Misu", None),
                member(2, "Bogdan POPA", "Bobo", Some(5.0)),
                member(3, "Ștefan Țîrlea", "", None),
            ],
        }
    }

    #[test]
    fn players_are_found_by_a_part_of_their_name() {
        let directory = directory();
        let find = |name: &str| {
            let person = directory.find(name)?;
            Some((person.user_id, person.mp.map(|mp| mp.value())))
        };

        for name in ["Popa Mihai", "Popa M", "misu"] {
            assert_eq!(find(name), Some((Some(1), Some(20.0))), "{name}");
        }
        assert_eq!(find("Popa B."), Some((Some(2), Some(5.0))));
        assert_eq!(find("Tirlea"), Some((Some(3), None)));
        assert_eq!(find("Negrean"), Some((None, Some(30.0))));
        assert_eq!(find("Ioan Roșu"), Some((None, Some(40.0))));
        // It isn't clear who it is
        for name in ["Popa", "Matei", "Rosu", "M", "", "Necunoscut"] {
            assert_eq!(find(name), None, "{name}");
        }
    }

    #[test]
    fn signed_up_members_have_the_mp_of_their_full_name() {
        let directory = directory();
        let mp = |name: &str, user_id| {
            let mp = directory.player_mp(&NewPlayer::new(name.to_string(), user_id));
            mp.map(|mp| mp.value())
        };
        assert_eq!(mp("Negrean Alin", Some(1)), Some(20.0));
        assert_eq!(mp("Negrean Alin", Some(3)), Some(30.0));
        assert_eq!(mp("Bobo", Some(2)), Some(5.0));
        assert_eq!(mp("Bobo", None), None);
        assert_eq!(mp("Alin Negrean", None), Some(30.0));
    }

    #[test]
    fn players_are_searched_by_the_start_of_their_names() {
        let directory = directory();
        let search = |text: &str| -> Vec<String> {
            let found = directory.search(text).into_iter();
            found.map(|person| person.name).collect()
        };
        assert_eq!(search("pop"), ["Mihai POPA", "Bogdan POPA"]);
        assert_eq!(search("m"), ["Mihai POPA", "Matei Dan", "Matei Emil"]);
        assert_eq!(search("da mat"), ["Matei Dan"]);
        assert_eq!(search("bobo"), ["Bogdan POPA"]);
        assert_eq!(search("alb"), ["Albu Dan"]);
        assert!(search("Necunoscut").is_empty() && search(" ").is_empty());
        for name in ["pop", "m", "alb"].iter().flat_map(|text| search(text)) {
            assert_eq!(directory.find(&name).unwrap().name, name);
        }
    }

    #[test]
    fn teams_have_only_known_players() {
        let directory = directory();
        let resolve = |a: &str, b: &str| directory.resolve(&Team::new("A", [a, b]));

        let (team, accounts) = resolve("Popa M", "negrean").unwrap();
        assert_eq!(team, Team::new("A", ["Mihai POPA", "Negrean Alin"]));
        assert_eq!(accounts, [Some(1), None]);
        // Which one of them it is doesn't matter, only the MP isn't known
        assert!(resolve("Popa M", "Albu Dan").is_ok());
        for (a, b) in [
            ("1", "2"),
            ("Popa M", "Popa"),
            ("Popa M", ""),
            ("", ""),
            ("Popa M", "Misu"),
        ] {
            assert!(resolve(a, b).is_err(), "{a} {b}");
        }
    }
}
