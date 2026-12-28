//! `serenya update`: puts the newest release in the place of this program.
//!
//! GitHub says over TLS which release is the newest and what the SHA-256 of
//! each file is. Nothing is replaced before the new program has the right hash
//! and has started once. The old one stays beside it.

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::build::VERSION;
use crate::cli::Output;

/// The end of the name of the file for this system. The release workflow makes
/// these files and no others.
const FILE: Option<&str> = if cfg!(all(windows, target_arch = "x86_64")) {
    Some("windows.exe")
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    Some("linux.tar.gz")
} else if cfg!(target_os = "macos") {
    Some("macOS.dmg")
} else {
    None
};

/// Several times the largest file so far.
const LARGEST: u64 = 256 * 1024 * 1024;

/// Set in the container image, whose files are not to be changed in place.
const CONTAINER: &str = "SERENYA_CONTAINER";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("cannot reach GitHub: {0}")]
    Http(#[from] reqwest::Error),
    #[error("GitHub answered {0}; try again later")]
    Refused(reqwest::StatusCode),
    #[error("the newest release has the unexpected name {0:?}")]
    Name(String),
    #[error("release {0} has no file for this system; build it from source")]
    NoFile(String),
    #[error("GitHub gives no SHA-256 for {0}, so it cannot be checked")]
    NoHash(String),
    #[error("{0} is larger than it should be")]
    TooLarge(String),
    #[error("{0} does not have the SHA-256 that GitHub gives for it; nothing was changed")]
    WrongHash(String),
    #[error("cannot unpack the release: {0}")]
    Unpack(String),
    #[error("the new version does not start here, so nothing was changed: {0}")]
    DoesNotStart(String),
    #[error("cannot write {path}: {error}{}", hint(.error))]
    Write { path: String, error: io::Error },
    #[error("this copy is part of a container image; pull the new image instead")]
    Container,
}

fn hint(error: &io::Error) -> &'static str {
    match error.kind() {
        ErrorKind::PermissionDenied => {
            "; run the update as someone who may write there, and stop a copy that runs from it"
        }
        _ => "",
    }
}

fn write_error(path: &Path) -> impl FnOnce(io::Error) -> UpdateError {
    let path = path.display().to_string();
    move |error| UpdateError::Write { path, error }
}

type Version = [u64; 3];

