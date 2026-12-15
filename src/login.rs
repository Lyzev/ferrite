use crate::api::{Client, Profile};
use crate::auth;
use crate::state::State;
use crate::store;
use rune::Tx;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl State {
    pub fn start_login(&mut self, tx: &mut Tx) {
        if self.busy {
            return;
        }
        self.save_settings_from_inputs();
        let client_id = self.client_id_input.text.trim().to_string();
        let client_id = if !client_id.is_empty() {
            client_id
        } else if let Some(env_id) = env_client_id() {
            env_id
        } else {
            self.status = Some("Add your Spotify Client ID first (developer.spotify.com/dashboard → your app → Client ID), or set FERRITE_SPOTIFY_CLIENT_ID.".to_string());
            return;
        };
        // Fixed port 8888: it's the redirect URI the login screen tells users to
        // register, so the code must use exactly that.
        let listener = match TcpListener::bind("127.0.0.1:8888") {
            Ok(l) => l,
            Err(_) => {
                self.status = Some("Port 8888 is already in use — close the other app using it, then try again.".to_string());
                return;
            }
        };
        let redirect = "http://127.0.0.1:8888/callback".to_string();
        let verifier = auth::new_verifier();
        let state_token = auth::new_state();
        let url = auth::authorize_url(
            &client_id,
            &redirect,
            &state_token,
            &auth::challenge(&verifier),
        );
        let Some(handle) = self.handle() else { return };
        self.login_url = None;
        let open_failed = match tx.open_url(&url) {
            Ok(()) => false,
            Err(e) => {
                eprintln!("open browser failed: {e}");
                self.login_url = Some(url.clone());
                true
            }
        };
        let save_generation = store::clear_generation();
        self.login_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.login_cancelling = false;
        let cancel = self.login_cancel.clone();
        self.busy = true;
        self.status = None;
        if open_failed {
            self.status = Some("Could not open your browser \u{2014} paste the sign-in link below into a browser tab to finish signing in.".to_string());
        }
        self.seq += 1;
        let seq = self.seq;
        std::thread::spawn(move || {
            let result = finish_login(listener, &client_id, &redirect, &verifier, &state_token, cancel, save_generation);
            handle.update_if(move |s, _| {
                if s.seq != seq {
                    return false;
                }
                match result {
                    Ok((client, profile, outcome)) => {
                        if s.login_cancelling {
                            // Worker saved before noticing the late cancel:
                            // undo the persist synchronously (rare path), only
                            // if that save is still the current generation.
                            if let store::SaveOutcome::Saved(g) = outcome
                                && store::token_generation() == g
                            {
                                store::clear_refresh_token();
                            }
                            s.busy = false;
                            s.login_cancelling = false;
                            s.login_url = None;
                            s.status = None;
                        } else if outcome == store::SaveOutcome::Stale {
                            // A sign-out/another save superseded this login:
                            // never install the unpersisted client.
                            s.busy = false;
                            s.login_url = None;
                            s.status =
                                Some("Sign-in was superseded \u{2014} try signing in again.".to_string());
                        } else {
                            if let store::SaveOutcome::Saved(g) = outcome {
                                client.adopt_epoch(g);
                            }
                            let failed = outcome == store::SaveOutcome::Failed;
                            s.apply_login(client, profile);
                            if failed {
                                s.status = Some("Signed in for this session, but Ferrite couldn't save your sign-in on this device \u{2014} you'll be asked to sign in again next launch.".to_string());
                            }
                        }
                    }
                    Err(message) if message == "LOGIN_CANCELLED" => {
                        s.busy = false;
                        s.login_cancelling = false;
                        s.login_url = None;
                        s.status = None;
                    }
                    Err(message) => {
                        s.busy = false;
                        s.login_cancelling = false;
                        s.login_url = None;
                        s.status = Some(message);
                    }
                }
                true
            });
        });
    }

    /// On launch: if a refresh token is stored, silently sign back in.
    pub fn kick_saved_login(&mut self) {
        self.seq += 1;
        let seq = self.seq;
        let Some(handle) = self.handle() else { return };
        let cached_profile = match (&self.settings.profile_name, &self.settings.profile_id) {
            (Some(name), Some(id)) => Some(Profile {
                id: id.clone(),
                display_name: name.clone(),
                product: String::new(),
            }),
            _ => None,
        };
        std::thread::spawn(move || {
            let Some((client_id, refresh)) = store::load_refresh_token() else {
                return;
            };
            let token = auth::Token {
                access: String::new(),
                refresh,
                client_id,
                expires_at: Instant::now(),
            };
            let client = Client::new(token);
            // Skip /me entirely when we have a cached profile: that endpoint has its
            // own small quota bucket and 429s long before anything else. A 429 there
            // must not block sign-in (the token itself is proven by the refresh).
            let result = match cached_profile {
                Some(profile) => Ok((client.clone(), profile)),
                None => match client.me() {
                    Ok(profile) => Ok((client.clone(), profile)),
                    Err(e) if e.contains("rate-limiting") => {
                        Ok((client.clone(), fallback_profile()))
                    }
                    Err(e) => Err(e),
                },
            };
            handle.update_if(move |s, _| {
                if s.seq != seq {
                    return false;
                }
                match result {
                    Ok((client, profile)) => s.apply_login(client, profile),
                    Err(message) => s.status = Some(message),
                }
                true
            });
        });
    }
}

