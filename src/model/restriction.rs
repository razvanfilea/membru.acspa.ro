use sqlx::{SqliteExecutor, query_as};
use time::Date;

/// A restriction of one day, for one hour or the whole day when `hour` is `None`
pub struct Restriction {
    pub hour: Option<i64>,
    pub message: String,
    /// Set when it was added by a trainer, for a training
    pub trainer_id: Option<i64>,
}

impl Restriction {
    /// The one for the whole day comes first
    pub async fn fetch_for_day(
        executor: impl SqliteExecutor<'_>,
        date: Date,
    ) -> sqlx::Result<Vec<Self>> {
        query_as!(
            Self,
            "select hour, message, trainer_id from restrictions where date = $1 order by hour",
            date
        )
        .fetch_all(executor)
        .await
    }
}
