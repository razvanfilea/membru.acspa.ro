use crate::model::alternative_day::{DayType, clean_description, tournament_title};
use crate::model::location::Location;
use crate::tournament::TournamentFormat;
use sqlx::{SqliteExecutor, query};
use time::{Date, Weekday};

/// Evenly spaced slots, before a tournament takes its part of the day
#[derive(Clone, Copy)]
pub struct Schedule {
    pub start_hour: i64,
    pub slot_duration: i64,
    pub slots_per_day: i64,
}

pub const HOLIDAY_SCHEDULE: Schedule = Schedule {
    start_hour: 7,
    slot_duration: 3,
    slots_per_day: 5,
};

/// Times are in minutes from midnight. Reservations refer to a slot by its start hour.
#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub start: i64,
    pub end: i64,
    pub capacity: i64,
    /// `None` for the regular slots
    pub tournament: Option<TournamentFormat>,
}

impl Slot {
    pub fn hour(&self) -> u8 {
        (self.start / 60) as u8
    }

    pub fn is_tournament(&self) -> bool {
        self.tournament.is_some()
    }

    /// Only teams can sign up
    pub fn is_for_teams(&self) -> bool {
        self.tournament == Some(TournamentFormat::Teams)
    }

    pub fn has_drawn_teams(&self) -> bool {
        self.tournament == Some(TournamentFormat::DrawnTeams)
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

    pub fn hours(&self) -> String {
        format!("{} - {}", self.start_time(), self.end_time())
    }
}

fn format_minutes(minutes: i64) -> String {
    format!("{}:{:02}", minutes / 60, minutes % 60)
}

#[derive(Debug, Clone, PartialEq)]
pub struct DayStructure {
    pub slots: Vec<Slot>,
    /// What was written for a holiday, or the title of the tournament
    pub description: Option<String>,
    pub is_holiday: bool,
}

impl DayStructure {
    fn regular(schedule: Schedule, capacity: i64) -> Self {
        let duration = schedule.slot_duration * 60;
        let slots = (0..schedule.slots_per_day)
            .map(|index| {
                let start = schedule.start_hour * 60 + index * duration;
                Slot {
                    start,
                    end: start + duration,
                    capacity,
                    tournament: None,
                }
            })
            .collect();

        Self {
            slots,
            description: None,
            is_holiday: false,
        }
    }

    /// Adds the tournament and removes the regular slots it overlaps, even partly
    fn with_tournament(mut self, tournament: Slot) -> Self {
        self.slots
            .retain(|slot| slot.end <= tournament.start || slot.start >= tournament.end);
        self.slots.push(tournament);
        self.slots.sort_by_key(|slot| slot.start);
        self
    }

    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        self.slots.iter().map(Slot::hour)
    }

    pub fn tournament(&self) -> Option<&Slot> {
        self.slots.iter().find(|slot| slot.is_tournament())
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
        let capacity = location.slot_capacity;
        let schedule = match date.weekday() {
            Weekday::Saturday | Weekday::Sunday => HOLIDAY_SCHEDULE,
            _ => location.schedule(),
        };

        let Some(day) = query!(
            r#"select type as "kind: DayType", slots_start_hour, slots_start_minute, slot_duration, slots_per_day, description,
                slot_capacity, tournament_format as "format: TournamentFormat"
             from alternative_days where date = $1"#,
            date
        )
        .fetch_optional(executor)
        .await?
        else {
            return Ok(Self::regular(schedule, capacity));
        };

        let description = day.description.as_deref();
        Ok(if day.kind == DayType::Tournament {
            let start = day.slots_start_hour * 60 + day.slots_start_minute.unwrap_or(0);
            let mut structure = Self::regular(schedule, capacity).with_tournament(Slot {
                start,
                end: start + day.slot_duration * 60,
                capacity: day.slot_capacity.unwrap_or(capacity),
                tournament: Some(day.format),
            });
            structure.description = Some(tournament_title(description).to_string());
            structure
        } else {
            let schedule = Schedule {
                start_hour: day.slots_start_hour,
                slot_duration: day.slot_duration,
                slots_per_day: day.slots_per_day,
            };
            Self {
                description: clean_description(description).map(str::to_string),
                is_holiday: true,
                ..Self::regular(schedule, capacity)
            }
        })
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
        let day = DayStructure::regular(schedule, 8).with_tournament(Slot {
            start,
            end: start + hours * 60,
            capacity: 14,
            tournament: Some(TournamentFormat::Singles),
        });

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
    fn partly_overlapped_slots_are_removed() {
        assert_eq!(
            regular_slots(WEEKDAY_SCHEDULE, (15, 0), 4),
            ["10:00-12:00", "12:00-14:00", "20:00-22:00"]
        );
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (15, 0), 4),
            ["7:00-10:00", "10:00-13:00", "19:00-22:00"]
        );
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (10, 30), 5),
            ["7:00-10:00", "16:00-19:00", "19:00-22:00"]
        );
        assert_eq!(
            regular_slots(HOLIDAY_SCHEDULE, (10, 30), 6),
            ["7:00-10:00", "19:00-22:00"]
        );
    }
}
