use super::*;

const TERMINAL: Environment = Environment {
    headless: false,
    stdin_terminal: true,
    stdout_terminal: true,
};
const SERVER: Environment = Environment {
    headless: true,
    ..TERMINAL
};
const SCRIPT: Environment = Environment {
    headless: true,
    stdin_terminal: false,
    stdout_terminal: false,
};

fn of(name: &str) -> &'static Target {
    target(name).unwrap()
}

#[test]
fn servers_containers_and_remote_shells_are_headless() {
    let detect = |native: bool, variables: &[&str], files: &[&str]| {
        is_headless(native, |v| variables.contains(&v), |f| files.contains(&f))
    };
    assert!(detect(false, &[], &[]), "Linux without a display");
    assert!(!detect(false, &["DISPLAY"], &[]));
    assert!(!detect(false, &["WAYLAND_DISPLAY"], &[]));
    assert!(!detect(true, &[], &[]), "Windows or macOS desktop");
    assert!(detect(true, &["SSH_CONNECTION"], &[]), "Windows over SSH");
    assert!(detect(false, &["DISPLAY", "SSH_TTY"], &[]));
    assert!(detect(false, &["DISPLAY"], &["/.dockerenv"]));
}

#[test]
fn the_method_follows_the_machine_and_never_needs_a_browser_on_a_server() {
    let auto = |name, environment, browser| choose(of(name), None, environment, browser).unwrap();
    assert_eq!(auto("spotify", TERMINAL, true), Method::Browser);
    assert_eq!(auto("spotify", TERMINAL, false), Method::Paste);
    assert_eq!(auto("spotify", SERVER, true), Method::Paste);
    assert_eq!(auto("bilibili", SERVER, false), Method::Qr);
    assert_eq!(auto("netease", SERVER, false), Method::Qr);
    assert_eq!(auto("youtube", SERVER, false), Method::Paste);
    assert_eq!(auto("spotify-app", TERMINAL, true), Method::Paste);
    // Nobody to scan or click: only piped input remains.
    for target in &TARGETS {
        assert_eq!(choose(target, None, SCRIPT, true).unwrap(), Method::Paste);
    }
}

#[test]
fn impossible_requests_fail_instead_of_waiting() {
    let ask = |name, method, environment| choose(of(name), Some(method), environment, true);
    assert!(matches!(
        ask("bilibili", Method::Qr, SCRIPT),
        Err(CredentialError::NotInteractive(_))
    ));
    assert!(matches!(
        ask("spotify", Method::Browser, SERVER),
        Err(CredentialError::Usage(_))
    ));
    assert!(ask("youtube", Method::Qr, TERMINAL).is_err());
    assert!(ask("jamendo", Method::Browser, TERMINAL).is_err());
    assert!(matches!(
        choose(of("youtube"), Some(Method::Browser), TERMINAL, false),
        Err(CredentialError::NoBrowser)
    ));
}

fn lines<'a>(input: &'a [&str]) -> impl FnMut(&str) -> std::io::Result<Option<String>> + 'a {
    let mut input = input.iter();
    move |_| Ok(input.next().map(|line| (*line).to_owned()))
}

#[test]
fn piped_input_supplies_every_key_without_prompting() {
    let values = paste(of("spotify-app"), lines(&["id123\n", " secret456 \r\n"])).unwrap();
    assert_eq!(
        values,
        [
            ("spotify-client-id", "id123".to_owned()),
            ("spotify-client-secret", "secret456".to_owned()),
        ]
    );
    assert!(matches!(
        paste(of("spotify-app"), lines(&["id123"])),
        Err(CredentialError::NotInteractive(_))
    ));
    assert!(matches!(
        paste(of("youtube"), lines(&[])),
        Err(CredentialError::NotInteractive(_))
    ));
}

