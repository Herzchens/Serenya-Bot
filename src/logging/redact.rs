use aho_corasick::AhoCorasick;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

const MAX_FIXED_SECRETS: usize = 64;

#[derive(Default)]
struct RedactorState {
    fixed: VecDeque<String>,
    matcher: Option<AhoCorasick>,
}

impl RedactorState {
    fn normalize(secret: &str) -> Option<String> {
        let trimmed = secret.trim();
        if trimmed.len() < 4 {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    fn register_fixed(&mut self, secret: &str) {
        let Some(secret) = Self::normalize(secret) else {
            return;
        };
        if self.fixed.iter().any(|value| value == &secret) {
            return;
        }
        if self.fixed.len() == MAX_FIXED_SECRETS {
            self.fixed.pop_front();
        }
        self.fixed.push_back(secret);
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let patterns: Vec<&str> = self.fixed.iter().map(String::as_str).collect();
        self.matcher = if patterns.is_empty() {
            None
        } else {
            AhoCorasick::new(patterns).ok()
        };
    }

    fn redact(&self, input: &str) -> String {
        let Some(matcher) = self.matcher.as_ref() else {
            return input.to_owned();
        };
        let mut output = String::with_capacity(input.len());
        matcher.replace_all_with(input, &mut output, |_, _, dst| {
            dst.push_str("[REDACTED]");
            true
        });
        output
    }

    #[cfg(test)]
    fn pattern_count(&self) -> usize {
        self.matcher
            .as_ref()
            .map(AhoCorasick::patterns_len)
            .unwrap_or(0)
    }
}

static REDACTOR: OnceLock<Mutex<RedactorState>> = OnceLock::new();

fn global_redactor() -> &'static Mutex<RedactorState> {
    REDACTOR.get_or_init(|| Mutex::new(RedactorState::default()))
}

fn lock_redactor() -> std::sync::MutexGuard<'static, RedactorState> {
    match global_redactor().lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn register_secret_to_redact(secret: &str) {
    lock_redactor().register_fixed(secret);
}

pub fn redact_secrets(input: &str) -> String {
    lock_redactor().redact(input)
}

pub struct RedactingWriter<W> {
    inner: W,
}

impl<W: std::io::Write> std::io::Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let redacted = redact_secrets(&String::from_utf8_lossy(buf));
        self.inner.write_all(redacted.as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Clone)]
pub struct MakeRedactingWriter;

impl<'a> tracing_subscriber::fmt::writer::MakeWriter<'a> for MakeRedactingWriter {
    type Writer = RedactingWriter<std::io::Stdout>;
    fn make_writer(&self) -> Self::Writer {
        RedactingWriter {
            inner: std::io::stdout(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_registry_is_bounded_and_deduplicated() {
        let mut state = RedactorState::default();
        for i in 0..(MAX_FIXED_SECRETS + 10) {
            state.register_fixed(&format!("fixed-secret-{i:03}"));
        }
        state.register_fixed("fixed-secret-041");
        assert_eq!(state.fixed.len(), MAX_FIXED_SECRETS);
        assert_eq!(state.pattern_count(), MAX_FIXED_SECRETS);
        assert_eq!(state.redact("fixed-secret-041"), "[REDACTED]");
    }
}
