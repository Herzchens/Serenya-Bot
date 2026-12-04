//! The config file is the only credential store.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, value};

use super::CredentialError;

fn parse(config: &str) -> Result<DocumentMut, CredentialError> {
    // The parser's message may quote the file, which holds secrets.
    config
        .parse()
        .map_err(|_| CredentialError::Config("not valid TOML".into()))
}

/// Names of the credentials that have a value.
pub fn values(config: &str) -> Result<BTreeSet<String>, CredentialError> {
    let document = parse(config)?;
    let table = document
        .get("providers")
        .and_then(|p| p.get("credentials"))
        .and_then(Item::as_table_like);
    Ok(table
        .into_iter()
        .flat_map(|table| table.iter())
        .filter(|(_, item)| item.as_str().is_some_and(|s| !s.is_empty()))
        .map(|(key, _)| key.to_owned())
        .collect())
}

/// Sets credentials, keeping the rest of the file and its comments.
pub fn set_values(config: &str, values: &[(&str, String)]) -> Result<String, CredentialError> {
    let mut document = parse(config)?;
    let not_a_table = || CredentialError::Config("providers.credentials must be a [table]".into());
    let providers = document
        .entry("providers")
        .or_insert_with(|| {
            let mut table = Table::new();
            table.set_implicit(true);
            Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(not_a_table)?;
    let table = providers
        .entry("credentials")
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(not_a_table)?;
    for (key, secret) in values {
        table[key] = value(secret.as_str());
    }
    Ok(document.to_string())
}

fn io(error: std::io::Error) -> CredentialError {
    CredentialError::Config(error.to_string())
}

pub(super) fn read(path: &Path) -> Result<String, CredentialError> {
    std::fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => CredentialError::Config(format!(
            "{} does not exist; copy config.example.toml first",
            path.display()
        )),
        _ => io(e),
    })
}

/// Replaces the file in one step so a failure cannot leave half a config. On
/// Unix the new file is readable by its owner only.
pub(super) fn update(path: &Path, values: &[(&str, String)]) -> Result<(), CredentialError> {
    let updated = set_values(&read(path)?, values)?;
    let temporary = path.with_extension("toml.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(updated.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    written.map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        io(e)
    })
}
