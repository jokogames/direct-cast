//! Twitch sign-in (Device Code Grant Flow, public client) and Helix calls.
//!
//! The device flow needs no client secret and no local HTTP server, which suits a
//! desktop app: the user confirms a code in the browser while we poll for the token.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};

use crate::sync::lock;

pub mod channel;
pub mod chat;

const EDIT_INFO: &str = "channel:manage:broadcast";
const CHAT: [&str; 2] = ["user:read:chat", "user:write:chat"];
/// All that is asked at once, so people log in once: the key, the infos of the stream, the chat.
pub const SCOPES: &str =
    "channel:read:stream_key channel:manage:broadcast user:read:chat user:write:chat";
const DEVICE_URL: &str = "https://id.twitch.tv/oauth2/device";
const TOKEN_URL: &str = "https://id.twitch.tv/oauth2/token";
const VALIDATE_URL: &str = "https://id.twitch.tv/oauth2/validate";
const HELIX: &str = "https://api.twitch.tv/helix";
const INGEST_URL: &str = "rtmp://live.twitch.tv/app";

const KEYRING_SERVICE: &str = "DirectCast";
const KEYRING_USER: &str = "twitch";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
}

#[derive(Debug, Clone)]
pub struct Account {
    pub user_id: String,
    pub login: String,
    /// Whether the person allowed changing the infos of the stream: older logins did not ask.
    pub can_edit: bool,
    /// Whether they allowed reading and writing in the chat.
    pub can_chat: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
}

impl From<TokenResponse> for Tokens {
    fn from(t: TokenResponse) -> Self {
        Self {
            access_token: t.access_token,
            refresh_token: t.refresh_token,
        }
    }
}

