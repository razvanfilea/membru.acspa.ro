use crate::model::day_structure::{DayStructure, Slot};
use crate::model::location::Location;
use sqlx::{SqliteConnection, query, query_scalar};
use time::Date;
use tracing::info;

/// The slots of `old` whose reservations have no place in `new`. A tournament that only moved keeps its own.
fn removed_slots<'a>(
    old: &'a DayStructure,
    new: &'a DayStructure,
) -> impl Iterator<Item = &'a Slot> {
    old.slots.iter().filter(|slot| {
        if slot.is_tournament() {
            new.tournament().is_none()
        } else {
            !new.slots.contains(slot)
        }
    })
}

/// How many reservations [`reschedule_day`] would delete from each slot, without the empty slots
pub async fn count_deleted_reservations<'a>(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    old: &'a DayStructure,
    new: &'a DayStructure,
) -> sqlx::Result<Vec<(&'a Slot, i64)>> {
    let mut deleted = Vec::new();

    for slot in removed_slots(old, new) {
        let hour = slot.hour();
        let count = query_scalar!(
            "select count(*) from reservations
            where date = $1 and hour = $2 and location = $3 and cancelled = false",
            date,
            hour,
            location.id
        )
        .fetch_one(&mut *tx)
        .await?;

        if count > 0 {
            deleted.push((slot, count));
        }
    }

    Ok(deleted)
}

/// Updates the reservations and the hour restrictions of a day after its tournament changed.
/// The tournament's move along with it, and the ones in slots that no longer exist are deleted.
pub async fn reschedule_day(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    old: &DayStructure,
    new: &DayStructure,
) -> sqlx::Result<()> {
    for slot in removed_slots(old, new) {
        delete_hour(tx, location, date, slot.hour()).await?;
    }

    // Last, after the slots it now overlaps were cleared
    if let (Some(from), Some(to)) = (old.tournament(), new.tournament())
        && from.hour() != to.hour()
    {
        move_hour(tx, location, date, from.hour(), to.hour()).await?;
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
