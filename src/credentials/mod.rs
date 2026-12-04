//! Operator commands for provider credentials: `serenya login`, `status`,
//! `logout`. This is a self-host administration tool; the bot itself never
//! prompts for anything.
//!
//! Three ways of obtaining a value, depending on the machine:
//! * `browser`: sign in to a temporary, empty browser profile (desktops);
//! * `qr`: scan a code in the terminal with the provider's phone app;
//! * `paste`: hidden input, or one line per value on standard input.
//!
//! Values are written to the config file and never printed or logged.

mod browser;
mod qr;
mod store;

use std::io::{BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use store::{set_values, values};

/// How long the operator has to sign in.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_SECRET: usize = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("{0}")]
    Usage(String),
    #[error("no Chrome, Edge or Chromium found; use --headless or set SERENYA_BROWSER")]
    NoBrowser,
    #[error("cannot start the browser: {0}")]
    Launch(String),
    #[error("lost the connection to the browser (was its window closed?): {0}")]
    Browser(String),
    #[error("timed out waiting for the sign-in")]
    TimedOut,
    #[error("the sign-in code expired before it was confirmed; run the command again")]
    Expired,
    #[error("the provider answered unexpectedly: {0}")]
    Response(String),
    #[error("not an interactive terminal: {0}")]
    NotInteractive(String),
    #[error("rejected value: {0}")]
    Invalid(String),
    #[error("config file: {0}")]
    Config(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Browser,
    Qr,
    Paste,
}

impl Method {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "browser" => Some(Self::Browser),
            "qr" => Some(Self::Qr),
            "paste" => Some(Self::Paste),
            _ => None,
        }
    }
}

/// The sign-in cookie of a website.
#[derive(Debug)]
pub struct Site {
    page: &'static str,
    domain: &'static str,
    /// Signed in once any of these cookies exists.
    markers: &'static [&'static str],
    /// The setting is one cookie's value rather than a `Cookie` header.
    value_only: bool,
}

#[derive(Debug)]
pub struct Target {
    pub name: &'static str,
    /// Keys under `[providers.credentials]`, all set by one login.
    pub keys: &'static [&'static str],
    site: Option<Site>,
    qr: Option<qr::Service>,
}

const fn keys_only(name: &'static str, keys: &'static [&'static str]) -> Target {
    Target {
        name,
        keys,
        site: None,
        qr: None,
    }
}

const fn site(
    page: &'static str,
    domain: &'static str,
    markers: &'static [&'static str],
    value_only: bool,
) -> Option<Site> {
    Some(Site {
        page,
        domain,
        markers,
        value_only,
    })
}

pub static TARGETS: [Target; 9] = [
    // Official client credentials: no user sign-in, tokens renew themselves.
    keys_only(
        "spotify-app",
        &["spotify_client_id", "spotify_client_secret"],
    ),
    Target {
        name: "spotify",
        keys: &["spotify_sp_dc"],
        site: site(
            "https://accounts.spotify.com/login",
            "spotify.com",
            &["sp_dc"],
            true,
        ),
        qr: None,
    },
    Target {
        name: "youtube",
        keys: &["youtube_cookie"],
        site: site(
            "https://accounts.google.com/ServiceLogin?continue=https://www.youtube.com/",
            "youtube.com",
            &["__Secure-3PAPISID", "SAPISID"],
            false,
        ),
        qr: None,
    },
    Target {
        name: "netease",
        keys: &["netease_cookie"],
        site: site("https://music.163.com/", "163.com", &["MUSIC_U"], false),
        qr: Some(qr::Service::NetEase),
    },
    Target {
        name: "qqmusic",
        keys: &["qqmusic_cookie"],
        site: site(
            "https://y.qq.com/",
            "qq.com",
            &["qm_keyst", "qqmusic_key"],
            false,
        ),
        qr: None,
    },
    Target {
        name: "bilibili",
        keys: &["bilibili_cookie"],
        site: site(
            "https://passport.bilibili.com/login",
            "bilibili.com",
            &["SESSDATA"],
            false,
        ),
        qr: Some(qr::Service::Bilibili),
    },
    keys_only("soundcloud", &["soundcloud_client_id"]),
    keys_only("jamendo", &["jamendo_client_id"]),
    keys_only("audius", &["audius_app_name"]),
];

pub fn target(name: &str) -> Result<&'static Target, CredentialError> {
    TARGETS
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            let names: Vec<&str> = TARGETS.iter().map(|t| t.name).collect();
            CredentialError::Usage(format!("choose one of: {}", names.join(", ")))
        })
}

