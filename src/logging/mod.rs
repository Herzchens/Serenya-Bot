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

/// [`tokio::spawn`], keeping the account the caller belongs to.
pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(tracing::Instrument::in_current_span(future))
}
