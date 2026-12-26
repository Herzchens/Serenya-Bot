//! Secret redaction and the optional webhook log layer.

pub mod redact;
pub mod requests;
pub mod webhook;

pub use redact::{MakeRedactingWriter, redact_secrets, register_secret_to_redact};

/// Marks what happens inside it as belonging to one bot account, so that its
/// log lines reach that account's webhook.
pub fn account_span(account: &str) -> tracing::Span {
    tracing::error_span!(target: "serenya", parent: None, "account", account = %account)
}

/// What went wrong and everything that led to it, for the log. Many errors of
/// libraries only name the step that failed. Of an address only the host is
/// kept, as the rest may hold a token.
pub fn causes(error: &dyn std::error::Error) -> String {
    let mut told = String::new();
    let mut next = Some(error);
    while let Some(error) = next {
        let text = error.to_string();
        if !told.contains(&text) {
            if !told.is_empty() {
                told.push_str(": ");
            }
            told.push_str(&text);
        }
        next = error.source();
    }
    let words = told.split(' ').map(|word| match word.split_once("://") {
        Some((scheme, address)) => {
            let host = address.split(['/', '?', '#']).next().unwrap_or(address);
            let host = host.rsplit('@').next().unwrap_or(host);
            let end = word.trim_end_matches([')', ':', ',']).len();
            let host = host.trim_end_matches([')', ':', ',']);
            std::borrow::Cow::Owned(format!("{scheme}://{host}{}", &word[end..]))
        }
        None => std::borrow::Cow::Borrowed(word),
    });
    words.collect::<Vec<_>>().join(" ")
}

/// [`tokio::spawn`], keeping the account the caller belongs to.
pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(tracing::Instrument::in_current_span(future))
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fmt;

    #[derive(Debug)]
    struct Step(&'static str, Option<Box<Step>>);

    impl fmt::Display for Step {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    impl Error for Step {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            self.1.as_deref().map(|step| step as _)
        }
    }

    #[test]
    fn an_error_is_logged_with_its_causes_and_without_its_address() {
        let root = Step("connection timed out", None);
        let request =
            "error sending request for url (https://me:pw@discord.com/api/webhooks/1/token?wait=1)";
        let error = Step(
            "Error while sending HTTP request.",
            Some(Box::new(Step(request, Some(Box::new(root))))),
        );
        assert_eq!(
            super::causes(&error),
            "Error while sending HTTP request.: error sending request for url \
             (https://discord.com): connection timed out"
        );
        let same = Step("closed", Some(Box::new(Step("closed", None))));
        assert_eq!(super::causes(&same), "closed");
    }
}
