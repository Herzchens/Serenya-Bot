//! Sign-in by scanning a code with the provider's phone app. Works on servers
//! without any browser.
//!
//! Both services are undocumented web endpoints; a change on their side shows
//! up as [`CredentialError::Response`], and `--method paste` still works.

use std::time::Duration;

use qrcode::QrCode;
use qrcode::render::unicode::Dense1x2;
use reqwest::header::{SET_COOKIE, USER_AGENT};
use serde_json::Value;

use super::{CredentialError, SIGN_IN_TIMEOUT};

const POLL: Duration = Duration::from_secs(2);
const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                       (KHTML, like Gecko) Chrome/140.0 Safari/537.36";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Service {
    Bilibili,
    NetEase,
}

#[derive(Debug)]
enum Poll {
    Waiting,
    Done(String),
}

#[derive(Debug)]
struct Code {
    /// What the phone app scans.
    content: String,
    key: String,
}

struct Flow {
    service: Service,
    base: String,
    client: reqwest::Client,
}

fn unexpected(what: impl Into<String>) -> CredentialError {
    CredentialError::Response(what.into())
}

/// `name=value` pairs of the response's cookies.
fn cookie_header(response: &reqwest::Response) -> String {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()?.split(';').next())
        .map(str::trim)
        .filter(|pair| {
            pair.split_once('=')
                .is_some_and(|(_, value)| !value.is_empty())
        })
        .collect::<Vec<_>>()
        .join("; ")
}

impl Flow {
    fn new(service: Service, base: &str, allow_private: bool) -> Result<Self, CredentialError> {
        let client = resonare::net::guarded_client_builder(allow_private)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| unexpected(e.to_string()))?;
        Ok(Self {
            service,
            base: base.to_owned(),
            client,
        })
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<(String, Value), CredentialError> {
        let response = self
            .client
            .get(format!("{}{path}", self.base))
            .query(query)
            .header(USER_AGENT, BROWSER)
            .send()
            .await
            // The URL carries the sign-in key, so it is dropped.
            .map_err(|e| unexpected(e.without_url().to_string()))?;
        if !response.status().is_success() {
            return Err(unexpected(format!("HTTP {}", response.status().as_u16())));
        }
        let cookies = cookie_header(&response);
        let body = response
            .json()
            .await
            .map_err(|_| unexpected("not a JSON reply"))?;
        Ok((cookies, body))
    }

    async fn code(&self) -> Result<Code, CredentialError> {
        match self.service {
            Service::Bilibili => {
                let (_, body) = self
                    .get("/x/passport-login/web/qrcode/generate", &[])
                    .await?;
                match (
                    body["data"]["url"].as_str(),
                    body["data"]["qrcode_key"].as_str(),
                ) {
                    (Some(url), Some(key)) => Ok(Code {
                        content: url.to_owned(),
                        key: key.to_owned(),
                    }),
                    _ => Err(unexpected("no sign-in code")),
                }
            }
            Service::NetEase => {
                let (_, body) = self
                    .get("/api/login/qrcode/unikey", &[("type", "1")])
                    .await?;
                let key = body["unikey"]
                    .as_str()
                    .ok_or_else(|| unexpected("no sign-in code"))?;
                Ok(Code {
                    content: format!("https://music.163.com/login?codekey={key}"),
                    key: key.to_owned(),
                })
            }
        }
    }

    async fn poll(&self, key: &str) -> Result<Poll, CredentialError> {
        let (cookies, body) = match self.service {
            Service::Bilibili => {
                self.get("/x/passport-login/web/qrcode/poll", &[("qrcode_key", key)])
                    .await?
            }
            Service::NetEase => {
                self.get(
                    "/api/login/qrcode/client/login",
                    &[("type", "1"), ("key", key)],
                )
                .await?
            }
        };
        let code = match self.service {
            Service::Bilibili => body["data"]["code"].as_i64(),
            Service::NetEase => body["code"].as_i64(),
        };
        let done = || {
            if cookies.is_empty() {
                Err(unexpected("signed in but no cookie"))
            } else {
                Ok(Poll::Done(cookies.clone()))
            }
        };
        match (self.service, code) {
            // 86101 not scanned, 86090 scanned and unconfirmed.
            (Service::Bilibili, Some(86101 | 86090)) => Ok(Poll::Waiting),
            (Service::Bilibili, Some(86038)) => Err(CredentialError::Expired),
            (Service::Bilibili, Some(0)) => done(),
            // 801 not scanned, 802 unconfirmed, 800 expired.
            (Service::NetEase, Some(801 | 802)) => Ok(Poll::Waiting),
            (Service::NetEase, Some(800)) => Err(CredentialError::Expired),
            (Service::NetEase, Some(803)) => done(),
            (_, code) => Err(unexpected(format!("status {code:?}"))),
        }
    }

    async fn wait(
        &self,
        key: &str,
        interval: Duration,
        limit: Duration,
    ) -> Result<String, CredentialError> {
        let polling = async {
            loop {
                if let Poll::Done(cookie) = self.poll(key).await? {
                    return Ok(cookie);
                }
                tokio::time::sleep(interval).await;
            }
        };
        tokio::time::timeout(limit, polling)
            .await
            .map_err(|_| CredentialError::TimedOut)?
    }
}