/// What the machine offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Environment {
    /// No usable desktop: server, container or remote shell.
    pub headless: bool,
    pub stdin_terminal: bool,
    pub stdout_terminal: bool,
}

impl Environment {
    pub fn detect() -> Self {
        Self {
            headless: is_headless(
                cfg!(any(windows, target_os = "macos")),
                |name| std::env::var_os(name).is_some_and(|v| !v.is_empty()),
                |path| Path::new(path).exists(),
            ),
            stdin_terminal: std::io::stdin().is_terminal(),
            stdout_terminal: std::io::stdout().is_terminal(),
        }
    }
}

fn is_headless(
    native_desktop: bool,
    has_variable: impl Fn(&str) -> bool,
    exists: impl Fn(&str) -> bool,
) -> bool {
    let remote = has_variable("SSH_CONNECTION") || has_variable("SSH_TTY");
    let container = exists("/.dockerenv") || exists("/run/.containerenv");
    // Windows and macOS have a desktop without a display variable.
    let display = native_desktop || has_variable("DISPLAY") || has_variable("WAYLAND_DISPLAY");
    remote || container || !display
}

/// Picks the method, or explains why the requested one cannot work here.
pub fn choose(
    target: &Target,
    requested: Option<Method>,
    environment: Environment,
    browser_available: bool,
) -> Result<Method, CredentialError> {
    let interactive = environment.stdin_terminal && environment.stdout_terminal;
    let browser = target.site.is_some() && !environment.headless && browser_available;
    // A code printed into a log file is useless, so QR needs a terminal.
    let qr = target.qr.is_some() && interactive;
    let unsupported = |why: &str| Err(CredentialError::Usage(format!("{}: {why}", target.name)));
    match requested {
        Some(Method::Browser) if target.site.is_none() => unsupported("has no browser sign-in"),
        Some(Method::Browser) if environment.headless => {
            unsupported("browser sign-in needs a desktop; omit --headless or use another method")
        }
        Some(Method::Browser) if !browser_available => Err(CredentialError::NoBrowser),
        Some(Method::Browser) if !interactive => Err(CredentialError::NotInteractive(
            "browser sign-in needs a person at the terminal".into(),
        )),
        Some(Method::Qr) if target.qr.is_none() => unsupported("has no QR sign-in"),
        Some(Method::Qr) if !interactive => Err(CredentialError::NotInteractive(
            "QR sign-in needs a terminal".into(),
        )),
        Some(method) => Ok(method),
        None if browser && interactive => Ok(Method::Browser),
        None if qr => Ok(Method::Qr),
        None => Ok(Method::Paste),
    }
}

/// Rejects values that cannot be what the provider expects.
fn validate(target: &Target, key: &str, value: &str) -> Result<(), CredentialError> {
    let invalid = |why: String| Err(CredentialError::Invalid(format!("{key} {why}")));
    if value.is_empty() {
        return invalid("is empty".into());
    }
    if value.len() > MAX_SECRET || value.chars().any(char::is_control) || !value.is_ascii() {
        return invalid("has characters or a length no credential has".into());
    }
    match &target.site {
        Some(site) if site.value_only => {
            if value.contains([';', '=', ' ']) {
                return invalid(format!(
                    "should be only the {} cookie value",
                    site.markers[0]
                ));
            }
        }
        Some(site) => {
            let signed_in = value.split(';').any(|pair| {
                pair.split_once('=').is_some_and(|(name, value)| {
                    site.markers.contains(&name.trim()) && !value.trim().is_empty()
                })
            });
            if !signed_in {
                return invalid(format!(
                    "should be a Cookie header containing {}",
                    site.markers.join(" or ")
                ));
            }
        }
        None => {
            if value.contains(' ') {
                return invalid("must not contain spaces".into());
            }
        }
    }
    Ok(())
}

/// Reads one value per key: hidden at a terminal, else one line each.
fn paste(
    target: &Target,
    mut read: impl FnMut(&str) -> std::io::Result<Option<String>>,
) -> Result<Vec<(&'static str, String)>, CredentialError> {
    target
        .keys
        .iter()
        .map(|key| {
            let line = read(key)
                .map_err(|e| CredentialError::NotInteractive(e.to_string()))?
                .ok_or_else(|| {
                    CredentialError::NotInteractive(format!("no value for {key} on standard input"))
                })?;
            let value = line.trim().to_owned();
            validate(target, key, &value)?;
            Ok((*key, value))
        })
        .collect()
}

