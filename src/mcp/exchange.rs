use anyhow::{Context, Result, bail};
use serde_json::Value;
use sha2::Digest;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::api;

const CLIENT_ID: &str = "writebook-mcp-server";
const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
const REFUSED_FOR: Duration = Duration::from_secs(60);
const RENEW_BEFORE: Duration = Duration::from_secs(15);
const REMEMBERED: usize = 10_000;

type TokenDigest = [u8; 32];

/// A Writebook API token the exchange handed out for one request's caller.
#[derive(Clone, PartialEq)]
pub struct ApiToken(pub String);

pub enum Exchanged {
    Token(ApiToken),
    Refused,
    Failed,
}

#[derive(Clone)]
pub struct Exchange {
    writebook: String,
    secret: Arc<String>,
    issued: Arc<Mutex<HashMap<TokenDigest, (ApiToken, Instant)>>>,
    refused: Arc<Mutex<HashMap<TokenDigest, Instant>>>,
}

impl Exchange {
    pub fn new(writebook: String, secret: String) -> Exchange {
        Exchange {
            writebook,
            secret: Arc::new(secret),
            issued: Default::default(),
            refused: Default::default(),
        }
    }

    /// Writebook answers a made-up token with invalid_grant only once the
    /// secret checks out, so a wrong secret stops the server before it starts.
    pub fn check_secret(&self) -> Result<()> {
        let (status, body) = self.post("wb_at_checking_the_secret")?;

        match (status, body["error"].as_str()) {
            (400, Some("invalid_grant")) => Ok(()),
            (401, _) => bail!(
                "{} didn't accept WRITEBOOK_MCP_SECRET. Check that your Writebook is up to date, that its MCP_SERVER_URL is set, and that its MCP_SERVER_SECRET is at least 32 characters and the same as WRITEBOOK_MCP_SECRET",
                self.writebook
            ),
            _ => bail!(
                "{} answered {status} when the MCP server checked its secret",
                self.writebook
            ),
        }
    }

    /// A Writebook API token for the caller (RFC 8693). The caller's own token
    /// only goes to the instance's /oauth/tokens.
    pub async fn for_api(&self, token: String) -> Exchanged {
        let digest: TokenDigest = sha2::Sha256::digest(token.as_bytes()).into();

        if let Some(issued) = self.issued_for(&digest) {
            Exchanged::Token(issued)
        } else if self.recently_refused(&digest) {
            Exchanged::Refused
        } else {
            let exchange = self.clone();
            let answer = tokio::task::spawn_blocking(move || exchange.post(&token)).await;

            match answer {
                Ok(Ok((200, body))) => match (body["access_token"].as_str(), body["expires_in"].as_u64()) {
                    (Some(issued), Some(expires_in)) => {
                        match Instant::now().checked_add(Duration::from_secs(expires_in)) {
                            Some(until) => {
                                let issued = ApiToken(issued.to_string());
                                self.remember_issued(digest, issued.clone(), until);
                                Exchanged::Token(issued)
                            }
                            None => Exchanged::Failed,
                        }
                    }
                    _ => Exchanged::Failed,
                },
                Ok(Ok((400, body))) if body["error"] == "invalid_grant" => {
                    self.remember_refused(digest);
                    Exchanged::Refused
                }
                _ => Exchanged::Failed,
            }
        }
    }

    /// Writebook turned the token away, so the caller's next request is
    /// exchanged again, and gets a 401 if Writebook refuses that too.
    pub fn forget(&self, token: &ApiToken) {
        let mut issued = self.issued.lock().unwrap_or_else(PoisonError::into_inner);
        issued.retain(|_, (issued, _)| issued != token);
    }

    fn post(&self, subject: &str) -> Result<(u16, Value)> {
        let mut response = api::agent()
            .post(&format!("{}/oauth/tokens", self.writebook))
            .send_form([
                ("grant_type", GRANT_TYPE),
                ("client_id", CLIENT_ID),
                ("client_secret", self.secret.as_str()),
                ("subject_token", subject),
                ("subject_token_type", ACCESS_TOKEN_TYPE),
            ])
            .with_context(|| format!("could not reach {}", self.writebook))?;

        let status = response.status().as_u16();
        let body = response.body_mut().read_json().unwrap_or(Value::Null);
        Ok((status, body))
    }

    fn issued_for(&self, digest: &TokenDigest) -> Option<ApiToken> {
        let issued = self.issued.lock().unwrap_or_else(PoisonError::into_inner);
        let (token, until) = issued.get(digest)?;

        if Instant::now() + RENEW_BEFORE < *until {
            Some(token.clone())
        } else {
            None
        }
    }

    fn remember_issued(&self, digest: TokenDigest, token: ApiToken, until: Instant) {
        let mut issued = self.issued.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        issued.retain(|_, (_, until)| *until > now);
        if issued.len() >= REMEMBERED {
            issued.clear();
        }
        issued.insert(digest, (token, until));
    }

    fn recently_refused(&self, digest: &TokenDigest) -> bool {
        let refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        refused.get(digest).is_some_and(|it| it.elapsed() < REFUSED_FOR)
    }

    fn remember_refused(&self, digest: TokenDigest) {
        let mut refused = self.refused.lock().unwrap_or_else(PoisonError::into_inner);
        refused.retain(|_, at| at.elapsed() < REFUSED_FOR);
        if refused.len() >= REMEMBERED {
            refused.clear();
        }
        refused.insert(digest, Instant::now());
    }
}
