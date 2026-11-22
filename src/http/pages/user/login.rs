use crate::http::AppState;
use crate::http::auth::MIN_PASSWORD_LEN;
use crate::http::login_limiter::client_ip;
use crate::http::pages::AuthSession;
use crate::http::response::hx_redirect;
use crate::http::template_into_response::TemplateIntoResponse;
use crate::model::user::UserCredentials;
use askama::Template;
use axum::Form;
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};
use email_address::EmailAddress;
use std::net::SocketAddr;
use std::time::Instant;
use tracing::{debug, error, warn};

pub async fn login_page(auth_session: AuthSession) -> impl IntoResponse {
    if auth_session.user().await.is_some() {
        return Redirect::to("/").into_response();
    }

    #[derive(Template)]
    #[template(path = "user/login_page.html")]
    struct LoginTemplate;

    LoginTemplate.into_response()
}

fn login_error(message: impl AsRef<str>) -> Response {
    #[derive(Template)]
    #[template(path = "user/login_error.html")]
    struct ErrorTemplate<'a> {
        error_message: &'a str,
    }

    ErrorTemplate {
        error_message: message.as_ref(),
    }
    .into_response()
}

pub async fn login(
    auth: AuthSession,
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(login_user): Form<UserCredentials>,
) -> impl IntoResponse {
    let generic_error_template = login_error(
        "Serverul a întâmpinat o problemă, dacă eroare persistă te rog contactează un membru fondator",
    );

    if !EmailAddress::is_valid(&login_user.email) {
        return login_error("Adresa de email este invalidă");
    }

    if login_user.password.chars().count() < MIN_PASSWORD_LEN {
        return login_error("Parola este prea scurtă");
    }

    let limiter = &state.login_limiter;
    let ip = client_ip(peer, &headers);
    if let Err(remaining) = limiter.try_begin(ip, Instant::now()) {
        warn!("Blocked login from {ip} for {}", login_user.email);
        let minutes = remaining.as_secs().div_ceil(60);
        return login_error(format!(
            "Prea multe încercări eșuate, încearcă din nou peste {minutes} minute"
        ));
    }

    let user = match auth.authenticate(login_user.clone()).await {
        Ok(user) => {
            if let Some(user) = user {
                limiter.release(ip);
                user
            } else {
                warn!("Failed login from {ip} for {}", login_user.email);
                return login_error("Email sau parolă invalidă");
            }
        }
        Err(e) => {
            limiter.release(ip);
            error!(
                "Failed to authenticate user {} with error: {}",
                login_user.email, e
            );
            return generic_error_template;
        }
    };

    match auth.login(&user).await {
        Ok(()) => {
            debug!("User has been logged in: {}", user.email);
            [("HX-Refresh", "true"), ("HX-Replace-Url", "/")].into_response()
        }
        Err(e) => {
            error!("Failed to login user {} with error: {}", user.email, e);
            generic_error_template
        }
    }
}

pub async fn logout(auth: AuthSession) -> impl IntoResponse {
    if let Some(user) = auth.user().await {
        debug!("Logging out user: {}", user.id);

        if let Err(e) = auth.logout().await {
            error!("Failed to log out user: {e}");
        }
    }

    hx_redirect("/")
}