/// `1.2.3`, with or without a `v`. Anything else is not a release of ours.
fn version(text: &str) -> Option<Version> {
    let mut parts = text.strip_prefix('v').unwrap_or(text).split('.');
    let mut next = || {
        let part = parts.next()?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let found = [next()?, next()?, next()?];
    parts.next().is_none().then_some(found)
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

/// Where releases come from.
struct Source {
    api: String,
    site: String,
    client: reqwest::Client,
}

impl Source {
    fn github() -> Result<Self, UpdateError> {
        let site = env!("CARGO_PKG_REPOSITORY");
        Ok(Self {
            api: site.replacen("https://github.com/", "https://api.github.com/repos/", 1),
            site: site.to_owned(),
            client: client().https_only(true).build()?,
        })
    }

    /// The newest published release. Drafts and previews are not among them.
    async fn newest(&self) -> Result<Release, UpdateError> {
        let answer = self
            .client
            .get(format!("{}/releases/latest", self.api))
            .send()
            .await?;
        if !answer.status().is_success() {
            return Err(UpdateError::Refused(answer.status()));
        }
        Ok(answer.json().await?)
    }

    /// The file `name` of a release, checked against the hash GitHub gives.
    async fn download(&self, release: &Release, name: &str) -> Result<Vec<u8>, UpdateError> {
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .ok_or_else(|| UpdateError::NoFile(release.tag_name.clone()))?;
        let expected = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .ok_or_else(|| UpdateError::NoHash(name.to_owned()))?;
        let url = format!(
            "{}/releases/download/{}/{name}",
            self.site, release.tag_name
        );
        let mut answer = self.client.get(url).send().await?;
        if !answer.status().is_success() {
            return Err(UpdateError::Refused(answer.status()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = answer.chunk().await? {
            if (bytes.len() + chunk.len()) as u64 > LARGEST {
                return Err(UpdateError::TooLarge(name.to_owned()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let found: String = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if !found.eq_ignore_ascii_case(expected) {
            return Err(UpdateError::WrongHash(name.to_owned()));
        }
        Ok(bytes)
    }
}

fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(concat!("serenya/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        // Between two pieces, so that a slow line may take its time.
        .read_timeout(Duration::from_secs(60))
}

/// The program in the archive for Linux: gzip around a tar with one folder.
#[cfg(any(test, target_os = "linux"))]
fn from_tar(packed: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;

    const BLOCK: usize = 512;
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(packed)
        .take(LARGEST)
        .read_to_end(&mut tar)
        .map_err(|error| error.to_string())?;
    let mut rest = &tar[..];
    // The header has the name at 0, the size in octal at 124 and the kind at 156.
    while let Some((header, after)) = rest.split_at_checked(BLOCK) {
        let text = |from: usize, length: usize| {
            let field = &header[from..from + length];
            let end = field.iter().position(|b| *b == 0).unwrap_or(length);
            std::str::from_utf8(&field[..end])
                .unwrap_or_default()
                .trim()
        };
        let name = text(0, 100);
        if name.is_empty() {
            break;
        }
        let size = usize::from_str_radix(text(124, 12), 8).map_err(|e| format!("{name}: {e}"))?;
        let content = after.get(..size).ok_or("the archive is cut short")?;
        if name == "Serenya-Linux/serenya" && matches!(header[156], b'0' | 0) {
            return Ok(content.to_vec());
        }
        rest = after
            .get(size.next_multiple_of(BLOCK)..)
            .ok_or("the archive is cut short")?;
    }
    Err("the program is not in the archive".into())
}

/// The program in the disk image for macOS, which only macOS can open.
#[cfg(target_os = "macos")]
fn from_image(packed: &[u8]) -> Result<Vec<u8>, String> {
    use std::process::Command;

    let run = |command: &mut Command| {
        let output = command.output().map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    };
    let folder = std::env::temp_dir().join(format!("serenya-update-{}", std::process::id()));
    let (image, mounted) = (folder.join("serenya.dmg"), folder.join("image"));
    let read = || {
        std::fs::create_dir_all(&mounted).map_err(|error| error.to_string())?;
        std::fs::write(&image, packed).map_err(|error| error.to_string())?;
        run(Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
            .args([&mounted, &image]))?;
        let program = std::fs::read(mounted.join("serenya")).map_err(|error| error.to_string());
        run(Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force"])
            .arg(&mounted))?;
        program
    };
    let program = read();
    std::fs::remove_dir_all(&folder).map_err(|error| error.to_string())?;
    program
}

fn unpack(packed: Vec<u8>) -> Result<Vec<u8>, UpdateError> {
    #[cfg(target_os = "linux")]
    let program = from_tar(&packed);
    #[cfg(target_os = "macos")]
    let program = from_image(&packed);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let program = Ok::<_, String>(packed);
    program.map_err(UpdateError::Unpack)
}

/// `path` with `end` after its name.
fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.file_name().map(OsString::from).unwrap_or_default();
    name.push(end);
    path.with_file_name(name)
}

/// Starts the new program once and asks which version it is.
async fn starts(program: &Path, expected: &str) -> Result<(), String> {
    let run = tokio::process::Command::new(program)
        .arg("--version")
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .map_err(|_| "it does not answer".to_owned())?
        .map_err(|error| error.to_string())?;
    let said = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && said.split_whitespace().nth(1) == Some(expected) {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&output.stderr);
    Err(format!("{} {}{}", output.status, said.trim(), why.trim()))
}

/// Puts `new` in the place of `program` and keeps the old one as `old`.
fn swap(program: &Path, new: &Path, old: &Path) -> Result<(), UpdateError> {
    // Windows does not write over a program that runs, but renames it.
    if cfg!(windows) {
        std::fs::rename(program, old).map_err(write_error(old))?;
        return std::fs::rename(new, program).map_err(|error| {
            match std::fs::rename(old, program) {
                Ok(()) => write_error(program)(error),
                Err(back) => write_error(program)(io::Error::new(
                    back.kind(),
                    format!("{error}; the old version is now {}", old.display()),
                )),
            }
        });
    }
    // Elsewhere there is a program at `program` at every moment.
    std::fs::copy(program, old).map_err(write_error(old))?;
    std::fs::rename(new, program).map_err(write_error(program))
}

/// Writes `bytes` beside `program`, tries them, and swaps the two. Returns
/// where the old program is.
async fn install(bytes: &[u8], program: &Path, expected: &str) -> Result<PathBuf, UpdateError> {
    let (new, old) = (beside(program, ".new.exe"), beside(program, ".old"));
    let permissions = std::fs::metadata(program)
        .map_err(write_error(program))?
        .permissions();
    let result = async {
        std::fs::write(&new, bytes).map_err(write_error(&new))?;
        std::fs::set_permissions(&new, permissions).map_err(write_error(&new))?;
        starts(&new, expected)
            .await
            .map_err(UpdateError::DoesNotStart)?;
        swap(program, &new, &old)
    }
    .await;
    if result.is_err()
        && let Err(error) = std::fs::remove_file(&new)
        && error.kind() != ErrorKind::NotFound
    {
        eprintln!("Cannot remove {}: {error}", new.display());
    }
    result.map(|()| old)
}

/// What `update` found and did.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    newest: String,
    newer: bool,
    /// Where the old program is, once it was replaced.
    old: Option<PathBuf>,
}

async fn update(
    source: &Source,
    current: &str,
    file: Option<&str>,
    program: Option<&Path>,
) -> Result<Outcome, UpdateError> {
    let release = source.newest().await?;
    let unexpected = || UpdateError::Name(release.tag_name.clone());
    let found = version(&release.tag_name).ok_or_else(unexpected)?;
    let newest = found.map(|part| part.to_string()).join(".");
    // A build from newer source than the release is left alone too.
    let newer = version(current).is_some_and(|current| found > current);
    let mut outcome = Outcome {
        newest,
        newer,
        old: None,
    };
    if let (true, Some(program)) = (newer, program) {
        let file = file.ok_or_else(|| UpdateError::NoFile(release.tag_name.clone()))?;
        let name = format!("serenya_{}_{file}", release.tag_name);
        let bytes = unpack(source.download(&release, &name).await?)?;
        outcome.old = Some(install(&bytes, program, &outcome.newest).await?);
    }
    Ok(outcome)
}

/// Windows gives the full path a prefix that people do not write.
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => rest.into(),
        _ => path,
    }
}

/// Looks for a newer release and, unless `only_look`, installs it.
pub async fn run(only_look: bool, output: Output) -> Result<(), UpdateError> {
    let program = if only_look {
        None
    } else if std::env::var_os(CONTAINER).is_some() {
        return Err(UpdateError::Container);
    } else {
        // Follows links, so that the file itself is replaced and not a link.
        Some(
            std::env::current_exe()
                .and_then(|path| path.canonicalize())
                .map(plain)
                .map_err(write_error(Path::new("this program")))?,
        )
    };
    let done = update(&Source::github()?, VERSION, FILE, program.as_deref()).await?;
    if output.json {
        let report = json!({
            "current": VERSION,
            "newest": done.newest,
            "newer": done.newer,
            "installed": done.old.is_some(),
        });
        println!("{report:#}");
    } else if !output.quiet {
        println!("{}", describe(&done));
    }
    Ok(())
}

fn describe(done: &Outcome) -> String {
    let notes = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");
    let newest = &done.newest;
    match &done.old {
        _ if !done.newer => {
            format!("Serenya {VERSION} is up to date; the newest release is {newest}.")
        }
        None => format!(
            "Serenya {newest} is out; this is {VERSION}. `serenya update` installs it.\nWhat changed: {notes}"
        ),
        Some(old) => format!(
            "Updated Serenya from {VERSION} to {newest}. Restart the bot to use it; a copy that runs goes on as it was.\n\
             The old version is {}. A new version may change the database, so back that up before the restart.\n\
             What changed: {notes}",
            old.display()
        ),
    }
}

#[cfg(test)]
mod tests;