impl Service {
    fn base(self) -> &'static str {
        match self {
            Self::Bilibili => "https://passport.bilibili.com",
            Self::NetEase => "https://music.163.com",
        }
    }

    fn app(self) -> &'static str {
        match self {
            Self::Bilibili => "Bilibili",
            Self::NetEase => "NetEase Cloud Music",
        }
    }
}

fn render(content: &str) -> Result<String, CredentialError> {
    let code = QrCode::new(content).map_err(|_| unexpected("sign-in code too long"))?;
    Ok(code
        .render::<Dense1x2>()
        // Light modules drawn as blocks, for dark terminals.
        .dark_color(Dense1x2::Light)
        .light_color(Dense1x2::Dark)
        .build())
}

/// Shows the code and returns the `Cookie` header once confirmed.
pub(super) async fn sign_in(service: Service) -> Result<String, CredentialError> {
    let flow = Flow::new(service, service.base(), false)?;
    let code = flow.code().await?;
    println!("{}", render(&code.content)?);
    println!(
        "Scan with the {} app and confirm on your phone.",
        service.app()
    );
    flow.wait(&code.key, POLL, SIGN_IN_TIMEOUT).await
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    /// Answers each connection with the next `(set_cookie, body)`.
    fn serve(replies: Vec<(&'static str, &'static str)>) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut replies = replies.into_iter();
            let mut last = ("", "{}");
            for mut socket in listener.incoming().flatten() {
                let _ = socket.read(&mut [0; 4096]);
                last = replies.next().unwrap_or(last);
                let cookie = match last.0 {
                    "" => String::new(),
                    value => format!("Set-Cookie: {value}; Path=/; HttpOnly\r\n"),
                };
                let _ = write!(
                    socket,
                    "HTTP/1.1 200 OK\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    last.1.len(),
                    last.1
                );
            }
        });
        format!("http://{address}")
    }

    async fn run(
        service: Service,
        replies: Vec<(&'static str, &'static str)>,
    ) -> Result<String, CredentialError> {
        let flow = Flow::new(service, &serve(replies), true).unwrap();
        let code = flow.code().await?;
        render(&code.content)?;
        flow.wait(
            &code.key,
            Duration::from_millis(5),
            Duration::from_millis(500),
        )
        .await
    }

    const BILI_CODE: &str = r#"{"code":0,"data":{"url":"https://x.test/s","qrcode_key":"k"}}"#;
    const NET_CODE: &str = r#"{"code":200,"unikey":"k"}"#;

    #[tokio::test]
    async fn returns_the_cookie_after_confirmation() {
        let cookie = run(
            Service::Bilibili,
            vec![
                ("", BILI_CODE),
                ("", r#"{"data":{"code":86101}}"#),
                ("", r#"{"data":{"code":86090}}"#),
                ("SESSDATA=abc", r#"{"data":{"code":0}}"#),
            ],
        )
        .await;
        assert_eq!(cookie.unwrap(), "SESSDATA=abc");
        let cookie = run(
            Service::NetEase,
            vec![
                ("", NET_CODE),
                ("", r#"{"code":801}"#),
                ("MUSIC_U=xyz", r#"{"code":803}"#),
            ],
        )
        .await;
        assert_eq!(cookie.unwrap(), "MUSIC_U=xyz");
    }

    #[tokio::test]
    async fn an_expired_code_is_reported_as_such() {
        let expired = r#"{"data":{"code":86038}}"#;
        let result = run(Service::Bilibili, vec![("", BILI_CODE), ("", expired)]).await;
        assert!(
            matches!(result, Err(CredentialError::Expired)),
            "{result:?}"
        );
        let result = run(
            Service::NetEase,
            vec![("", NET_CODE), ("", r#"{"code":800}"#)],
        )
        .await;
        assert!(
            matches!(result, Err(CredentialError::Expired)),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn bad_replies_and_silence_fail() {
        for replies in [
            vec![("", "<html>")],
            vec![("", r#"{"data":{}}"#)],
            vec![("", BILI_CODE), ("", r#"{"data":{"code":-412}}"#)],
            // Success without a cookie is not a sign-in.
            vec![("", BILI_CODE), ("", r#"{"data":{"code":0}}"#)],
        ] {
            let result = run(Service::Bilibili, replies).await;
            assert!(
                matches!(result, Err(CredentialError::Response(_))),
                "{result:?}"
            );
        }
        let never = vec![("", NET_CODE), ("", r#"{"code":801}"#)];
        let result = run(Service::NetEase, never).await;
        assert!(
            matches!(result, Err(CredentialError::TimedOut)),
            "{result:?}"
        );
    }

    #[cfg(feature = "live-tests")]
    /// Contacts the real services without signing in.
    #[tokio::test]
    async fn live_services_issue_a_code_that_waits_for_a_scan() {
        for service in [Service::Bilibili, Service::NetEase] {
            let flow = Flow::new(service, service.base(), false).unwrap();
            let code = flow
                .code()
                .await
                .unwrap_or_else(|e| panic!("{service:?}: {e}"));
            let first = flow.poll(&code.key).await;
            assert!(matches!(first, Ok(Poll::Waiting)), "{service:?}: {first:?}");
        }
    }
}
