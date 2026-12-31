use super::bracket::{Entrant, build_bracket, place_in_bracket, rematch_cost, set_score};
use super::draw::{round_robin, snake_group};
use super::standings::group_standings;
use super::*;
use crate::http::error::HttpResult;
use itertools::Itertools;
use sqlx::SqlitePool;
use std::collections::HashSet;
use time::macros::date;

const DAY: Date = date!(2024 - 07 - 11);

fn group_match(a: i64, b: i64, score: (i64, i64)) -> Match {
    Match {
        id: 0,
        group_no: Some(0),
        round: 0,
        position: 0,
        player_a: Some(a),
        player_b: Some(b),
        score_a: Some(score.0),
        score_b: Some(score.1),
        walkover: false,
        bracket_b: false,
    }
}

fn order(players: &[i64], matches: &[Match]) -> Vec<i64> {
    group_standings(players, &matches.iter().collect_vec())
        .iter()
        .map(|row| row.player)
        .collect()
}

#[test]
fn everyone_plays_everyone_once() {
    for players in 2..=16 {
        let rounds = round_robin(players);
        for round in &rounds {
            assert!(round.iter().flat_map(|(a, b)| [a, b]).all_unique());
        }
        let pairs: HashSet<_> = rounds.iter().flatten().collect();
        assert_eq!(pairs.len(), players * (players - 1) / 2);
        assert_eq!(rounds.iter().flatten().count(), pairs.len());
    }
}

#[test]
fn groups_are_filled_back_and_forth() {
    let groups: Vec<_> = (0..8).map(|index| snake_group(index, 3)).collect();
    assert_eq!(groups, [0, 1, 2, 2, 1, 0, 0, 1]);
}

#[test]
fn ties_are_broken_by_direct_matches_then_sets_then_seed() {
    let direct = [
        group_match(1, 2, (1, 3)),
        group_match(1, 3, (3, 0)),
        group_match(2, 3, (3, 0)),
    ];
    assert_eq!(order(&[1, 2, 3], &direct), [2, 1, 3]);

    let circle = [
        group_match(1, 2, (3, 2)),
        group_match(2, 3, (3, 0)),
        group_match(3, 1, (3, 1)),
    ];
    // 1 and 3 have the same set difference, and 3 won their match
    assert_eq!(order(&[1, 2, 3], &circle), [2, 3, 1]);

    let equal = [
        group_match(1, 2, (3, 1)),
        group_match(2, 3, (3, 1)),
        group_match(3, 1, (3, 1)),
    ];
    assert_eq!(order(&[3, 1, 2], &equal), [3, 1, 2]);
}

#[test]
fn ties_follow_the_rules_of_the_club() {
    // Group 2 of the club's tournament from 2026-08-09, where 1, 3 and 5 have four wins. Between
    // them 1 and 5 have the set difference +1 and +1, and 5 has the better ratio.
    let played = [
        group_match(1, 2, (3, 1)),
        group_match(1, 3, (2, 3)),
        group_match(1, 4, (3, 2)),
        group_match(1, 5, (3, 1)),
        group_match(1, 6, (3, 0)),
        group_match(2, 3, (1, 3)),
        group_match(2, 4, (3, 2)),
        group_match(2, 5, (2, 3)),
        group_match(2, 6, (3, 0)),
        group_match(3, 4, (3, 1)),
        group_match(3, 5, (0, 3)),
        group_match(3, 6, (3, 0)),
        group_match(4, 5, (0, 3)),
        group_match(4, 6, (3, 0)),
        group_match(5, 6, (3, 0)),
    ];
    assert_eq!(order(&[1, 2, 3, 4, 5, 6], &played), [1, 5, 3, 2, 4, 6]);

    // The tied players didn't play each other, so their sets in the whole group decide
    let unplayed = [
        group_match(1, 2, (0, 0)),
        group_match(1, 3, (3, 2)),
        group_match(2, 3, (3, 0)),
    ];
    assert_eq!(order(&[1, 2, 3], &unplayed), [2, 1, 3]);

    // A match lost by walkover is worth the same as a played one
    let mut walkover = [
        group_match(1, 2, (3, 0)),
        group_match(1, 3, (0, 3)),
        group_match(2, 3, (3, 0)),
    ];
    walkover[1].walkover = true;
    assert_eq!(order(&[1, 2, 3], &walkover), [1, 2, 3]);
}

