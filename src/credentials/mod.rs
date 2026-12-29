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

use std::io::{BufRead, IsTerminal, Write};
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
    /// Keys under `providers.credentials`, all set by one login.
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

pub static TARGETS: [Target; 11] = [
    // Official client credentials: no user sign-in, tokens renew themselves.
    keys_only(
        "spotify-app",
        &["spotify-client-id", "spotify-client-secret"],
    ),
    Target {
        name: "spotify",
        keys: &["spotify-sp-dc"],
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
        keys: &["youtube-cookie"],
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
        keys: &["netease-cookie"],
        site: site("https://music.163.com/", "163.com", &["MUSIC_U"], false),
        qr: Some(qr::Service::NetEase),
    },
    Target {
        name: "qqmusic",
        keys: &["qqmusic-cookie"],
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
        keys: &["bilibili-cookie"],
        site: site(
            "https://passport.bilibili.com/login",
            "bilibili.com",
            &["SESSDATA"],
            false,
        ),
        qr: Some(qr::Service::Bilibili),
    },
    keys_only("soundcloud", &["soundcloud-client-id"]),
    keys_only("jamendo", &["jamendo-client-id"]),
    keys_only(
        "audiomack",
        &["audiomack-consumer-key", "audiomack-consumer-secret"],
    ),
    keys_only("audius", &["audius-app-name"]),
    Target {
        name: "twitch",
        keys: &["twitch-auth-token"],
        site: site(
            "https://www.twitch.tv/login",
            "twitch.tv",
            &["auth-token"],
            true,
        ),
        qr: None,
    },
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
    /// `login` without a provider: walk through what is missing, or with
    /// `--all` through everything again.
    Guided {
        headless: bool,
        all: bool,
    },
    Login {
        provider: String,
        method: Option<Method>,
        headless: bool,
    },
    Logout(String),
    Status,
}

pub use crate::cli::HELP as USAGE;

