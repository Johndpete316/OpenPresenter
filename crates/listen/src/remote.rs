//! Reads what's live from OpenPresenter's phone remote, like a phone would: log in
//! with the PIN, then poll `GET /api/state`. Nothing is ever sent to the app except
//! that login and those reads, and no command endpoint is ever called.

use std::time::Duration;

use serde_json::Value;

use crate::engine::{LiveSlide, NextSlide};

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

impl Remote {
    /// Put slide `position` (1-based) of presentation `id` live, like tapping it on
    /// the phone page.
    pub fn goto(&mut self, id: &str, position: usize) -> Result<(), RemoteError> {
        let cookie = self.cookie.clone().unwrap_or_default();
        let resp = self
            .agent
            .post(format!("{}/api/goto/{id}/{position}", self.base))
            .header("Cookie", cookie)
            .send_empty()
            .map_err(|e| RemoteError::Failed(format!("couldn't reach {}: {e}", self.base)))?;
        match resp.status().as_u16() {
            200..=299 => Ok(()),
            401 => {
                self.cookie = None;
                Err(RemoteError::Failed("the remote session expired".into()))
            }
            s => Err(RemoteError::Failed(format!(
                "the remote refused (HTTP {s})"
            ))),
        }
    }
}

/// A request to move from slide `from` to `to` (1-based) of presentation `id`.
#[derive(Debug, Clone)]
pub struct AdvanceReq {
    pub id: String,
    pub title: String,
    pub from: usize,
    pub to: usize,
}

/// Re-read what's live right before acting: only advance if the operator hasn't
/// moved, the next slide is still the one suggested, and the output isn't held.
/// Returns whether the slide was changed, and why (not).
pub fn advance(r: &mut Remote, req: &AdvanceReq) -> (bool, String) {
    match r.live() {
        Ok(Some(l)) if l.id == req.id && l.position == req.from => {
            if l.held {
                (false, "the output is frozen or blanked".into())
            } else if l.advance_target() != Some(req.to) {
                (false, "the next slide changed".into())
            } else {
                match r.goto(&req.id, req.to) {
                    Ok(()) => (true, "advanced".into()),
                    Err(e) => (false, e.to_string()),
                }
            }
        }
        Ok(_) => (false, "the operator already moved".into()),
        Err(e) => (false, e.to_string()),
    }
}

/// The `live` part of `/api/state`, with its next slide and the output state.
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
    let next = v.get("next").filter(|n| !n.is_null()).and_then(|n| {
        let same = n.get("same_presentation").and_then(Value::as_bool) == Some(true);
        let position = n
            .get("position")
            .and_then(Value::as_u64)
            .and_then(|p| usize::try_from(p).ok())
            .filter(|p| *p > 0)?;
        same.then(|| NextSlide {
            position,
            has_text: n
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty()),
        })
    });
    let flag = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
    Ok(Some(LiveSlide {
        id: s("id"),
        title: s("title"),
        group: s("group"),
        position: n("position"),
        total: n("total"),
        next,
        next_known: true,
        held: flag("frozen") || flag("blanked"),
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
        assert!(l.next_known && l.next.is_none() && !l.held);
        let body = r#"{"live":{"id":"p1","title":"H","group":"Verse 3","position":4,"total":5},"next":{"id":"p1","title":"H","text":"  ","same_presentation":true,"position":5},"blanked":true}"#;
        let l = parse_state(body).unwrap().unwrap();
        assert_eq!(
            l.next,
            Some(NextSlide {
                position: 5,
                has_text: false
            })
        );
        assert!(l.held);
        let body = r#"{"live":{"id":"p1","title":"H","group":"Verse 1","position":2,"total":5},"next":{"id":"p1","title":"H","text":"Line","same_presentation":true,"position":3}}"#;
        assert_eq!(
            parse_state(body).unwrap().unwrap().advance_target(),
            Some(3)
        );
        let body = r#"{"live":{"id":"p1","title":"H","group":"","position":5,"total":5},"next":{"id":"p2","title":"Other","text":"Line","same_presentation":false,"position":1}}"#;
        assert_eq!(parse_state(body).unwrap().unwrap().advance_target(), None);
        assert!(parse_state(r#"{"live":null}"#).unwrap().is_none());
        assert!(parse_state("nope").is_err());
    }
}
