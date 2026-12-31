use crate::tournament::Match;
use std::cmp::Reverse;

#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    pub player: i64,
    pub won: i64,
    pub lost: i64,
    pub sets_won: i64,
    pub sets_lost: i64,
}

impl Standing {
    fn set_difference(&self) -> i64 {
        self.sets_won - self.sets_lost
    }
}

fn totals(players: &[i64], matches: &[&Match]) -> Vec<Standing> {
    players
        .iter()
        .map(|&player| {
            let mut row = Standing {
                player,
                won: 0,
                lost: 0,
                sets_won: 0,
                sets_lost: 0,
            };
            for m in matches {
                let Some((a, b)) = m.score() else { continue };
                let (own, other) = if m.player_a == Some(player) {
                    (a, b)
                } else if m.player_b == Some(player) {
                    (b, a)
                } else {
                    continue;
                };
                row.sets_won += own;
                row.sets_lost += other;
                if own > other {
                    row.won += 1;
                } else if own < other {
                    row.lost += 1;
                }
            }
            row
        })
        .collect()
}

/// Splits the players by `key`, best first. Players with the same key stay in seed order.
fn split_by(rows: &[Standing], key: impl Fn(&Standing) -> i64) -> Vec<Vec<i64>> {
    let mut sorted: Vec<&Standing> = rows.iter().collect();
    sorted.sort_by_key(|row| Reverse(key(row)));
    sorted
        .chunk_by(|a, b| key(a) == key(b))
        .map(|chunk| chunk.iter().map(|row| row.player).collect())
        .collect()
}

/// The results of some players between themselves
pub fn direct_standings(players: &[i64], matches: &[&Match]) -> Vec<Standing> {
    let is_tied = |player: Option<i64>| player.is_some_and(|player| players.contains(&player));
    let direct: Vec<&Match> = matches
        .iter()
        .copied()
        .filter(|m| is_tied(m.player_a) && is_tied(m.player_b))
        .collect();
    totals(players, &direct)
}

type Criterion = fn(&Standing) -> i64;

/// Ranks players with the same wins like the workbook of amatur.ro does: by the wins and the set
/// difference between them, then by the set difference and the won sets in the whole group. When
/// only two are left with the same values, their match decides. The seed decides last.
fn break_tie(tied: Vec<i64>, matches: &[&Match], group: &[Standing]) -> Vec<i64> {
    let direct = direct_standings(&tied, matches);
    let criteria: [(&[Standing], Criterion); 4] = [
        (&direct, |row| row.won),
        (&direct, Standing::set_difference),
        (group, Standing::set_difference),
        (group, |row| row.sets_won),
    ];

    let mut order = vec![tied];
    for (rows, key) in criteria {
        order = order
            .into_iter()
            .flat_map(|equal| {
                if let [a, b] = equal[..] {
                    let pair = split_by(&direct_standings(&[a, b], matches), |row| row.won);
                    if pair.len() == 2 {
                        return pair;
                    }
                }
                let rows: Vec<Standing> = rows
                    .iter()
                    .filter(|row| equal.contains(&row.player))
                    .cloned()
                    .collect();
                split_by(&rows, key)
            })
            .collect();
    }
    order.concat()
}

/// `players` are in seed order
pub fn group_standings(players: &[i64], matches: &[&Match]) -> Vec<Standing> {
    let rows = totals(players, matches);

    split_by(&rows, |row| row.won)
        .into_iter()
        .flat_map(|tied| break_tie(tied, matches, &rows))
        .filter_map(|player| rows.iter().find(|row| row.player == player).cloned())
        .collect()
}
