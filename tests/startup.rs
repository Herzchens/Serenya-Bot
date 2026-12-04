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
    let (ok, error) = serenya(&["run", "--config", "does-not-exist.toml"]);
    assert!(!ok);
    assert!(error.contains("does-not-exist.toml"), "{error}");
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
    let config = directory.join("config.toml");
    std::fs::write(&database, "guild_settings:\n  \"1\":\n    prefix: \"!\"\n").unwrap();
    std::fs::write(
        &config,
        format!(
            "[bot]\ntoken = \"t\"\nowner_id = 1\n[storage]\npath = '{}'\n",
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