fn read_value(terminal: bool, key: &str) -> std::io::Result<Option<String>> {
    if terminal {
        return rpassword::prompt_password(format!("{key} (hidden): ")).map(Some);
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line)?;
    Ok((read > 0).then_some(line))
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Login {
        provider: String,
        method: Option<Method>,
        headless: bool,
    },
    Logout(String),
    Status,
}

pub const USAGE: &str = "\
usage:
  serenya [run] [--config <file>]
  serenya import-legacy <database.yml> [--config <file>]
  serenya login <provider> [--headless] [--method browser|qr|paste] [--config <file>]
  serenya status [--config <file>]
  serenya logout <provider> [--config <file>]
providers: spotify-app, spotify, youtube, netease, qqmusic, bilibili, soundcloud, jamendo, audius";

fn parse(arguments: &[String]) -> Result<(Command, PathBuf), CredentialError> {
    let usage = || CredentialError::Usage(USAGE.into());
    let mut words = Vec::new();
    let (mut method, mut headless, mut config) = (None, false, PathBuf::from("config.toml"));
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--headless" => headless = true,
            "--method" => {
                let value = rest.next().ok_or_else(usage)?;
                method = Some(Method::parse(value).ok_or_else(usage)?);
            }
            "--config" => config = rest.next().ok_or_else(usage)?.into(),
            // Never echo it: it may be a secret pasted by mistake.
            other if other.starts_with('-') => return Err(usage()),
            word => words.push(word.to_owned()),
        }
    }
    let login_flags = headless || method.is_some();
    let command = match words.as_slice() {
        [verb, provider] if verb == "login" => Command::Login {
            provider: provider.clone(),
            method,
            headless,
        },
        [verb, provider] if verb == "logout" && !login_flags => Command::Logout(provider.clone()),
        [verb] if verb == "status" && !login_flags => Command::Status,
        _ => return Err(usage()),
    };
    Ok((command, config))
}

async fn login(
    target: &'static Target,
    requested: Option<Method>,
    environment: Environment,
    config: &Path,
) -> Result<(), CredentialError> {
    // Fail before the operator spends effort signing in.
    store::read(config)?;
    let method = choose(target, requested, environment, browser::find().is_ok())?;
    let values = match (method, &target.site, target.qr) {
        (Method::Browser, Some(site), _) => {
            println!(
                "A browser with an empty profile will open. Sign in to {} there; \
                 it closes by itself afterwards.",
                target.name
            );
            let value = browser::collect(site, site.page, false, SIGN_IN_TIMEOUT).await?;
            vec![(target.keys[0], value)]
        }
        (Method::Qr, _, Some(service)) => {
            let value = qr::sign_in(service).await?;
            validate(target, target.keys[0], &value)?;
            vec![(target.keys[0], value)]
        }
        _ => paste(target, |key| read_value(environment.stdin_terminal, key))?,
    };
    store::update(config, &values)?;
    println!(
        "Saved to {}. Restart the bot to use it, and treat that file as a password.",
        config.display()
    );
    Ok(())
}

/// Runs one administration command.
pub async fn run(arguments: &[String]) -> Result<(), CredentialError> {
    let (command, config) = parse(arguments)?;
    match command {
        Command::Login {
            provider,
            method,
            headless,
        } => {
            let mut environment = Environment::detect();
            environment.headless |= headless;
            login(target(&provider)?, method, environment, &config).await
        }
        Command::Logout(provider) => {
            let target = target(&provider)?;
            let empty: Vec<_> = target.keys.iter().map(|k| (*k, String::new())).collect();
            store::update(&config, &empty)?;
            println!(
                "Removed {} from {}. This does not end the session on the provider's side; \
                 revoke it in your account settings there.",
                target.name,
                config.display()
            );
            Ok(())
        }
        Command::Status => {
            let document = store::read(&config)?;
            for line in status(&document)? {
                println!("{line}");
            }
            Ok(())
        }
    }
}

/// Which credentials are present. Validity is checked at bot startup.
fn status(document: &str) -> Result<Vec<String>, CredentialError> {
    let present = values(document)?;
    Ok(TARGETS
        .iter()
        .map(|target| {
            let found = target.keys.iter().filter(|k| present.contains(**k)).count();
            let state = match found {
                0 => "not configured",
                n if n == target.keys.len() => "configured",
                _ => "incomplete",
            };
            format!("{:<12} {state}", target.name)
        })
        .collect())
}

#[cfg(test)]
mod tests;
