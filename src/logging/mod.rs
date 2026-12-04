//! Secret redaction and the optional webhook log layer.

pub mod redact;
pub mod webhook;

pub use redact::{MakeRedactingWriter, redact_secrets, register_secret_to_redact};
