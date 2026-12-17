//! Spotify OAuth: Authorization Code + PKCE against a loopback listener.
//! No client secret exists anywhere in this flow (public client + PKCE, per Spotify docs).

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

// No `streaming`: local playback uses a separate librespot-oauth login (official client
// ID) whose blob credentials are cached in the cache directory.
pub const SCOPES: &str = "user-read-private user-library-read user-library-modify \
    playlist-read-private playlist-read-collaborative playlist-modify-private \
    playlist-modify-public user-read-playback-state user-modify-playback-state \
    user-read-currently-playing user-follow-read user-read-recently-played user-top-read";

/// Returned when Spotify rejects a refresh/authorization code as expired or revoked.
pub(crate) const AUTH_EXPIRED_MSG: &str =
    "Your Spotify sign-in expired or was revoked \u{2014} please sign in again.";

pub(crate) fn is_auth_expired(message: &str) -> bool {
    message == AUTH_EXPIRED_MSG
}

#[derive(Clone)]
pub struct Token {
    pub access: String,
    pub refresh: String,
    pub client_id: String,
    pub expires_at: Instant,
}

impl Token {
    pub fn refresh_needed(&self) -> bool {
        self.expires_at.saturating_duration_since(Instant::now()) < Duration::from_secs(60)
    }
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    expires_in: u64,
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// PKCE verifier (43–128 chars, URL-safe alphabet) and a fresh anti-CSRF state.
pub fn new_verifier() -> String {
    random_token()
}
pub fn new_state() -> String {
    random_token()
}

pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn authorize_url(client_id: &str, redirect_uri: &str, state: &str, challenge: &str) -> String {
    format!(
        "https://accounts.spotify.com/authorize?response_type=code&client_id={}\
         &redirect_uri={}&scope={}&state={}&code_challenge_method=S256&code_challenge={}",
        form_encode(client_id),
        form_encode(redirect_uri),
        form_encode(SCOPES),
        form_encode(state),
        form_encode(challenge),
    )
}

/// Clamp server-supplied lifetimes so `Instant + Duration` can never overflow.
fn expiry_after(expires_in: u64) -> Instant {
    let secs = expires_in.min(60 * 60 * 24 * 365);
    Instant::now()
        .checked_add(Duration::from_secs(secs))
        .unwrap_or_else(|| Instant::now() + Duration::from_secs(3600))
}

pub fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn token_request(agent: &ureq::Agent, form: &[(&str, &str)]) -> Result<TokenResponse, String> {
    let resp = match agent
        .post("https://accounts.spotify.com/api/token")
        .send_form(form)
    {
        Ok(resp) => resp,
        Err(ureq::Error::Status(code, resp)) => {
            let detail = resp.into_string().unwrap_or_default();
            let error = serde_json::from_str::<serde_json::Value>(&detail)
                .ok()
                .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
            if matches!(code, 400 | 401) && error.as_deref() == Some("invalid_grant") {
                eprintln!("token request rejected: {detail}");
                return Err(AUTH_EXPIRED_MSG.to_string());
            }
            eprintln!("token request failed: HTTP {code}: {detail}");
            return Err(
                "Sign-in request failed \u{2014} check your connection and Client ID.".to_string(),
            );
        }
        Err(e) => {
            eprintln!("token request failed: {e}");
            return Err(
                "Sign-in request failed \u{2014} check your connection and Client ID.".to_string(),
            );
        }
    };
    resp.into_json::<TokenResponse>().map_err(|e| {
        eprintln!("bad token response: {e}");
        "The sign-in response could not be read. Try again.".to_string()
    })
}

pub fn exchange_code(
    agent: &ureq::Agent,
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Token, String> {
    let resp = token_request(
        agent,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", client_id),
            ("code_verifier", verifier),
        ],
    )?;
    Ok(Token {
        access: resp.access_token,
        refresh: resp.refresh_token.unwrap_or_default(),
        client_id: client_id.to_string(),
        expires_at: expiry_after(resp.expires_in),
    })
}

/// Refreshes `token` in place; keeps the old refresh token if Spotify doesn't rotate it.
pub fn refresh(agent: &ureq::Agent, token: &mut Token) -> Result<(), String> {
    let resp = token_request(
        agent,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &token.refresh),
            ("client_id", &token.client_id),
        ],
    )?;
    token.access = resp.access_token;
    if let Some(new_refresh) = resp.refresh_token {
        token.refresh = new_refresh;
    }
    token.expires_at = expiry_after(resp.expires_in);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn form_encode_escapes_reserved() {
        assert_eq!(
            form_encode("http://127.0.0.1:8888/cb"),
            "http%3A%2F%2F127.0.0.1%3A8888%2Fcb"
        );
    }
}
