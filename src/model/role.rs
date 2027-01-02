use crate::model::payment::format_amount;
use sqlx::{SqliteExecutor, query_as, query_scalar};

pub struct UserRole {
    pub id: i64,
    pub name: String,
    pub reservations: i64,
    pub guest_reservations: i64,
    pub color: Option<String>,
    pub can_block_hours: bool,
    pub monthly_fee: Option<i64>,
}

impl UserRole {
    pub fn monthly_fee_amount(&self) -> Option<String> {
        self.monthly_fee.map(format_amount)
    }

    pub async fn fetch_by_user_id(
        executor: impl SqliteExecutor<'_>,
        user_id: i64,
    ) -> sqlx::Result<Self> {
        query_as!(
            Self,
            "select id, name, reservations, guest_reservations, color, can_block_hours, monthly_fee
             from user_roles where id = (select role_id from users where id = $1)",
            user_id
        )
        .fetch_one(executor)
        .await
    }

    pub async fn fetch_all_names(executor: impl SqliteExecutor<'_>) -> sqlx::Result<Vec<String>> {
        query_scalar!("select name from user_roles")
            .fetch_all(executor)
            .await
    }

    pub async fn fetch_id_by_name(
        executor: impl SqliteExecutor<'_>,
        name: &str,
    ) -> sqlx::Result<Option<i64>> {
        query_scalar!("select id from user_roles where name = $1", name)
            .fetch_optional(executor)
            .await
    }
}