pub(crate) fn env_client_id() -> Option<String> {
    std::env::var("FERRITE_SPOTIFY_CLIENT_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Blocks until Spotify redirects back to loopback, exchanges the code, persists the
/// refresh token, and fetches the profile. Runs on its own thread.
fn finish_login(
    listener: TcpListener,
    client_id: &str,
    redirect: &str,
    verifier: &str,
    expected_state: &str,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    save_generation: u64,
) -> Result<(Arc<Client>, Profile, store::SaveOutcome), String> {
    use std::sync::atomic::Ordering;
    listener
        .set_nonblocking(true)
        .map_err(|e| { eprintln!("listener setup failed: {e}"); "Local sign-in listener failed.".to_string() })?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if cancel.load(Ordering::Relaxed) {
                    return Err("LOGIN_CANCELLED".to_string());
                }
                if Instant::now() > deadline {
                    return Err("Login timed out — no browser redirect arrived.".to_string());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("login listener failed: {e}");
                return Err("Local sign-in listener failed.".to_string());
            }
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let mut buf = vec![0u8; 16384];
    let n = stream.read(&mut buf).unwrap_or(0);
    let request = String::from_utf8_lossy(&buf[..n]).into_owned();
    if cancel.load(Ordering::Relaxed) {
        write_failure_reply(&mut stream);
        return Err("LOGIN_CANCELLED".to_string());
    }
    let params = parse_query(&request);
    if let Some(error) = params.get("error") {
        write_failure_reply(&mut stream);
        return Err(format!("Spotify login was cancelled ({error})."));
    }
    let code = match params.get("code") {
        Some(code) => code.clone(),
        None => {
            write_failure_reply(&mut stream);
            return Err("Spotify redirect had no auth code.".to_string());
        }
    };
    if params.get("state").map(String::as_str) != Some(expected_state) {
        write_failure_reply(&mut stream);
        return Err("Login state mismatch — please try again.".to_string());
    }

    if cancel.load(Ordering::Relaxed) {
        write_failure_reply(&mut stream);
        return Err("LOGIN_CANCELLED".to_string());
    }
    let agent = crate::api::http_agent();
    let token = match auth::exchange_code(&agent, client_id, &code, redirect, verifier) {
        Ok(token) => token,
        Err(e) => {
            write_failure_reply(&mut stream);
            return Err(e);
        }
    };
    // Cancelled during the exchange: do not persist or apply the credential.
    if cancel.load(Ordering::Relaxed) {
        write_failure_reply(&mut stream);
        return Err("LOGIN_CANCELLED".to_string());
    }
    let save_client_id = token.client_id.clone();
    let save_refresh = token.refresh.clone();
    let client = Client::new(token);
    // The token exchange already proved auth; a /me failure (e.g. its quota bucket
    // returning 429) must not abort an otherwise successful login.
    let profile = client.me().unwrap_or_else(|_| fallback_profile());
    // Final cancel check BEFORE persisting: cancelling during /me must not
    // save a credential the user just rejected.
    if cancel.load(Ordering::Relaxed) {
        write_failure_reply(&mut stream);
        return Err("LOGIN_CANCELLED".to_string());
    }
    // Persist on the worker (keyring latency never blocks the UI thread);
    // the generation guard discards the write if a sign-out intervened, and
    // the ack clears it if the user cancelled late.
    let saved = store::save_refresh_token_clear_gen(&save_client_id, &save_refresh, save_generation);
    // Only now -- save outcome known -- tell the browser the truth.
    if matches!(saved, store::SaveOutcome::Saved(_)) && !cancel.load(Ordering::Relaxed) {
        let reply = "<html><body style=\"font-family:sans-serif;text-align:center;margin-top:18vh\">\
                     <h2>Ferrite connected</h2><p>You can close this tab and return to Ferrite.</p>\
                     </body></html>";
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{}",
            reply.len(),
            reply
        );
        let _ = stream.flush();
    } else {
        write_failure_reply(&mut stream);
    }
    Ok((client, profile, saved))
}

fn fallback_profile() -> Profile {
    Profile {
        id: String::new(),
        display_name: "Spotify user".to_string(),
        product: String::new(),
    }
}

fn parse_query(request: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let Some(target) = request.split_whitespace().nth(1) else {
        return out;
    };
    let Some(query) = target.split('?').nth(1) else {
        return out;
    };
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            out.insert(k.to_string(), percent_decode(v));
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&value[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn write_failure_reply(stream: &mut std::net::TcpStream) {
    let reply = "<html><body style=\"font-family:sans-serif;text-align:center;margin-top:18vh\">\
                 <h2>Sign-in didn\'t complete</h2><p>Return to Ferrite and check its status.</p></body></html>";
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{}",
        reply.len(),
        reply
    );
    let _ = stream.flush();
}
