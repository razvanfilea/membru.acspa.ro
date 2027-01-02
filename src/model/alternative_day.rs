use crate::model::day_structure::HOLIDAY_SCHEDULE;
use crate::tournament::TournamentFormat;
use crate::utils::date_formats::{month_as_str, weekday_as_str};
use sqlx::{SqliteExecutor, query, query_as, query_scalar};
use time::Date;

/// The days that don't follow the usual schedule
#[derive(Debug, Clone, Copy, PartialEq, sqlx::Type)]
pub enum DayType {
    #[sqlx(rename = "holiday")]
    Holiday,
    #[sqlx(rename = "turneu")]
    Tournament,
}

impl DayType {
    /// Whether there is already a holiday or a tournament on that day
    pub async fn exists_on(executor: impl SqliteExecutor<'_>, date: Date) -> sqlx::Result<bool> {
        query_scalar!(
            r#"select exists(select 1 from alternative_days where date = $1) as "exists!: bool""#,
            date
        )
        .fetch_one(executor)
        .await
    }

    pub async fn delete(self, executor: impl SqliteExecutor<'_>, date: Date) -> sqlx::Result<()> {
        query!(
            "delete from alternative_days where date = $1 and type = $2",
            date,
            self
        )
        .execute(executor)
        .await?;
        Ok(())
    }
}

/// `None` when nothing was written
pub fn clean_description(description: Option<&str>) -> Option<&str> {
    description
        .map(str::trim)
        .filter(|description| !description.is_empty())
}

pub fn tournament_title(description: Option<&str>) -> &str {
    clean_description(description).unwrap_or("Turneu")
}

pub async fn insert_holiday(
    executor: impl SqliteExecutor<'_>,
    date: Date,
    description: Option<&str>,
) -> sqlx::Result<()> {
    let description = clean_description(description);
    query!(
        "insert into alternative_days (type, date, description, slots_start_hour, slot_duration, slots_per_day)
         values ('holiday', $1, $2, $3, $4, $5)",
        date,
        description,
        HOLIDAY_SCHEDULE.start_hour,
        HOLIDAY_SCHEDULE.slot_duration,
        HOLIDAY_SCHEDULE.slots_per_day
    )
    .execute(executor)
    .await?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct TournamentDay {
    pub date: Date,
    pub description: Option<String>,
    pub start_hour: i64,
    pub start_minute: i64,
    /// In hours
    pub duration: i64,
    /// `None` for the capacity of the location
    pub capacity: Option<i64>,
    pub consumes_reservation: bool,
    pub format: TournamentFormat,
}

impl TournamentDay {
    /// The tournaments between two dates, the latest first
    pub async fn fetch_between(
        executor: impl SqliteExecutor<'_>,
        first: Date,
        last: Date,
    ) -> sqlx::Result<Vec<Self>> {
        query_as!(
            Self,
            r#"select date, description, slots_start_hour as start_hour,
                coalesce(slots_start_minute, 0) as "start_minute!: i64", slot_duration as duration,
                slot_capacity as capacity, consumes_reservation, tournament_format as "format: TournamentFormat"
               from alternative_days where type = 'turneu' and date between $1 and $2 order by date desc"#,
            first,
            last
        )
        .fetch_all(executor)
        .await
    }

    pub async fn fetch(
        executor: impl SqliteExecutor<'_>,
        date: Date,
    ) -> sqlx::Result<Option<Self>> {
        Ok(Self::fetch_between(executor, date, date).await?.pop())
    }

    /// Adds the tournament, or changes the one on that day
    pub async fn save(&self, executor: impl SqliteExecutor<'_>) -> sqlx::Result<()> {
        let description = clean_description(self.description.as_deref());
        let start_minute = Some(self.start_minute).filter(|minute| *minute != 0);
        query!(
            "insert into alternative_days (type, date, description, slots_start_hour, slots_start_minute,
                 slot_duration, slot_capacity, slots_per_day, consumes_reservation, tournament_format)
             values ('turneu', $1, $2, $3, $4, $5, $6, 1, $7, $8)
             on conflict (date) do update set
                 description = excluded.description, slots_start_hour = excluded.slots_start_hour,
                 slots_start_minute = excluded.slots_start_minute, slot_duration = excluded.slot_duration,
                 slot_capacity = excluded.slot_capacity, consumes_reservation = excluded.consumes_reservation,
                 tournament_format = excluded.tournament_format",
            self.date,
            description,
            self.start_hour,
            start_minute,
            self.duration,
            self.capacity,
            self.consumes_reservation,
            self.format
        )
        .execute(executor)
        .await?;
        Ok(())
    }

    pub fn title(&self) -> &str {
        tournament_title(self.description.as_deref())
    }

    pub fn is_doubles(&self) -> bool {
        self.format.is_doubles()
    }

    pub fn has_formed_teams(&self) -> bool {
        self.format == TournamentFormat::Teams
    }

    pub fn has_drawn_teams(&self) -> bool {
        self.format == TournamentFormat::DrawnTeams
    }

    pub fn start_time(&self) -> String {
        format!("{}:{:02}", self.start_hour, self.start_minute)
    }

    pub fn short_weekday(&self) -> String {
        weekday_as_str(self.date.weekday())
            .chars()
            .take(3)
            .collect()
    }

    pub fn short_month(&self) -> String {
        month_as_str(&self.date.month()).chars().take(3).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::day_structure::DayStructure;
    use crate::model::location::Location;
    use sqlx::SqlitePool;
    use time::macros::date;

    #[sqlx::test]
    async fn a_tournament_without_a_description_has_a_title(pool: SqlitePool) -> sqlx::Result<()> {
        let location = query_as!(Location, "select * from locations")
            .fetch_one(&pool)
            .await?;
        let mut day = TournamentDay {
            date: date!(2027 - 01 - 07),
            description: None,
            start_hour: 18,
            start_minute: 0,
            duration: 4,
            capacity: None,
            consumes_reservation: false,
            format: TournamentFormat::Teams,
        };

        // Created, then saved again from the edit page
        for (description, title) in [
            (None, "Turneu"),
            (Some(" "), "Turneu"),
            (Some("Cupa "), "Cupa"),
        ] {
            day.description = description.map(str::to_string);
            day.save(&pool).await?;

            let saved = TournamentDay::fetch(&pool, day.date).await?.unwrap();
            assert_eq!(saved.title(), title);
            assert_eq!((saved.start_hour, saved.start_minute), (18, 0));
            let structure = DayStructure::fetch_or_default(&pool, day.date, &location).await?;
            assert_eq!(structure.description.as_deref(), Some(title));
            let slot = structure.slot_at(18).unwrap();
            assert!(slot.is_for_teams());
            assert_eq!(slot.capacity, location.slot_capacity);
        }
        Ok(())
    }
}
