use crate::model::day_structure::DayStructure;
use crate::model::location::Location;
use crate::model::user_reservation::UserReservation;
use sqlx::{SqliteConnection, SqliteExecutor, SqliteTransaction, query, query_scalar};
use time::{Date, OffsetDateTime};
use tracing::info;

/// A reservation can be cancelled until its slot starts, `start_minute` is the minute the slot starts at
pub fn is_cancellable_at(
    date: Date,
    hour: u8,
    start_minute: Option<i64>,
    now: OffsetDateTime,
) -> bool {
    let today = now.date();
    let slot_start = i64::from(hour) * 60 + start_minute.unwrap_or(0);
    let current = i64::from(now.hour()) * 60 + i64::from(now.minute());
    date > today || (date == today && slot_start > current)
}

pub async fn is_in_waiting(
    executor: impl SqliteExecutor<'_>,
    location: &Location,
    date: Date,
    hour: u8,
    user_id: i64,
) -> sqlx::Result<bool> {
    query_scalar!(
        r#"select exists(select 1 from reservations where date = $1 and hour = $2 and user_id = $3 and location = $4
            and created_for is null and cancelled = false and in_waiting = true) as "exists!: bool""#,
        date,
        hour,
        user_id,
        location.id
    )
    .fetch_one(executor)
    .await
}

pub async fn cancel_reservation(
    mut tx: SqliteTransaction<'_>,
    location: &Location,
    date: Date,
    hour: u8,
    user_id: i64,
    created_for: Option<&str>,
    cancelled_by: i64,
) -> sqlx::Result<bool> {
    let cancelled = cancel_reservation_in(
        &mut tx,
        location,
        date,
        hour,
        user_id,
        created_for,
        cancelled_by,
    )
    .await?;

    if cancelled {
        tx.commit().await?;
    }

    Ok(cancelled)
}

/// Same as [`cancel_reservation`], but runs inside the caller's transaction without committing it
async fn cancel_reservation_in(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    hour: u8,
    user_id: i64,
    created_for: Option<&str>,
    cancelled_by: i64,
) -> sqlx::Result<bool> {
    let rows = if let Some(created_for) = created_for {
        // Stamp the actor first so the delete trigger can record who removed the guest
        query!("update reservations set cancelled_by = $6
        where date = $1 and hour = $2 and user_id = $3 and location = $4 and created_for = $5",
            date, hour, user_id, location.id, created_for, cancelled_by)
            .execute(&mut *tx)
            .await?;

        query!("delete from reservations where date = $1 and hour = $2 and user_id = $3 and location = $4 and created_for = $5",
            date, hour, user_id, location.id, created_for)
            .execute(&mut *tx)
            .await?
    } else {
        query!("update reservations set cancelled = true, cancelled_by = $5
        where date = $1 and hour = $2 and user_id = $3 and location = $4 and created_for is null and cancelled = false",
            date, hour, user_id, location.id, cancelled_by)
            .execute(&mut *tx)
            .await?
    }.rows_affected();

    if rows != 1 {
        return Ok(false);
    }

    // Leaving the waiting list isn't final. The history already has the cancellation
    query!(
        "delete from reservations where date = $1 and hour = $2 and user_id = $3 and location = $4
            and created_for is null and cancelled = true and in_waiting = true",
        date,
        hour,
        user_id,
        location.id
    )
    .execute(&mut *tx)
    .await?;

    promote_waiting(tx, location, date, hour).await?;

    Ok(true)
}

/// Fills the free places of a slot from its waiting list
pub async fn promote_waiting(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    hour: u8,
) -> sqlx::Result<()> {
    let structure = DayStructure::fetch_or_default(&mut *tx, date, location).await?;
    let Some(slot) = structure.slot_at(hour) else {
        return Ok(());
    };
    let count = query_scalar!(
        "select count(*) from reservations where
            date = $1 and hour = $2 and location = $3 and cancelled = false and in_waiting = false",
        date,
        hour,
        location.id
    )
    .fetch_one(&mut *tx)
    .await?;
    let free = (slot.capacity - count).max(0);

    let promoted = query!(
        "update reservations set in_waiting = false where rowid in
            (select rowid from reservations where
                date = $1 and hour = $2 and location = $3 and cancelled = false and in_waiting = true
                order by as_guest, created_at limit $4)
        returning user_id, created_for",
        date,
        hour,
        location.id,
        free
    )
    .fetch_all(tx)
    .await?;

    for reservation in promoted {
        info!(
            "Reservation of user {} (created_for: {:?}) on {date} hour {hour} promoted from waiting list",
            reservation.user_id, reservation.created_for
        );
    }

    Ok(())
}

/// Removes the reservations of a user that haven't started yet, used when the user is deleted.
/// Each one is cancelled first, so the waiting list moves up and the history records who did it,
/// then the rows are deleted so they don't show up as cancelled.
/// Past and in-progress reservations are kept. Returns how many were cancelled.
pub async fn remove_upcoming_reservations(
    tx: &mut SqliteConnection,
    location: &Location,
    now: OffsetDateTime,
    user_id: i64,
    removed_by: i64,
) -> sqlx::Result<usize> {
    let upcoming = UserReservation::fetch_not_started(&mut *tx, user_id, now).await?;
    let mut cancelled = 0;

    for reservation in &upcoming {
        let hour = reservation.hour as u8;
        if !reservation.cancelled
            && cancel_reservation_in(
                tx,
                location,
                reservation.date,
                hour,
                user_id,
                reservation.created_for.as_deref(),
                removed_by,
            )
            .await?
        {
            cancelled += 1;
        }

        // Cancelled rows are skipped by the history delete trigger, so each keeps just its cancellation
        query!(
            "delete from reservations
             where user_id = $1 and location = $2 and date = $3 and hour = $4 and cancelled = true",
            user_id,
            location.id,
            reservation.date,
            hour
        )
        .execute(&mut *tx)
        .await?;
    }

    Ok(cancelled)
}