#[derive(Deserialize)]
struct ErrorResponse {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct ValidateResponse {
    login: String,
    user_id: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct StreamKeyItem {
    stream_key: String,
}

#[derive(Deserialize)]
struct StreamKeyResponse {
    data: Vec<StreamKeyItem>,
}

#[derive(Debug, PartialEq)]
enum PollOutcome {
    Pending,
    SlowDown,
    Failed(String),
}

fn classify_poll_error(message: &str) -> PollOutcome {
    match message {
        "authorization_pending" => PollOutcome::Pending,
        "slow_down" => PollOutcome::SlowDown,
        "access_denied" => PollOutcome::Failed("connexion refusée sur Twitch".into()),
        "expired_token" | "invalid device code" => {
            PollOutcome::Failed("le code a expiré, recommence la connexion".into())
        }
        other => PollOutcome::Failed(format!("erreur Twitch : {other}")),
    }
}

pub fn ingest_url(stream_key: &str) -> String {
    format!("{INGEST_URL}/{stream_key}")
}

fn http() -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(concat!("DirectCast/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("HTTP client initialisation failed")
}

pub fn start_device_flow(client_id: &str) -> Result<DeviceCode> {
    let resp = http()?
        .post(DEVICE_URL)
        .form(&[("client_id", client_id), ("scopes", SCOPES)])
        .send()?;
    if !resp.status().is_success() {
        let status = resp.status();
        let msg = resp
            .json::<ErrorResponse>()
            .map(|e| e.message)
            .unwrap_or_default();
        bail!(
            "Twitch a refusé la demande ({status}) : {msg}. Vérifie le Client ID et que l'application est de type « Public »."
        );
    }
    Ok(resp.json()?)
}

pub fn poll_device_flow(client_id: &str, code: &DeviceCode) -> Result<Tokens> {
    let client = http()?;
    let deadline = Instant::now() + Duration::from_secs(code.expires_in);
    let mut interval = Duration::from_secs(code.interval.max(1));
    loop {
        if Instant::now() > deadline {
            bail!("le code a expiré, recommence la connexion");
        }
        std::thread::sleep(interval);
        let resp = client
            .post(TOKEN_URL)
            .form(&[
                ("client_id", client_id),
                ("scopes", SCOPES),
                ("device_code", code.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()?;
        if resp.status().is_success() {
            return Ok(resp.json::<TokenResponse>()?.into());
        }
        let msg = resp
            .json::<ErrorResponse>()
            .map(|e| e.message)
            .unwrap_or_default();
        match classify_poll_error(&msg) {
            PollOutcome::Pending => {}
            PollOutcome::SlowDown => interval += Duration::from_secs(1),
            PollOutcome::Failed(e) => bail!(e),
        }
    }
}

fn refresh(client_id: &str, tokens: &Tokens) -> Result<Tokens> {
    let resp = http()?
        .post(TOKEN_URL)
        .form(&[
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", tokens.refresh_token.as_str()),
        ])
        .send()?;
    if !resp.status().is_success() {
        bail!("session Twitch expirée, reconnecte-toi");
    }
    Ok(resp.json::<TokenResponse>()?.into())
}

/// `Ok(None)` means the token is expired or revoked.
fn validate(tokens: &Tokens) -> Result<Option<Account>> {
    let resp = http()?
        .get(VALIDATE_URL)
        .header("Authorization", format!("OAuth {}", tokens.access_token))
        .send()?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Ok(None);
    }
    if !resp.status().is_success() {
        bail!("validation du jeton impossible ({})", resp.status());
    }
    let v: ValidateResponse = resp.json()?;
    let scopes = v.scopes.unwrap_or_default();
    let allows = |scope: &str| scopes.iter().any(|s| s == scope);
    Ok(Some(Account {
        user_id: v.user_id,
        login: v.login,
        can_edit: allows(EDIT_INFO),
        can_chat: CHAT.into_iter().all(allows),
    }))
}

/// Refreshes the token when needed; a refreshed token is persisted right away because
/// Twitch refresh tokens of public clients are single-use.
pub fn ensure_valid(client_id: &str, tokens: Tokens) -> Result<(Tokens, Account)> {
    if let Some(acc) = validate(&tokens)? {
        return Ok((tokens, acc));
    }
    let fresh = refresh(client_id, &tokens)?;
    store_tokens(&fresh);
    let acc = validate(&fresh)?.ok_or_else(|| anyhow!("jeton renouvelé refusé par Twitch"))?;
    Ok((fresh, acc))
}

/// Someone logged in. Calls may come from several threads.
pub struct Session {
    pub account: Account,
    client_id: String,
    tokens: Mutex<Tokens>,
}

impl Session {
    pub fn new(client_id: String, tokens: Tokens, account: Account) -> Self {
        Self {
            account,
            client_id,
            tokens: Mutex::new(tokens),
        }
    }

    /// Sends a request to Twitch, with a new token if the one held has expired.
    fn send(&self, request: impl Fn(&Client) -> RequestBuilder) -> Result<Response> {
        let http = http()?;
        let send = |token: &str| {
            request(&http)
                .bearer_auth(token)
                .header("Client-Id", &self.client_id)
                .send()
                .map_err(|e| e.without_url())
        };
        let used = lock(&self.tokens).access_token.clone();
        let resp = send(&used)?;
        if resp.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(resp);
        }
        let token = {
            let mut tokens = lock(&self.tokens);
            // Another thread may have been here: each refresh token works once.
            if tokens.access_token == used {
                *tokens = refresh(&self.client_id, &tokens)?;
                store_tokens(&tokens);
            }
            tokens.access_token.clone()
        };
        Ok(send(&token)?)
    }

    pub fn stream_key(&self) -> Result<String> {
        let user = &self.account.user_id;
        let resp = self.send(|http| {
            http.get(format!("{HELIX}/streams/key"))
                .query(&[("broadcaster_id", user)])
        })?;
        if !resp.status().is_success() {
            bail!(
                "récupération de la clé de stream impossible ({})",
                resp.status()
            );
        }
        let r: StreamKeyResponse = resp.json()?;
        r.data
            .into_iter()
            .next()
            .map(|i| i.stream_key)
            .context("Twitch n'a renvoyé aucune clé de stream")
    }
}

// Tokens live in the Windows Credential Manager, never on disk in clear.

fn entry() -> Option<keyring::Entry> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).ok()
}

pub fn load_tokens() -> Option<Tokens> {
    let json = entry()?.get_password().ok()?;
    serde_json::from_str(&json).ok()
}

pub fn store_tokens(tokens: &Tokens) {
    if let (Some(e), Ok(json)) = (entry(), serde_json::to_string(tokens)) {
        let _ = e.set_password(&json);
    }
}

pub fn clear_tokens() {
    if let Some(e) = entry() {
        let _ = e.delete_credential();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_errors_are_classified() {
        assert_eq!(
            classify_poll_error("authorization_pending"),
            PollOutcome::Pending
        );
        assert_eq!(classify_poll_error("slow_down"), PollOutcome::SlowDown);
        assert!(matches!(
            classify_poll_error("access_denied"),
            PollOutcome::Failed(_)
        ));
        assert!(matches!(
            classify_poll_error("expired_token"),
            PollOutcome::Failed(_)
        ));
        match classify_poll_error("weird") {
            PollOutcome::Failed(m) => assert!(m.contains("weird")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn ingest_url_appends_key() {
        assert_eq!(ingest_url("live_123"), "rtmp://live.twitch.tv/app/live_123");
    }

    #[test]
    fn device_code_response_parses() {
        let json = r#"{"device_code":"d","expires_in":1800,"interval":5,
            "user_code":"ABCDEFGH","verification_uri":"https://www.twitch.tv/activate?device-code=ABCDEFGH"}"#;
        let c: DeviceCode = serde_json::from_str(json).unwrap();
        assert_eq!(c.user_code, "ABCDEFGH");
        assert_eq!(c.interval, 5);
    }

    #[test]
    fn token_and_stream_key_responses_parse() {
        let t: Tokens = serde_json::from_str::<TokenResponse>(
            r#"{"access_token":"a","refresh_token":"r","expires_in":1,"scope":["x"],"token_type":"bearer"}"#,
        )
        .unwrap()
        .into();
        assert_eq!(
            t,
            Tokens {
                access_token: "a".into(),
                refresh_token: "r".into()
            }
        );
        let k: StreamKeyResponse =
            serde_json::from_str(r#"{"data":[{"stream_key":"live_1"}]}"#).unwrap();
        assert_eq!(k.data[0].stream_key, "live_1");
    }

    #[test]
    fn tokens_roundtrip_through_json() {
        let t = Tokens {
            access_token: "a".into(),
            refresh_token: "r".into(),
        };
        let back: Tokens = serde_json::from_str(&serde_json::to_string(&t).unwrap()).unwrap();
        assert_eq!(back, t);
    }
}
