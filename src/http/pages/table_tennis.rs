use crate::http::error::{HttpError, HttpResult};
use crate::http::pages::AuthSession;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio::task;
use tracing::{error, info};
use ureq::Agent;

const SITE_URL: &str = "https://tt.acspa.ro/";
const LIVE_URL: &str = "https://tt.acspa.ro/?live=1";
const LOGIN_LINK_URL: &str = "https://tt.acspa.ro/ext.php?a=login_link";
const LOGIN_URL_PREFIX: &str = "https://tt.acspa.ro/sso.php?";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
struct LoginLink {
    url: String,
}

fn request_login_link(name: &str) -> Result<String, String> {
    let key = std::env::var("TT_API_KEY").map_err(|_| "TT_API_KEY is not set".to_string())?;

    let agent: Agent = Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();

    let mut response = agent
        .post(LOGIN_LINK_URL)
        .header("Authorization", format!("Bearer {}", key.trim()))
        .send_json(json!({ "name": name }))
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if !status.is_success() {
        let body = response.body_mut().read_to_string().unwrap_or_default();
        return Err(format!("status {status}: {body}"));
    }

    let link: LoginLink = response.body_mut().read_json().map_err(|e| e.to_string())?;
    validate_login_url(link.url)
}

fn validate_login_url(url: String) -> Result<String, String> {
    if url.starts_with(LOGIN_URL_PREFIX) {
        Ok(url)
    } else {
        Err("unexpected login URL".to_string())
    }
}

pub async fn open_table_tennis(auth_session: AuthSession) -> HttpResult {
    let user = auth_session.user().await.ok_or(HttpError::Unauthorized)?;

    if !user.admin_panel_access {
        return Ok(redirect(LIVE_URL));
    }

    let name = user.name.clone();

    let url = match task::spawn_blocking(move || request_login_link(&name))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(url) => {
            info!("{} opened the table tennis site", user.name);
            url
        }
        Err(e) => {
            error!("Failed to get a table tennis login link: {e}");
            SITE_URL.to_string()
        }
    };

    Ok(redirect(&url))
}

fn redirect(url: &str) -> Response {
    ([(CACHE_CONTROL, "no-store")], Redirect::to(url)).into_response()
}

#[cfg(test)]
mod tests {
    use super::validate_login_url;

    #[test]
    fn accepts_only_table_tennis_login_urls() {
        assert!(validate_login_url("https://tt.acspa.ro/sso.php?t=abc".to_string()).is_ok());
        assert!(validate_login_url("http://tt.acspa.ro/sso.php?t=abc".to_string()).is_err());
        assert!(
            validate_login_url("https://tt.acspa.ro.evil.com/sso.php?t=a".to_string()).is_err()
        );
        assert!(validate_login_url("https://evil.com/".to_string()).is_err());
    }
}
