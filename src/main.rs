use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Default, PartialEq)]
struct SignIn {
    headless: bool,
    all: bool,
}

/// `run` with its sign-in flags taken out of the arguments.
fn start(arguments: &[&str]) -> Option<Action> {
    let mut sign_in = SignIn::default();
    let mut wanted = false;
    let mut rest = Vec::new();
    for &argument in arguments {
        match argument {
            "--login" => wanted = true,
            "--headless" => sign_in.headless = true,
            "--all" => sign_in.all = true,
            other => rest.push(other),
        }
    }
    // The other flags say how to sign in, so they need `--login`.
    if !wanted && sign_in != SignIn::default() {
        return None;
    }
    let config = match rest.as_slice() {
        [] => PathBuf::from("config.yml"),
        ["--config", path] => PathBuf::from(path),
        _ => return None,
    };
    Some(Action::Run {
        config,
        login: wanted.then_some(sign_in),
    })
}

#[derive(Debug, PartialEq)]
enum Action {
    SyncEmojis {
        folder: std::path::PathBuf,
        config: std::path::PathBuf,
    },
    Run {
        config: PathBuf,
        /// Sign in before starting.
        login: Option<SignIn>,
    },
    Import {
        database: PathBuf,
        config: PathBuf,
    },
    Migrate {
        from: PathBuf,
        to: PathBuf,
    },
    /// Everything else, including mistakes, goes to the credential commands.
    Credentials,
}

/// `serenya [run] [--config <file>]`,
/// `serenya import-legacy <database.yml> [--config <file>]` or
/// `serenya migrate-config [<config.toml>] [--config <config.yml>]`.
fn action(arguments: &[String]) -> Action {
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let config = |rest: &[&str]| match rest {
        [] => Some(PathBuf::from("config.yml")),
        ["--config", path] => Some(PathBuf::from(path)),
        _ => None,
    };
    let migrate = |from: &str, rest: &[&str]| {
        config(rest).map(|to| Action::Migrate {
            from: from.into(),
            to,
        })
    };
    let parsed = match words.as_slice() {
        ["sync-emojis", folder, rest @ ..] => config(rest).map(|config| Action::SyncEmojis {
            folder: folder.into(),
            config,
        }),
        ["migrate-config"] => migrate("config.toml", &[]),
        ["migrate-config", rest @ ..] if rest[0] == "--config" => migrate("config.toml", rest),
        ["migrate-config", from, rest @ ..] => migrate(from, rest),
        ["import-legacy", database, rest @ ..] => config(rest).map(|config| Action::Import {
            database: database.into(),
            config,
        }),
        ["run", rest @ ..] => start(rest),
        rest => start(rest),
    };
    parsed.unwrap_or(Action::Credentials)
}

async fn run(arguments: &[String]) -> Result<(), String> {
    match action(arguments) {
        Action::Run { config, login } => {
            if let Some(SignIn { headless, all }) = login {
                serenya::credentials::setup(&config, headless, all)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            serenya::startup::run(&config)
                .await
                .map_err(|e| e.to_string())
        }
        Action::Import { database, config } => {
            let report = serenya::startup::import_legacy(&database, &config)
                .await
                .map_err(|e| e.to_string())?;
            println!(
                "Imported {} servers, {} users, {} playlists and {} tracks; \
                 {} were already present.",
                report.guilds,
                report.users,
                report.playlists,
                report.tracks,
                report.skipped_existing
            );
            for warning in &report.warnings {
                println!("warning: {warning}");
            }
            if report.suppressed_warnings > 0 {
                println!("and {} more warnings", report.suppressed_warnings);
            }
            Ok(())
        }
        Action::SyncEmojis { folder, config } => serenya::emoji_sync::run(&folder, &config).await,
        Action::Migrate { from, to } => {
            let notes = serenya::startup::migrate_config(&from, &to).map_err(|e| e.to_string())?;
            println!(
                "Wrote {}. {} is unchanged; remove it once the bot runs.",
                to.display(),
                from.display()
            );
            for note in notes {
                println!("note: {note}");
            }
            Ok(())
        }
        Action::Credentials => serenya::credentials::run(arguments)
            .await
            .map_err(|e| e.to_string()),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Preflight and configuration errors never contain secrets.
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Action {
        action(
            &line
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn run_takes_its_sign_in_flags() {
        let run = |login| Action::Run {
            config: "x.yml".into(),
            login,
        };
        assert_eq!(parsed("run --config x.yml"), run(None));
        assert_eq!(
            parsed("run --login --config x.yml --headless"),
            run(Some(SignIn {
                headless: true,
                all: false
            }))
        );
        // A flag about signing in means nothing without `--login`.
        assert_eq!(parsed("run --all"), Action::Credentials);
        assert_eq!(parsed("login --all"), Action::Credentials);
    }
}
