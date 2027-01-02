use sqlx::{SqliteExecutor, query_as};
use time::Date;

pub struct Registration {
    /// `None` for guests, who only have a name
    pub user_id: Option<i64>,
    /// The nickname of members that have one, like on the home page
    pub name: String,
    /// The name from the account, or the one of the guest
    pub full_name: String,
}

/// The people that have a place in the tournament, in the order they signed up
pub async fn fetch_registrations(
    executor: impl SqliteExecutor<'_>,
    location_id: i64,
    date: Date,
) -> sqlx::Result<Vec<Registration>> {
    query_as!(
        Registration,
        r#"select case when r.created_for is null then r.user_id end as "user_id: i64",
                  coalesce(r.created_for, u.nickname, u.name) as "name!: String",
                  coalesce(r.created_for, u.name) as "full_name!: String"
           from reservations r
           inner join users u on r.user_id = u.id
           inner join alternative_days d on d.date = r.date and d.type = 'turneu' and d.slots_start_hour = r.hour
           where r.date = $1 and r.location = $2 and r.cancelled = 0 and r.in_waiting = 0
           order by r.created_at"#,
        date,
        location_id
    )
    .fetch_all(executor)
    .await
}
