//! Signing in through the device flow, on machines with or without a browser.
//!
//! Writebook gives the person a link to approve. Nothing has to open on this
//! machine: they can approve on any device. Afterwards Writebook shows an
//! approval code, and typing it here finishes the sign-in. At a terminal we
//! also keep polling, so waiting works too. Without a terminal (an agent, a
//! script), `writebook instance add` splits the flow in two steps: it prints
//! the link and remembers the pending sign-in, and running it again with
//! `--code <code>` finishes it.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use super::{
    API_TOKEN_PREFIX, Access, CLIENT_ID, Credentials, DEVICE_CODE_GRANT_TYPE, Method, Token, credentials_from,
    ensure_private_connection, error_description, now, post_token_request, request_device_authorization, revoke,
    someone_can_approve, storage, string_field,
};
use crate::api::{self, ApiError, TokenRejected};
use crate::{config, fsutil, inventory};

#[derive(Serialize, Deserialize, Clone)]
struct PendingSignIn {
    device_code: String,
    user_code: String,
    link: String,
    expires_at: u64,
    interval: u64,
    #[serde(default)]
    access: Access,
}

#[derive(Serialize, Deserialize, Default)]
struct PendingSignIns {
    #[serde(default)]
    sign_ins: BTreeMap<String, PendingSignIn>,
}

enum Attempt {
    SignedIn(Credentials),
    WrongCode,
    NotApprovedYet,
}

/// Sign in to a site as a profile, with an API token or in a browser. In a
/// browser it's all at once at a terminal, otherwise in two steps, finishing
/// with the approval code. False when only the first step is done.
/// The access asked for is remembered with a pending sign-in, so finishing
/// one with the approval code needs only the code.
/// A read-only sign-in that comes back with more access is revoked, not kept.
pub fn sign_in(host: &str, profile: &str, method: Method) -> Result<bool> {
    ensure_private_connection(host)?;

    let (code, access) = match method {
        Method::ApiToken => return with_api_token(host, profile).map(|_| true),
        Method::Browser { code, access } => (code, access),
    };

    match code {
        Some(code) => finish_with_code(host, profile, code).map(|_| true),
        None if someone_can_approve() => at_terminal(host, profile, access).map(|_| true),
        None => start_in_two_steps(host, profile, access).map(|_| false),
    }
}

/// The whole flow in one go, for a person at a terminal: print the link, then
/// take the approval code they type, or notice the approval by polling.
pub(super) fn at_terminal(host: &str, profile: &str, access: Access) -> Result<Credentials> {
    let pending = start(host, access)?;

    println!("Sign in to {host} to connect this device.");
    println!();
    println!("  Open this link on any device: {}", pending.link);
    println!("  Check that it shows this code: {}", pending.user_code);
    println!();
    println!("After you approve, Writebook shows an approval code. Type it here and press Enter,");
    println!("or just wait here until the approval is noticed.");

    if has_display() {
        open_in_browser(&pending.link);
    }

    let (sender, receiver) = mpsc::channel();

    {
        let sender = sender.clone();
        let host = host.to_string();
        let pending = pending.clone();
        std::thread::spawn(move || {
            send_unless_settled(&sender, poll_until_approved(&host, &pending));
        });
    }

    {
        let host = host.to_string();
        let pending = pending.clone();
        std::thread::spawn(move || read_typed_codes(&host, &pending, &sender));
    }

    let credentials = receiver.recv().context("sign-in stopped unexpectedly")??;
    storage::save(host, profile, &credentials)?;
    println!("Signed in.");
    Ok(credentials)
}

fn read_typed_codes(host: &str, pending: &PendingSignIn, sender: &mpsc::Sender<Result<Credentials>>) {
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let code = line.trim();

        if code.is_empty() {
            continue;
        }

        match try_code(host, pending, code) {
            Ok(Attempt::SignedIn(credentials)) => {
                send_unless_settled(sender, Ok(credentials));
                return;
            }
            Ok(Attempt::WrongCode) => eprintln!("That code doesn't match. Check it and type it again:"),
            Ok(Attempt::NotApprovedYet) => {
                eprintln!("Writebook hasn't seen the approval yet. Approve at the link first, then type the code:")
            }
            Err(error) => {
                send_unless_settled(sender, Err(error));
                return;
            }
        }
    }
}

