use crate::http::AppState;
use crate::model::day_structure::{DayStructure, Slot};
use crate::model::restriction::Restriction;
use crate::model::user::User;
use crate::tournament::TournamentFormat;
use crate::utils::CssColor;
use itertools::{Either, Itertools};
use sqlx::{query, query_as};
use time::Date;

pub struct Reservation {
    pub rowid: i64,
    pub name: String,
    pub has_account: bool,
    pub color: CssColor,
    pub waiting: bool,
    pub as_guest: bool,

    pub user_id: i64,
    pub created_for: Option<String>,
    /// Who added the guest
    pub added_by: Option<String>,
}

/// The title, the note and the button of the dialog where users cancel their own reservation
pub fn cancel_texts(
    in_waiting: bool,
    is_tournament: bool,
) -> (&'static str, &'static str, &'static str) {
    if in_waiting {
        ("Ieși din așteptare?", "", "Ieși din așteptare")
    } else if is_tournament {
        (
            "Renunți la turneu?",
            "Nu te vei mai putea înscrie la acest turneu.",
            "Renunță la turneu",
        )
    } else {
        (
            "Anulezi rezervarea?",
            "Nu te vei mai putea înscrie la această oră.",
            "Anulează rezervarea",
        )
    }
}

pub struct Reservations {
    pub active: Vec<Reservation>,
    pub waiting: Vec<Reservation>,
    pub cancelled: Vec<Reservation>,
}

pub struct ReservationsSlot {
    pub slot: Slot,
    pub capacity: i64,
    pub reservations: Result<Reservations, String>,
    /// Set when a trainer blocked the hour
    pub trainer_id: Option<i64>,
}

impl ReservationsSlot {
    /// Whether the user signed up for this slot, even if they cancelled: they can't sign up again
    pub fn has_user(&self, user: &User) -> bool {
        self.reservations.as_ref().is_ok_and(|r| {
            [&r.active, &r.waiting, &r.cancelled]
                .into_iter()
                .flatten()
                .any(|res| res.has_account && res.user_id == user.id)
        })
    }

    pub fn own_reservation(&self, user: &User) -> Option<&Reservation> {
        let reservations = self.reservations.as_ref().ok()?;
        reservations
            .active
            .iter()
            .chain(&reservations.waiting)
            .find(|res| res.has_account && res.user_id == user.id)
    }

    pub fn is_full(&self) -> bool {
        self.reservations
            .as_ref()
            .is_ok_and(|r| r.active.len() as i64 >= self.capacity)
    }

    /// Whether a new reservation goes to the waiting list, same rules as `is_reservation_possible`:
    /// a member takes the place of a guest, unless they used up their own reservations
    pub fn joins_waiting(&self, has_member_reservations: bool) -> bool {
        let only_members = self
            .reservations
            .as_ref()
            .is_ok_and(|r| r.active.iter().all(|res| !res.as_guest));

        self.is_full() && (only_members || !has_member_reservations)
    }
}

pub struct ReservationHours {
    pub description: Option<String>,
    pub format: TournamentFormat,
    /// One restriction for the whole day, instead of one for each hour
    pub is_day_blocked: bool,
    pub hours: Vec<ReservationsSlot>,
}

impl ReservationHours {
    pub fn is_for_teams(&self, slot: &Slot) -> bool {
        slot.is_tournament && self.format == TournamentFormat::Teams
    }

    pub fn has_drawn_teams(&self, slot: &Slot) -> bool {
        slot.is_tournament && self.format == TournamentFormat::DrawnTeams
    }

    pub fn has_tournament(&self) -> bool {
        self.hours.iter().any(|hour| hour.slot.is_tournament)
    }

    pub async fn fetch(state: &AppState, date: Date) -> sqlx::Result<Self> {
        let day_structure =
            DayStructure::fetch_or_default(&state.read_pool, date, &state.location).await?;
        let mut tx = state.read_pool.begin().await?;
        let restrictions = query_as!(
            Restriction,
            "select hour, message, trainer_id from restrictions where date = $1 order by hour",
            date
        )
        .fetch_all(tx.as_mut())
        .await?;

        // Ordered by hour, so a whole day (null hour) restriction comes first
        if let Some(restriction) = restrictions.first().filter(|r| r.hour.is_none()) {
            return Ok(Self {
                hours: day_structure
                    .slots
                    .into_iter()
                    .map(|slot| ReservationsSlot {
                        capacity: slot.capacity.unwrap_or(state.location.slot_capacity),
                        slot,
                        reservations: Err(restriction.message.clone()),
                        trainer_id: None,
                    })
                    .collect(),
                description: day_structure.description,
                format: day_structure.format,
                is_day_blocked: true,
            });
        }

        // This specifically uses the idx_reservations_location_date_guest index
        let date_reservations = query!(
        r#"select coalesce(u.nickname, u.name) as "name!: String", r.rowid as "rowid!: i64", r.user_id, hour, as_guest, in_waiting, created_for, cancelled, ur.color as role_color
            from reservations r
            inner join users u on r.user_id = u.id
            inner join user_roles ur on u.role_id = ur.id
            where date = $1 and location = $2
            order by as_guest, created_at"#,
            date,
            state.location.id
        )
        .fetch_all(tx.as_mut())
        .await?;

        let hours = day_structure
            .slots
            .into_iter()
            .map(|slot| {
                let hour = slot.hour();
                let capacity = slot.capacity.unwrap_or(state.location.slot_capacity);

                if let Some(restriction) = restrictions
                    .iter()
                    .find(|restriction| restriction.hour == Some(hour as i64))
                {
                    return ReservationsSlot {
                        slot,
                        capacity,
                        reservations: Err(restriction.message.clone()),
                        trainer_id: restriction.trainer_id,
                    };
                }

                let (list, cancelled): (Vec<_>, Vec<_>) = date_reservations
                    .iter()
                    .filter(|record| record.hour as u8 == hour)
                    .partition_map(|record| {
                        let res = Reservation {
                            rowid: record.rowid,
                            name: record
                                .created_for
                                .clone()
                                .unwrap_or_else(|| record.name.clone()),
                            has_account: record.created_for.is_none(),
                            color: if record.as_guest {
                                CssColor::Blue
                            } else if record.created_for.is_none() {
                                CssColor::parse_or_none(record.role_color.as_deref())
                            } else {
                                CssColor::Pink
                            },
                            waiting: record.in_waiting,
                            as_guest: record.as_guest,
                            user_id: record.user_id,
                            created_for: record.created_for.clone(),
                            added_by: record.created_for.is_some().then(|| record.name.clone()),
                        };

                        match record.cancelled {
                            false => Either::Left(res),
                            true => Either::Right(res),
                        }
                    });

                let (active, waiting) = list.into_iter().partition(|r| !r.waiting);

                ReservationsSlot {
                    slot,
                    capacity,
                    reservations: Ok(Reservations {
                        active,
                        waiting,
                        cancelled,
                    }),
                    trainer_id: None,
                }
            })
            .collect();

        Ok(Self {
            description: day_structure.description,
            format: day_structure.format,
            is_day_blocked: false,
            hours,
        })
    }
}
