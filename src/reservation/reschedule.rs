use crate::model::day_structure::{DayStructure, Slot};
use crate::model::location::Location;
use sqlx::{SqliteConnection, query};
use time::Date;
use tracing::info;

/// Not a real hour, only used while two slots swap their hours
const TEMPORARY_HOUR: u8 = 100;

/// Where the reservations of `slot` go: the same slot in the new structure, if anything is left of it
fn find_target<'a>(slot: &Slot, new: &'a DayStructure) -> Option<&'a Slot> {
    let same_kind = || new.slots.iter().filter(|other| other.kind == slot.kind);
    same_kind()
        .find(|other| other.hour() == slot.hour())
        .or_else(|| same_kind().next())
}

/// Moves the reservations and the hour restrictions of a day after its structure changed.
/// The ones in slots that no longer exist are deleted.
pub async fn reschedule_day(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    old: &DayStructure,
    new: &DayStructure,
) -> sqlx::Result<()> {
    let mut moves = Vec::new();

    for slot in &old.slots {
        match find_target(slot, new) {
            Some(target) if target.hour() == slot.hour() => {}
            Some(target) => moves.push((slot.hour(), target)),
            None => delete_hour(tx, location, date, slot.hour()).await?,
        }
    }

    while !moves.is_empty() {
        // Only move into an hour that has already been vacated
        let free = moves
            .iter()
            .position(|(_, target)| !moves.iter().any(|(from, _)| *from == target.hour()));

        let Some(free) = free else {
            let from = moves[0].0;
            move_hour(tx, location, date, from, TEMPORARY_HOUR).await?;
            moves[0].0 = TEMPORARY_HOUR;
            continue;
        };

        let (from, target) = moves.swap_remove(free);
        move_hour(tx, location, date, from, target.hour()).await?;

        // Two parts of a split slot may have been joined back
        if !target.is_tournament() {
            let capacity = target.capacity.unwrap_or(location.slot_capacity);
            move_extra_to_waiting(tx, location, date, target.hour(), capacity).await?;
        }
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
    // Someone with a reservation in both slots keeps a single one
    query!(
        "delete from reservations as r where date = $1 and hour = $2 and location = $3
            and exists (select 1 from reservations o where o.date = r.date and o.hour = $4
                and o.location = r.location and o.user_id = r.user_id and o.created_for is r.created_for)",
        date,
        from,
        location.id,
        to
    )
    .execute(&mut *tx)
    .await?;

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
        "update or replace restrictions set hour = $4 where date = $1 and hour = $2 and location = $3",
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

async fn move_extra_to_waiting(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    hour: u8,
    capacity: i64,
) -> sqlx::Result<()> {
    query!(
        "update reservations set in_waiting = true where rowid in
            (select rowid from reservations
            where date = $1 and hour = $2 and location = $3 and in_waiting = false and cancelled = false
            order by as_guest, created_at limit -1 offset $4)",
        date,
        hour,
        location.id,
        capacity
    )
    .execute(tx)
    .await?;
    Ok(())
}