#[test]
fn larger_ties_keep_the_sets_against_everyone_tied() {
    // The club's tournament from 2026-10-11, with the scores of each player against the next ones.
    // 1, 2, 3, 5 and 7 have five wins. 5 and 7 both have the set difference -1 between the five, and
    // 7 won their match.
    let scores: [&[(i64, i64)]; 9] = [
        &[
            (3, 0),
            (3, 2),
            (3, 1),
            (3, 0),
            (3, 0),
            (3, 0),
            (3, 0),
            (3, 0),
            (0, 3),
        ],
        &[
            (3, 1),
            (0, 3),
            (0, 3),
            (2, 3),
            (3, 1),
            (3, 1),
            (3, 2),
            (3, 1),
        ],
        &[(3, 2), (2, 3), (3, 1), (3, 2), (3, 1), (3, 1), (0, 3)],
        &[(3, 1), (2, 3), (3, 2), (1, 3), (3, 2), (3, 2)],
        &[(3, 1), (3, 1), (2, 3), (3, 0), (3, 1)],
        &[(3, 2), (2, 3), (3, 0), (3, 1)],
        &[(3, 2), (3, 0), (1, 3)],
        &[(3, 0), (3, 0)],
        &[(1, 3)],
    ];
    let played = (0..)
        .zip(scores)
        .flat_map(|(a, row)| {
            (a + 1..)
                .zip(row)
                .map(move |(b, &score)| group_match(a, b, score))
        })
        .collect_vec();
    let players = (0..10).collect_vec();
    assert_eq!(order(&players, &played), [0, 4, 2, 1, 7, 5, 3, 9, 6, 8]);
}

fn entrants(groups: i64, qualifiers: usize) -> Vec<Entrant> {
    (0..qualifiers)
        .flat_map(|tier| {
            (0..groups).map(move |group_no| Entrant {
                player: group_no * 10 + tier as i64,
                group_no,
                tier,
            })
        })
        .collect()
}

#[test]
fn players_of_a_group_meet_again_late_in_the_bracket() {
    for groups in 2..=8 {
        let slots = place_in_bracket(&entrants(groups, 2));
        let (top, bottom) = slots.split_at(slots.len() / 2);
        for half in [top, bottom] {
            assert!(half.iter().flatten().map(|e| e.group_no).all_unique());
        }
    }
    // The sizes the club plays
    for (groups, qualifiers) in [(2, 4), (3, 4), (3, 5)] {
        for pair in place_in_bracket(&entrants(groups, qualifiers)).chunks(2) {
            assert!(pair.iter().flatten().map(|e| e.group_no).all_unique());
        }
    }
}

#[test]
fn three_groups_are_kept_as_far_apart_as_in_the_scheme_of_the_club() {
    for (qualifiers, best) in [(2, 3), (3, 30), (4, 60), (5, 282)] {
        let slots = place_in_bracket(&entrants(3, qualifiers));
        assert_eq!(rematch_cost(&slots), best);
    }
}

