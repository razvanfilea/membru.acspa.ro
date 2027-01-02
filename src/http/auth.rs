use std::collections::HashSet;

use argon2::password_hash::phc::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum_login::{AuthnBackend, AuthzBackend, UserId};
use sqlx::SqlitePool;
use tokio::task;

use crate::http::error::HttpError;
use crate::http::pages::AuthSession;
use crate::model::user::{User, UserCredentials};

#[derive(Clone)]
pub struct UserAuthenticator {
    pool: SqlitePool,
}

impl UserAuthenticator {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

impl AuthnBackend for UserAuthenticator {
    type User = User;
    type Credentials = UserCredentials;
    type Error = std::io::Error;

    async fn authenticate(
        &self,
        creds: Self::Credentials,
    ) -> Result<Option<Self::User>, Self::Error> {
        let Some(user) = self.get_user(&creds.email).await? else {
            return Ok(None);
        };

        task::spawn_blocking(|| {
            Ok(
                if validate_credentials(creds.password, &user.password_hash)
                    .map_err(std::io::Error::other)?
                {
                    Some(user)
                } else {
                    None
                },
            )
        })
        .await
        .expect("Password verification failed unexpectedly")
    }

    async fn get_user(&self, user_id: &UserId<Self>) -> Result<Option<Self::User>, Self::Error> {
        User::fetch_by_email(&self.pool, user_id)
            .await
            .map_err(std::io::Error::other)
    }
}

/// The logged in user, as a parameter of a handler
impl<S: Send + Sync> FromRequestParts<S> for User {
    type Rejection = HttpError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let session = AuthSession::from_request_parts(parts, state)
            .await
            .map_err(|_| HttpError::Unauthorized)?;
        session.user().await.ok_or(HttpError::Unauthorized)
    }
}

impl AuthzBackend for UserAuthenticator {
    type Permission = String;

    async fn get_all_permissions(
        &self,
        user: &Self::User,
    ) -> Result<HashSet<Self::Permission>, Self::Error> {
        Ok(HashSet::from([
            user.role.clone(),
            if user.admin_panel_access {
                "admin_panel".to_string()
            } else {
                "".to_string()
            },
        ]))
    }
}

/// Minimum password length, in characters
pub const MIN_PASSWORD_LEN: usize = 8;
pub const PASSWORD_TOO_SHORT: &str = "Parola trebuie să aibă cel puțin 8 caractere";

pub fn is_valid_new_password(password: &str) -> bool {
    password.trim().chars().count() >= MIN_PASSWORD_LEN
}

pub fn generate_hash_from_password<T: AsRef<str>>(password: T) -> String {
    let salt = SaltString::generate();

    Argon2::default()
        .hash_password_with_salt(password.as_ref().as_bytes(), salt.as_bytes())
        .expect("Failed to hash password")
        .to_string()
}

pub fn validate_credentials<T: AsRef<str>, E: AsRef<str>>(
    password: T,
    expected_password_hash: E,
) -> Result<bool, password_hash::Error> {
    let expected_password_hash = PasswordHash::new(expected_password_hash.as_ref())?;

    Ok(Argon2::default()
        .verify_password(password.as_ref().as_bytes(), &expected_password_hash)
        .is_ok())
}
