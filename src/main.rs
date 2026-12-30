use std::process::ExitCode;

use serenya::cli::{self, Command, Invocation};
use serenya::logging::redact_secrets;

/// Exit status for a command line that was refused.
const USAGE_ERROR: u8 = 2;

/// Exit status when only the operator can mend it (EX_CONFIG), for a service
/// manager that should not start the bot again.
const CONFIG_ERROR: u8 = 78;

enum Failed {
    Usage(String),
    Config(String),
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
        Command::Version => println!("serenya {}", serenya::build::IDENTITY),
        Command::Run { login } => {
            if let Some(sign_in) = login {
                serenya::credentials::setup(&config, sign_in.headless, sign_in.all)
                    .await
                    .map_err(credential)?;
            }
            serenya::startup::run(&config, no_color)
                .await
                .map_err(|error| {
                    if error.needs_operator() {
                        Failed::Config(error.to_string())
                    } else {
                        runtime(error)
                    }
                })?;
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
        Command::Update { only_look } => serenya::update::run(only_look, output)
            .await
            .map_err(runtime)?,
    }
    Ok(())
}

fn main() -> ExitCode {
    // May start the program again, so nothing else is set up yet.
    serenya::memory::limit_arenas();
    if let Err(error) = serenya::files::make_room() {
        eprintln!("serenya: some commands may take 20 ms longer: {error}");
    }
    start()
}

#[tokio::main]
async fn start() -> ExitCode {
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
        Err(Failed::Config(error)) => {
            eprintln!("{}", redact_secrets(&error));
            ExitCode::from(CONFIG_ERROR)
        }
        Err(Failed::Runtime(error)) => {
            eprintln!("{}", redact_secrets(&error));
            ExitCode::FAILURE
        }
    }
}
