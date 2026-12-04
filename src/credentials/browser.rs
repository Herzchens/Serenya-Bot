//! Sign-in in a temporary browser profile, for desktops.
//!
//! The profile starts empty, so nothing from the operator's everyday browser is
//! read. Only the cookies of the one provider are taken, over the DevTools
//! protocol on loopback, and the profile is deleted afterwards.

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::{CredentialError, Site};

const POLL: Duration = Duration::from_secs(2);

fn belongs(cookie_domain: &str, domain: &str) -> bool {
    let host = cookie_domain.trim_start_matches('.');
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|sub| sub.ends_with('.'))
}

/// The setting value found in a `Storage.getCookies` result, once signed in.
fn harvest(site: &Site, cookies: &[Value]) -> Option<String> {
    let mut found: Vec<(&str, &str)> = Vec::new();
    for cookie in cookies {
        let (Some(name), Some(value), Some(domain)) = (
            cookie["name"].as_str(),
            cookie["value"].as_str(),
            cookie["domain"].as_str(),
        ) else {
            continue;
        };
        // Anything that could break out of a header is skipped.
        let clean = !value.is_empty()
            && value.bytes().all(|b| b.is_ascii_graphic() && b != b';')
            && name.bytes().all(|b| b.is_ascii_graphic() && b != b';');
        if belongs(domain, site.domain) && clean && !found.iter().any(|(n, _)| *n == name) {
            found.push((name, value));
        }
    }
    let marker = found.iter().find(|(name, _)| site.markers.contains(name))?;
    Some(if site.value_only {
        marker.1.to_owned()
    } else {
        found
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ")
    })
}

pub(super) fn find() -> Result<PathBuf, CredentialError> {
    if let Some(path) = std::env::var_os("SERENYA_BROWSER") {
        return Ok(path.into());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(root) = std::env::var_os(root).map(PathBuf::from) {
            candidates.push(root.join("Google/Chrome/Application/chrome.exe"));
            candidates.push(root.join("Microsoft/Edge/Application/msedge.exe"));
        }
    }
    candidates.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            for name in [
                "google-chrome",
                "chromium",
                "chromium-browser",
                "microsoft-edge",
            ] {
                candidates.push(directory.join(name));
            }
        }
    }
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .ok_or(CredentialError::NoBrowser)
}

/// A browser on a throwaway profile; both are removed on drop.
struct Browser {
    child: Child,
    profile: PathBuf,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Helper processes can hold files for a moment after the exit.
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.profile).is_ok() || !self.profile.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        eprintln!(
            "Could not delete the temporary browser profile, please remove it: {}",
            self.profile.display()
        );
    }
}

impl Browser {
    fn launch(url: &str, headless: bool) -> Result<Self, CredentialError> {
        let executable = find()?;
        let profile =
            std::env::temp_dir().join(format!("serenya-login-{:016x}", rand::random::<u64>()));
        let failed = |e: std::io::Error| CredentialError::Launch(e.to_string());
        std::fs::create_dir(&profile).map_err(failed)?;
        let mut command = Command::new(executable);
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--remote-debugging-port=0",
                "--no-first-run",
                "--no-default-browser-check",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if headless {
            command.arg("--headless=new");
        }
        match command.arg(url).spawn() {
            Ok(child) => Ok(Self { child, profile }),
            Err(e) => {
                let _ = std::fs::remove_dir(&profile);
                Err(failed(e))
            }
        }
    }

    /// The DevTools endpoint the browser announces in its profile.
    async fn endpoint(&self) -> Result<(u16, String), CredentialError> {
        let file = self.profile.join("DevToolsActivePort");
        for _ in 0..100 {
            if let Ok(text) = std::fs::read_to_string(&file) {
                let mut lines = text.lines();
                if let (Some(Ok(port)), Some(path)) =
                    (lines.next().map(str::parse::<u16>), lines.next())
                {
                    return Ok((port, path.to_owned()));
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(CredentialError::Launch(
            "the browser did not open its debugging port".into(),
        ))
    }
}

/// Waits until the provider's sign-in cookie exists and returns the setting.
pub(super) async fn collect(
    site: &Site,
    page: &str,
    headless: bool,
    limit: Duration,
) -> Result<String, CredentialError> {
    let browser = Browser::launch(page, headless)?;
    let (port, path) = browser.endpoint().await?;
    let lost = |e: &dyn std::fmt::Display| CredentialError::Browser(e.to_string());
    let stream = tokio::net::TcpStream::connect((IpAddr::V4(Ipv4Addr::LOCALHOST), port))
        .await
        .map_err(|e| lost(&e))?;
    let (mut socket, _) =
        tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}{path}"), stream)
            .await
            .map_err(|e| lost(&e))?;

    let wait = async {
        for id in 1u64.. {
            let request = json!({"id": id, "method": "Storage.getCookies"}).to_string();
            socket
                .send(Message::text(request))
                .await
                .map_err(|e| lost(&e))?;
            loop {
                let message = socket
                    .next()
                    .await
                    .ok_or_else(|| lost(&"closed"))?
                    .map_err(|e| lost(&e))?;
                let Message::Text(text) = message else {
                    continue;
                };
                let reply: Value = serde_json::from_str(&text).map_err(|e| lost(&e))?;
                if reply["id"] != id {
                    continue;
                }
                let cookies = reply["result"]["cookies"]
                    .as_array()
                    .ok_or_else(|| lost(&"no cookie list"))?;
                if let Some(secret) = harvest(site, cookies) {
                    return Ok(secret);
                }
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        Err(CredentialError::TimedOut)
    };
    tokio::time::timeout(limit, wait)
        .await
        .map_err(|_| CredentialError::TimedOut)?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str, domain: &str) -> Value {
        json!({"name": name, "value": value, "domain": domain})
    }

    fn site_of(name: &str) -> &'static Site {
        super::super::target(name).unwrap().site.as_ref().unwrap()
    }

    #[test]
    fn takes_only_the_providers_cookies_once_signed_in() {
        let spotify = site_of("Spotify");
        let mut jar = vec![
            cookie("sp_dc", "wrong", "evilspotify.com"),
            cookie("sp_t", "t", ".spotify.com"),
        ];
        assert_eq!(harvest(spotify, &jar), None);
        jar.push(cookie("sp_dc", "right", ".spotify.com"));
        assert_eq!(harvest(spotify, &jar).as_deref(), Some("right"));

        let jar = [
            cookie("SAPISID", "s", ".youtube.com"),
            cookie("PREF", "p", "www.youtube.com"),
            cookie(
                "bad",
                "x
y",
                ".youtube.com",
            ),
            cookie("other", "o", ".google.com"),
        ];
        assert_eq!(
            harvest(site_of("youtube"), &jar).as_deref(),
            Some("SAPISID=s; PREF=p")
        );
    }
    /// Needs an installed browser; signs in to nothing.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "starts a real browser"]
    async fn reads_a_cookie_from_a_real_browser() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut socket in listener.incoming().flatten() {
                let _ = socket.read(&mut [0; 4096]);
                let _ = socket.write_all(
                    b"HTTP/1.1 200 OK\r\nSet-Cookie: sp_dc=from-browser; Path=/\r\n\
                      Content-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        let local = Site {
            page: "",
            domain: "127.0.0.1",
            markers: &["sp_dc"],
            value_only: true,
        };
        let url = format!("http://{address}/");
        let secret = collect(&local, &url, true, Duration::from_secs(30)).await;
        assert_eq!(secret.unwrap(), "from-browser");
    }
}
