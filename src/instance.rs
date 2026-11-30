//! `writebook instance add/list/remove/set-default`: manage the inventory.
//! Adding an instance signs in to it, and removing one signs out.

use anyhow::{Result, bail};
use serde::Serialize;

use crate::creds;
use crate::inventory::{DEFAULT_PROFILE, Instance, Inventory, host_of};
use crate::output::{self, Breadcrumb, Format};

/// Sign in to an instance and keep it in the inventory. Adding one that's
/// already there signs in to it again, or adds the profile when it's new.
pub fn add(target: &str, alias: Option<&str>, profile: Option<&str>, method: creds::Method) -> Result<()> {
    let inventory = Inventory::load()?;

    match inventory
        .lookup(target)
        .map(|(alias, instance)| (alias.clone(), instance.clone()))
    {
        Some((existing, instance)) => {
            if let Some(alias) = alias.filter(|it| *it != existing) {
                bail!(
                    "{} is already in the inventory as '{existing}', not '{alias}'",
                    instance.url
                );
            }

            let profile = profile.unwrap_or(&instance.default_profile);

            if creds::sign_in(&instance.url, profile, method)? {
                record_sign_in(&existing, &instance.url, profile)?;
                println!("Signed in to {existing} ({}) as {profile}.", instance.url);
            }
        }
        None => {
            let host = host_of(target)?;
            let alias = match alias {
                Some(alias) => alias.to_string(),
                None => host.split("://").nth(1).unwrap_or(&host).to_string(),
            };
            let profile = profile.unwrap_or(DEFAULT_PROFILE);

            if alias.contains("://") {
                bail!("'{alias}' looks like a URL; an alias is a short name, like work");
            }

            if inventory.instances.contains_key(&alias) {
                bail!("there already is an instance called '{alias}'. Pick another with --alias");
            }

            if creds::sign_in(&host, profile, method)? {
                record_sign_in(&alias, &host, profile)?;
                println!("Added {alias} ({host}), signed in as {profile}.");
            }
        }
    }

    Ok(())
}

fn record_sign_in(alias: &str, host: &str, profile: &str) -> Result<()> {
    Inventory::update(|inventory| {
        match inventory.instances.get_mut(alias) {
            Some(instance) if instance.url == host => instance.add_profile(profile),
            Some(_) => bail!("there already is an instance called '{alias}'. Pick another with --alias"),
            None => {
                if let Some((existing, _)) = inventory.instances.iter().find(|(_, instance)| instance.url == host) {
                    bail!("{host} is already in the inventory as '{existing}'");
                }

                inventory.instances.insert(
                    alias.to_string(),
                    Instance {
                        url: host.to_string(),
                        default_profile: profile.to_string(),
                        profiles: vec![profile.to_string()],
                    },
                );
                inventory.default.get_or_insert_with(|| alias.to_string());
            }
        }

        Ok(())
    })
}

#[derive(Serialize)]
struct Row {
    alias: String,
    url: String,
    default: bool,
    profile: String,
    signed_in: bool,
    read_only: bool,
    sign_in: Option<creds::SignInKind>,
}

impl Row {
    fn alias_cell(&self) -> String {
        if self.default {
            format!("{} (default)", self.alias)
        } else {
            self.alias.clone()
        }
    }

    fn status_cell(&self) -> String {
        if self.sign_in == Some(creds::SignInKind::ApiToken) {
            format!("Signed in as {} with an API token", self.profile)
        } else if self.read_only {
            format!("Signed in as {}, read-only", self.profile)
        } else if self.signed_in {
            format!("Signed in as {}", self.profile)
        } else {
            "Signed out".to_string()
        }
    }
}

/// A table of instances and whether you're signed in to each, as its
/// default profile.
pub fn list(format: Format) -> Result<()> {
    let inventory = Inventory::load()?;
    let mut rows = Vec::new();

    for (alias, instance) in &inventory.instances {
        let access = creds::stored_access(&instance.url, &instance.default_profile)?;
        let kind = creds::stored_kind(&instance.url, &instance.default_profile)?;

        rows.push(Row {
            alias: alias.clone(),
            url: instance.url.clone(),
            default: inventory.default.as_ref() == Some(alias),
            profile: instance.default_profile.clone(),
            signed_in: access.is_some(),
            read_only: access == Some(creds::Access::ReadOnly),
            sign_in: kind,
        });
    }

    match format {
        Format::Json { jq } => {
            let breadcrumbs = [
                Breadcrumb {
                    action: "books",
                    command: "writebook book list --instance <alias>".to_string(),
                    description: "List an instance's books",
                },
                Breadcrumb {
                    action: "add",
                    command: "writebook instance add <url>".to_string(),
                    description: "Sign in to another instance",
                },
                Breadcrumb {
                    action: "set_default",
                    command: "writebook instance set-default <alias>".to_string(),
                    description: "Use an instance when --instance isn't given",
                },
            ];
            output::print_json(&rows, &breadcrumbs, jq.as_deref())?;
        }
        _ if rows.is_empty() => println!("No instances. Add one with `writebook instance add <url>`."),
        Format::Table => print_table(&rows),
        Format::Markdown => print_markdown(&rows),
    }

    Ok(())
}

fn print_table(rows: &[Row]) {
    let mut cells = vec![["Alias".to_string(), "URL".to_string(), "Status".to_string()]];
    cells.extend(
        rows.iter()
            .map(|row| [row.alias_cell(), row.url.clone(), row.status_cell()]),
    );
    output::print_table(&cells);
}

fn print_markdown(rows: &[Row]) {
    for row in rows {
        println!("- {}: {} ({})", row.alias_cell(), row.url, row.status_cell());
    }
}

pub fn remove(instance: &str) -> Result<()> {
    let (alias, removed) = Inventory::update(|inventory| {
        let (alias, removed) = inventory
            .find(Some(instance))
            .map(|(alias, removed)| (alias.clone(), removed.clone()))?;

        for profile in &removed.profiles {
            creds::forget(&removed.url, profile)?;
        }
        creds::forget_unfinished_sign_ins(&removed.url)?;

        inventory.instances.remove(&alias);

        if inventory.default.as_ref() == Some(&alias) {
            inventory.default = None;
        }

        Ok((alias, removed))
    })?;

    println!("Removed {alias} ({}) and signed out of it.", removed.url);
    Ok(())
}

pub fn set_default(instance: &str) -> Result<()> {
    let alias = Inventory::update(|inventory| {
        let alias = inventory.find(Some(instance))?.0.clone();
        inventory.default = Some(alias.clone());
        Ok(alias)
    })?;

    println!("{alias} is now the default instance.");
    Ok(())
}