fn start_in_two_steps(host: &str, profile: &str, access: Access) -> Result<()> {
    let pending = start(host, access)?;

    let mut file = load_pending()?;
    file.sign_ins.insert(pending_key(host, profile), pending.clone());
    save_pending(&file)?;

    let minutes = pending.expires_at.saturating_sub(now()).div_ceil(60);

    println!("To sign in to {host}:");
    println!();
    println!(
        "  1. Open {} on any device, check that it shows the code {}, and approve it.",
        pending.link, pending.user_code
    );
    println!("  2. Writebook then shows an approval code. Finish by running the same command again with:");
    println!();
    println!("     --code <approval code>");
    println!();
    println!("The link works for {minutes} minutes.");
    Ok(())
}

fn finish_with_code(host: &str, profile: &str, code: &str) -> Result<()> {
    let mut file = load_pending()?;
    let key = pending_key(host, profile);

    let pending = match file.sign_ins.get(&key).cloned() {
        Some(pending) => pending,
        None => bail!(
            "no sign-in to {host} is waiting for a code. Start one with `{}`",
            inventory::sign_in_command(host, profile)
        ),
    };

    if pending.expires_at <= now() {
        file.sign_ins.remove(&key);
        save_pending(&file)?;
        bail!(
            "the sign-in link for {host} has expired. Start again with `{}`",
            super::sign_in_command(host, profile, pending.access)
        );
    }

    match try_code(host, &pending, code.trim())? {
        Attempt::SignedIn(credentials) => {
            storage::save(host, profile, &credentials)?;
            file.sign_ins.remove(&key);
            save_pending(&file)?;
            println!("Signed in to {host}.");
            Ok(())
        }
        Attempt::WrongCode => bail!("that approval code doesn't match. Check the code Writebook showed and try again"),
        Attempt::NotApprovedYet => bail!("{host} hasn't seen the approval yet. Approve at {} first", pending.link),
    }
}

fn start(host: &str, access: Access) -> Result<PendingSignIn> {
    let authorization = request_device_authorization(host, access)?;
    let user_code = string_field(&authorization, "user_code")?;
    let link = string_field(&authorization, "verification_uri_complete")?;

    if !user_code.chars().all(|it| it.is_ascii_alphanumeric() || it == '-') {
        bail!("{host} sent a sign-in code that isn't one: {user_code:?}");
    }

    // The link is opened in a browser, which hands it to whatever handles
    // its scheme, so it has to be a page of the same Writebook.
    if !link.starts_with(&format!("{host}/")) {
        bail!("{host} sent a sign-in link to somewhere else, so it wasn't opened: {link:?}");
    }

    if link.chars().any(char::is_control) {
        bail!("{host} sent a sign-in link with control characters in it, so it wasn't opened: {link:?}");
    }

    Ok(PendingSignIn {
        device_code: string_field(&authorization, "device_code")?,
        user_code,
        link,
        expires_at: now() + authorization["expires_in"].as_u64().unwrap_or(600),
        interval: authorization["interval"].as_u64().unwrap_or(5).max(1),
        access,
    })
}

fn try_code(host: &str, pending: &PendingSignIn, code: &str) -> Result<Attempt> {
    let (status, body) = post_token_request(
        host,
        &[
            ("client_id", CLIENT_ID),
            ("grant_type", DEVICE_CODE_GRANT_TYPE),
            ("device_code", &pending.device_code),
            ("approval_code", code),
        ],
    )?;

    if status == 200 {
        Ok(Attempt::SignedIn(granted(host, pending, credentials_from(&body)?)?))
    } else {
        match body["error"].as_str() {
            Some("invalid_grant") => Ok(Attempt::WrongCode),
            // A Writebook without approval codes ignores the code and answers as
            // it would a poll.
            Some("authorization_pending" | "slow_down") => Ok(Attempt::NotApprovedYet),
            _ => Err(sign_in_error(&body)),
        }
    }
}

fn poll_until_approved(host: &str, pending: &PendingSignIn) -> Result<Credentials> {
    let mut interval = pending.interval;

    loop {
        std::thread::sleep(Duration::from_secs(interval));

        if now() > pending.expires_at {
            bail!("the sign-in link expired before it was approved — try again");
        }

        let (status, body) = post_token_request(
            host,
            &[
                ("client_id", CLIENT_ID),
                ("grant_type", DEVICE_CODE_GRANT_TYPE),
                ("device_code", &pending.device_code),
            ],
        )?;

        if status == 200 {
            return granted(host, pending, credentials_from(&body)?);
        } else {
            match body["error"].as_str() {
                Some("authorization_pending") => {}
                Some("slow_down") => interval += 5,
                Some("invalid_grant") => {
                    // A typed approval code probably just used this sign-in, so give
                    // that answer the chance to arrive first.
                    std::thread::sleep(Duration::from_secs(2));
                    return Err(sign_in_error(&body));
                }
                _ => return Err(sign_in_error(&body)),
            }
        }
    }
}

