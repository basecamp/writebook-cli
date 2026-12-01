use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::json;

use super::{client, text};
use crate::creds;

/// The people with access to an instance, and the link that invites more.
pub struct People {
    pub join_url: Option<String>,
    pub can_administer: bool,
    pub people: Vec<Person>,
    /// For an administrator whose sign-in can't manage people: what to do
    /// so it can.
    pub to_administer: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct Person {
    pub id: u64,
    pub name: String,
    pub role: String,
    #[serde(default)]
    pub current: bool,
}

impl Person {
    pub fn administrator(&self) -> bool {
        self.role == "administrator"
    }
}

pub fn people(host: &str) -> Result<People> {
    let value = client(host)?.get("/users.json")?;
    let people: Vec<Person> =
        serde_json::from_value(value["users"].clone()).context("could not understand the list of people")?;
    let can_administer = value["can_administer"].as_bool().unwrap_or(false);
    let administrator = people.iter().any(|it| it.current && it.administrator());
    let to_administer = if administrator && !can_administer {
        Some(match creds::sign_in_again_command(host) {
            Some(command) => format!("Sign in again with `{command}` and tick \"Manage people and settings\""),
            None => "Use a WRITEBOOK_TOKEN that can manage people and settings".to_string(),
        })
    } else {
        None
    };

    Ok(People {
        join_url: text(&value, "join_url"),
        can_administer,
        people,
        to_administer,
    })
}

/// Make a new invite link, which stops the old one working.
pub fn reset_invite(host: &str) -> Result<String> {
    let value = client(host)?.post("/account/join_code.json", &json!({}))?;
    text(&value, "join_url").context("Writebook's answer had no invite link")
}

pub fn set_role(host: &str, person_id: u64, administrator: bool) -> Result<()> {
    let role = if administrator { "administrator" } else { "member" };
    client(host)?.patch(
        &format!("/users/{person_id}.json"),
        &json!({ "user": { "role": role } }),
    )?;
    Ok(())
}

pub fn remove_person(host: &str, person_id: u64) -> Result<()> {
    client(host)?.delete(&format!("/users/{person_id}.json"))?;
    Ok(())
}
