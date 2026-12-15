//! The binary as a service manager runs it: no terminal, nothing to answer.

use std::process::{Command, Stdio};

fn serenya(arguments: &[&str]) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_serenya"))
        .args(arguments)
        .env_remove("SERENYA_TOKEN")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stderr).into_owned();
    (output.status.success(), text)
}

#[test]
fn a_missing_configuration_ends_with_a_message() {
    let (ok, error) = serenya(&["run", "--config", "does-not-exist.yml"]);
    assert!(!ok);
    assert!(error.contains("does-not-exist.yml"), "{error}");
}

#[test]
fn unknown_arguments_print_usage() {
    let (ok, error) = serenya(&["frobnicate"]);
    assert!(!ok);
    assert!(error.contains("usage"), "{error}");
}

#[test]
fn a_1x_database_is_imported_once() {
    let directory = std::env::temp_dir().join(format!("serenya-import-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let database = directory.join("database.yml");
    let config = directory.join("config.yml");
    std::fs::write(&database, "guild_settings:\n  \"1\":\n    prefix: \"!\"\n").unwrap();
    std::fs::write(
        &config,
        format!(
            "bot:\n  bot-token: t\n  owner-id: 1\nstorage:\n  path: '{}'\n",
            directory.join("bot.db").display()
        ),
    )
    .unwrap();
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_serenya"))
            .arg("import-legacy")
            .arg(&database)
            .arg("--config")
            .arg(&config)
            .env_remove("SERENYA_TOKEN")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&output.stdout).into_owned();
        let err = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{err}");
        out
    };
    let first = run();
    assert!(first.contains("1 servers"), "{first}");
    let again = run();
    assert!(again.contains("0 servers"), "{again}");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn an_earlier_toml_configuration_is_converted_by_command() {
    let directory = std::env::temp_dir().join(format!("serenya-migrate-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let (old, new) = (directory.join("config.toml"), directory.join("config.yml"));
    std::fs::write(&old, "[bot]\ntoken = \"SECRET\"\n").unwrap();
    let (old_path, new_path) = (old.to_str().unwrap(), new.to_str().unwrap());
    let (ok, error) = serenya(&["run", "--config", old_path]);
    assert!(!ok && error.contains("migrate-config"), "{error}");
    let (ok, error) = serenya(&["migrate-config", old_path, "--config", new_path]);
    assert!(ok, "{error}");
    assert!(std::fs::read_to_string(&new).unwrap().contains("bot-token"));
    // Running it again must not replace the file.
    let (ok, error) = serenya(&["migrate-config", old_path, "--config", new_path]);
    assert!(!ok && !error.contains("SECRET"), "{error}");
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn the_exit_status_tells_a_bad_command_line_from_a_failed_run() {
    let status = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_serenya"))
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(status(&["--help"]), Some(0));
    assert_eq!(status(&["--version"]), Some(0));
    assert_eq!(status(&["run", "--headless"]), Some(2));
    assert_eq!(status(&["login", "nowhere"]), Some(2));
    assert_eq!(
        status(&["config", "validate", "--config", "does-not-exist.yml"]),
        Some(1)
    );
}

fn scratch_config(name: &str, extra: &str) -> std::path::PathBuf {
    let directory = std::env::temp_dir().join(format!("serenya-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let config = directory.join("config.yml");
    std::fs::write(
        &config,
        format!(
            "bot:\n  bot-token: t\n  owner-id: 1\nresolver:\n  providers: [direct]\n\
             features:\n  lyrics: false\nstorage:\n  path: '{}'\n{extra}",
            directory.join("bot.db").display()
        ),
    )
    .unwrap();
    config
}

#[tokio::test]
async fn checks_in_a_child_process_report_a_pass() {
    let config = scratch_config("child-ok", "");
    let program = std::path::Path::new(env!("CARGO_BIN_EXE_serenya"));
    let report = serenya::preflight::in_child(program, &config)
        .await
        .unwrap();
    assert!(report.passed(), "{report}");
    assert!(
        report.checks.iter().any(|c| c.name == "database"),
        "{report}"
    );
}

#[tokio::test]
async fn checks_in_a_child_process_report_a_failure() {
    // Too small for the heavier effects.
    let config = scratch_config("child-fail", "limits:\n  dsp-budget-units: 1\n");
    let program = std::path::Path::new(env!("CARGO_BIN_EXE_serenya"));
    let report = serenya::preflight::in_child(program, &config)
        .await
        .unwrap();
    assert!(!report.passed(), "{report}");
}

#[tokio::test]
async fn a_missing_check_program_is_an_error_not_a_pass() {
    let config = scratch_config("child-none", "");
    let error = serenya::preflight::in_child(std::path::Path::new("/nonexistent/serenya"), &config)
        .await
        .unwrap_err();
    assert!(error.contains("could not start"), "{error}");
}
