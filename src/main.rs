use std::process::ExitCode;

use serenya::cli::{self, Command, Invocation};
use serenya::logging::redact_secrets;

/// Exit status for a command line that was refused.
const USAGE_ERROR: u8 = 2;

enum Failed {
    Usage(String),
    Runtime(String),
}

fn runtime(error: impl ToString) -> Failed {
    Failed::Runtime(error.to_string())
}

fn credential(error: serenya::credentials::CredentialError) -> Failed {
    match error {
        serenya::credentials::CredentialError::Usage(why) => Failed::Usage(why),
        other => runtime(other),
    }
}

async fn run(invocation: Invocation) -> Result<(), Failed> {
    let Invocation {
        command,
        config,
        overrides,
        json,
        quiet,
        no_color,
        non_interactive,
    } = invocation;
    let say = |text: String| {
        if !quiet {
            println!("{text}");
        }
    };
    let mut overrides = overrides;
    if quiet {
        overrides.log_level = Some(serenya_store::LogLevel::Warn);
    }
    serenya_store::set_overrides(overrides);
    let output = cli::Output { json, quiet };
    match command {
        Command::Help => println!("{}", cli::HELP),
        Command::Version => println!("serenya {}", env!("CARGO_PKG_VERSION")),
        Command::Run { login } => {
            if let Some(sign_in) = login {
                serenya::credentials::setup(&config, sign_in.headless, sign_in.all)
                    .await
                    .map_err(credential)?;
            }
            serenya::startup::run(&config, no_color)
                .await
                .map_err(runtime)?;
        }
        Command::Check => serenya::diagnostics::check(&config, output)
            .await
            .map_err(runtime)?,
        Command::Doctor => serenya::diagnostics::doctor(&config, output)
            .await
            .map_err(runtime)?,
        Command::Status => serenya::diagnostics::status(&config, false, output)
            .await
            .map_err(runtime)?,
        Command::LiveStatus => serenya::diagnostics::status(&config, true, output)
            .await
            .map_err(runtime)?,
        Command::Credentials(mut arguments) => {
            arguments.push("--config".into());
            arguments.push(config.to_string_lossy().into_owned());
            serenya::credentials::run_as(&arguments, non_interactive)
                .await
                .map_err(credential)?;
        }
        Command::ConfigInit { to } => {
            serenya::diagnostics::init(&to).map_err(runtime)?;
            say(format!(
                "Wrote {}. Fill in bot.bot-token and bot.owner-id.",
                to.display()
            ));
        }
        Command::ConfigValidate => {
            serenya::diagnostics::validate(&config, output).map_err(runtime)?;
        }
        Command::ConfigShow => serenya::diagnostics::show(&config).map_err(runtime)?,
        Command::SyncEmojis { folder } => {
            serenya::emoji_sync::run(&folder, &config, output)
                .await
                .map_err(runtime)?;
        }
        Command::Import { database } => {
            let report = serenya::startup::import_legacy(&database, &config)
                .await
                .map_err(runtime)?;
            say(format!(
                "Imported {} servers, {} users, {} playlists and {} tracks; \
                 {} were already present.",
                report.guilds,
                report.users,
                report.playlists,
                report.tracks,
                report.skipped_existing
            ));
            for warning in &report.warnings {
                println!("warning: {warning}");
            }
            if report.suppressed_warnings > 0 {
                println!("and {} more warnings", report.suppressed_warnings);
            }
        }
        Command::Migrate { from, to } => {
            let notes = serenya::startup::migrate_config(&from, &to).map_err(runtime)?;
            say(format!(
                "Wrote {}. {} is unchanged; remove it once the bot runs.",
                to.display(),
                from.display()
            ));
            for note in notes {
                println!("note: {note}");
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    serenya::memory::limit_arenas();
    // Several TLS backends are linked, so one is chosen before anything dials.
    resonare::net::ensure_crypto_provider();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match cli::parse(&arguments) {
        Ok(invocation) => run(invocation).await,
        Err(refused) => Err(Failed::Usage(format!(
            "{}

{}",
            refused.0,
            cli::HELP
        ))),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failed::Usage(why)) => {
            eprintln!("{why}");
            ExitCode::from(USAGE_ERROR)
        }
        Err(Failed::Runtime(error)) => {
            eprintln!("{}", redact_secrets(&error));
            ExitCode::FAILURE
        }
    }
}
