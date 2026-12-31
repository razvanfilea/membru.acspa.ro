use crate::tournament::Tournament;
use std::cmp::Reverse;

impl Tournament {
    /// Everyone's final place, best first, once the last match was played. After a bracket come
    /// first the ones that got further, then the ones that lost to a better player, then the
    /// ones whose match wasn't played. The bracket B gives the places after the bracket A. Those
    /// that aren't in a bracket are ordered by wins and by the place in the group, and share the
    /// place when they are equal.
    pub fn ranking(&self) -> Vec<(usize, i64)> {
        let (played, total) = self.progress();
        if played < total || self.awaits_bracket() {
            return Vec::new();
        }

        let mut players: Vec<_> = (0..self.group_count())
            .flat_map(|group_no| (1..).zip(self.standings(group_no)))
            .map(|(group_place, row)| (self.bracket_level(row.player), group_place, row.player))
            .collect();
        players.sort_by_key(|&(level, ..)| Reverse(level));

        let mut ranking: Vec<(usize, i64)> = Vec::new();
        for level in players.chunk_by(|a, b| a.0 == b.0) {
            let mut keys: Vec<_> = level
                .iter()
                .map(|&(bracket_level, group_place, player)| {
                    let lost_to = self.eliminated_by(player);
                    let lost_to = ranking.iter().find(|&&(_, id)| Some(id) == lost_to);
                    let key = match lost_to {
                        Some(&(place, _)) => (place, Reverse(0), 0),
                        // Out after a match that wasn't played, behind the ones that lost
                        None if bracket_level.is_some() => (usize::MAX, Reverse(0), 0),
                        // The place in a single group already includes the wins
                        None if !self.has_bracket() => (0, Reverse(0), group_place),
                        None => (0, Reverse(self.wins(player)), group_place),
                    };
                    (key, player)
                })
                .collect();
            keys.sort();
            let first = ranking.len() + 1;
            ranking.extend(keys.iter().map(|(key, player)| {
                let better = keys.iter().filter(|(other, _)| other < key).count();
                (first + better, *player)
            }));
        }
        ranking
    }

    pub fn wins(&self, player: i64) -> usize {
        self.matches
            .iter()
            .filter(|m| m.score().is_some() && m.winner() == Some(player))
            .count()
    }
}
