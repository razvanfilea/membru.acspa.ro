use serde::Deserialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, sqlx::Type, Deserialize)]
#[sqlx(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TournamentFormat {
    #[default]
    Singles,
    /// Doubles, the teams are signed up by an admin
    Teams,
    /// Doubles, everyone signs up alone and the teams are drawn
    DrawnTeams,
}

impl TournamentFormat {
    pub fn is_doubles(self) -> bool {
        self != Self::Singles
    }
}