#[test]
fn byes_go_through_and_changed_winners_clear_later_results() {
    let slots = [
        Some(1),
        None,
        Some(4),
        Some(5),
        Some(2),
        None,
        Some(3),
        None,
    ];
    let mut m = build_bracket(&slots, true, false);
    let set = |m: &mut Vec<Match>, index, score| set_score(m, index, Some(score), false);
    assert_eq!(m.len(), 8);
    assert_eq!(m[4].player_a, Some(1));
    assert_eq!((m[5].player_a, m[5].player_b), (Some(2), Some(3)));

    set(&mut m, 1, (3, 0));
    assert_eq!(m[4].player_b, Some(4));
    set(&mut m, 4, (3, 1));
    set(&mut m, 5, (3, 1));
    assert_eq!((m[6].player_a, m[6].player_b), (Some(1), Some(2)));
    assert_eq!((m[7].player_a, m[7].player_b), (Some(4), Some(3)));
    set(&mut m, 6, (3, 1));
    set(&mut m, 7, (3, 1));

    set(&mut m, 4, (3, 2));
    assert!(m[6].score().is_some() && m[7].score().is_some());

    set(&mut m, 1, (0, 3));
    assert_eq!(m[4].player_b, Some(5));
    assert!([4, 6, 7].iter().all(|&i| m[i].score().is_none()));
    assert_eq!((m[6].player_a, m[6].player_b), (None, Some(2)));
    assert!(m[5].score().is_some());
}

fn tournament(matches: Vec<Match>) -> Tournament {
    let ids = matches.iter().flat_map(|m| [m.player_a, m.player_b]);
    Tournament {
        players: ids
            .flatten()
            .unique()
            .sorted()
            .map(|id| Player {
                id,
                user_id: None,
                name: format!("P{id}"),
                group_no: 0,
                withdrawn: false,
                tie_order: None,
            })
            .collect(),
        draw: Draw {
            best_of: 5,
            qualifiers: 8,
            third_place: true,
        },
        matches,
    }
}

#[test]
fn nobody_goes_through_after_an_unplayed_bracket_match() {
    let slots = [1, 8, 4, 5, 2, 7, 3, 6].map(Some);
    let mut t = tournament(build_bracket(&slots, true, false));
    let set =
        |t: &mut Tournament, index, score| set_score(&mut t.matches, index, Some(score), false);

    // 4 goes through the semifinal without playing, so the third place has nobody from there
    set(&mut t, 0, (0, 0));
    assert_eq!(t.progress(), (1, 6));
    set(&mut t, 1, (3, 0));
    assert!(t.is_bye(&t.matches[4]));
    assert_eq!(t.matches[6].player_a, Some(4));
    set(&mut t, 2, (3, 0));
    set(&mut t, 3, (3, 0));
    set(&mut t, 5, (3, 0));
    assert_eq!(t.matches[7].player_b, Some(3));
    assert!(t.is_bye(&t.matches[7]));
    assert_eq!(t.progress(), (5, 6));
    set(&mut t, 6, (0, 3));
    assert!(t.has_later_result(&t.matches[0]));
    // 5 lost to the second, 7 to the winner and 6 to the third. 1 and 8 share the last place.
    let ranking = [
        (1, 2),
        (2, 4),
        (3, 3),
        (4, 7),
        (5, 5),
        (6, 6),
        (7, 1),
        (7, 8),
    ];
    assert_eq!(t.ranking(), ranking);

    // A corrected score brings back the semifinal
    set(&mut t, 0, (3, 1));
    assert_eq!(
        (t.matches[4].player_a, t.matches[4].player_b),
        (Some(1), Some(4))
    );
    assert_eq!((t.matches[6].player_a, t.matches[6].score()), (None, None));
    assert_eq!(t.progress(), (5, 8));
}

#[test]
fn matches_after_two_unplayed_ones_are_not_played() {
    let slots = [1, 8, 4, 5, 2, 7, 3, 6].map(Some);
    let mut t = tournament(build_bracket(&slots, true, false));
    for (index, score) in [(0, (0, 0)), (1, (0, 0)), (2, (3, 0)), (3, (3, 0))] {
        set_score(&mut t.matches, index, Some(score), false);
    }
    assert!(t.is_void(&t.matches[4]));
    assert_eq!(t.progress(), (4, 5));
    set_score(&mut t.matches, 5, Some((3, 0)), false);
    assert_eq!(t.progress(), (5, 5));
    assert!(t.is_bye(&t.matches[6]));
    assert_eq!(t.ranking()[..2], [(1, 2), (2, 3)]);

    // Nobody wins a final that wasn't played
    let mut t = tournament(build_bracket(&[Some(1), Some(2)], false, false));
    set_score(&mut t.matches, 0, Some((0, 0)), false);
    assert_eq!(t.ranking(), [(1, 1), (1, 2)]);
}