#[test]
fn pasted_values_are_checked_and_never_echoed() {
    for (name, bad) in [
        ("spotify", ""),
        ("spotify", "sp_dc=abc"),
        ("youtube", "PREF=hunter2"),
        ("youtube", "SAPISID="),
        ("youtube", "SAPISID=hunter2\u{7}"),
        // A redirect or page address is not a credential.
        ("netease", "https://music.163.com/?hunter2"),
        ("jamendo", "hunter 2"),
    ] {
        let error = paste(of(name), lines(&[bad])).unwrap_err();
        assert!(matches!(error, CredentialError::Invalid(_)), "{name} {bad}");
        assert!(!error.to_string().contains("hunter"), "{error}");
    }
    paste(of("youtube"), lines(&["a=1; __Secure-3PAPISID=x/y"])).unwrap();
}

#[test]
fn arguments_are_parsed_strictly_and_not_echoed() {
    let run = |words: &[&str]| {
        let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        parse(&words)
    };
    let (command, config) = run(&["login", "spotify", "--headless", "--config", "x.yml"]).unwrap();
    assert_eq!(
        command,
        Command::Login {
            provider: "spotify".into(),
            method: None,
            headless: true,
        }
    );
    assert_eq!(config, Path::new("x.yml"));
    assert_eq!(run(&["status"]).unwrap().0, Command::Status);
    assert_eq!(run(&["status"]).unwrap().1, Path::new("config.yml"));
    assert_eq!(
        run(&["login", "--headless"]).unwrap().0,
        Command::Guided {
            headless: true,
            all: false,
        }
    );
    for bad in [
        &["login", "--method", "paste"][..],
        &["logout", "spotify", "--headless"],
        &["login", "spotify", "hunter2"],
        &["login", "spotify", "--token=hunter2"],
        &["login", "spotify", "--method", "magic"],
    ] {
        let error = run(bad).unwrap_err();
        assert!(!error.to_string().contains("hunter"), "{error}");
    }
}

const MINIMAL: &str = "# keep me\nbot:\n  bot-token: t\n  owner-id: 1 # mine\n";

#[test]
fn saved_credentials_load_in_the_bot_and_keep_the_file_intact() {
    let after = set_values(MINIMAL, &[("spotify-sp-dc", "a\"b".into())]).unwrap();
    assert!(after.contains("# keep me") && after.contains("# mine"));
    // What the bot reads at its next start.
    let config = serenya_store::Config::from_yaml(&after, None).unwrap();
    assert_eq!(
        config
            .resonare_config()
            .credentials
            .spotify_sp_dc
            .as_deref(),
        Some("a\"b")
    );
    let error = set_values("secret: \"hunter2", &[("k", "v".into())]).unwrap_err();
    assert!(!error.to_string().contains("hunter2"));
}

fn scratch_config(content: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("serenya-test-{:x}", rand::random::<u64>()));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("config.yml");
    std::fs::write(&path, content).unwrap();
    path
}

#[tokio::test]
async fn status_and_logout_work_without_a_terminal() {
    let path = scratch_config(MINIMAL);
    store::update(
        &path,
        &[
            ("spotify-client-id", "id".into()),
            ("youtube-cookie", "SAPISID=hunter2".into()),
        ],
    )
    .unwrap();
    let report = status(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let state = |name: &str| {
        report
            .iter()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap()
            .clone()
    };
    assert!(state("youtube").ends_with(" configured"));
    assert!(!state("youtube").contains("not"));
    assert!(state("spotify-app").ends_with("incomplete"));
    assert!(state("bilibili").ends_with("not configured"));
    assert!(!report.join("\n").contains("hunter2"));

    let arguments: Vec<String> = ["logout", "youtube", "--config", path.to_str().unwrap()]
        .map(String::from)
        .into();
    run(&arguments).await.unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains("hunter2"));
    assert!(after.contains("spotify-client-id: \"id\""));
    assert!(!path.with_extension("yml.tmp").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
}

#[tokio::test]
async fn a_missing_config_fails_before_any_sign_in() {
    let missing = std::env::temp_dir().join("serenya-no-such-dir/config.yml");
    let result = login(of("youtube"), None, SCRIPT, &missing).await;
    assert!(
        matches!(result, Err(CredentialError::Config(_))),
        "{result:?}"
    );
}

fn offered(document: &str) -> Vec<&'static str> {
    missing(document, false)
        .unwrap()
        .iter()
        .map(|s| s.target)
        .collect()
}

