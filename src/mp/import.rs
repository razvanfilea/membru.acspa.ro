use super::MpPlayer;
use calamine::{Data, DataType, Reader, Xlsx};
use sqlx::{SqlitePool, query};
use std::io::Cursor;
use std::time::Duration;
use tokio::task;
use tokio::time::interval;
use tracing::{error, info};
use ureq::Agent;
use ureq::http::StatusCode;
use ureq::http::header::{IF_MODIFIED_SINCE, LAST_MODIFIED};

const BASE_URL: &str = "https://amatur.ro/tenisdemasa/";
const PAGE_URL: &str = "https://amatur.ro/tenisdemasa/cls";
const CHECK_INTERVAL: Duration = Duration::from_hours(12);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// A shorter list means that the file isn't the complete ranking
const MIN_PLAYERS: usize = 1000;

/// The file the ranking was read from
#[derive(Debug, Clone)]
struct Source {
    url: String,
    last_modified: Option<String>,
}

pub async fn keep_updated(pool: SqlitePool) {
    let mut interval = interval(CHECK_INTERVAL);
    let mut source = None;
    loop {
        interval.tick().await;
        match update(&pool, &mut source).await {
            Ok(Some(count)) => info!("Imported the MP of {count} players"),
            Ok(None) => {}
            Err(e) => error!("Failed to update the MP ranking: {e}"),
        }
    }
}

/// Returns how many players were imported, `None` when the ranking didn't change
async fn update(pool: &SqlitePool, current: &mut Option<Source>) -> Result<Option<usize>, String> {
    let old = current.clone();
    let downloaded = task::spawn_blocking(move || download(old))
        .await
        .map_err(|e| e.to_string())??;
    let Some((source, players)) = downloaded else {
        return Ok(None);
    };

    replace_ranking(pool, &players)
        .await
        .map_err(|e| e.to_string())?;
    *current = Some(source);
    Ok(Some(players.len()))
}

fn download(old: Option<Source>) -> Result<Option<(Source, Vec<MpPlayer>)>, String> {
    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .build()
        .into();

    let page = agent
        .get(PAGE_URL)
        .call()
        .and_then(|mut response| response.body_mut().read_to_string())
        .map_err(|e| e.to_string())?;
    let url = find_file_url(&page).ok_or("the page has no link to the Excel file")?;

    let mut request = agent.get(&url);
    if let Some(last_modified) = old
        .filter(|old| old.url == url)
        .and_then(|old| old.last_modified)
    {
        request = request.header(IF_MODIFIED_SINCE, last_modified);
    }
    let mut response = request.call().map_err(|e| e.to_string())?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Ok(None);
    }

    let last_modified = response
        .headers()
        .get(LAST_MODIFIED)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let file = response
        .body_mut()
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    let players = parse_ranking(&file)?;
    if players.len() < MIN_PLAYERS {
        return Err(format!("the file has only {} players", players.len()));
    }
    Ok(Some((Source { url, last_modified }, players)))
}

/// The name of the file has the month in it
pub(super) fn find_file_url(page: &str) -> Option<String> {
    page.split("href=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .find(|link| {
            link.starts_with("Files/xcls_") && (link.ends_with(".xlsm") || link.ends_with(".xlsx"))
        })
        .map(|link| format!("{BASE_URL}{link}"))
}

fn parse_ranking(file: &[u8]) -> Result<Vec<MpPlayer>, String> {
    let mut workbook = Xlsx::new(Cursor::new(file)).map_err(|e| e.to_string())?;
    let sheet = workbook
        .worksheet_range_at(0)
        .ok_or("the file has no sheets")?
        .map_err(|e| e.to_string())?;
    parse_rows(sheet.rows())
}

pub(super) fn parse_rows<'a>(
    mut rows: impl Iterator<Item = &'a [Data]>,
) -> Result<Vec<MpPlayer>, String> {
    let header = rows.next().ok_or("the sheet is empty")?;
    let column = |name: &str| {
        header
            .iter()
            .position(|cell| cell.get_string() == Some(name))
            .ok_or_else(|| format!("the column {name} is missing"))
    };
    let (id, name, town, county, mp) = (
        column("IDJ")?,
        column("Nume_si_prenume")?,
        column("Localitate")?,
        column("Jud")?,
        column("MP")?,
    );
    let text = |cell: &Data| cell.as_string().unwrap_or_default().trim().to_string();

    Ok(rows
        .filter_map(|row| {
            Some(MpPlayer {
                id: row[id].as_i64()?,
                name: Some(text(&row[name])).filter(|name| !name.is_empty())?,
                town: text(&row[town]),
                county: text(&row[county]),
                mp: row[mp].as_f64()?,
            })
        })
        .collect())
}

async fn replace_ranking(pool: &SqlitePool, players: &[MpPlayer]) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    query!("delete from amatur_players")
        .execute(&mut *tx)
        .await?;
    for player in players {
        query!(
            "insert into amatur_players (id, name, town, county, mp) values ($1, $2, $3, $4, $5)",
            player.id,
            player.name,
            player.town,
            player.county,
            player.mp
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}
