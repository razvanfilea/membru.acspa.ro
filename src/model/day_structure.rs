use crate::model::location::Location;
use sqlx::{SqliteExecutor, query};
use time::{Date, Weekday};

/// Parts of a regular slot shorter than this are not offered next to a tournament.
/// Together with tournaments lasting whole hours, it also keeps start hours unique within a day.
const MIN_SLOT_MINUTES: i64 = 60;

/// Evenly spaced slots, before a tournament takes its part of the day
#[derive(Clone, Copy)]
pub struct Schedule {
    pub start_hour: i64,
    pub slot_duration: i64,
    pub slots_per_day: i64,
}

pub const HOLIDAY_SCHEDULE: Schedule = Schedule {
    start_hour: 10,
    slot_duration: 3,
    slots_per_day: 4,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SlotKind {
    /// Holds the position in the day's [`Schedule`], which stays the same when the slot is shortened
    Regular(i64),
    Tournament,
}

/// Times are in minutes from midnight. Reservations refer to a slot by its start hour.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub start: i64,
    pub end: i64,
    pub capacity: Option<i64>,
    pub kind: SlotKind,
}

impl Slot {
    pub fn hour(&self) -> u8 {
        (self.start / 60) as u8
    }

    pub fn start_minute(&self) -> i64 {
        self.start % 60
    }

    pub fn start_time(&self) -> String {
        format_minutes(self.start)
    }

    pub fn end_time(&self) -> String {
        format_minutes(self.end)
    }

    pub fn is_tournament(&self) -> bool {
        self.kind == SlotKind::Tournament
    }
}

fn format_minutes(minutes: i64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DayStructure {
    pub slots: Vec<Slot>,
    pub description: Option<String>,
}

impl DayStructure {
    fn regular(schedule: Schedule) -> Self {
        let duration = schedule.slot_duration * 60;
        let slots = (0..schedule.slots_per_day)
            .map(|index| {
                let start = schedule.start_hour * 60 + index * duration;
                Slot {
                    start,
                    end: start + duration,
                    capacity: None,
                    kind: SlotKind::Regular(index),
                }
            })
            .collect();

        Self {
            slots,
            description: None,
        }
    }

    /// Adds the tournament and leaves the regular slots only the time it doesn't use
    fn with_tournament(mut self, tournament: Slot) -> Self {
        self.slots = self
            .slots
            .into_iter()
            .flat_map(|slot| {
                let before = Slot {
                    end: slot.end.min(tournament.start),
                    ..slot.clone()
                };
                let after = Slot {
                    start: slot.start.max(tournament.end),
                    ..slot
                };
                [before, after]
            })
            .filter(|slot| slot.end - slot.start >= MIN_SLOT_MINUTES)
            .collect();
        self.slots.push(tournament);
        self.slots.sort_by_key(|slot| slot.start);
        self
    }

    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        self.slots.iter().map(Slot::hour)
    }

    pub fn slot_at(&self, hour: u8) -> Option<&Slot> {
        self.slots.iter().find(|slot| slot.hour() == hour)
    }

    /// Fetches the day structure for a date: the weekend or the location's default schedule,
    /// changed by the holiday or the tournament on that day.
    pub async fn fetch_or_default(
        executor: impl SqliteExecutor<'_>,
        date: Date,
        location: &Location,
    ) -> sqlx::Result<Self> {
        let schedule = match date.weekday() {
            Weekday::Saturday | Weekday::Sunday => HOLIDAY_SCHEDULE,
            _ => location.schedule(),
        };

        let Some(day) = query!(
            "select type as kind, slots_start_hour, slots_start_minute, slot_duration, slots_per_day, description, slot_capacity
             from alternative_days where date = $1",
            date
        )
        .fetch_optional(executor)
        .await?
        else {
            return Ok(Self::regular(schedule));
        };

        let mut structure = if day.kind == "turneu" {
            let start = day.slots_start_hour * 60 + day.slots_start_minute.unwrap_or(0);
            Self::regular(schedule).with_tournament(Slot {
                start,
                end: start + day.slot_duration * 60,
                capacity: day.slot_capacity,
                kind: SlotKind::Tournament,
            })
        } else {
            Self::regular(Schedule {
                start_hour: day.slots_start_hour,
                slot_duration: day.slot_duration,
                slots_per_day: day.slots_per_day,
            })
        };
        structure.description = day.description;

        Ok(structure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEEKDAY_SCHEDULE: Schedule = Schedule {
        start_hour: 10,
        slot_duration: 2,
        slots_per_day: 6,
    };

    /// The regular slots left by a tournament, as "start-end"
    fn regular_slots(schedule: Schedule, start: (i64, i64), hours: i64) -> Vec<String> {
        let start = start.0 * 60 + start.1;
        let day = DayStructure::regular(schedule).with_tournament(Slot {
            start,
            end: start + hours * 60,
            capacity: Some(14),
            kind: SlotKind::Tournament,
        });

        let mut hours: Vec<_> = day.iter().collect();
        hours.dedup();
        assert_eq!(hours.len(), day.slots.len(), "Start hours must be unique");

        day.slots
            .iter()
            .filter(|slot| !slot.is_tournament())
            .map(|slot| format!("{}-{}", slot.start_time(), slot.end_time()))
            .collect()
    }

    #[test]
    fn aligned_tournament_replaces_whole_slots() {
        assert_eq!(
            regular_slots(WEEKDAY_SCHEDULE, (18, 0), 4),
            ["10:00-12:00", "12:00-14:00", "14:00-16:00", "16:00-18:00"]
        );
    }

    #[test]
    fn partly_overlapped_slots_are_shortened() {
        assert_eq!(
            regular_slots(WEEKDAY_SCHEDULE, (15, 0), 4),
            [
                "10:00-12:00",
                "12:00-14:00",
                "14:00-15:00",
                "19:00-20:00",
                "20:00-22:00"
            ]
        );
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (15, 0), 4),
            ["10:00-13:00", "13:00-15:00", "19:00-22:00"]
        );
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (10, 30), 6),
            ["16:30-19:00", "19:00-22:00"]
        );
    }

    #[test]
    fn parts_under_an_hour_are_dropped() {
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (10, 30), 5),
            ["16:00-19:00", "19:00-22:00"]
        );
    }

    #[test]
    fn short_tournament_splits_a_slot() {
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (14, 0), 1),
            [
                "10:00-13:00",
                "13:00-14:00",
                "15:00-16:00",
                "16:00-19:00",
                "19:00-22:00"
            ]
        );
    }
}
