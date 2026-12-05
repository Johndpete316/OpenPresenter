//! Reads what's live from OpenPresenter's phone remote, like a phone would: log in
//! with the PIN, then poll `GET /api/state`. Nothing is ever sent to the app except
//! that login and those reads, and no command endpoint is ever called.

use std::time::Duration;

use serde_json::Value;

use crate::engine::LiveSlide;

const COOKIE: &str = "openpresenter_session";

pub struct Remote {
    base: String,
    pin: String,
    agent: ureq::Agent,
    cookie: Option<String>,
}

#[derive(Debug)]
pub enum RemoteError {
    /// The app answered but refused the PIN (or locked us out).
    Refused(String),
    /// Couldn't reach it or understand it.
    Failed(String),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteError::Refused(m) | RemoteError::Failed(m) => f.write_str(m),
        }
    }
}

impl Remote {
    pub fn new(base: &str, pin: &str) -> Self {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(2)))
            .build()
            .into();
        Self {
            base: base.trim_end_matches('/').to_owned(),
            pin: pin.trim().to_owned(),
            agent,
            cookie: None,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn login(&mut self) -> Result<(), RemoteError> {
        let resp = self
            .agent
            .post(format!("{}/login", self.base))
            .send_form([("pin", self.pin.as_str())])
            .map_err(|e| RemoteError::Failed(format!("couldn't reach {}: {e}", self.base)))?;
        let status = resp.status().as_u16();
        let cookie = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| v.split(';').next())
            .find(|kv| kv.starts_with(&format!("{COOKIE}=")))
            .map(str::to_owned);
        match (status, cookie) {
            (_, Some(c)) => {
                self.cookie = Some(c);
                Ok(())
            }
            (401, None) => Err(RemoteError::Refused("the remote refused the PIN".into())),
            (429, None) => Err(RemoteError::Refused(
                "the remote is locked out after wrong PINs; wait a minute".into(),
            )),
            (s, None) => Err(RemoteError::Failed(format!(
                "unexpected answer from {} (HTTP {s}); is this OpenPresenter's remote address?",
                self.base
            ))),
        }
    }

    /// What's live now. Logs in again once if the session has expired.
    pub fn live(&mut self) -> Result<Option<LiveSlide>, RemoteError> {
        for attempt in 0..2 {
            if self.cookie.is_none() {
                self.login()?;
            }
            let cookie = self.cookie.clone().unwrap_or_default();
            let mut resp = self
                .agent
                .get(format!("{}/api/state", self.base))
                .header("Cookie", cookie)
                .call()
                .map_err(|e| RemoteError::Failed(format!("couldn't reach {}: {e}", self.base)))?;
            match resp.status().as_u16() {
                200 => {
                    let body = resp
                        .body_mut()
                        .read_to_string()
                        .map_err(|e| RemoteError::Failed(format!("bad answer: {e}")))?;
                    return parse_state(&body);
                }
                401 if attempt == 0 => self.cookie = None,
                s => {
                    return Err(RemoteError::Failed(format!(
                        "unexpected answer from {} (HTTP {s})",
                        self.base
                    )));
                }
            }
        }
        Err(RemoteError::Refused(
            "the remote no longer accepts the PIN (was OpenPresenter restarted?)".into(),
        ))
    }
}

/// The `live` part of `/api/state`.
pub fn parse_state(body: &str) -> Result<Option<LiveSlide>, RemoteError> {
    let v: Value = serde_json::from_str(body)
        .map_err(|e| RemoteError::Failed(format!("couldn't read the remote's state: {e}")))?;
    let Some(live) = v.get("live").filter(|l| !l.is_null()) else {
        return Ok(None);
    };
    let s = |k: &str| {
        live.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let n = |k: &str| {
        live.get(k)
            .and_then(Value::as_u64)
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0)
    };
    Ok(Some(LiveSlide {
        id: s("id"),
        title: s("title"),
        group: s("group"),
        position: n("position"),
        total: n("total"),
    }))
}

/// This PC's LAN address (the remote binds to it), as `http://addr:8686`.
pub fn guess_url() -> String {
    let ip = std::net::UdpSocket::bind(("0.0.0.0", 0))
        .and_then(|s| {
            s.connect(("192.0.2.1", 9))?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".into());
    format!("http://{ip}:8686")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn parses_live_and_nothing() {
        let body = r#"{"live":{"id":"p1","title":"Amazing Grace","group":"Verse 2","position":3,"total":5,"text":"x","image":"/img"},"next":null,"text_visible":true,"background_visible":true,"output_enabled":true}"#;
        let l = parse_state(body).unwrap().unwrap();
        assert_eq!(l.title, "Amazing Grace");
        assert_eq!(l.group, "Verse 2");
        assert_eq!(l.position, 3);
        assert_eq!(l.total, 5);
        assert!(parse_state(r#"{"live":null}"#).unwrap().is_none());
        assert!(parse_state("nope").is_err());
    }
}
