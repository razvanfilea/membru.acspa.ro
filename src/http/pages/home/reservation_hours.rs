use crate::http::AppState;
use crate::model::day_structure::{DayStructure, Slot};
use crate::model::restriction::Restriction;
use crate::tournament::TournamentFormat;
use crate::utils::CssColor;
use itertools::{Either, Itertools};
use sqlx::{query, query_as};
use time::Date;

pub struct Reservation {
    pub name: String,
    pub has_key: bool,
    pub has_account: bool,
    pub color: CssColor,
    pub waiting: bool,

    pub user_id: i64,
    pub created_for: Option<String>,
}

pub struct Reservations {
    pub active: Vec<Reservation>,
    pub waiting: Vec<Reservation>,
    pub cancelled: Vec<Reservation>,
}

pub struct ReservationsSlot {
    pub slot: Slot,
    pub reservations: Result<Reservations, String>,
    /// Set when a trainer blocked the hour
    pub trainer_id: Option<i64>,
}

pub struct ReservationHours {
    pub description: Option<String>,
    pub format: TournamentFormat,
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
                        slot,
                        reservations: Err(restriction.message.clone()),
                        trainer_id: None,
                    })
                    .collect(),
                description: day_structure.description,
                format: day_structure.format,
            });
        }

        // This specifically uses the idx_reservations_location_date_guest index
        let date_reservations = query!(
        r#"select coalesce(u.nickname, u.name) as "name!: String", r.user_id, hour, has_key, as_guest, in_waiting, created_for, cancelled, ur.color as role_color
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

                if let Some(restriction) = restrictions
                    .iter()
                    .find(|restriction| restriction.hour == Some(hour as i64))
                {
                    return ReservationsSlot {
                        slot,
                        reservations: Err(restriction.message.clone()),
                        trainer_id: restriction.trainer_id,
                    };
                }

                let (list, cancelled): (Vec<_>, Vec<_>) = date_reservations
                    .iter()
                    .filter(|record| record.hour as u8 == hour)
                    .partition_map(|record| {
                        let res = Reservation {
                            name: record
                                .created_for
                                .clone()
                                .unwrap_or_else(|| record.name.clone()),
                            has_key: record.has_key && record.created_for.is_none(),
                            has_account: record.created_for.is_none(),
                            color: if record.as_guest {
                                CssColor::Blue
                            } else if record.created_for.is_none() {
                                CssColor::parse_or_none(record.role_color.as_deref())
                            } else {
                                CssColor::Pink
                            },
                            waiting: record.in_waiting,
                            user_id: record.user_id,
                            created_for: record.created_for.clone(),
                        };

                        match record.cancelled {
                            false => Either::Left(res),
                            true => Either::Right(res),
                        }
                    });

                let (active, waiting) = list.into_iter().partition(|r| !r.waiting);

                ReservationsSlot {
                    slot,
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
            hours,
        })
    }
}
