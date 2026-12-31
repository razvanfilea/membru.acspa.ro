use crate::tournament::{Match, Tournament};
use itertools::Itertools;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entrant {
    pub player: i64,
    pub group_no: i64,
    /// The place in the group, only entrants of the same tier can trade places
    pub tier: usize,
}

/// Seed numbers from the top to the bottom of the bracket, so the best two only meet in the final
fn seed_order(size: usize) -> Vec<usize> {
    let mut seeds = vec![0];
    while seeds.len() < size {
        let total = seeds.len() * 2;
        seeds = seeds
            .iter()
            .flat_map(|&seed| [seed, total - 1 - seed])
            .collect();
    }
    seeds
}

/// Higher the earlier players of the same group can meet again
pub fn rematch_cost(slots: &[Option<Entrant>]) -> u64 {
    let rounds = slots.len().ilog2();
    let mut cost = 0;
    for (i, a) in slots.iter().enumerate() {
        for (j, b) in slots.iter().enumerate().skip(i + 1) {
            if let (Some(a), Some(b)) = (a, b)
                && a.group_no == b.group_no
            {
                cost += 8u64.pow(rounds - 1 - (i ^ j).ilog2());
            }
        }
    }
    cost
}

/// The first round's slots, `None` is a bye. The best entrants get the byes.
pub fn place_in_bracket(entrants: &[Entrant]) -> Vec<Option<Entrant>> {
    let size = entrants.len().max(2).next_power_of_two();
    let mut slots: Vec<Option<Entrant>> = seed_order(size)
        .into_iter()
        .map(|seed| entrants.get(seed).copied())
        .collect();

    // Entrants of the same tier trade places as long as that keeps the ones of a group further
    // apart. With three groups a single trade isn't always enough, so two at once are tried too.
    let trades: Vec<(usize, usize)> = (0..size)
        .array_combinations()
        .map(|[i, j]| (i, j))
        .filter(|&(i, j)| match (slots[i], slots[j]) {
            (Some(a), Some(b)) => a.tier > 0 && a.tier == b.tier,
            _ => false,
        })
        .collect();
    let mut cost = rematch_cost(&slots);
    loop {
        let single = trades.iter().map(|&trade| vec![trade]);
        let double = trades
            .iter()
            .array_combinations()
            .map(|[&first, &second]| vec![first, second]);
        let better = single.chain(double).find_map(|trades| {
            let mut traded = slots.clone();
            for (i, j) in trades {
                traded.swap(i, j);
            }
            let traded_cost = rematch_cost(&traded);
            (traded_cost < cost).then_some((traded, traded_cost))
        });
        match better {
            Some(better) => (slots, cost) = better,
            None => return slots,
        }
    }
}

/// Builds all the rounds, with the players that have a bye already in the second one
pub fn build_bracket(slots: &[Option<i64>], third_place: bool, bracket_b: bool) -> Vec<Match> {
    let rounds = i64::from(slots.len().ilog2());
    let empty = |round, position| Match {
        id: 0,
        group_no: None,
        round,
        position,
        player_a: None,
        player_b: None,
        score_a: None,
        score_b: None,
        walkover: false,
        bracket_b,
    };

    let mut matches: Vec<Match> = (0..rounds)
        .flat_map(|round| (0..1 << (rounds - 1 - round)).map(move |position| (round, position)))
        .map(|(round, position)| empty(round, position))
        .collect();
    for (m, players) in matches.iter_mut().zip(slots.chunks(2)) {
        m.player_a = players[0];
        m.player_b = players[1];
    }
    if third_place && slots.iter().flatten().count() >= 4 {
        matches.push(empty(rounds - 1, 1));
    }

    advance(&mut matches);
    matches
}

/// Sets or clears a score, and moves the players of the bracket matches that depend on it
pub fn set_score(matches: &mut [Match], index: usize, score: Option<(i64, i64)>, walkover: bool) {
    (matches[index].score_a, matches[index].score_b) = score.unzip();
    matches[index].walkover = walkover;
    if matches[index].group_no.is_none() {
        advance(matches);
    }
}