fn new_draw(players: usize) -> NewDraw {
    NewDraw {
        players: (1..=players)
            .map(|i| NewPlayer {
                name: format!("P{i}"),
                user_id: None,
                partner_id: None,
            })
            .collect(),
        best_of: 5,
        groups: 1,
        qualifiers: 0,
        third_place: false,
    }
}

/// Two groups, with the first two of each in the bracket
fn with_bracket(players: usize) -> NewDraw {
    NewDraw {
        groups: 2,
        qualifiers: 2,
        ..new_draw(players)
    }
}

async fn record(
    conn: &mut SqliteConnection,
    m: &Match,
    result: Option<MatchResult>,
) -> HttpResult<()> {
    let players = (m.player_a.unwrap(), m.player_b.unwrap());
    record_result(conn, DAY, m.id, players, m.result(), result).await
}

async fn setup(pool: &SqlitePool) -> sqlx::Result<()> {
    sqlx::query(
        "insert into alternative_days (date, type, slots_start_hour, slot_duration, slots_per_day)
         values ($1, 'turneu', 18, 3, 1)",
    )
    .bind(DAY)
    .execute(pool)
    .await?;
    Ok(())
}

async fn drawn(conn: &mut SqliteConnection) -> Tournament {
    Tournament::fetch(conn, DAY).await.unwrap().unwrap()
}

/// The better seed wins every match that can be played
async fn play_all(conn: &mut SqliteConnection) {
    loop {
        let t = drawn(conn).await;
        let Some(m) = t
            .matches
            .iter()
            .find(|m| m.score().is_none() && m.player_a.is_some() && m.player_b.is_some())
        else {
            return;
        };
        let result = if m.player_a < m.player_b {
            MatchResult::Score(3, 1)
        } else {
            MatchResult::Score(1, 3)
        };
        record(conn, m, Some(result)).await.unwrap();
    }
}

fn ranked(t: &Tournament) -> Vec<(usize, &str)> {
    t.ranking()
        .into_iter()
        .map(|(place, id)| (place, t.player_name(id)))
        .collect()
}

#[sqlx::test]
async fn a_group_is_played_until_the_final_ranking(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, new_draw(4), 0).await.unwrap();

    let t = drawn(&mut conn).await;
    assert_eq!(t.progress(), (0, 6));
    assert!(t.ranking().is_empty());

    let first = &t.matches[0];
    for invalid in [(3, 3), (2, 1), (4, 0), (3, -1)] {
        let result = Some(MatchResult::Score(invalid.0, invalid.1));
        assert!(record(&mut conn, first, result).await.is_err());
    }
    play_all(&mut conn).await;
    let t = drawn(&mut conn).await;
    assert_eq!(ranked(&t), [(1, "P1"), (2, "P2"), (3, "P3"), (4, "P4")]);

    // Another admin entered results since the draw page was opened
    assert!(create_draw(&mut conn, DAY, new_draw(4), 5).await.is_err());
    create_draw(&mut conn, DAY, new_draw(4), 6).await.unwrap();
    assert_eq!(drawn(&mut conn).await.progress(), (0, 6));
    // The matches of the old draw don't come back under the same ids
    assert!(record(&mut conn, first, None).await.is_err());

    sqlx::query("delete from alternative_days where date = $1")
        .bind(DAY)
        .execute(&mut *conn)
        .await?;
    let left: i64 = sqlx::query_scalar(
        "select (select count(*) from tournament_matches) + (select count(*) from tournament_players)",
    )
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