#[test]
fn only_enabled_providers_still_missing_a_credential_are_offered() {
    // Everything on by default, the ones that matter first. A token is not
    // needed to set providers up.
    let all = offered("bot:\n");
    assert_eq!(all[..4], ["jamendo", "audiomack", "spotify-app", "spotify"]);
    assert_eq!(all.len(), TARGETS.len());

    let some = "resolver:\n  providers: [youtubemusic, jamendo]\n";
    assert_eq!(offered(some), ["jamendo", "youtube"]);

    // Either kind of Spotify credential is enough; half a pair is not.
    let spotify = "resolver:\n  providers: [spotify]\n";
    let set = |keys: &[&'static str]| {
        let values: Vec<_> = keys.iter().map(|k| (*k, "x".to_owned())).collect();
        offered(&set_values(spotify, &values).unwrap())
    };
    assert_eq!(set(&["spotify-sp-dc"]), Vec::<&str>::new());
    assert_eq!(
        set(&["spotify-client-id", "spotify-client-secret"]),
        Vec::<&str>::new()
    );
    assert_eq!(set(&["spotify-client-id"]), ["spotify-app", "spotify"]);

    let error = missing("resolver:\n  providers: [hunter2]\n", false).unwrap_err();
    assert!(matches!(error, CredentialError::Config(_)));
}

#[test]
fn account_cookies_are_skipped_unless_asked_for() {
    for step in &STEPS {
        let target = of(step.target);
        assert_eq!(step.account, target.site.is_some(), "{}", step.target);
        assert!(!(step.account && step.default_yes), "{}", step.target);
        assert_eq!(accepts("\n", step.default_yes), step.default_yes);
    }
    assert!(accepts(" Y \r\n", false));
    assert!(accepts("yes", false));
    assert!(!accepts("n", true));
    assert!(!accepts("hunter2", true));
}

#[tokio::test]
async fn the_guide_goes_on_after_a_skip_or_a_failure() {
    let steps = missing("bot:\n", false).unwrap();
    // Asking again covers what is configured too.
    let filled = "providers:\n  credentials:\n    jamendo-client-id: x\n";
    let asks_jamendo = |all| {
        missing(filled, all)
            .unwrap()
            .iter()
            .any(|step| step.target == "jamendo")
    };
    assert!(!asks_jamendo(false) && asks_jamendo(true));
    let mut asked = Vec::new();
    let mut run = Vec::new();
    let outcome = guide(
        &steps,
        |step| {
            asked.push(step.target);
            // The input ends at bilibili.
            Ok((step.target != "bilibili")
                .then_some(["jamendo", "spotify-app", "youtube"].contains(&step.target)))
        },
        async |target| {
            run.push(target.name);
            match target.name {
                "jamendo" => Err(CredentialError::TimedOut),
                _ => Ok(()),
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(run, ["jamendo", "spotify-app", "youtube"]);
    assert_eq!(outcome.saved, ["spotify-app", "youtube"]);
    assert_eq!(outcome.failed, ["jamendo"]);
    // Spotify is already set up, so its other way is not asked about.
    assert!(!asked.contains(&"spotify"), "{asked:?}");
    assert_eq!(asked.last(), Some(&"bilibili"), "{asked:?}");
}

#[tokio::test]
async fn the_guide_refuses_to_wait_without_a_terminal() {
    let path = scratch_config(MINIMAL);
    let result = guided(SCRIPT, &path, false).await;
    assert!(matches!(result, Err(CredentialError::NotInteractive(_))));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), MINIMAL);
}
