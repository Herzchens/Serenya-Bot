use std::path::PathBuf;
use std::process::ExitCode;

/// `serenya [run] [--config <file>]`; anything else is an administration
/// command.
fn run_arguments(arguments: &[String]) -> Option<PathBuf> {
    let rest = match arguments.first().map(String::as_str) {
        Some("run") => &arguments[1..],
        _ => arguments,
    };
    match rest {
        [] => Some("config.toml".into()),
        [flag, path] if flag == "--config" => Some(path.into()),
        _ => None,
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = match run_arguments(&arguments) {
        Some(config) => serenya::startup::run(&config)
            .await
            .map_err(|e| e.to_string()),
        None => serenya::credentials::run(&arguments)
            .await
            .map_err(|e| e.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Preflight and configuration errors never contain secrets.
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
