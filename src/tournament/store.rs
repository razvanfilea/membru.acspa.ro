use crate::http::error::{HttpResult, OrBail, bail};
use crate::tournament::bracket::{Entrant, build_bracket, place_in_bracket, set_score};
use crate::tournament::draw::{
    MAX_GROUP_SIZE, NewDraw, NewPlayer, round_robin, snake_group, validate_name,
};
use crate::tournament::{Match, MatchResult, Tournament};
use sqlx::{SqliteConnection, query};
use time::Date;

/// Replaces the tournament's draw. `known_results` is how many results the admin agreed to lose.
pub async fn create_draw(
    tx: &mut SqliteConnection,
    date: Date,
    new: NewDraw,
    known_results: usize,
) -> HttpResult<()> {
    new.validate().map_err(bail)?;

    if let Some(old) = Tournament::fetch(tx, date).await?
        && old.progress().0 > known_results
    {
        return Err(bail(
            "Între timp au fost introduse rezultate noi, reîncarcă pagina",
        ));
    }
    delete_draw(tx, date).await?;

    let qualifiers = new.qualifiers as i64;
    query!(
        "insert into tournament_draws (date, best_of, qualifiers, third_place) values ($1, $2, $3, $4)",
        date,
        new.best_of,
        qualifiers,
        new.third_place
    )
    .execute(&mut *tx)
    .await?;

    let mut groups: Vec<Vec<i64>> = vec![Vec::new(); new.groups];
    for (index, player) in new.players.iter().enumerate() {
        let seed = index as i64;
        let group = snake_group(index, new.groups);
        let group_no = group as i64;
        let id = query!(
            "insert into tournament_players (date, user_id, partner_id, name, seed, group_no) values ($1, $2, $3, $4, $5, $6)",
            date,
            player.user_id,
            player.partner_id,
            player.name,
            seed,
            group_no
        )
        .execute(&mut *tx)
        .await?
        .last_insert_rowid();
        groups[group].push(id);
    }
    for (group_no, group) in (0..).zip(groups) {
        insert_group_matches(tx, date, group_no, &group).await?;
    }
    Ok(())
}

async fn insert_group_matches(
    tx: &mut SqliteConnection,
    date: Date,
    group_no: i64,
    players: &[i64],
) -> sqlx::Result<()> {
    for (round, pairs) in (0..).zip(round_robin(players.len())) {
        for (position, (a, b)) in (0..).zip(pairs) {
            let m = Match {
                id: 0,
                group_no: Some(group_no),
                round,
                position,
                player_a: Some(players[a]),
                player_b: Some(players[b]),
                score_a: None,
                score_b: None,
                walkover: false,
                bracket_b: false,
            };
            insert_match(tx, date, &m).await?;
        }
    }
    Ok(())
}

async fn insert_match(tx: &mut SqliteConnection, date: Date, m: &Match) -> sqlx::Result<()> {
    query!(
        "insert into tournament_matches (date, group_no, round, position, player_a, player_b, bracket_b)
         values ($1, $2, $3, $4, $5, $6, $7)",
        date,
        m.group_no,
        m.round,
        m.position,
        m.player_a,
        m.player_b,
        m.bracket_b
    )
    .execute(tx)
    .await?;
    Ok(())
}

pub async fn delete_draw(tx: &mut SqliteConnection, date: Date) -> sqlx::Result<()> {
    query!("delete from tournament_draws where date = $1", date)
        .execute(tx)
        .await?;
    Ok(())
}

/// Fills the bracket with the first players of each group
pub async fn generate_bracket(tx: &mut SqliteConnection, date: Date) -> HttpResult<()> {
    let tournament = fetch_drawn(tx, date).await?;
    if !tournament.awaits_bracket() {
        return Err(bail("Tabloul a fost deja făcut"));
    }
    if !(0..tournament.group_count()).all(|group_no| tournament.is_group_complete(group_no)) {
        return Err(bail("Mai sunt meciuri de jucat în grupe"));
    }

    let third_place = tournament.draw.third_place;
    insert_bracket(tx, date, &tournament.entrants(), third_place, false).await?;
    Ok(())
}