#[sqlx::test]
async fn a_result_changed_by_someone_else_is_kept(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, new_draw(2), 0).await.unwrap();
    let unplayed = drawn(&mut conn).await.matches[0].clone();

    let walkover = Some(MatchResult::Walkover { to_a: false });
    let score = Some(MatchResult::Score(3, 1));
    record(&mut conn, &unplayed, walkover).await.unwrap();
    assert!(record(&mut conn, &unplayed, score).await.is_err());
    let t = drawn(&mut conn).await;
    assert_eq!(t.matches[0].result(), walkover);
    let wins: Vec<i64> = t.standings(0).iter().map(|row| row.won).collect();
    assert_eq!(wins, [1, 0]);

    record(&mut conn, &t.matches[0], score).await.unwrap();
    assert_eq!(drawn(&mut conn).await.matches[0].result(), score);
    Ok(())
}

#[sqlx::test]
async fn groups_are_followed_by_a_bracket(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, with_bracket(8), 0)
        .await
        .unwrap();
    assert_eq!(drawn(&mut conn).await.progress(), (0, 12));
    assert!(generate_bracket(&mut conn, DAY).await.is_err());

    play_all(&mut conn).await;
    let t = drawn(&mut conn).await;
    assert!(t.ranking().is_empty());
    generate_bracket(&mut conn, DAY).await.unwrap();
    assert!(generate_bracket(&mut conn, DAY).await.is_err());

    play_all(&mut conn).await;
    let t = drawn(&mut conn).await;
    assert_eq!(t.progress(), (15, 15));
    // P3 lost to the winner, P5 and P6 did the same in their groups, and so did P7 and P8
    assert_eq!(
        ranked(&t)[..4],
        [(1, "P1"), (2, "P2"), (3, "P3"), (4, "P4")]
    );
    let places: Vec<usize> = t.ranking().iter().map(|&(place, _)| place).collect();
    assert_eq!(places, [1, 2, 3, 4, 5, 5, 7, 7]);

    // A group score can still be corrected, if the same players qualify on the same places
    let m = t.group_matches(0).next().unwrap();
    let corrected = if m.score_a > m.score_b {
        (3, 2)
    } else {
        (2, 3)
    };
    let score = |(a, b)| Some(MatchResult::Score(a, b));
    record(&mut conn, m, score(corrected)).await.unwrap();
    let t = drawn(&mut conn).await;
    assert_eq!(t.progress(), (15, 15));

    let first = t.standings(0)[0].player;
    let second = t.standings(0)[1].player;
    let decisive = t
        .group_matches(0)
        .find(|m| m.has_player(first) && m.has_player(second))
        .unwrap();
    let reversed = if decisive.score_a > decisive.score_b {
        (0, 3)
    } else {
        (3, 0)
    };
    assert!(record(&mut conn, decisive, score(reversed)).await.is_err());
    clear_bracket(&mut conn, DAY).await?;
    record(&mut conn, decisive, score(reversed)).await.unwrap();
    assert_eq!(drawn(&mut conn).await.progress(), (12, 12));
    Ok(())
}

#[sqlx::test]
async fn losing_to_a_better_player_counts_more_than_the_wins(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, with_bracket(4), 0)
        .await
        .unwrap();
    play_all(&mut conn).await;
    generate_bracket(&mut conn, DAY).await.unwrap();

    // P1 won the group, but loses to P3, who loses the final to P2
    let t = drawn(&mut conn).await;
    let (p1, p3) = (player_id(&t, "P1"), player_id(&t, "P3"));
    let semifinal = t
        .matches
        .iter()
        .find(|m| m.group_no.is_none() && m.has_player(p1) && m.has_player(p3))
        .unwrap();
    let score = if semifinal.player_a == Some(p3) {
        (3, 0)
    } else {
        (0, 3)
    };
    let result = Some(MatchResult::Score(score.0, score.1));
    record(&mut conn, semifinal, result).await.unwrap();
    play_all(&mut conn).await;

    let t = drawn(&mut conn).await;
    assert!(t.wins(p1) > t.wins(player_id(&t, "P4")));
    assert_eq!(ranked(&t), [(1, "P2"), (2, "P3"), (3, "P4"), (4, "P1")]);
    Ok(())
}

fn player_id(t: &Tournament, name: &str) -> i64 {
    t.players.iter().find(|p| p.name == name).unwrap().id
}

