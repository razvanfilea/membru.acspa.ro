use crate::model::day_structure::DayStructure;
use crate::model::location::Location;
use crate::model::role::UserRole;
use crate::model::user::User;
use crate::model::user_reservation::ReservationsCount;
use crate::reservation::{Referral, ReservationError, ReservationResult, ReservationSuccess};
use crate::tournament::Team;
use sqlx::{SqliteConnection, query_scalar};
use time::{Date, OffsetDateTime};

fn check_parameters_validity(
    now: OffsetDateTime,
    user: &User,
    selected_date: Date,
    selected_hour: u8,
) -> ReservationResult<()> {
    let now_date = now.date();
    let now_hour = now.time().hour();

    if selected_date < now_date {
        return Err(ReservationError::PastDate);
    }

    // The rest of the checks do not apply if the user has admin privileges
    if user.admin_panel_access {
        return Ok(());
    }

    if selected_date == now_date && now_hour >= selected_hour - 1 {
        return Err(ReservationError::BookingWindowClosed);
    }

    Ok(())
}

async fn check_reservation_already_exists(
    tx: &mut SqliteConnection,
    location: &Location,
    user: &User,
    date: Date,
    hour: u8,
    created_for: Option<&str>,
) -> ReservationResult<()> {
    let cancelled = query_scalar!(
        "select cancelled from reservations where
        location = $1 and date = $2 and hour = $3 and user_id = $4 and (created_for = $5 or ($5 is null and created_for is null))",
        location.id,
        date,
        hour,
        user.id,
        created_for
    )
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(cancelled) = cancelled {
        return Err(ReservationError::AlreadyExists { cancelled });
    }

    Ok(())
}

async fn check_restriction(
    tx: &mut SqliteConnection,
    location: &Location,
    date: Date,
    hour: u8,
) -> ReservationResult<()> {
    let message = query_scalar!(
        "select message from restrictions where location = $1 and date = $2 and (hour = $3 or hour is null)",
        location.id,
        date,
        hour
    )
    .fetch_optional(&mut *tx)
    .await?;

    if let Some(message) = message {
        return Err(ReservationError::Restriction(message));
    }

    Ok(())
}

pub async fn is_reservation_possible(
    tx: &mut SqliteConnection,
    location: &Location,
    now: OffsetDateTime,
    user: &User,
    selected_date: Date,
    selected_hour: u8,
    referral: Option<Referral<'_>>,
) -> ReservationResult {
    let day_structure = DayStructure::fetch_or_default(&mut *tx, selected_date, location).await?;

    let slot = day_structure
        .slot_at(selected_hour)
        .ok_or(ReservationError::InvalidHour)?;

    check_parameters_validity(now, user, selected_date, selected_hour)?;

    let is_team = referral.is_some_and(|r| Team::parse(r.created_for).is_some());
    if day_structure.is_for_teams(selected_hour) && !is_team {
        return Err(ReservationError::TeamsOnly);
    }

    check_reservation_already_exists(
        &mut *tx,
        location,
        user,
        selected_date,
        selected_hour,
        referral.map(|r| r.created_for),
    )
    .await?;

    check_restriction(&mut *tx, location, selected_date, selected_hour).await?;

    let role = UserRole::fetch_by_user_id(&mut *tx, user.id).await?;

    let slot_reservations =
        ReservationsCount::fetch_for_slot(&mut *tx, location, selected_date, selected_hour).await?;
    let total_reservations = slot_reservations.member + slot_reservations.guest;

    let capacity = slot.capacity.unwrap_or(location.slot_capacity);

    let user_reservations_count =
        ReservationsCount::fetch_user_week(&mut *tx, user, selected_date).await?;

    // Attempt to create a normal reservation
    if (referral.is_none() && user_reservations_count.member < role.reservations)
        || referral.is_some_and(|r| r.is_special)
    {
        return Ok(if total_reservations < capacity {
            ReservationSuccess::Reservation {
                deletes_guest: false,
            }
        } else if slot_reservations.member < capacity {
            ReservationSuccess::Reservation {
                deletes_guest: true,
            }
        } else {
            ReservationSuccess::InWaiting { as_guest: false }
        });
    }

    // Otherwise try to create a guest reservation
    if (referral.is_none() && user_reservations_count.guest < role.guest_reservations)
        || referral.is_some_and(|r| !r.is_special)
    {
        return Ok(if total_reservations < capacity {
            ReservationSuccess::Guest
        } else {
            ReservationSuccess::InWaiting { as_guest: true }
        });
    }

    Err(ReservationError::NoMoreReservations)
}
