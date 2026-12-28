use std::io::Write;

use serenya_testkit::audio::{Reply, Server};

use super::*;

const FILE_NAME: &str = "serenya_v2.1.0_test";

fn sha256(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256:{hex}")
}

/// GitHub with one release, `tag`, whose file is `body`.
async fn github(tag: &str, digest: Option<String>, body: &[u8]) -> (Server, Source) {
    let release = json!({
        "tag_name": tag,
        "assets": [{"name": FILE_NAME, "digest": digest}],
    })
    .to_string();
    let (file, body) = (
        format!("/releases/download/{tag}/{FILE_NAME}"),
        body.to_vec(),
    );
    let server = Server::start(move |request| match request.path.as_str() {
        "/releases/latest" => Reply::ok(release.clone().into_bytes()),
        path if path == file => Reply::ok(body.clone()),
        _ => Reply::status(404),
    })
    .await;
    resonare::net::ensure_crypto_provider();
    let source = Source {
        api: server.base.clone(),
        site: server.base.clone(),
        client: client().build().unwrap(),
    };
    (server, source)
}

/// An installed program that says `old`, in a folder of its own.
struct Installed(PathBuf);

impl Installed {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("serenya-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("serenya"), b"old").unwrap();
        Self(folder)
    }

    fn program(&self) -> PathBuf {
        self.0.join("serenya")
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn is_untouched(&self) -> bool {
        self.files() == ["serenya"] && std::fs::read(self.program()).unwrap() == b"old"
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// An archive as the release workflow makes it, with `files`.
fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    for (name, content) in files {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[124..135].copy_from_slice(format!("{:011o}", content.len()).as_bytes());
        header[156] = if name.ends_with('/') { b'5' } else { b'0' };
        packed.write_all(&header).unwrap();
        packed.write_all(content).unwrap();
        let rest = content.len().next_multiple_of(512) - content.len();
        packed.write_all(&vec![0; rest]).unwrap();
    }
    packed.write_all(&[0; 1024]).unwrap();
    packed.finish().unwrap()
}

#[test]
fn only_plain_versions_are_read_and_compared_as_numbers() {
    assert_eq!(version("v2.1.0"), Some([2, 1, 0]));
    assert!(version("2.10.0") > version("2.9.9"));
    for text in ["", "v2.1", "2.1.0.1", "2.1.0-rc1", "2..0", "+2.1.0", "main"] {
        assert_eq!(version(text), None, "{text}");
    }
}

#[test]
fn the_address_of_the_releases_is_that_of_this_repository() {
    resonare::net::ensure_crypto_provider();
    let source = Source::github().unwrap();
    assert_eq!(
        source.api,
        "https://api.github.com/repos/Herzchens/Serenya-Bot"
    );
    assert_eq!(source.site, "https://github.com/Herzchens/Serenya-Bot");
}

#[tokio::test]
async fn nothing_is_downloaded_unless_the_release_is_newer() {
    let (server, source) = github("v2.1.0", None, b"").await;
    let installed = Installed::new("same");
    for (current, newer) in [("2.1.0", false), ("2.2.0", false), ("2.0.9", true)] {
        // Looking is enough to learn of a newer one.
        let program = (!newer).then(|| installed.program());
        let done = update(&source, current, Some("test"), program.as_deref()).await;
        assert_eq!(
            done.unwrap(),
            Outcome {
                newest: "2.1.0".into(),
                newer,
                old: None
            }
        );
    }
    let asked = server.log.lock().unwrap();
    assert!(
        asked
            .iter()
            .all(|request| request.path == "/releases/latest")
    );
    assert!(installed.is_untouched());
}

#[tokio::test]
async fn a_file_that_cannot_be_trusted_or_run_changes_nothing() {
    let installed = Installed::new("refused");
    let program = installed.program();
    let not_a_program = archive(&[("Serenya-Linux/serenya", b"not a program")]);
    for (digest, body, file, expected) in [
        (None, &b"x"[..], Some("test"), "gives no SHA-256"),
        (
            Some("md5:00".into()),
            b"x",
            Some("test"),
            "gives no SHA-256",
        ),
        (
            Some(sha256(b"y")),
            b"x",
            Some("test"),
            "does not have the SHA-256",
        ),
        (
            Some(sha256(b"x")),
            b"x",
            Some("other"),
            "no file for this system",
        ),
        (Some(sha256(b"x")), b"x", None, "no file for this system"),
        (
            Some(sha256(&not_a_program)),
            &not_a_program,
            Some("test"),
            if cfg!(target_os = "macos") {
                "cannot unpack"
            } else {
                "does not start here"
            },
        ),
    ] {
        let (_server, source) = github("v2.1.0", digest, body).await;
        let error = update(&source, "2.0.0", file, Some(&program))
            .await
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert!(installed.is_untouched(), "{error}: {:?}", installed.files());
    }
}

#[tokio::test]
async fn a_refusal_and_a_strange_name_are_reported() {
    let server = Server::start(|_| Reply::status(403)).await;
    let (_other, mut source) = github("nightly", None, b"").await;
    let error = update(&source, "2.0.0", None, None).await.unwrap_err();
    assert!(matches!(error, UpdateError::Name(name) if name == "nightly"));
    source.api = server.base.clone();
    let error = update(&source, "2.0.0", None, None).await.unwrap_err();
    assert!(matches!(error, UpdateError::Refused(status) if status == 403));
}

#[test]
fn the_program_is_found_among_the_files_of_an_archive() {
    let big = vec![7; 1500];
    let packed = archive(&[
        ("Serenya-Linux/", b""),
        ("Serenya-Linux/README.md", b"serenya"),
        ("Serenya-Linux/serenya", &big),
        ("Serenya-Linux/LICENSE", b"text"),
    ]);
    assert_eq!(from_tar(&packed).unwrap(), big);
    let without = archive(&[("Serenya-Linux/README.md", b"text"), ("serenya", b"other")]);
    assert_eq!(
        from_tar(&without).unwrap_err(),
        "the program is not in the archive"
    );
    assert!(from_tar(&packed[..packed.len() / 2]).is_err());
    assert!(from_tar(b"no archive").is_err());
}

#[test]
fn paths_are_shown_as_people_write_them() {
    for (path, shown) in [
        (r"\\?\C:\bot\serenya.exe", r"C:\bot\serenya.exe"),
        (
            r"\\?\UNC\nas\bot\serenya.exe",
            r"\\?\UNC\nas\bot\serenya.exe",
        ),
        ("/opt/serenya/serenya", "/opt/serenya/serenya"),
    ] {
        assert_eq!(plain(path.into()), PathBuf::from(shown));
    }
}

#[test]
fn a_swap_keeps_the_old_program_and_replaces_the_one_before() {
    let installed = Installed::new("swap");
    let program = installed.program();
    let (new, old) = (beside(&program, ".new.exe"), beside(&program, ".old"));
    for (before, after) in [("old", "newer"), ("newer", "newest")] {
        std::fs::write(&new, after).unwrap();
        swap(&program, &new, &old).unwrap();
        assert_eq!(std::fs::read_to_string(&program).unwrap(), after);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), before);
    }
    // Without a new file the old program is where it was.
    swap(&program, &new, &old).unwrap_err();
    assert_eq!(std::fs::read_to_string(&program).unwrap(), "newest");
}

#[cfg(unix)]
#[tokio::test]
async fn a_program_that_starts_is_installed_with_the_permissions_of_the_old_one() {
    use std::os::unix::fs::PermissionsExt;

    let installed = Installed::new("install");
    let program = installed.program();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o750)).unwrap();
    let says = |version: &str| format!("#!/bin/sh\necho \"serenya {version} (abc)\"\n");
    // Another version than the release is named after.
    let error = install(says("2.0.0").as_bytes(), &program, "2.1.0").await;
    assert!(matches!(error, Err(UpdateError::DoesNotStart(_))));
    assert!(installed.is_untouched());

    let old = install(says("2.1.0").as_bytes(), &program, "2.1.0")
        .await
        .unwrap();
    assert_eq!(std::fs::read(&old).unwrap(), b"old");
    assert_eq!(std::fs::read_to_string(&program).unwrap(), says("2.1.0"));
    let mode = std::fs::metadata(&program).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o750);
    assert_eq!(installed.files(), ["serenya", "serenya.old"]);
}