#[sqlx::test]
async fn withdrawn_players_lose_what_is_left_and_are_replaced(
    pool: SqlitePool,
) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, with_bracket(8), 0)
        .await
        .unwrap();
    let t = drawn(&mut conn).await;
    let (p1, p4) = (player_id(&t, "P1"), player_id(&t, "P4"));

    // P1 wins a match and leaves
    let m = t.matches.iter().find(|m| m.has_player(p1)).unwrap();
    let won = if m.player_a == Some(p1) {
        MatchResult::Score(3, 0)
    } else {
        MatchResult::Score(0, 3)
    };
    record(&mut conn, m, Some(won)).await.unwrap();
    set_withdrawn(&mut conn, DAY, p1, true).await.unwrap();
    let t = drawn(&mut conn).await;
    let standings = t.standings(0);
    let row = standings.iter().find(|row| row.player == p1).unwrap();
    assert_eq!((row.won, row.lost), (1, 2));

    // Someone that comes back plays their matches
    set_withdrawn(&mut conn, DAY, p4, true).await.unwrap();
    assert_ne!(drawn(&mut conn).await.progress(), t.progress());
    set_withdrawn(&mut conn, DAY, p4, false).await.unwrap();
    assert_eq!(drawn(&mut conn).await.progress(), t.progress());

    play_all(&mut conn).await;
    let p2 = player_id(&t, "P2");
    set_withdrawn(&mut conn, DAY, p2, true).await.unwrap();
    generate_bracket(&mut conn, DAY).await.unwrap();
    let t = drawn(&mut conn).await;
    let qualified = t.qualified(0);
    assert!(!qualified.contains(&p1));
    // P2 won the group, so coming back would change who qualified
    assert!(set_withdrawn(&mut conn, DAY, p2, false).await.is_err());

    // Leaving during the bracket doesn't bring in the next one of the group
    set_withdrawn(&mut conn, DAY, qualified[0], true)
        .await
        .unwrap();
    let t = drawn(&mut conn).await;
    assert_eq!(t.qualified(0), qualified);
    let lost = t
        .matches
        .iter()
        .find(|m| m.loser() == Some(qualified[0]) && m.group_no.is_none());
    assert!(lost.unwrap().walkover);

    // Someone goes through even if everyone leaves
    for player in &t.players {
        set_withdrawn(&mut conn, DAY, player.id, true)
            .await
            .unwrap();
    }
    assert_eq!(drawn(&mut conn).await.progress(), (15, 15));
    Ok(())
}

#[sqlx::test]
async fn late_players_play_everyone_in_the_group(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, with_bracket(8), 0)
        .await
        .unwrap();
    let t = drawn(&mut conn).await;
    let result = Some(MatchResult::Score(3, 0));
    record(&mut conn, &t.matches[0], result).await.unwrap();
    set_withdrawn(&mut conn, DAY, player_id(&t, "P2"), true)
        .await
        .unwrap();

    let late = |name: &str| NewPlayer {
        name: name.to_string(),
        user_id: None,
        partner_id: None,
    };
    assert!(add_player(&mut conn, DAY, 1, late("p3")).await.is_err());
    assert!(add_player(&mut conn, DAY, 2, late("P9")).await.is_err());
    add_player(&mut conn, DAY, 1, late("P9")).await.unwrap();
    let t = drawn(&mut conn).await;
    let p9 = player_id(&t, "P9");
    // The first result, and the four of P2
    assert_eq!(t.progress(), (5, 16));
    assert_eq!(t.wins(p9), 1);

    play_all(&mut conn).await;
    generate_bracket(&mut conn, DAY).await.unwrap();
    assert!(add_player(&mut conn, DAY, 1, late("P10")).await.is_err());
    Ok(())
}

