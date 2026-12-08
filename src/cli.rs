//! The command line: one pass that collects flags, then each command takes the
//! ones it understands and refuses the rest.

use std::path::PathBuf;

use resonare::ProviderId;
use serenya_store::{LogLevel, Overrides};

pub const HELP: &str = "\
usage: serenya <command> [flags]

commands:
  [run] [--login [--headless] [--all]]   start the bot
  check [--provider <name>]              startup preflight, without starting
  doctor                                 configuration, accounts and preflight
  status [--live]                        credentials; --live asks each provider
  login [--headless] [--all]             guided sign-in
  login <provider> [--headless] [--method browser|qr|paste]
  logout <provider>
  config init [--output <file>]          write a new configuration
  config validate
  config show                            configuration with secrets hidden
  sync-emojis <folder>
  import-legacy <database.yml>
  migrate-config [<config.toml>] [--output <config.yml>]

flags:
  --config <file>            default config.yml
  -h, --help                 this text
  -V, --version
  -q, --quiet                only warnings and errors
  --no-color
  --non-interactive          never prompt
  --json                     check, doctor, status, config, sync-emojis
  --log-level <level>        run: trace, debug, info, warn, error
  --no-webhook               run
  --instance <account>       run, doctor, sync-emojis: bot-token or instance-N
  --only-provider <name>     run, check, doctor, status (repeatable)
  --exclude-provider <name>  run, check, doctor, status (repeatable)

credential providers: spotify-app, spotify, youtube, netease, qqmusic, bilibili, \
soundcloud, jamendo, audius";

