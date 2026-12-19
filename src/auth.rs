//! One session per configured provider account, shared by the plugin's concurrent RPCs.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use reqwest::header::HeaderValue;
use serde::{Deserialize, Serialize};
use suyori_plugin_sdk::SecretString;
use tokio::time::Instant;
use url::Url;

use crate::client::{OpenSubtitlesError as Error, Provider, json, upstream};
use crate::rate::check_backoff;

#[derive(Serialize)]
struct LoginRequest<'a> {
    username: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct LoginResponse {
    token: Option<String>,
    base_url: Option<String>,
    status: Option<u16>,
}

pub(crate) struct Session {
    pub(crate) token: SecretString,
    pub(crate) base: Url,
    expires: Instant,
}

#[derive(Default)]
pub(crate) struct Sessions {
    current: Option<Arc<Session>>,
    rejected_credentials: bool,
    attempts: VecDeque<Instant>,
}

fn rejected() -> Error {
    Error::Auth {
        status: 401,
        message: "OpenSubtitles rejected the configured login".into(),
    }
}

impl Sessions {
    // Respect the provider's per-second, per-minute and per-hour login limits.
    async fn reserve(&mut self) -> Result<(), Error> {
        if self.rejected_credentials {
            return Err(rejected());
        }
        if let Some(last) = self.attempts.back() {
            tokio::time::sleep_until(*last + Duration::from_secs(1)).await;
        }
        let now = Instant::now();
        self.attempts
            .retain(|t| now.duration_since(*t).as_secs() < 3600);
        if self.attempts.len() >= 30
            || self
                .attempts
                .iter()
                .filter(|t| now.duration_since(**t).as_secs() < 60)
                .count()
                >= 10
        {
            return Err(Error::RateLimited("login budget exhausted".into()));
        }
        self.attempts.push_back(now);
        Ok(())
    }
}

impl Provider {
    pub(crate) async fn session(
        &self,
        invalid: Option<&Arc<Session>>,
    ) -> Result<Option<Arc<Session>>, Error> {
        let Some((username, password)) = &self.config.login else {
            return Ok(None);
        };
        check_backoff(&self.limits).await?;
        // Hold the lock across login to coalesce concurrent refreshes. A stale 401
        // must not discard a newer session created by a different in-flight RPC.
        let mut state = self.sessions.lock().await;
        if let Some(s) = &state.current
            && s.expires > Instant::now()
            && invalid.is_none_or(|old| !Arc::ptr_eq(old, s))
        {
            return Ok(Some(s.clone()));
        }
        state.current = None;
        state.reserve().await?;
        let url = self
            .api
            .join("login")
            .map_err(|_| upstream("invalid login endpoint"))?;
        let req = self.http.post(url).json(&LoginRequest {
            username: username.expose(),
            password: password.expose(),
        });
        let resp = match self.send(req).await {
            Err(Error::Auth { status: 401, .. }) => {
                state.rejected_credentials = true;
                return Err(rejected());
            }
            result => result?,
        };
        let login: LoginResponse = json(resp).await?;
        if login.status == Some(401) {
            state.rejected_credentials = true;
            return Err(rejected());
        }
        let token = login.token.ok_or_else(|| upstream("missing login token"))?;
        if login.status.is_some_and(|s| s != 200)
            || token.trim().is_empty()
            || token.len() > 8192
            || HeaderValue::from_str(&token).is_err()
        {
            return Err(upstream("invalid login response"));
        }
        let session = Arc::new(Session {
            base: login_base(&self.api, login.base_url.as_deref())?,
            token: SecretString::new(token),
            // Refresh before the provider's 24-hour expiry. Earlier revocations
            // trigger one re-authenticated retry of the rejected request.
            expires: Instant::now() + Duration::from_secs(23 * 3600),
        });
        state.current = Some(session.clone());
        Ok(Some(session))
    }
}

fn login_base(api: &Url, returned: Option<&str>) -> Result<Url, Error> {
    let mut target = api.clone();
    let Some(host) = returned else {
        return Ok(target);
    };
    if api.host_str() == Some(host) {
        return Ok(target);
    }
    // Never deliver either credential to an arbitrary host supplied in a login response.
    let official = |h: &str| matches!(h, "api.opensubtitles.com" | "vip-api.opensubtitles.com");
    if api.scheme() == "https"
        && api.port().is_none()
        && api.host_str().is_some_and(official)
        && official(host)
    {
        target
            .set_host(Some(host))
            .map_err(|_| upstream("invalid login host"))?;
        return Ok(target);
    }
    Err(upstream("untrusted login host"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_official_api_can_redirect_to_vip() {
        let api = Url::parse("https://api.opensubtitles.com/api/v1/").unwrap();
        assert_eq!(
            login_base(&api, Some("vip-api.opensubtitles.com"))
                .unwrap()
                .as_str(),
            "https://vip-api.opensubtitles.com/api/v1/"
        );
        for host in [
            "api.opensubtitles.com.example.org",
            "user@api.opensubtitles.com",
            "127.0.0.1",
            "",
        ] {
            assert!(login_base(&api, Some(host)).is_err());
        }
        let local = Url::parse("http://localhost:8080/api/v1/").unwrap();
        assert!(login_base(&local, Some("api.opensubtitles.com")).is_err());
    }
}