/// Makes the bracket of the players that didn't qualify, next to the main one
pub async fn generate_bracket_b(tx: &mut SqliteConnection, date: Date) -> HttpResult<()> {
    let tournament = fetch_drawn(tx, date).await?;
    if !tournament.has_bracket() {
        return Err(bail("Tabloul B se face după tabloul A"));
    }
    if tournament.has_bracket_b() {
        return Err(bail("Tabloul B a fost deja făcut"));
    }
    if !tournament.can_make_bracket_b() {
        return Err(bail(
            "Pentru tabloul B sunt necesari cel puțin 2 participanți necalificați",
        ));
    }
    insert_bracket(tx, date, &tournament.entrants_b(), false, true).await?;
    Ok(())
}

async fn insert_bracket(
    tx: &mut SqliteConnection,
    date: Date,
    entrants: &[Entrant],
    third_place: bool,
    bracket_b: bool,
) -> sqlx::Result<()> {
    let slots: Vec<Option<i64>> = place_in_bracket(entrants)
        .into_iter()
        .map(|entrant| entrant.map(|entrant| entrant.player))
        .collect();
    for m in build_bracket(&slots, third_place, bracket_b) {
        insert_match(tx, date, &m).await?;
    }
    Ok(())
}

pub async fn clear_bracket_b(tx: &mut SqliteConnection, date: Date) -> sqlx::Result<()> {
    query!(
        "delete from tournament_matches where date = $1 and bracket_b",
        date
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Goes back to the groups, so the bracket B is deleted too
pub async fn clear_bracket(tx: &mut SqliteConnection, date: Date) -> sqlx::Result<()> {
    query!(
        "delete from tournament_matches where date = $1 and group_no is null",
        date
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Sets or clears a result. `players` and `old` are what the admin saw, someone else may
/// have changed the match since.
pub async fn record_result(
    tx: &mut SqliteConnection,
    date: Date,
    match_id: i64,
    players: (i64, i64),
    old: Option<MatchResult>,
    result: Option<MatchResult>,
) -> HttpResult<()> {
    let mut tournament = fetch_drawn(tx, date).await?;
    let index = tournament
        .matches
        .iter()
        .position(|m| m.id == match_id)
        .or_bail("Meciul nu mai există, reîncarcă pagina")?;
    let current = &tournament.matches[index];

    if current.player_a != Some(players.0) || current.player_b != Some(players.1) {
        return Err(bail(
            "Participanții meciului s-au schimbat între timp, scorul nu a fost salvat",
        ));
    }
    if current.result() != old {
        return Err(bail(
            "Rezultatul meciului a fost schimbat între timp de altcineva. Verifică-l și încearcă din nou.",
        ));
    }

    let sets = tournament.sets_to_win();
    let score = match result {
        None => None,
        Some(MatchResult::Walkover { to_a: true }) => Some((sets, 0)),
        Some(MatchResult::Walkover { to_a: false }) => Some((0, sets)),
        Some(MatchResult::Score(0, 0)) => Some((0, 0)),
        Some(MatchResult::Score(a, b)) => {
            if a.max(b) != sets || !(0..sets).contains(&a.min(b)) {
                return Err(bail("Scorul este invalid"));
            }
            Some((a, b))
        }
    };
    let walkover = matches!(result, Some(MatchResult::Walkover { .. }));

    let old_matches = tournament.matches.clone();
    let entrants = tournament.entrants();
    let entrants_b = tournament.entrants_b();
    set_score(&mut tournament.matches, index, score, walkover);
    tournament.award_withdrawn();
    if tournament.has_bracket() && tournament.entrants() != entrants {
        return Err(bail(
            "Rezultatul schimbă locurile de calificare. Șterge întâi tabloul, apoi corectează-l.",
        ));
    }
    if tournament.has_bracket_b() && tournament.entrants_b() != entrants_b {
        return Err(bail(
            "Rezultatul schimbă ordinea celor de pe tabloul B. Șterge întâi tabloul B, apoi corectează-l.",
        ));
    }
    save_matches(tx, &old_matches, &tournament.matches).await?;

    // The order chosen for a tie may not be right anymore
    if !tournament.has_bracket() {
        let group_no = tournament.matches[index].group_no;
        query!(
            "update tournament_players set tie_order = null where date = $1 and group_no = $2",
            date,
            group_no
        )
        .execute(tx)
        .await?;
    }
    Ok(())
}

/// Adds someone that came late, with a match against everyone in the group
pub async fn add_player(
    tx: &mut SqliteConnection,
    date: Date,
    group_no: i64,
    player: NewPlayer,
) -> HttpResult<()> {
    let mut tournament = fetch_drawn(tx, date).await?;
    if tournament.has_bracket() {
        return Err(bail("Șterge tabloul înainte de a adăuga un participant"));
    }
    if player.name.is_empty() {
        return Err(bail("Scrie numele participantului"));
    }
    validate_name(
        &player.name,
        tournament.players.iter().map(|p| p.name.as_str()),
    )
    .map_err(bail)?;

    let opponents: Vec<i64> = tournament.group_players(group_no).map(|p| p.id).collect();
    if opponents.is_empty() {
        return Err(bail("Grupa nu există"));
    }
    if opponents.len() >= MAX_GROUP_SIZE {
        return Err(bail(format!(
            "O grupă poate avea cel mult {MAX_GROUP_SIZE} participanți"
        )));
    }

    let seed = tournament.players.len() as i64;
    let id = query!(
        "insert into tournament_players (date, user_id, partner_id, name, seed, group_no) values ($1, $2, $3, $4, $5, $6)",
        date,
        player.user_id,
        player.partner_id,
        player.name,
        seed,
        group_no
    )
    .execute(&mut *tx)
    .await?
    .last_insert_rowid();

    // One in each of the next rounds, so the matches aren't all in a row
    let unplayed = tournament
        .group_matches(group_no)
        .filter(|m| m.score().is_none());
    let first_round = unplayed.map(|m| m.round).min().unwrap_or(0);
    for (round, opponent) in (first_round..).zip(&opponents) {
        let m = Match {
            id: 0,
            group_no: Some(group_no),
            round,
            position: seed,
            player_a: Some(*opponent),
            player_b: Some(id),
            score_a: None,
            score_b: None,
            walkover: false,
            bracket_b: false,
        };
        insert_match(tx, date, &m).await?;
    }

    // The ones that withdrew lose this match too
    tournament = fetch_drawn(tx, date).await?;
    let old_matches = tournament.matches.clone();
    tournament.award_withdrawn();
    save_matches(tx, &old_matches, &tournament.matches).await?;
    Ok(())
}

pub async fn set_withdrawn(
    tx: &mut SqliteConnection,
    date: Date,
    player_id: i64,
    withdrawn: bool,
) -> HttpResult<()> {
    let mut tournament = fetch_drawn(tx, date).await?;
    let old_matches = tournament.matches.clone();
    tournament
        .set_withdrawn(player_id, withdrawn)
        .map_err(bail)?;
    query!(
        "update tournament_players set withdrawn = $3 where id = $1 and date = $2",
        player_id,
        date,
        withdrawn
    )
    .execute(&mut *tx)
    .await?;
    save_matches(tx, &old_matches, &tournament.matches).await?;
    Ok(())
}

/// Moves a player before the previous one with the same wins
pub async fn move_up_in_tie(
    tx: &mut SqliteConnection,
    date: Date,
    player_id: i64,
) -> HttpResult<()> {
    let tournament = fetch_drawn(tx, date).await?;
    if tournament.has_bracket() {
        return Err(bail("Șterge tabloul înainte de a schimba ordinea"));
    }
    let tied = (0..tournament.group_count())
        .flat_map(|group_no| tournament.ties(group_no))
        .find(|tied| tied.iter().any(|row| row.player == player_id))
        .or_bail("Participantul nu mai este la egalitate, reîncarcă pagina")?;

    let mut order: Vec<i64> = tied.iter().map(|row| row.player).collect();
    if let Some(index @ 1..) = order.iter().position(|&id| id == player_id) {
        order.swap(index - 1, index);
    }
    for (place, id) in (0i64..).zip(order) {
        query!(
            "update tournament_players set tie_order = $2 where id = $1",
            id,
            place
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Writes the matches that are different from the `old` ones
async fn save_matches(tx: &mut SqliteConnection, old: &[Match], new: &[Match]) -> sqlx::Result<()> {
    for (m, _) in new.iter().zip(old).filter(|(new, old)| new != old) {
        query!(
            "update tournament_matches
             set player_a = $2, player_b = $3, score_a = $4, score_b = $5, walkover = $6 where id = $1",
            m.id,
            m.player_a,
            m.player_b,
            m.score_a,
            m.score_b,
            m.walkover
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn fetch_drawn(tx: &mut SqliteConnection, date: Date) -> HttpResult<Tournament> {
    Tournament::fetch(tx, date)
        .await?
        .or_bail("Turneul nu a fost tras la sorți")
}