fn parse(arguments: &[String]) -> Result<(Command, PathBuf), CredentialError> {
    let usage = || CredentialError::Usage(USAGE.into());
    let mut words = Vec::new();
    let (mut method, mut headless, mut config) = (None, false, PathBuf::from("config.yml"));
    let mut rest = arguments.iter();
    let mut all = false;
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--headless" => headless = true,
            "--all" => all = true,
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
    let login_flags = headless || all || method.is_some();
    let command = match words.as_slice() {
        [verb] if verb == "login" && method.is_none() => Command::Guided { headless, all },
        [verb, provider] if verb == "login" && !all => Command::Login {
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

/// One question of the guided setup.
#[derive(Debug)]
struct Step {
    target: &'static str,
    /// What the answer is when the operator just presses Enter.
    default_yes: bool,
    /// The value is the sign-in of a personal account.
    account: bool,
    gain: &'static str,
}

const fn step(target: &'static str, default_yes: bool, account: bool, gain: &'static str) -> Step {
    Step {
        target,
        default_yes,
        account,
        gain,
    }
}

/// In the order asked: what something does not work without comes first.
static STEPS: [Step; 11] = [
    step(
        "jamendo",
        true,
        false,
        "required: Jamendo is off without it",
    ),
    step(
        "audiomack",
        true,
        false,
        "required: Audiomack is off without the key and secret of an approved application",
    ),
    step(
        "spotify-app",
        true,
        false,
        "needed to search Spotify (its links already play)",
    ),
    step(
        "spotify",
        false,
        true,
        "searches Spotify without a developer application",
    ),
    step("qqmusic", false, true, "needed to play audio from QQ Music"),
    step("youtube", false, true, "YouTube requests use your session"),
    step("netease", false, true, "NetEase requests use your session"),
    step(
        "bilibili",
        false,
        true,
        "Bilibili requests use your session",
    ),
    step(
        "soundcloud",
        false,
        false,
        "your client id instead of the one read from the website",
    ),
    step("audius", false, false, "names your application to Audius"),
    step(
        "twitch",
        false,
        true,
        "no advertisements before a stream with Turbo or a subscription to the channel",
    ),
];

fn is_spotify(name: &str) -> bool {
    name == "spotify" || name == "spotify-app"
}

/// The steps for enabled providers that have no credential yet, or for every
/// enabled provider when `all` is set.
fn missing(document: &str, all: bool) -> Result<Vec<&'static Step>, CredentialError> {
    let present = present(document, in_environment)?;
    let complete =
        |name: &str| target(name).is_ok_and(|t| t.keys.iter().all(|k| present.contains(*k)));
    // Which providers the bot would run once every credential were there.
    let filled: Vec<_> = TARGETS
        .iter()
        .flat_map(|t| t.keys)
        .map(|key| (*key, "x".to_owned()))
        .collect();
    let probe = set_values(document, &filled)?;
    let enabled = serenya_store::Config::from_yaml(&probe, Some("x"))
        .map_err(|e| CredentialError::Config(e.to_string()))?
        .resolver
        .providers;
    let runs = |name: &str| {
        enabled.iter().any(|id| match id.key() {
            "youtubemusic" => name == "youtube",
            "spotify" => is_spotify(name),
            key => name == key,
        })
    };
    let spotify = complete("spotify") || complete("spotify-app");
    Ok(STEPS
        .iter()
        .filter(|s| runs(s.target) && (all || !complete(s.target)))
        .filter(|s| all || !(spotify && is_spotify(s.target)))
        .collect())
}

fn accepts(answer: &str, default_yes: bool) -> bool {
    match answer.trim().to_ascii_lowercase().as_str() {
        "" => default_yes,
        answer => answer == "y" || answer == "yes",
    }
}

#[derive(Default)]
struct Outcome {
    saved: Vec<&'static str>,
    failed: Vec<&'static str>,
}

/// Asks about each step and signs in to the accepted ones. `ask` answers
/// `None` when there is no more input.
async fn guide(
    steps: &[&'static Step],
    mut ask: impl FnMut(&Step) -> std::io::Result<Option<bool>>,
    mut sign_in: impl AsyncFnMut(&'static Target) -> Result<(), CredentialError>,
) -> Result<Outcome, CredentialError> {
    let mut outcome = Outcome::default();
    for step in steps {
        if is_spotify(step.target) && outcome.saved.iter().any(|name| is_spotify(name)) {
            continue;
        }
        let answer = ask(step).map_err(|e| CredentialError::NotInteractive(e.to_string()))?;
        match answer {
            None => break,
            Some(false) => {}
            Some(true) => match sign_in(target(step.target)?).await {
                Ok(()) => outcome.saved.push(step.target),
                // One provider failing must not cost the others their turn.
                Err(error) => {
                    println!("{}: {error}", step.target);
                    outcome.failed.push(step.target);
                }
            },
        }
    }
    Ok(outcome)
}

fn ask_operator(step: &Step) -> std::io::Result<Option<bool>> {
    println!("\n{}: {}", step.target, step.gain);
    if step.account {
        println!("  This is the sign-in of an account, which may be restricted; use a spare one.");
    }
    print!(
        "  Set it up now? {} ",
        if step.default_yes { "[Y/n]" } else { "[y/N]" }
    );
    std::io::stdout().flush()?;
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line)?;
    Ok((read > 0).then(|| accepts(&line, step.default_yes)))
}

/// The guided sign-in that `run --login` goes through before starting.
pub async fn setup(config: &Path, headless: bool, all: bool) -> Result<(), CredentialError> {
    let mut environment = Environment::detect();
    environment.headless |= headless;
    guided(environment, config, all).await
}

async fn guided(environment: Environment, config: &Path, all: bool) -> Result<(), CredentialError> {
    if !(environment.stdin_terminal && environment.stdout_terminal) {
        return Err(CredentialError::NotInteractive(
            "name a provider to pipe its values: serenya login <provider>".into(),
        ));
    }
    let steps = missing(&store::read(config)?, all)?;
    if steps.is_empty() {
        println!("Every enabled provider that takes a credential has one.");
        return Ok(());
    }
    let outcome = guide(&steps, ask_operator, async |target| {
        login(target, None, environment, config).await
    })
    .await?;
    if !outcome.saved.is_empty() {
        println!("\nSaved: {}.", outcome.saved.join(", "));
    }
    if outcome.failed.is_empty() {
        Ok(())
    } else {
        Err(CredentialError::Usage(format!(
            "not set up: {}",
            outcome.failed.join(", ")
        )))
    }
}

/// Runs one administration command.
pub async fn run(arguments: &[String]) -> Result<(), CredentialError> {
    run_as(arguments, false).await
}

/// [`run`], never prompting when `non_interactive` is set.
pub async fn run_as(arguments: &[String], non_interactive: bool) -> Result<(), CredentialError> {
    let (command, config) = parse(arguments)?;
    match command {
        Command::Guided { headless, all } => setup(&config, headless, all).await,
        Command::Login {
            provider,
            method,
            headless,
        } => {
            let mut environment = Environment::detect();
            environment.headless |= headless;
            // Without a terminal only piped input is left.
            environment.stdin_terminal &= !non_interactive;
            environment.stdout_terminal &= !non_interactive;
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

/// Keys that have a value, from the file or from the environment.
fn present(
    document: &str,
    env: impl Fn(&str) -> bool,
) -> Result<std::collections::BTreeSet<String>, CredentialError> {
    let mut present = values(document)?;
    present.extend(
        serenya_store::CREDENTIAL_KEYS
            .iter()
            .filter(|key| env(&serenya_store::credential_env(key)))
            .map(|key| (*key).to_owned()),
    );
    Ok(present)
}

fn in_environment(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.trim().is_empty())
}

/// Each provider with whether its credential is set; never the value.
pub fn states(config: &Path) -> Result<Vec<(&'static str, &'static str)>, CredentialError> {
    states_of(&store::read(config)?, in_environment)
}

fn states_of(
    document: &str,
    env: impl Fn(&str) -> bool,
) -> Result<Vec<(&'static str, &'static str)>, CredentialError> {
    let present = present(document, env)?;
    Ok(TARGETS
        .iter()
        .map(|target| {
            let found = target.keys.iter().filter(|k| present.contains(**k)).count();
            let state = match found {
                0 => "not configured",
                n if n == target.keys.len() => "configured",
                _ => "incomplete",
            };
            (target.name, state)
        })
        .collect())
}

fn status(document: &str) -> Result<Vec<String>, CredentialError> {
    Ok(states_of(document, in_environment)?
        .into_iter()
        .map(|(name, state)| format!("{name:<12} {state}"))
        .collect())
}

/// The browser that browser sign-in would open.
pub fn browser_path() -> Result<String, String> {
    browser::find()
        .map(|path| path.display().to_string())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
