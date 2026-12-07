//! The config file is the only credential store.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

use serenya_store::{credential_names, set_credentials};

use super::CredentialError;

fn config_error(error: serenya_store::ConfigError) -> CredentialError {
    CredentialError::Config(error.to_string())
}

/// Names of the credentials that have a value.
pub fn values(config: &str) -> Result<BTreeSet<String>, CredentialError> {
    credential_names(config).map_err(config_error)
}

/// Sets credentials, keeping the rest of the file and its comments.
pub fn set_values(config: &str, values: &[(&str, String)]) -> Result<String, CredentialError> {
    set_credentials(config, values).map_err(config_error)
}

fn io(error: std::io::Error) -> CredentialError {
    CredentialError::Config(error.to_string())
}

pub(super) fn read(path: &Path) -> Result<String, CredentialError> {
    std::fs::read_to_string(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => CredentialError::Config(format!(
            "{} does not exist; copy config.example.yml first",
            path.display()
        )),
        _ => io(e),
    })
}

/// Replaces the file in one step so a failure cannot leave half a config. On
/// Unix the new file is readable by its owner only.
pub(super) fn update(path: &Path, values: &[(&str, String)]) -> Result<(), CredentialError> {
    let updated = set_values(&read(path)?, values)?;
    let temporary = path.with_extension("yml.tmp");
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
