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
    use std::fmt::Write as _;
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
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

    fn hex_nibble(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'A'..=b'F' => Some(b - b'A' + 10),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }

    /// Test-only form decoder that also enforces canonical encoding: only
    /// unreserved bytes may appear raw, and percent escapes must use uppercase hex.
    fn decode_form(value: &str) -> Vec<u8> {
        let bytes = value.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                assert!(i + 2 < bytes.len(), "dangling escape in {value:?}");
                assert!(
                    bytes[i + 1].is_ascii_digit() || bytes[i + 1].is_ascii_uppercase(),
                    "non-uppercase hex in {value:?}"
                );
                assert!(
                    bytes[i + 2].is_ascii_digit() || bytes[i + 2].is_ascii_uppercase(),
                    "non-uppercase hex in {value:?}"
                );
                let hi = hex_nibble(bytes[i + 1]).unwrap_or_else(|| panic!("bad hex in {value:?}"));
                let lo = hex_nibble(bytes[i + 2]).unwrap_or_else(|| panic!("bad hex in {value:?}"));
                out.push((hi << 4) | lo);
                i += 3;
            } else {
                let b = bytes[i];
                assert!(
                    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'),
                    "unexpected raw byte {b:#04x} in {value:?}"
                );
                out.push(b);
                i += 1;
            }
        }
        out
    }

    struct Prng(u64);

    impl Prng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: u32) -> u32 {
            (self.next() % u64::from(n)) as u32
        }
    }

    #[test]
    fn form_encode_covers_unreserved_reserved_and_unicode() {
        assert_eq!(form_encode("AZaz09-_.~"), "AZaz09-_.~");
        assert_eq!(form_encode(" "), "%20");
        assert_eq!(form_encode("+"), "%2B");
        assert_eq!(form_encode("%"), "%25");
        assert_eq!(form_encode("a/b?c=d&e#f"), "a%2Fb%3Fc%3Dd%26e%23f");
        assert_eq!(form_encode("\0\n\r\t"), "%00%0A%0D%09");
        assert_eq!(form_encode("€é😀"), "%E2%82%AC%C3%A9%F0%9F%98%80");

        let all_ascii: String = (0u8..=0x7f).map(char::from).collect();
        for input in [
            String::new(),
            all_ascii,
            "https://127.0.0.1:8888/callback?x=1&y=2".to_string(),
            "state+with=reserved&chars#%".to_string(),
            "unicode \u{20ac} \u{e9} \u{1f600} \u{10ffff}".to_string(),
        ] {
            let encoded = form_encode(&input);
            assert_eq!(decode_form(&encoded), input.as_bytes());
        }

        let mut rng = Prng(0x1234_5678_9abc_def0);
        let alphabet = [
            '\0',
            '\n',
            ' ',
            '+',
            '%',
            '&',
            '=',
            '/',
            '?',
            '#',
            '-',
            '_',
            '.',
            '~',
            'A',
            'z',
            '0',
            '9',
            '\u{e9}',
            '\u{20ac}',
            '\u{1f600}',
        ];
        for _ in 0..500 {
            let len = rng.below(40) as usize;
            let mut input = String::new();
            for _ in 0..len {
                input.push(alphabet[rng.below(alphabet.len() as u32) as usize]);
            }
            let encoded = form_encode(&input);
            assert_eq!(decode_form(&encoded), input.as_bytes(), "input {input:?}");
            assert!(!encoded.contains('+'));
            assert!(!encoded.contains(' '));
        }
    }

    #[test]
    fn pkce_verifier_state_and_challenge_are_urlsafe_and_distinct() {
        use std::collections::HashSet;

        let mut seen_v = HashSet::new();
        let mut seen_s = HashSet::new();
        let mut seen_c = HashSet::new();
        for _ in 0..64 {
            let v = new_verifier();
            let s = new_state();
            let c = challenge(&v);
            for value in [&v, &s, &c] {
                assert_eq!(value.len(), 43);
                assert!(
                    value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                );
                assert!(!value.contains('='));
            }
            assert!(seen_v.insert(v));
            assert!(seen_s.insert(s));
            assert!(seen_c.insert(c));
        }
        // RFC 7636 verifier length range is 43..=128; our generator stays at 43.
        assert_eq!(challenge(""), "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU");
    }

    #[test]
    fn authorize_url_has_exactly_encoded_parameters() {
        let client = "id&evil=1+2 %";
        let redirect = "http://127.0.0.1:8888/callback?x=1&y=2";
        let state = "s&t=a+t%e2%82%ac\u{e9}";
        let challenge = "c#h_a.l~+ /&=";
        let url = authorize_url(client, redirect, state, challenge);
        let (base, query) = url.split_once('?').expect("query string");
        assert_eq!(base, "https://accounts.spotify.com/authorize");
        assert!(!url.contains('#'));

        let mut params = std::collections::HashMap::new();
        for pair in query.split('&') {
            let (k, v) = pair.split_once('=').expect("key=value pair");
            assert!(
                params.insert(k.to_string(), decode_form(v)).is_none(),
                "duplicate parameter {k}"
            );
        }
        let expect = |k: &str, v: &str| {
            let got = params.get(k).and_then(|b| std::str::from_utf8(b).ok());
            assert_eq!(got, Some(v), "parameter {k}");
        };
        expect("response_type", "code");
        expect("client_id", client);
        expect("redirect_uri", redirect);
        expect("scope", SCOPES);
        expect("state", state);
        expect("code_challenge_method", "S256");
        expect("code_challenge", challenge);
        assert_eq!(params.len(), 7);
    }

    #[test]
    fn expiry_clamps_server_lifetimes_and_never_panics() {
        let cap = Duration::from_secs(60 * 60 * 24 * 365);
        for (expires_in, expected) in [
            (u64::MAX, cap),
            (cap.as_secs(), cap),
            (cap.as_secs() + 1, cap),
            (3600, Duration::from_secs(3600)),
            (0, Duration::ZERO),
        ] {
            let before = Instant::now();
            let exp = expiry_after(expires_in);
            let after = Instant::now();
            assert!(
                exp >= before + expected,
                "expires_in {expires_in} too early"
            );
            assert!(exp <= after + expected, "expires_in {expires_in} too late");
        }
    }

    #[test]
    fn token_refresh_needed_uses_sixty_second_window() {
        let make = |expires_at| Token {
            access: "a".to_string(),
            refresh: "r".to_string(),
            client_id: "c".to_string(),
            expires_at,
        };
        assert!(make(Instant::now()).refresh_needed());
        assert!(make(Instant::now() + Duration::from_secs(30)).refresh_needed());
        assert!(!make(Instant::now() + Duration::from_secs(120)).refresh_needed());
        assert!(!make(Instant::now() + Duration::from_secs(3600)).refresh_needed());
    }

    #[test]
    fn token_response_deserialization_requires_access_and_expiry() {
        let full: TokenResponse =
            serde_json::from_str(r#"{"access_token":"a","refresh_token":"r","expires_in":3600}"#)
                .unwrap();
        assert_eq!(full.access_token, "a");
        assert_eq!(full.refresh_token.as_deref(), Some("r"));
        assert_eq!(full.expires_in, 3600);
        let no_refresh: TokenResponse =
            serde_json::from_str(r#"{"access_token":"a","expires_in":3600}"#).unwrap();
        assert_eq!(no_refresh.refresh_token, None);
        let null_refresh: TokenResponse =
            serde_json::from_str(r#"{"access_token":"a","refresh_token":null,"expires_in":0}"#)
                .unwrap();
        assert_eq!(null_refresh.refresh_token, None);

        for bad in [
            r#"{}"#,
            r#"{"access_token":"a"}"#,
            r#"{"expires_in":1}"#,
            r#"{"access_token":null,"expires_in":1}"#,
            r#"{"access_token":"a","expires_in":-1}"#,
            r#"{"access_token":"a","expires_in":1e400}"#,
            r#"{"access_token":"a","expires_in":1.5}"#,
            r#"{"access_token":"a","expires_in":"1"}"#,
        ] {
            assert!(
                serde_json::from_str::<TokenResponse>(bad).is_err(),
                "accepted {bad}"
            );
        }
    }

    #[test]
    fn auth_expired_message_matches_exactly() {
        assert!(is_auth_expired(AUTH_EXPIRED_MSG));
        assert!(!is_auth_expired(""));
        assert!(!is_auth_expired(&format!("{AUTH_EXPIRED_MSG} ")));
        assert!(!is_auth_expired(&format!("{AUTH_EXPIRED_MSG}.")));
        assert!(!is_auth_expired(&AUTH_EXPIRED_MSG.to_lowercase()));
        assert!(!is_auth_expired(
            "Your Spotify sign-in expired or was revoked - please sign in again."
        ));
    }
}
