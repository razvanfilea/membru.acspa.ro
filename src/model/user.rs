use crate::model::payment::format_amount;
use axum_login::AuthUser;
use serde::Deserialize;
use sqlx::{SqliteExecutor, query_as, query_scalar};
use time::Date;

#[derive(Debug, Clone, Default)]
pub struct User {
    pub id: i64,
    pub email: String,
    pub name: String,
    pub nickname: Option<String>,
    pub password_hash: String,
    pub role: String,
    pub is_active: bool,
    pub admin_panel_access: bool,
    pub can_block_hours: bool,
}

#[derive(Debug, Clone)]
pub struct UserDetails {
    pub id: i64,
    pub email: String,
    pub name: String,
    pub nickname: Option<String>,
    pub phone_number: Option<String>,
    pub emergency_contact_phone_number: Option<String>,
    pub role: String,
    pub is_active: bool,
    pub has_key: bool,
    pub admin_panel_access: bool,
    pub member_since: Date,
    pub birthday: Date,
    pub received_gift: Option<Date>,
    pub monthly_fee: Option<i64>,
    pub manual_mp: Option<f64>,
}

impl Default for UserDetails {
    fn default() -> Self {
        Self {
            id: 0,
            email: String::new(),
            name: String::new(),
            nickname: None,
            phone_number: None,
            emergency_contact_phone_number: None,
            role: String::new(),
            is_active: false,
            has_key: false,
            admin_panel_access: false,
            member_since: Date::MIN,
            birthday: Date::MIN,
            received_gift: None,
            monthly_fee: None,
            manual_mp: None,
        }
    }
}

impl AuthUser for User {
    type Id = String;

    fn id(&self) -> Self::Id {
        self.email.clone()
    }

    fn session_auth_hash(&self) -> &[u8] {
        self.password_hash.as_bytes()
    }
}

impl User {
    pub fn display_name(&self) -> &str {
        self.nickname.as_deref().unwrap_or(&self.name)
    }

    pub fn can_make_draw(&self) -> bool {
        let allowed = std::env::var("TOURNAMENT_DRAW_USERS").unwrap_or_default();
        self.admin_panel_access && is_listed(&self.email, &allowed)
    }

    pub async fn fetch_by_email(
        executor: impl SqliteExecutor<'_>,
        email: &str,
    ) -> sqlx::Result<Option<Self>> {
        query_as!(
            Self,
            "select * from users_with_role where email = $1",
            email
        )
        .fetch_optional(executor)
        .await
    }

    pub async fn email_exists_for_other(
        executor: impl SqliteExecutor<'_>,
        email: &str,
        exclude_user_id: Option<i64>,
    ) -> sqlx::Result<bool> {
        let count = query_scalar!(
            "select count(*) from users where lower(email) = lower($1) and id is not $2 and is_deleted = false",
            email,
            exclude_user_id
        )
        .fetch_one(executor)
        .await?;
        Ok(count > 0)
    }
}

fn is_listed(email: &str, list: &str) -> bool {
    list.split(',')
        .any(|listed| listed.trim().eq_ignore_ascii_case(email.trim()))
}

impl UserDetails {
    /// Admins (e.g. founders) and roles without a fee don't owe monthly payments
    pub fn pays_monthly_fee(&self) -> bool {
        !self.admin_panel_access && self.monthly_fee.is_some_and(|fee| fee > 0)
    }

    pub fn monthly_fee_amount(&self) -> Option<String> {
        self.monthly_fee.map(format_amount)
    }

    pub fn display_name(&self) -> &str {
        self.nickname.as_deref().unwrap_or(&self.name)
    }

    pub async fn fetch(executor: impl SqliteExecutor<'_>, id: i64) -> sqlx::Result<Self> {
        query_as!(
            Self,
            "select * from user_details_with_role where id = $1",
            id
        )
        .fetch_one(executor)
        .await
    }

    pub async fn fetch_all(executor: impl SqliteExecutor<'_>) -> sqlx::Result<Vec<Self>> {
        query_as!(Self, "select * from user_details_with_role order by name")
            .fetch_all(executor)
            .await
    }
}

#[derive(Clone, Deserialize)]
pub struct UserCredentials {
    pub email: String,
    pub password: String,
}

#[cfg(test)]
mod tests {
    use super::is_listed;

    #[test]
    fn only_listed_emails_match() {
        let list = "first@example.com, Second@example.com";
        assert!(is_listed("first@example.com", list));
        assert!(is_listed("second@example.com", list));
        assert!(!is_listed("third@example.com", list));
        assert!(!is_listed("first@example.com", ""));
    }
}
