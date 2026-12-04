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
