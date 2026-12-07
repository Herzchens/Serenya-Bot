use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, PartialEq)]
enum Action {
    SyncEmojis {
        folder: std::path::PathBuf,
        config: std::path::PathBuf,
    },
    Run {
        config: PathBuf,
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
        ["run", rest @ ..] => config(rest).map(|config| Action::Run { config }),
        rest => config(rest).map(|config| Action::Run { config }),
    };
    parsed.unwrap_or(Action::Credentials)
}

async fn run(arguments: &[String]) -> Result<(), String> {
    match action(arguments) {
        Action::Run { config } => serenya::startup::run(&config)
            .await
            .map_err(|e| e.to_string()),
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
