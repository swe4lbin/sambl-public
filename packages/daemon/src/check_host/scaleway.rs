//! Power control of a Scaleway Instance (ADR-007 section 7), on the
//! Instances API v1: `GET /instance/v1/zones/{zone}/servers/{id}` for the
//! state, `POST .../servers/{id}/action` with `poweron` or `poweroff`
//! (`poweroff` keeps the server's volumes and its flexible IP). It reads the
//! state before acting, so it never sends `poweron` to a server already
//! starting or running. It only powers the configured server on and off:
//! nothing here creates, deletes or resizes servers or volumes.
//!
//! The API token is read from its user-only file for each call and goes
//! only into the `X-Auth-Token` header: requests are logged without
//! headers, and every error text is scrubbed of the token.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use super::power::{PowerControl, PowerState, Token};

/// The real API; tests point `SAMBL_SCALEWAY_API_URL` at the fake.
pub(crate) const SCALEWAY_API: &str = "https://api.scaleway.com";

/// One API call's time limit.
const API_TIMEOUT: Duration = Duration::from_secs(20);

/// Longest error text kept from an API answer.
const ERROR_MAX: usize = 300;

/// A zone or server id the API URL takes as it is.
pub(crate) fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub(crate) struct Scaleway {
    pub api: String,
    pub zone: String,
    pub server_id: String,
    pub token_file: PathBuf,
}

/// What the API calls a server's state, as a [`PowerState`].
fn parse_state(text: &str) -> PowerState {
    match text {
        "running" => PowerState::Running,
        "starting" => PowerState::Starting,
        "stopped" | "stopped in place" => PowerState::Stopped,
        "stopping" => PowerState::Stopping,
        other => PowerState::Unknown(other.to_string()),
    }
}

/// `text` cut to `max` characters.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// The API's `message` from an error body, else its first line.
fn api_message(body: &str) -> String {
    let message = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("message")
                .and_then(|message| message.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.lines().next().unwrap_or_default().to_string());
    message.trim().to_string()
}

impl Scaleway {
    fn server_url(&self) -> String {
        format!(
            "{}/instance/v1/zones/{}/servers/{}",
            self.api.trim_end_matches('/'),
            self.zone,
            self.server_id
        )
    }

    /// "Scaleway server <id> in <zone>".
    pub fn name(&self) -> String {
        format!("Scaleway server {} in {}", self.server_id, self.zone)
    }

    fn token(&self) -> Result<Token, String> {
        if self.api.trim_end_matches('/') == SCALEWAY_API && crate::test_mode::active() {
            return Err(
                "test mode calls no real Scaleway API; point SAMBL_SCALEWAY_API_URL at the fake"
                    .into(),
            );
        }
        if !valid_id(&self.zone) || !valid_id(&self.server_id) {
            return Err(format!(
                "the zone and server id must be letters, digits and '-', not {:?} and {:?}",
                self.zone, self.server_id
            ));
        }
        Token::read(&self.token_file)
    }

    fn agent() -> ureq::Agent {
        ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .timeout_global(Some(API_TIMEOUT))
                .http_status_as_error(false)
                .build(),
        )
    }

    /// The answer's status and body, or why there is none; the token
    /// scrubbed out of every text.
    fn call(&self, token: &Token, action: Option<&str>) -> Result<(u16, String), String> {
        let agent = Self::agent();
        let result = match action {
            None => agent
                .get(&self.server_url())
                .header("X-Auth-Token", token.expose())
                .call(),
            Some(action) => agent
                .post(&format!("{}/action", self.server_url()))
                .header("X-Auth-Token", token.expose())
                .header("Content-Type", "application/json")
                .send(serde_json::json!({ "action": action }).to_string()),
        };
        let what = action.unwrap_or("state");
        tracing::debug!(server = %self.server_id, zone = %self.zone, what, "Scaleway API call");
        let mut response = result.map_err(|error| {
            token.scrub(&format!(
                "the Scaleway API cannot be reached ({what}): {error}"
            ))
        })?;
        let status = response.status().as_u16();
        let mut body = String::new();
        let _ = response
            .body_mut()
            .as_reader()
            .take(64 * 1024)
            .read_to_string(&mut body);
        Ok((status, token.scrub(&body)))
    }

    fn failed(&self, what: &str, status: u16, body: &str) -> String {
        let message = cut(&api_message(body), ERROR_MAX);
        let hint = match status {
            401 | 403 => {
                ": check the API token (an IAM API key allowed to power the project's instances)"
            }
            404 => ": check the zone and server id",
            _ => "",
        };
        format!(
            "the Scaleway API answered {status} to {what} for {}{}{hint}",
            self.name(),
            if message.is_empty() {
                String::new()
            } else {
                format!(": {message}")
            }
        )
    }

    fn read_state(&self, token: &Token) -> Result<PowerState, String> {
        let (status, body) = self.call(token, None)?;
        if !(200..300).contains(&status) {
            return Err(self.failed("the state request", status, &body));
        }
        let value: serde_json::Value = serde_json::from_str(&body).map_err(|error| {
            format!(
                "the Scaleway API sent a server state that is not JSON ({error}) for {}",
                self.name()
            )
        })?;
        let state = value
            .pointer("/server/state")
            .and_then(|state| state.as_str())
            .ok_or_else(|| format!("the Scaleway API sent no state for {}", self.name()))?;
        Ok(parse_state(state))
    }

    fn act(&self, token: &Token, action: &str) -> Result<(), String> {
        let (status, body) = self.call(token, Some(action))?;
        if (200..300).contains(&status) {
            tracing::info!(server = %self.server_id, zone = %self.zone, action, "Scaleway server power action sent");
            Ok(())
        } else {
            Err(self.failed(action, status, &body))
        }
    }
}

impl PowerControl for Scaleway {
    fn ensure_up(&self) -> Result<PowerState, String> {
        let token = self.token()?;
        match self.read_state(&token)? {
            PowerState::Stopped => {
                self.act(&token, "poweron")?;
                Ok(PowerState::Starting)
            }
            PowerState::Unknown(state) => Err(format!(
                "{} is {state}: Sambl powers it on only from stopped",
                self.name()
            )),
            // Running, starting, or stopping (a later call powers it on).
            state => Ok(state),
        }
    }

    fn idle(&self) -> Result<PowerState, String> {
        let token = self.token()?;
        match self.read_state(&token)? {
            PowerState::Running => {
                self.act(&token, "poweroff")?;
                Ok(PowerState::Stopping)
            }
            // Starting: someone wants it. Stopped, stopping: nothing to do.
            state => Ok(state),
        }
    }

    fn state(&self) -> Result<PowerState, String> {
        let token = self.token()?;
        self.read_state(&token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_and_error_messages_read_like_the_api() {
        assert_eq!(parse_state("running"), PowerState::Running);
        assert_eq!(parse_state("stopped in place"), PowerState::Stopped);
        assert_eq!(parse_state("locked"), PowerState::Unknown("locked".into()));
        assert_eq!(
            api_message(r#"{"message":"authentication is denied","type":"denied_authentication"}"#),
            "authentication is denied"
        );
        assert_eq!(api_message("Bad Gateway\nmore"), "Bad Gateway");
        assert!(valid_id("nl-ams-1"));
        assert!(valid_id("00000000-1111-4222-8333-444444444444"));
        assert!(!valid_id("../servers"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
    }
}
