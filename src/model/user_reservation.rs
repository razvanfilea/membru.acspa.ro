use crate::model::location::Location;
use crate::model::user::User;
use crate::reservation::is_cancellable_at;
use crate::utils::dates::YearMonth;
use crate::utils::local_time;
use itertools::Itertools;
use sqlx::{SqliteExecutor, query, query_as, query_scalar};
use std::collections::HashSet;
use time::{Date, Month, OffsetDateTime};
pub struct UserReservation {
    pub date: Date,
    pub hour: i64,
    pub start_minute: Option<i64>,

    pub as_guest: bool,

    pub cancelled: bool,
    pub in_waiting: bool,

    pub created_at: OffsetDateTime,
}

impl UserReservation {
    pub fn start_time(&self) -> String {
        format!("{}:{:02}", self.hour, self.start_minute.unwrap_or_default())
    }

    pub fn is_cancellable(&self) -> bool {
        !self.cancelled
            && is_cancellable_at(self.date, self.hour as u8, self.start_minute, local_time())
    }

    /// The user's reservations that have not started yet, including the ones in waiting
    pub async fn fetch_upcoming(
        executor: impl SqliteExecutor<'_>,
        user_id: i64,
        now: OffsetDateTime,
    ) -> sqlx::Result<Vec<Self>> {
        let today = now.date();
        let upcoming = query_as!(
            Self,
            "select r.date, r.hour, case when r.hour = a.slots_start_hour then a.slots_start_minute end as 'start_minute?: i64', r.as_guest, r.cancelled, r.in_waiting, r.created_at from reservations as r
             left join alternative_days a on a.date = r.date
             where user_id = $1 and cancelled = false and created_for is null and r.date >= $2
             order by r.date, r.hour",
            user_id,
            today
        )
        .fetch_all(executor)
        .await?;

        Ok(upcoming
            .into_iter()
            .filter(|res| is_cancellable_at(res.date, res.hour as u8, res.start_minute, now))
            .collect())
    }

    pub async fn fetch_next(
        executor: impl SqliteExecutor<'_>,
        user_id: i64,
        now: OffsetDateTime,
    ) -> sqlx::Result<Option<Self>> {
        let upcoming = Self::fetch_upcoming(executor, user_id, now).await?;
        Ok(upcoming.into_iter().next())
    }

    pub async fn fetch_days(
        executor: impl SqliteExecutor<'_>,
        user_id: i64,
        from: Date,
        to: Date,
    ) -> sqlx::Result<HashSet<Date>> {
        let days = query_scalar!(
            r#"select distinct date as "date: Date" from reservations
             where user_id = $1 and cancelled = false and created_for is null and date between $2 and $3"#,
            user_id,
            from,
            to
        )
        .fetch_all(executor)
        .await?;

        Ok(days.into_iter().collect())
    }

    pub async fn delete_on_day(
        executor: impl SqliteExecutor<'_>,
        date: Date,
        hour: Option<u8>,
    ) -> sqlx::Result<u64> {
        query!(
            "delete from reservations where date = $1 and ($2 is null or hour = $2)",
            date,
            hour
        )
        .execute(executor)
        .await
        .map(|result| result.rows_affected())
    }
}

pub struct GroupedUserReservations {
    pub year: i32,
    pub month: Month,
    pub reservations: Vec<UserReservation>,
}

impl GroupedUserReservations {
    /// Same as [`Self::fetch_for_user_year`], without the ones from [`UserReservation::fetch_upcoming`]
    pub async fn fetch_past(
        executor: impl SqliteExecutor<'_>,
        user_id: i64,
        cancelled: bool,
        year: i32,
    ) -> sqlx::Result<Vec<Self>> {
        let mut months = Self::fetch_for_user_year(executor, user_id, cancelled, year).await?;
        for month in &mut months {
            month.reservations.retain(|res| !res.is_cancellable());
        }
        months.retain(|month| !month.reservations.is_empty());
        Ok(months)
    }

