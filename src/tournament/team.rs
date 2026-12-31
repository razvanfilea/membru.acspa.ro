use itertools::Itertools;
use std::fmt::{Display, Formatter};

/// A doubles team, written as "TEAM - Player @ Player", or without the first part.
/// The missing parts are empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Team {
    pub name: String,
    pub players: [String; 2],
}

impl Team {
    pub fn new(name: &str, players: [&str; 2]) -> Self {
        // The separators can't be inside of the names
        let clean = |text: &str| {
            text.replace('@', " ")
                .split_whitespace()
                .filter(|word| *word != "-")
                .join(" ")
        };
        Self {
            name: clean(name),
            players: players.map(clean),
        }
    }

    /// `None` when the text doesn't have two players. The separators may be in any order.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.replace('@', " - ").split_whitespace().join(" ");
        let parts: Vec<&str> = text.split(" - ").map(str::trim).collect();
        if parts.iter().any(|part| part.is_empty()) {
            return None;
        }
        match parts[..] {
            [a, b] => Some(Self::new("", [a, b])),
            [name, a, b] => Some(Self::new(name, [a, b])),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.players.iter().all(String::is_empty)
    }

    /// The only player of a team that still needs a partner
    pub fn single_player(&self) -> Option<&str> {
        match &self.players {
            [a, b] if b.is_empty() && !a.is_empty() => Some(a),
            [a, b] if a.is_empty() && !b.is_empty() => Some(b),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(player) = self.single_player() {
            return Err(format!("{player} nu are pereche"));
        }
        if self.players.iter().any(String::is_empty) {
            return Err("Alege cei doi jucători ai echipei".to_string());
        }
        check_teams(std::slice::from_ref(self))
    }
}

impl Display for Team {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let [a, b] = &self.players;
        if a.is_empty() && b.is_empty() {
            return f.write_str(&self.name);
        }
        if !self.name.is_empty() {
            write!(f, "{} - ", self.name)?;
        }
        write!(f, "{a} @ {b}")
    }
}

/// Nobody can play twice
pub fn check_teams(teams: &[Team]) -> Result<(), String> {
    let twice = teams
        .iter()
        .flat_map(|team| &team.players)
        .filter(|player| !player.is_empty())
        .duplicates_by(|player| player.to_lowercase())
        .next();
    match twice {
        Some(player) => Err(format!("„{player}” apare de două ori")),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Team, check_teams};

    #[test]
    fn teams_are_parsed_back() {
        let team = Team::new("DR. SPIN", ["Ion Pop", "Ana-Maria Rus"]);
        assert_eq!(team.to_string(), "DR. SPIN - Ion Pop @ Ana-Maria Rus");
        assert_eq!(Team::parse(&team.to_string()), Some(team));

        let unnamed = Team::new("", ["Ion Pop", "Dan Rus"]);
        assert_eq!(unnamed.to_string(), "Ion Pop @ Dan Rus");
        assert_eq!(Team::parse(&unnamed.to_string()), Some(unnamed));

        let tricky = Team::new("A - B @C", ["Ion @ Pop", "Dan - Rus"]);
        assert_eq!(tricky.to_string(), "A B C - Ion Pop @ Dan Rus");
    }

    #[test]
    fn separators_may_be_in_any_order() {
        let team = Some(Team::new("HIDRO", ["Pop", "Rus"]));
        assert_eq!(Team::parse("HIDRO @ Pop - Rus"), team);
        assert_eq!(Team::parse("HIDRO @Pop  -  Rus"), team);
        for text in ["HIDRO", "Ana-Maria Pop", "", "HIDRO @", "a - b - c - d"] {
            assert_eq!(Team::parse(text), None, "{text}");
        }
    }

    #[test]
    fn teams_need_two_different_players() {
        assert!(Team::new("HIDRO", ["", ""]).validate().is_err());
        assert!(Team::new("", ["Pop", "Rus"]).validate().is_ok());
        assert!(Team::new("", ["", ""]).validate().is_err());
        assert!(Team::new("HIDRO", ["Pop", ""]).validate().is_err());
        assert!(Team::new("HIDRO", ["Pop", "pop"]).validate().is_err());

        let teams = [["Pop", "Rus"], ["Ana", "POP"]].map(|players| Team::new("", players));
        assert!(check_teams(&teams).is_err());
        assert!(check_teams(&teams[..1]).is_ok());
    }
}
