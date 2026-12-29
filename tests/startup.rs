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
    let (report, others) = serenya::preflight::in_child(program, &config)
        .unwrap()
        .decisive()
        .await
        .unwrap();
    assert!(report.passed(), "{report}");
    assert!(
        report.checks.iter().any(|c| c.name == "database"),
        "{report}"
    );
    // Nothing the start has to wait for.
    assert!(report.checks.iter().all(|c| c.provider.is_none()));
    let others = others.report().await.unwrap();
    let names: Vec<&str> = others.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["provider direct"]);
}

/// A check process that breaks after the start is an error, never a pass.
///
/// The scripts are files of the repository: one written here could not be run
/// while another test starts a process, which holds it open for writing until then.
#[cfg(unix)]
#[tokio::test]
async fn a_check_process_that_breaks_later_is_noticed() {
    let config = scratch_config("child-breaks", "");
    let scripts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/checks");
    for (script, expected) in [
        ("without-a-report.sh", "without a report"),
        ("against-its-report.sh", "against its report"),
    ] {
        let (first, others) = serenya::preflight::in_child(&scripts.join(script), &config)
            .unwrap()
            .decisive()
            .await
            .unwrap();
        assert!(first.passed());
        let error = others.report().await.unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[tokio::test]
async fn checks_in_a_child_process_report_a_failure() {
    // Too small for the heavier effects.
    let config = scratch_config("child-fail", "limits:\n  dsp-budget-units: 1\n");
    let program = std::path::Path::new(env!("CARGO_BIN_EXE_serenya"));
    let (report, _) = serenya::preflight::in_child(program, &config)
        .unwrap()
        .decisive()
        .await
        .unwrap();
    assert!(!report.passed(), "{report}");
}

#[tokio::test]
async fn a_missing_check_program_is_an_error_not_a_pass() {
    let config = scratch_config("child-none", "");
    let error = serenya::preflight::in_child(std::path::Path::new("/nonexistent/serenya"), &config)
        .unwrap_err();
    assert!(error.contains("could not start"), "{error}");
}
