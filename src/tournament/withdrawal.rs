use crate::tournament::Tournament;
use crate::tournament::bracket::set_score;

impl Tournament {
    fn is_withdrawn(&self, id: i64) -> bool {
        self.players
            .iter()
            .any(|player| player.id == id && player.withdrawn)
    }

    fn is_in_bracket(&self, player: i64) -> bool {
        self.matches
            .iter()
            .any(|m| m.group_no.is_none() && m.has_player(player))
    }

    /// Withdrawn players give their place to the next ones, unless they left during the bracket
    pub fn can_qualify(&self, player: i64) -> bool {
        !self.is_withdrawn(player) || self.is_in_bracket(player)
    }

    /// The matches left of the players that withdrew are won by their opponents
    pub fn award_withdrawn(&mut self) {
        let sets = self.sets_to_win();
        while let Some((index, score)) = self.matches.iter().enumerate().find_map(|(index, m)| {
            let (Some(a), Some(b), None) = (m.player_a, m.player_b, m.score()) else {
                return None;
            };
            match (self.is_withdrawn(a), self.is_withdrawn(b)) {
                (false, false) => None,
                // Someone has to go through when both withdrew
                (_, true) => Some((index, (sets, 0))),
                (true, false) => Some((index, (0, sets))),
            }
        }) {
            set_score(&mut self.matches, index, Some(score), true);
        }
    }

    /// Withdraws a player, or takes them back together with the matches they lost without playing
    pub fn set_withdrawn(&mut self, player: i64, withdrawn: bool) -> Result<(), String> {
        let has_bracket = self.has_bracket();
        let is_outside = !withdrawn && has_bracket && !self.is_in_bracket(player);
        if is_outside && self.has_bracket_b() {
            return Err(
                "Șterge tabloul B înainte de a readuce participantul în turneu".to_string(),
            );
        }
        let entrants = self.entrants();

        if let Some(player) = self.players.iter_mut().find(|p| p.id == player) {
            player.withdrawn = withdrawn;
        }
        // Without a qualifying place they can still play in the bracket B
        if is_outside && self.entrants() != entrants {
            return Err("Șterge tabloul înainte de a readuce participantul în turneu".to_string());
        }
        if !withdrawn {
            for index in 0..self.matches.len() {
                let m = &self.matches[index];
                let is_settled = m.group_no.is_some() && has_bracket;
                if m.walkover && m.loser() == Some(player) && !is_settled {
                    set_score(&mut self.matches, index, None, false);
                }
            }
        }
        self.award_withdrawn();
        Ok(())
    }
}