fn granted(host: &str, pending: &PendingSignIn, credentials: Credentials) -> Result<Credentials> {
    if pending.access == Access::ReadOnly && credentials.access != Access::ReadOnly {
        if let Err(error) = revoke(host, &credentials) {
            eprintln!("warning: could not tell {host} to revoke the sign-in ({error:#})");
        }
        bail!(
            "{host} can't make read-only sign-ins yet, so you weren't signed in. Update Writebook, or sign in without --read-only"
        );
    }

    Ok(credentials)
}

fn sign_in_error(body: &Value) -> anyhow::Error {
    match body["error"].as_str() {
        Some("expired_token") => anyhow::anyhow!("the sign-in link expired before it was approved — try again"),
        Some("access_denied") => anyhow::anyhow!("the sign-in was denied"),
        _ => anyhow::anyhow!("sign-in failed: {}", error_description(body)),
    }
}

fn has_display() -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        std::env::var_os("SSH_CONNECTION").is_none()
    } else {
        ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    }
}

fn open_in_browser(url: &str) {
    let mut command = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut command = std::process::Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else {
        std::process::Command::new("xdg-open")
    };

    let spawned = command
        .arg(url)
        .env_remove("WRITEBOOK_TOKEN")
        .env_remove("WRITEBOOK_TOKEN_HOST")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();

    match spawned {
        Ok(_child) => {}
        Err(_error) => {}
    }
}

fn send_unless_settled(sender: &mpsc::Sender<Result<Credentials>>, outcome: Result<Credentials>) {
    match sender.send(outcome) {
        Ok(()) => {}
        Err(mpsc::SendError(_outcome)) => {}
    }
}

/// Drop a sign-in that was started and not finished.
pub(super) fn forget_pending(host: &str, profile: &str) -> Result<()> {
    forget_pending_where(|key| key == pending_key(host, profile))
}

/// Drop the sign-ins to a site that were started and not finished, for
/// any profile.
pub fn forget_unfinished_sign_ins(host: &str) -> Result<()> {
    forget_pending_where(|key| key.starts_with(&pending_key(host, "")))
}

fn forget_pending_where(matches: impl Fn(&str) -> bool) -> Result<()> {
    let mut file = load_pending()?;
    let before = file.sign_ins.len();
    file.sign_ins.retain(|key, _| !matches(key));

    if file.sign_ins.len() != before {
        save_pending(&file)?;
    }

    Ok(())
}

fn pending_key(host: &str, profile: &str) -> String {
    format!("{host} {profile}")
}

fn load_pending() -> Result<PendingSignIns> {
    let path = pending_path()?;

    if path.exists() {
        let contents = fsutil::read_to_string(&path)?;
        serde_json::from_str(&contents).with_context(|| format!("could not parse {}", path.display()))
    } else {
        Ok(PendingSignIns::default())
    }
}

fn save_pending(file: &PendingSignIns) -> Result<()> {
    fsutil::write_json_privately(&pending_path()?, file)
}

fn pending_path() -> Result<PathBuf> {
    Ok(config::dir()?.join("pending-sign-ins.json"))
}

fn with_api_token(host: &str, profile: &str) -> Result<()> {
    let token = read_api_token(host)?;

    if !token.starts_with(API_TOKEN_PREFIX) {
        bail!(
            "that isn't a Writebook API token, which starts with {API_TOKEN_PREFIX}. Make one in your profile on {host}"
        );
    }

    match api::Client::with_token(host, Token::given(token.clone())).get("/books.json") {
        Ok(_) => {}
        Err(error) if error.downcast_ref::<TokenRejected>().is_some() => {
            bail!("{host} didn't accept that API token. Check it, or make a new one in your profile on {host}")
        }
        Err(error) => match error.downcast_ref::<ApiError>() {
            Some(refused) => bail!("{host} answered {} when checking the API token", refused.status),
            None => return Err(error),
        },
    }

    storage::locked(|| {
        storage::save(host, profile, &Credentials::api_token(token))?;
        forget_pending(host, profile)
    })
}

fn read_api_token(host: &str) -> Result<String> {
    let token = if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        rpassword::prompt_password(format!("Paste an API token from your profile on {host}: "))
            .context("could not read the API token")?
    } else {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .context("could not read the API token from standard input")?;
        line
    };

    match token.trim() {
        "" => bail!(
            "no API token given. Paste one, or pipe it in: `writebook instance add {host} --api-token < token.txt`"
        ),
        token => Ok(token.to_string()),
    }
}