    pub async fn fetch_for_user_year(
        executor: impl SqliteExecutor<'_>,
        user_id: i64,
        cancelled: bool,
        year: i32,
    ) -> sqlx::Result<Vec<Self>> {
        let year_str = year.to_string();
        let reservations = query_as!(
            UserReservation,
            "select r.date, r.hour, case when r.hour = a.slots_start_hour then a.slots_start_minute end as 'start_minute?: i64', r.as_guest, r.cancelled, r.in_waiting, r.created_at from reservations as r
             left join alternative_days a on a.date = r.date
             where user_id = $1 and cancelled = $2 and created_for is null and strftime('%Y', r.date) = $3",
            user_id,
            cancelled,
            year_str
        ).fetch_all(executor)
            .await?;

        Ok(reservations
            .into_iter()
            .into_group_map_by(|res| YearMonth {
                year: res.date.year(),
                month: res.date.month(),
            })
            .into_iter()
            .map(|(year_month, reservations)| Self {
                year: year_month.year,
                month: year_month.month,
                reservations,
            })
            .sorted_by(|a, b| {
                a.year
                    .cmp(&b.year)
                    .then((a.month as u8).cmp(&(b.month as u8)))
                    .reverse()
            })
            .collect())
    }
}

#[derive(Debug, Default)]
pub struct ReservationsCount {
    pub member: i64,
    pub guest: i64,
}

impl ReservationsCount {
    pub async fn fetch_for_slot(
        executor: impl SqliteExecutor<'_>,
        location: &Location,
        date: Date,
        hour: u8,
    ) -> sqlx::Result<Self> {
        let counts = query!(
            "select as_guest, count(*) as 'count!: i64' from reservations
            where location = $1 and date = $2 and hour = $3 and cancelled = false and in_waiting = false
            group by as_guest",
            location.id,
            date,
            hour
        )
        .fetch_all(executor)
        .await?;

        let mut result = Self::default();

        for row in counts {
            if row.as_guest {
                result.guest = row.count;
            } else {
                result.member = row.count;
            }
        }

        Ok(result)
    }

    pub async fn fetch_user_week(
        executor: impl SqliteExecutor<'_>,
        user: &User,
        date: Date,
    ) -> sqlx::Result<Self> {
        let counts = query!(
            "select r.as_guest, count(*) as 'count! :i64' from reservations r
             left join alternative_days d on r.date = d.date
             where r.user_id = $1 and r.cancelled = false
             and (d.consumes_reservation is null or d.consumes_reservation = true
                or (d.type = 'turneu' and r.hour != d.slots_start_hour))
             and strftime('%Y%W', r.date) = strftime('%Y%W', $2)
             group by r.as_guest",
            user.id,
            date
        )
        .fetch_all(executor)
        .await?;

        let mut result = Self::default();

        for row in counts {
            if row.as_guest {
                result.guest = row.count;
            } else {
                result.member = row.count;
            }
        }

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlitePool;
    use time::macros::{date, datetime};

    #[sqlx::test]
    async fn next_reservation_skips_started_cancelled_and_guests(
        pool: SqlitePool,
    ) -> sqlx::Result<()> {
        sqlx::query(
            "insert into reservations (user_id, location, date, hour, created_for, cancelled) values
             (0, 1, '2026-01-01', 18, null, false),
             (0, 1, '2026-01-02', 10, null, false),
             (0, 1, '2026-01-02', 18, null, true),
             (0, 1, '2026-01-02', 20, 'Ana', false),
             (0, 1, '2026-01-05', 20, null, false),
             (0, 1, '2026-01-05', 18, null, false)",
        )
        .execute(&pool)
        .await?;

        let next = |now| UserReservation::fetch_next(&pool, 0, now);

        let before = next(datetime!(2026-01-02 09:59 UTC)).await?.unwrap();
        assert_eq!((before.date, before.hour), (date!(2026 - 01 - 02), 10));

        let started = next(datetime!(2026-01-02 10:00 UTC)).await?.unwrap();
        assert_eq!((started.date, started.hour), (date!(2026 - 01 - 05), 18));

        assert!(next(datetime!(2026-01-05 20:00 UTC)).await?.is_none());
        Ok(())
    }
}