#[sqlx::test]
async fn an_admin_can_order_the_players_with_the_same_wins(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, new_draw(3), 0).await.unwrap();

    // Everyone wins a match with the same score, so the seed decides
    let t = drawn(&mut conn).await;
    let ids = [1, 2, 3].map(|i| player_id(&t, &format!("P{i}")));
    for m in &t.matches {
        let a_won = [(ids[0], ids[1]), (ids[1], ids[2]), (ids[2], ids[0])]
            .contains(&(m.player_a.unwrap(), m.player_b.unwrap()));
        let result = if a_won {
            MatchResult::Score(3, 1)
        } else {
            MatchResult::Score(1, 3)
        };
        record(&mut conn, m, Some(result)).await.unwrap();
    }
    let order = |t: Tournament| t.standings(0).iter().map(|row| row.player).collect_vec();
    assert_eq!(order(drawn(&mut conn).await), ids);

    move_up_in_tie(&mut conn, DAY, ids[2]).await.unwrap();
    move_up_in_tie(&mut conn, DAY, ids[2]).await.unwrap();
    let t = drawn(&mut conn).await;
    assert_eq!(order(t.clone()), [ids[2], ids[0], ids[1]]);

    // A changed result brings back the usual order
    record(&mut conn, &t.matches[0], None).await.unwrap();
    let t = drawn(&mut conn).await;
    assert!(t.players.iter().all(|player| player.tie_order.is_none()));
    Ok(())
}

#[sqlx::test]
async fn nobody_wins_a_match_that_was_not_played(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, with_bracket(4), 0)
        .await
        .unwrap();
    let unplayed = Some(MatchResult::Score(0, 0));

    let t = drawn(&mut conn).await;
    record(&mut conn, &t.matches[0], unplayed).await.unwrap();
    let t = drawn(&mut conn).await;
    let m = &t.matches[0];
    assert_eq!(m.result(), unplayed);
    assert_eq!((m.winner(), m.loser()), (None, None));
    assert_eq!(t.progress(), (1, 2));
    let standings = t.standings(m.group_no.unwrap());
    assert!(standings.iter().all(|row| (row.won, row.lost) == (0, 0)));

    play_all(&mut conn).await;
    generate_bracket(&mut conn, DAY).await.unwrap();
    let t = drawn(&mut conn).await;
    let semifinal = t.matches.iter().find(|m| m.group_no.is_none()).unwrap();
    record(&mut conn, semifinal, unplayed).await.unwrap();
    assert_eq!(
        drawn(&mut conn).await.matches.last().unwrap().player_a,
        None
    );
    Ok(())
}

#[sqlx::test]
async fn the_ones_that_did_not_qualify_play_in_bracket_b(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let draw = NewDraw {
        qualifiers: 4,
        third_place: true,
        ..with_bracket(11)
    };
    create_draw(&mut conn, DAY, draw, 0).await.unwrap();
    assert!(!drawn(&mut conn).await.can_make_bracket_b());
    play_all(&mut conn).await;
    assert!(generate_bracket_b(&mut conn, DAY).await.is_err());
    generate_bracket(&mut conn, DAY).await.unwrap();
    generate_bracket_b(&mut conn, DAY).await.unwrap();
    assert!(generate_bracket_b(&mut conn, DAY).await.is_err());

    // One group has two players here, and the bye keeps them apart
    let t = drawn(&mut conn).await;
    let b = t.matches.iter().filter(|m| m.bracket_b).collect_vec();
    assert_eq!(b.len(), 3);
    let semifinal = b.iter().find(|m| m.round == 0 && !t.is_bye(m)).unwrap();
    let groups = [semifinal.player_a, semifinal.player_b].map(|id| {
        t.players
            .iter()
            .find(|p| Some(p.id) == id)
            .unwrap()
            .group_no
    });
    assert_ne!(groups[0], groups[1]);
    assert_eq!((t.rounds_left(b[2]), t.is_third_place(b[2])), (1, false));

    play_all(&mut conn).await;
    let t = drawn(&mut conn).await;
    let ranking = ranked(&t);
    assert_eq!(ranking[..4], [(1, "P1"), (2, "P2"), (3, "P3"), (4, "P4")]);
    assert_eq!(ranking[8..], [(9, "P9"), (10, "P10"), (11, "P11")]);

    // The order of the last ones in a group can't change while they are in the bracket B
    let [p10, p11] = ["P10", "P11"].map(|name| player_id(&t, name));
    let m = t
        .group_matches(1)
        .find(|m| m.has_player(p10) && m.has_player(p11))
        .unwrap();
    let (a, b) = m.score().unwrap();
    let reversed = Some(MatchResult::Score(b, a));
    assert!(record(&mut conn, m, reversed).await.is_err());

    clear_bracket_b(&mut conn, DAY).await?;
    let t = drawn(&mut conn).await;
    assert!(t.has_bracket() && !t.has_bracket_b());
    assert_eq!(t.ranking().len(), 11);
    record(&mut conn, m, reversed).await.unwrap();
    generate_bracket_b(&mut conn, DAY).await.unwrap();
    clear_bracket(&mut conn, DAY).await?;
    assert!(!drawn(&mut conn).await.has_bracket_b());
    Ok(())
}