/// How a command reports.
#[derive(Debug, Clone, Copy, Default)]
pub struct Output {
    pub json: bool,
    pub quiet: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Run {
        login: Option<SignIn>,
    },
    Check,
    Doctor,
    LiveStatus,
    Status,
    /// `login` and `logout`: the arguments for the credential commands.
    Credentials(Vec<String>),
    ConfigInit {
        to: PathBuf,
    },
    ConfigValidate,
    ConfigShow,
    SyncEmojis {
        folder: PathBuf,
    },
    Import {
        database: PathBuf,
    },
    Migrate {
        from: PathBuf,
        to: PathBuf,
    },
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub struct SignIn {
    pub headless: bool,
    pub all: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub command: Command,
    pub config: PathBuf,
    pub overrides: Overrides,
    pub json: bool,
    pub quiet: bool,
    pub no_color: bool,
    pub non_interactive: bool,
}

/// Why the command line was refused. Never quotes an unknown argument: it may
/// be a secret pasted by mistake.
#[derive(Debug, PartialEq, Eq)]
pub struct Usage(pub String);

fn usage<T>(why: impl Into<String>) -> Result<T, Usage> {
    Err(Usage(why.into()))
}

fn provider(name: &str) -> Result<ProviderId, Usage> {
    ProviderId::ALL
        .into_iter()
        .find(|id| id.key().eq_ignore_ascii_case(name))
        .ok_or_else(|| {
            let names: Vec<&str> = ProviderId::ALL.iter().map(|p| p.key()).collect();
            Usage(format!(
                "unknown provider; choose from {}",
                names.join(", ")
            ))
        })
}

fn level(name: &str) -> Result<LogLevel, Usage> {
    [
        LogLevel::Trace,
        LogLevel::Debug,
        LogLevel::Info,
        LogLevel::Warn,
        LogLevel::Error,
    ]
    .into_iter()
    .find(|level| level.as_str().eq_ignore_ascii_case(name))
    .map_or_else(
        || usage("--log-level takes trace, debug, info, warn or error"),
        Ok,
    )
}

#[derive(Default)]
struct Flags {
    config: Option<PathBuf>,
    output: Option<PathBuf>,
    method: Option<String>,
    provider: Option<ProviderId>,
    login: bool,
    headless: bool,
    all: bool,
    live: bool,
    /// Every flag seen that not every command takes.
    seen: Vec<&'static str>,
}

pub fn parse(arguments: &[String]) -> Result<Invocation, Usage> {
    let mut flags = Flags::default();
    let mut invocation = Invocation {
        command: Command::Help,
        config: "config.yml".into(),
        overrides: Overrides::default(),
        json: false,
        quiet: false,
        no_color: false,
        non_interactive: false,
    };
    let mut words: Vec<&str> = Vec::new();
    let (mut help, mut version) = (false, false);
    let mut rest = arguments.iter().map(String::as_str);
    while let Some(argument) = rest.next() {
        let mut value = |name: &str| {
            rest.next()
                .filter(|v| !v.starts_with('-'))
                .map_or_else(|| usage(format!("{name} needs a value")), Ok)
        };
        let overrides = &mut invocation.overrides;
        let restricted = match argument {
            "-h" | "--help" => {
                help = true;
                None
            }
            "-V" | "--version" => {
                version = true;
                None
            }
            "-q" | "--quiet" => {
                invocation.quiet = true;
                None
            }
            "--no-color" => {
                invocation.no_color = true;
                None
            }
            "--non-interactive" => {
                invocation.non_interactive = true;
                None
            }
            "--config" => {
                flags.config = Some(value("--config")?.into());
                None
            }
            "--json" => {
                invocation.json = true;
                Some("--json")
            }
            "--output" => {
                flags.output = Some(value("--output")?.into());
                Some("--output")
            }
            "--log-level" => {
                overrides.log_level = Some(level(value("--log-level")?)?);
                Some("--log-level")
            }
            "--no-webhook" => {
                overrides.no_webhook = true;
                Some("--no-webhook")
            }
            "--instance" => {
                overrides.instances.push(value("--instance")?.to_owned());
                Some("--instance")
            }
            "--only-provider" => {
                overrides
                    .only_providers
                    .push(provider(value("--only-provider")?)?);
                Some("--only-provider")
            }
            "--exclude-provider" => {
                overrides
                    .exclude_providers
                    .push(provider(value("--exclude-provider")?)?);
                Some("--exclude-provider")
            }
            "--provider" => {
                flags.provider = Some(provider(value("--provider")?)?);
                Some("--provider")
            }
            "--method" => {
                flags.method = Some(value("--method")?.to_owned());
                Some("--method")
            }
            "--login" => {
                flags.login = true;
                Some("--login")
            }
            "--headless" => {
                flags.headless = true;
                Some("--headless")
            }
            "--all" => {
                flags.all = true;
                Some("--all")
            }
            "--live" => {
                flags.live = true;
                Some("--live")
            }
            other if other.starts_with('-') => return usage("unknown flag; see --help"),
            word => {
                words.push(word);
                None
            }
        };
        flags.seen.extend(restricted);
    }
    if help {
        return Ok(invocation);
    }
    if version {
        invocation.command = Command::Version;
        return Ok(invocation);
    }
    if !invocation.overrides.only_providers.is_empty()
        && !invocation.overrides.exclude_providers.is_empty()
    {
        return usage("--only-provider and --exclude-provider cannot be combined");
    }
    if invocation.quiet && invocation.overrides.log_level.is_some() {
        return usage("--quiet and --log-level cannot be combined");
    }
    invocation.command = command(&words, &mut flags, &mut invocation)?;
    if let Some(config) = flags.config {
        invocation.config = config;
    }
    Ok(invocation)
}

const PROVIDERS: [&str; 2] = ["--only-provider", "--exclude-provider"];

fn command(
    words: &[&str],
    flags: &mut Flags,
    invocation: &mut Invocation,
) -> Result<Command, Usage> {
    let takes = |allowed: &[&str]| match flags.seen.iter().find(|f| !allowed.contains(f)) {
        Some(flag) => usage(format!("{flag} does not apply to this command")),
        None => Ok(()),
    };
    let with_providers = |more: &[&'static str]| [&PROVIDERS[..], more].concat();
    Ok(match words {
        [] | ["run"] => {
            takes(&with_providers(&[
                "--login",
                "--headless",
                "--all",
                "--log-level",
                "--no-webhook",
                "--instance",
            ]))?;
            if !flags.login && (flags.headless || flags.all) {
                return usage("--headless and --all need --login");
            }
            if flags.login && invocation.non_interactive {
                return usage("--login and --non-interactive cannot be combined");
            }
            Command::Run {
                login: flags.login.then_some(SignIn {
                    headless: flags.headless,
                    all: flags.all,
                }),
            }
        }
        ["check"] => {
            takes(&with_providers(&["--json", "--provider"]))?;
            if let Some(provider) = flags.provider {
                let overrides = &mut invocation.overrides;
                if !overrides.only_providers.is_empty() || !overrides.exclude_providers.is_empty() {
                    return usage("--provider cannot be combined with the provider filters");
                }
                overrides.only_providers.push(provider);
            }
            Command::Check
        }
        ["doctor"] => {
            takes(&with_providers(&["--json", "--instance"]))?;
            Command::Doctor
        }
        ["status"] => {
            takes(&with_providers(&["--json", "--live"]))?;
            if flags.live {
                Command::LiveStatus
            } else {
                Command::Status
            }
        }
        ["login", provider @ ..] if provider.len() <= 1 => {
            takes(&["--headless", "--all", "--method"])?;
            if invocation.non_interactive && provider.is_empty() {
                return usage("the guided login asks questions; name a provider");
            }
            let mut passed: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
            passed.extend(flags.headless.then(|| "--headless".to_owned()));
            passed.extend(flags.all.then(|| "--all".to_owned()));
            if let Some(method) = flags.method.take() {
                passed.extend(["--method".to_owned(), method]);
            }
            Command::Credentials(passed)
        }
        ["logout", _] => {
            takes(&[])?;
            Command::Credentials(words.iter().map(|w| (*w).to_owned()).collect())
        }
        ["config", "init"] => {
            takes(&["--output"])?;
            if flags.output.is_some() && flags.config.is_some() {
                return usage("give --output or --config, not both");
            }
            Command::ConfigInit {
                to: flags
                    .output
                    .take()
                    .or_else(|| flags.config.clone())
                    .unwrap_or_else(|| "config.yml".into()),
            }
        }
        ["config", "validate"] => {
            takes(&["--json"])?;
            Command::ConfigValidate
        }
        ["config", "show"] => {
            takes(&["--json"])?;
            Command::ConfigShow
        }
        ["sync-emojis", folder] => {
            takes(&["--json", "--instance"])?;
            Command::SyncEmojis {
                folder: folder.into(),
            }
        }
        ["import-legacy", database] => {
            takes(&[])?;
            Command::Import {
                database: database.into(),
            }
        }
        ["migrate-config", from @ ..] if from.len() <= 1 => {
            takes(&["--output"])?;
            // `--config` named the output before `--output` existed.
            if flags.output.is_some() && flags.config.is_some() {
                return usage("give --output or --config, not both");
            }
            Command::Migrate {
                from: from.first().copied().unwrap_or("config.toml").into(),
                to: flags
                    .output
                    .take()
                    .or_else(|| flags.config.clone())
                    .unwrap_or_else(|| "config.yml".into()),
            }
        }
        _ => return usage("unknown or incomplete command; see --help"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Invocation, Usage> {
        parse(
            &line
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
    }

    fn command_of(line: &str) -> Command {
        parsed(line).unwrap().command
    }

    #[test]
    fn help_and_version_win_over_everything_else() {
        for line in ["--help", "-h", "run --login -h"] {
            assert_eq!(command_of(line), Command::Help, "{line}");
        }
        assert_eq!(command_of("-V"), Command::Version);
        assert_eq!(command_of("--version"), Command::Version);
    }

    #[test]
    fn existing_command_lines_still_parse() {
        assert_eq!(command_of(""), Command::Run { login: None });
        assert_eq!(
            parsed("run --config x.yml").unwrap().config,
            PathBuf::from("x.yml")
        );
        assert_eq!(
            command_of("run --login --headless"),
            Command::Run {
                login: Some(SignIn {
                    headless: true,
                    all: false
                })
            }
        );
        assert_eq!(
            command_of("login youtube --method paste"),
            Command::Credentials(
                ["login", "youtube", "--method", "paste"]
                    .map(String::from)
                    .to_vec()
            )
        );
        assert_eq!(
            command_of("migrate-config old.toml --config new.yml"),
            Command::Migrate {
                from: "old.toml".into(),
                to: "new.yml".into()
            }
        );
        assert_eq!(
            command_of("migrate-config --output new.yml"),
            Command::Migrate {
                from: "config.toml".into(),
                to: "new.yml".into()
            }
        );
    }

    #[test]
    fn conflicts_and_misplaced_flags_are_refused() {
        for line in [
            "run --headless",
            "run --all",
            "run --login --non-interactive",
            "run --json",
            "run --only-provider youtube --exclude-provider direct",
            "run -q --log-level debug",
            "check --live",
            "check --provider youtube --only-provider direct",
            "status --log-level debug",
            "login --non-interactive",
            "login youtube --instance bot-token",
            "logout youtube --headless",
            "migrate-config --output a.yml --config b.yml",
            "run --log-level loud",
            "check --provider nowhere",
            "run --config",
            "frobnicate",
            "config",
        ] {
            assert!(parsed(line).is_err(), "{line}");
        }
    }

    #[test]
    fn an_unknown_argument_is_never_echoed() {
        let error = parsed("login youtube --cookie=hunter2").unwrap_err();
        assert!(!error.0.contains("hunter2"));
    }

    #[test]
    fn runtime_flags_become_overrides() {
        let run = parsed("run --log-level debug --no-webhook --instance instance-1").unwrap();
        assert_eq!(run.overrides.log_level, Some(LogLevel::Debug));
        assert!(run.overrides.no_webhook);
        assert_eq!(run.overrides.instances, ["instance-1"]);
        let check = parsed("check --provider Deezer --json").unwrap();
        assert_eq!(check.overrides.only_providers, [ProviderId::Deezer]);
        assert!(check.json);
    }
}
