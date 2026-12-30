use super::import::{find_file_url, parse_rows};
use super::{Mp, MpPlayer, MpRanking};
use crate::model::user::UserDetails;
use calamine::Data;

fn ranking(players: &[(&str, &str)]) -> MpRanking {
    let players = (0..).zip(players).map(|(id, (name, county))| MpPlayer {
        id,
        name: name.to_string(),
        town: String::new(),
        county: county.to_string(),
        mp: 20.0,
    });
    MpRanking::new(players.collect())
}

fn find(ranking: &MpRanking, name: &str) -> Option<i64> {
    ranking.find(name).map(|player| player.id)
}

#[test]
fn names_match_in_any_order_and_without_diacritics() {
    let ranking = ranking(&[("Talmaciu Florin", "SB"), ("Rosu Ioan", "CJ")]);
    assert_eq!(find(&ranking, "Florin TĂLMACIU"), Some(0));
    assert_eq!(find(&ranking, " Ioan  Roșu"), Some(1));
    assert_eq!(find(&ranking, "Florin"), None);
    assert_eq!(find(&ranking, ""), None);
}

#[test]
fn players_from_the_home_county_are_preferred() {
    let ranking = ranking(&[
        ("Popa Bogdan", "B"),
        ("Popa Bogdan", "SB"),
        ("Popa Radu", "B"),
        ("Popa Radu", "CJ"),
    ]);
    assert_eq!(find(&ranking, "Bogdan Popa"), Some(1));
    assert_eq!(find(&ranking, "Radu Popa"), None);
}

#[test]
fn a_part_of_the_name_is_enough_in_the_home_county() {
    let ranking = ranking(&[
        ("Filea Adonis", "SB"),
        ("Suciu Florin", "SB"),
        ("Pop Ana", "CJ"),
        ("Rus Dan Ion", "SB"),
        ("Rus Dan Emil", "SB"),
    ]);
    assert_eq!(find(&ranking, "Gheorghe-Adonis FILEA"), Some(0));
    assert_eq!(find(&ranking, "Ana Maria Pop"), None);
    assert_eq!(find(&ranking, "Dan Rus"), None);
    assert_eq!(
        find(&ranking, "Pionierii Patriei: Suciu Florin - Bine Dănuț"),
        None
    );
}

#[test]
fn manual_mp_is_used_only_outside_the_ranking() {
    let ranking = ranking(&[("Filea Adonis", "SB")]);
    let find = |name: &str, manual_mp| {
        ranking.find_member(&UserDetails {
            name: name.to_string(),
            manual_mp,
            ..Default::default()
        })
    };
    assert_eq!(find("Ana Pop", Some(4.4)), Some(Mp::Manual(4.4)));
    assert_eq!(find("Ana Pop", None), None);
    assert!(matches!(
        find("Adonis Filea", Some(4.4)),
        Some(Mp::Ranked(_))
    ));
}

#[test]
fn the_link_to_the_file_is_found() {
    let page = r#"<a href="cls">x</a><a href="Files/xcls_2027-ian.xlsm"><img src="x.png"></a>"#;
    assert_eq!(
        find_file_url(page).as_deref(),
        Some("https://amatur.ro/tenisdemasa/Files/xcls_2027-ian.xlsm")
    );
    assert_eq!(find_file_url(r#"<a href="cls">x</a>"#), None);
}

#[test]
fn columns_are_found_by_their_header() {
    let text = |text: &str| Data::String(text.to_string());
    let header = ["MP", "Nume_si_prenume", "Localitate", "Jud", "IDJ"].map(text);
    let player = [
        Data::Float(43.43),
        text("Beschiu Daniel "),
        text("Sibiu"),
        text("SB"),
        Data::Float(123.0),
    ];
    let empty = [const { Data::Empty }; 5];

    let rows = [&header[..], &player[..], &empty[..]];
    let players = parse_rows(rows.into_iter()).unwrap();
    assert_eq!(
        players,
        [MpPlayer {
            id: 123,
            name: "Beschiu Daniel".to_string(),
            town: "Sibiu".to_string(),
            county: "SB".to_string(),
            mp: 43.43,
        }]
    );
    assert!(parse_rows([&header[1..]].into_iter()).is_err());
}