fn is_same_bracket(a: &Match, b: &Match) -> bool {
    a.group_no.is_none() && b.group_no.is_none() && a.bracket_b == b.bracket_b
}

/// The round of the final in the bracket of this match
fn last_round(matches: &[Match], m: &Match) -> i64 {
    let bracket = matches.iter().filter(|other| is_same_bracket(m, other));
    bracket.map(|m| m.round).max().unwrap_or(0)
}

fn is_third_place(matches: &[Match], m: &Match) -> bool {
    m.group_no.is_none() && m.position == 1 && m.round == last_round(matches, m)
}

/// The matches that send their players to the seats of this one
fn feeders<'a>(matches: &'a [Match], m: &Match) -> [Option<&'a Match>; 2] {
    let first = if is_third_place(matches, m) {
        0
    } else {
        m.position * 2
    };
    [first, first + 1].map(|position| {
        matches.iter().find(|other| {
            is_same_bracket(m, other) && other.round + 1 == m.round && other.position == position
        })
    })
}

/// Whether nobody will ever take a seat of this match: the opponent of a bye, or the one that would
/// have come from a match that wasn't played
pub fn has_closed_seat(matches: &[Match], m: &Match) -> bool {
    if m.group_no.is_some() {
        return false;
    }
    let sends_nobody = |feeder: Option<&Match>| {
        let Some(feeder) = feeder else { return true };
        let unplayed = feeder.score() == Some((0, 0));
        if is_third_place(matches, m) {
            // Someone that goes through without an opponent leaves no loser
            unplayed || has_closed_seat(matches, feeder)
        } else {
            unplayed || is_void(matches, feeder)
        }
    };
    let [a, b] = feeders(matches, m);
    (m.player_a.is_none() && sends_nobody(a)) || (m.player_b.is_none() && sends_nobody(b))
}

/// Neither player will ever come
pub fn is_void(matches: &[Match], m: &Match) -> bool {
    if m.group_no.is_some() || m.player_a.is_some() || m.player_b.is_some() {
        return false;
    }
    let is_third_place = is_third_place(matches, m);
    feeders(matches, m).iter().all(|feeder| {
        feeder.is_none_or(|feeder| {
            feeder.score() == Some((0, 0))
                || is_void(matches, feeder)
                || (is_third_place && has_closed_seat(matches, feeder))
        })
    })
}

/// The one that goes through, also without playing when there is no opponent
fn bracket_winner(matches: &[Match], m: &Match) -> Option<i64> {
    if has_closed_seat(matches, m) {
        m.player_a.or(m.player_b)
    } else {
        m.winner()
    }
}

/// Seats the winners in the next rounds, and the losers of the semifinals in the match for the
/// third place. A match whose players change loses its score.
fn advance(matches: &mut [Match]) {
    // A round is filled after the one before it
    let bracket = matches.iter().filter(|m| m.group_no.is_none());
    let last_round = bracket.map(|m| m.round).max().unwrap_or(0);
    for round in 1..=last_round {
        for index in 0..matches.len() {
            let m = &matches[index];
            if m.group_no.is_some() || m.round != round {
                continue;
            }
            let is_third_place = is_third_place(matches, m);
            let [a, b] = feeders(matches, m).map(|feeder| {
                let feeder = feeder?;
                if is_third_place {
                    feeder.loser()
                } else {
                    bracket_winner(matches, feeder)
                }
            });
            let m = &mut matches[index];
            if (m.player_a, m.player_b) != (a, b) {
                (m.player_a, m.player_b) = (a, b);
                (m.score_a, m.score_b) = (None, None);
                m.walkover = false;
            }
        }
    }
}

impl Tournament {
    pub fn has_bracket(&self) -> bool {
        self.matches.iter().any(|m| m.group_no.is_none())
    }

