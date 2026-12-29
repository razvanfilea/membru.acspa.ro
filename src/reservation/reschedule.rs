use crate::model::day_structure::DayStructure;
use crate::model::location::Location;
use sqlx::{SqliteConnection, query};
use time::Date;
use tracing::info;

/// Updates the reservations and the hour restrictions of a day after its tournament changed.
/// The tournament's move along with it, and the ones in slots that no longer exist are deleted.
pub async fn reschedule_day(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    old: &DayStructure,
    new: &DayStructure,
) -> sqlx::Result<()> {
    let new_tournament = new.slots.iter().find(|slot| slot.is_tournament);
    let mut tournament_move = None;

    for slot in &old.slots {
        let hour = slot.hour();
        if !slot.is_tournament {
            if !new.slots.contains(slot) {
                delete_hour(tx, location, date, hour).await?;
            }
        } else if let Some(target) = new_tournament {
            tournament_move = Some((hour, target.hour()));
        } else {
            delete_hour(tx, location, date, hour).await?;
        }
    }

    // Last, after the slots it now overlaps were cleared
    if let Some((from, to)) = tournament_move
        && from != to
    {
        move_hour(tx, location, date, from, to).await?;
    }

    Ok(())
}

async fn delete_hour(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    hour: u8,
) -> sqlx::Result<()> {
    let deleted = query!(
        "delete from reservations where date = $1 and hour = $2 and location = $3",
        date,
        hour,
        location.id
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    query!(
        "delete from restrictions where date = $1 and hour = $2 and location = $3",
        date,
        hour,
        location.id
    )
    .execute(&mut *tx)
    .await?;

    info!("Slot on {date} hour {hour} was removed, along with {deleted} reservations");
    Ok(())
}

async fn move_hour(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    from: u8,
    to: u8,
) -> sqlx::Result<()> {
    let moved = query!(
        "update reservations set hour = $4 where date = $1 and hour = $2 and location = $3",
        date,
        from,
        location.id,
        to
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();

    query!(
        "update restrictions set hour = $4 where date = $1 and hour = $2 and location = $3",
        date,
        from,
        location.id,
        to
    )
    .execute(&mut *tx)
    .await?;

    info!("{moved} reservations on {date} were moved from hour {from} to {to}");
    Ok(())
}