#[sqlx::test]
async fn withdrawn_players_are_not_in_bracket_b(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    create_draw(&mut conn, DAY, with_bracket(8), 0)
        .await
        .unwrap();
    play_all(&mut conn).await;
    generate_bracket(&mut conn, DAY).await.unwrap();
    let t = drawn(&mut conn).await;
    let out = t.entrants_b();
    assert_eq!(out.len(), 4);

    // Someone that didn't qualify can change their mind until the bracket B is made
    let player = out[0].player;
    for withdrawn in [true, false, true] {
        set_withdrawn(&mut conn, DAY, player, withdrawn)
            .await
            .unwrap();
    }
    generate_bracket_b(&mut conn, DAY).await.unwrap();
    let t = drawn(&mut conn).await;
    assert!(
        !t.matches
            .iter()
            .any(|m| m.bracket_b && m.has_player(player))
    );
    assert!(set_withdrawn(&mut conn, DAY, player, false).await.is_err());

    // Leaving during the bracket B loses the match there
    let other = out[1].player;
    set_withdrawn(&mut conn, DAY, other, true).await.unwrap();
    let t = drawn(&mut conn).await;
    assert_eq!(t.entrants_b().len(), 3);
    play_all(&mut conn).await;
    assert_eq!(drawn(&mut conn).await.ranking().last().unwrap().1, player);
    Ok(())
}

#[test]
fn results_are_parsed_back() {
    for text in ["3-1", "0-3", "0-0", "wo-a", "wo-b"] {
        assert_eq!(MatchResult::parse(text).unwrap().to_string(), text);
    }
    assert!(
        ["", "3", "a-b", "wo-c"]
            .iter()
            .all(|text| MatchResult::parse(text).is_none())
    );
}

#[test]
fn invalid_draws_are_rejected() {
    assert!(new_draw(16).validate().is_ok());
    assert!(new_draw(17).validate().is_err());
    assert!(new_draw(1).validate().is_err());
    assert!(with_bracket(4).validate().is_ok());
    assert!(with_bracket(3).validate().is_err());
    let without_bracket = NewDraw {
        qualifiers: 0,
        ..with_bracket(8)
    };
    assert!(without_bracket.validate().is_err());
    let mut duplicate = new_draw(4);
    duplicate.players[3].name = "p1".to_string();
    assert!(duplicate.validate().is_err());
}

#[sqlx::test]
async fn deleting_a_member_removes_their_name(pool: SqlitePool) -> sqlx::Result<()> {
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let user_id: i64 = sqlx::query_scalar("select id from users limit 1")
        .fetch_one(&mut *conn)
        .await?;
    let mut draw = new_draw(3);
    draw.players[0].user_id = Some(user_id);
    draw.players[2].partner_id = Some(user_id);
    create_draw(&mut conn, DAY, draw, 0).await.unwrap();

    sqlx::query("update users set is_deleted = true where id = $1")
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
    let t = drawn(&mut conn).await;
    assert_eq!(t.players[0].name, "Deleted User");
    assert_eq!(t.players[1].name, "P2");
    assert_eq!(t.players[2].name, "Deleted User");
    Ok(())
}
