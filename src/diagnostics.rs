//! The commands that look without starting the bot: `check`, `doctor`,
//! `status` and `config`.

use std::io::Write;
use std::path::Path;

use futures_util::future::join_all;
use resonare::Resonare;
use serde_json::{Value, json};
use serenya_store::Config;

use crate::cli::Output;
use crate::logging::redact_secrets;
use crate::preflight::{self, Check, Report};
use crate::startup::{self, StartError};

const EXAMPLE: &str = include_str!("../config.example.yml");

fn json_report(report: &Report) -> Value {
    json!({
        "passed": report.passed(),
        "checks": report.checks.iter().map(|check| {
            let (ok, detail) = match &check.result {
                Ok(detail) => (true, detail),
                Err(error) => (false, error),
            };
            json!({
                "name": check.name,
                "ok": ok,
                "required": check.required,
                "detail": redact_secrets(detail),
            })
        }).collect::<Vec<_>>(),
        "skipped": report.skipped.iter().map(|p| p.key()).collect::<Vec<_>>(),
    })
}

/// Prints the report and fails when a required check did.
fn finish(report: &Report, output: Output) -> Result<(), String> {
    if output.json {
        println!("{:#}", json_report(report));
    } else if !output.quiet || !report.passed() {
        print!("{}", redact_secrets(&report.to_string()));
    }
    if report.passed() {
        Ok(())
    } else {
        Err("a required check failed".into())
    }
}

fn load(path: &Path) -> Result<Config, String> {
    let config = Config::load(path).map_err(|e| e.to_string())?;
    startup::register_secrets(&config);
    Ok(config)
}

async fn preflight_of(config: &Config) -> Result<Report, StartError> {
    let services = startup::services(config).await?;
    Ok(preflight::run(config, &services).await)
}

/// Exactly what `run` checks before it connects.
pub async fn check(path: &Path, output: Output) -> Result<(), String> {
    let config = load(path)?;
    let report = preflight_of(&config).await.map_err(|e| e.to_string())?;
    finish(&report, output)
}

fn entry(name: &str, required: bool, result: Result<String, String>) -> Check {
    Check {
        name: name.into(),
        result,
        required,
    }
}

/// Everything that can be looked at, going on after a failure.
pub async fn doctor(path: &Path, output: Output) -> Result<(), String> {
    let mut report = Report::default();
    match load(path) {
        Err(error) => report.checks.push(entry("configuration", true, Err(error))),
        Ok(config) => {
            report
                .checks
                .push(entry("configuration", true, Ok("valid".into())));
            match preflight_of(&config).await {
                Ok(found) => {
                    report.checks.extend(found.checks);
                    report.skipped = found.skipped;
                }
                Err(error) => report
                    .checks
                    .push(entry("services", true, Err(error.to_string()))),
            }
            report
                .checks
                .extend(startup::check_accounts(&config).await.checks);
            let browser = crate::credentials::browser_path();
            report.checks.push(entry("sign-in browser", false, browser));
        }
    }
    finish(&report, output)
}

/// Which credentials are set and, with `live`, whether each enabled provider
/// answers.
pub async fn status(path: &Path, live: bool, output: Output) -> Result<(), String> {
    let credentials = crate::credentials::states(path).map_err(|e| e.to_string())?;
    let mut health: Vec<(&str, Result<(), String>)> = Vec::new();
    if live {
        let config = load(path)?;
        let resolver = Resonare::new(config.resonare_config()).map_err(|e| e.to_string())?;
        let checks = config.resolver.providers.iter().map(|&id| {
            let resolver = &resolver;
            async move {
                let result = resolver.health_check(id).await;
                (id.key(), result.map_err(|e| redact_secrets(&e.to_string())))
            }
        });
        health = join_all(checks).await;
    }
    if output.json {
        let credentials: serde_json::Map<String, Value> = credentials
            .iter()
            .map(|(name, state)| ((*name).to_owned(), json!(state)))
            .collect();
        let mut document = json!({ "credentials": credentials });
        if live {
            document["providers"] = health
                .iter()
                .map(|(name, result)| {
                    json!({ "name": name, "ok": result.is_ok(), "error": result.as_ref().err() })
                })
                .collect();
        }
        println!("{document:#}");
    } else {
        for (name, state) in &credentials {
            if !output.quiet {
                println!("{name:<12} {state}");
            }
        }
        for (name, result) in &health {
            match result {
                Ok(()) if !output.quiet => println!("{name:<16} reachable"),
                Ok(()) => {}
                Err(error) => println!("{name:<16} FAIL: {error}"),
            }
        }
    }
    if health.iter().all(|(_, result)| result.is_ok()) {
        Ok(())
    } else {
        Err("a provider did not answer".into())
    }
}

/// Writes the example configuration, never over an existing file.
pub fn init(to: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot create {}: {e}", to.display());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(to)
        .and_then(|mut file| file.write_all(EXAMPLE.as_bytes()))
        .map_err(failed)
}

pub fn validate(path: &Path, output: Output) -> Result<(), String> {
    let loaded = load(path);
    if output.json {
        println!(
            "{:#}",
            json!({ "valid": loaded.is_ok(), "error": loaded.as_ref().err() })
        );
    }
    let config = loaded?;
    if !output.json && !output.quiet {
        println!(
            "{} is valid: {} account(s), {} provider(s).",
            path.display(),
            config.bot.accounts().len(),
            config.resolver.providers.len()
        );
    }
    Ok(())
}

/// The file with its secrets hidden. The output is JSON, which is also YAML.
pub fn show(path: &Path) -> Result<(), String> {
    load(path)?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let document = serenya_store::redacted_document(&text).map_err(|e| e.to_string())?;
    println!("{document:#}");
    Ok(())
}