    pub fn has_bracket_b(&self) -> bool {
        self.matches.iter().any(|m| m.bracket_b)
    }

    /// The rounds until the end of the bracket, with the one of this match. The final has 1.
    pub fn rounds_left(&self, m: &Match) -> i64 {
        last_round(&self.matches, m) - m.round + 1
    }

    pub fn is_third_place(&self, m: &Match) -> bool {
        is_third_place(&self.matches, m)
    }

    /// Someone goes through without an opponent
    pub fn is_bye(&self, m: &Match) -> bool {
        has_closed_seat(&self.matches, m) && !self.is_void(m)
    }

    /// Nobody plays this match, because the ones before it weren't played
    pub fn is_void(&self, m: &Match) -> bool {
        is_void(&self.matches, m)
    }

    /// Whether a later match, that would lose its result if this one's winner changed, was played
    pub fn has_later_result(&self, current: &Match) -> bool {
        self.matches.iter().any(|m| {
            is_same_bracket(m, current)
                && m.round > current.round
                && (m.position == current.position >> (m.round - current.round)
                    || self.is_third_place(m))
                && m.score().is_some()
        })
    }

    /// The first players of a group, that go to the bracket
    pub fn qualified(&self, group_no: i64) -> Vec<i64> {
        self.entrants()
            .into_iter()
            .filter(|entrant| entrant.group_no == group_no)
            .map(|entrant| entrant.player)
            .collect()
    }

    /// The winners of the groups, then the ones on the second places and so on
    pub fn entrants(&self) -> Vec<Entrant> {
        let mut entrants = self.ranked_entrants();
        entrants.retain(|entrant| entrant.tier < self.draw.qualifiers as usize);
        entrants
    }

    /// The ones for the bracket B, that didn't qualify and are still in the tournament
    pub fn entrants_b(&self) -> Vec<Entrant> {
        let mut entrants = self.ranked_entrants();
        entrants.retain(|entrant| entrant.tier >= self.draw.qualifiers as usize);
        entrants
    }

    pub fn can_make_bracket_b(&self) -> bool {
        self.draw.qualifiers > 0
            && !self.has_bracket_b()
            && (0..self.group_count()).all(|group_no| self.is_group_complete(group_no))
            && self.entrants_b().len() >= 2
    }

    /// Everyone that can play in a bracket, by the place in the group
    fn ranked_entrants(&self) -> Vec<Entrant> {
        let mut entrants: Vec<Entrant> = (0..self.group_count())
            .flat_map(|group_no| {
                self.standings(group_no)
                    .into_iter()
                    .map(|row| row.player)
                    .filter(|&player| self.can_qualify(player))
                    .enumerate()
                    .map(move |(tier, player)| Entrant {
                        player,
                        group_no,
                        tier,
                    })
            })
            .collect();
        entrants.sort_by_key(|entrant| (entrant.tier, entrant.group_no));
        entrants
    }

    pub fn eliminated_by(&self, player: i64) -> Option<i64> {
        self.matches
            .iter()
            .find(|m| m.group_no.is_none() && m.loser() == Some(player))
            .and_then(Match::winner)
    }

    /// How far a player got, higher is better. Everyone in the bracket A is before the ones in B.
    pub fn bracket_level(&self, player: i64) -> Option<(bool, i64)> {
        const FINALS: i64 = 100;

        let last = self
            .matches
            .iter()
            .filter(|m| m.group_no.is_none() && m.has_player(player))
            .max_by_key(|m| m.round)?;
        let is_a = !last.bracket_b;
        if last.round < last_round(&self.matches, last) {
            return Some((is_a, last.round));
        }
        let won = i64::from(bracket_winner(&self.matches, last) == Some(player));
        let is_final = i64::from(!self.is_third_place(last));
        Some((is_a, FINALS + won + 2 * is_final))
    }
}
