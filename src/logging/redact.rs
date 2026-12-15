use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

const MAX_FIXED_SECRETS: usize = 64;

/// A handful of secrets, each searched for directly: an automaton over them
/// would take a state per byte of every cookie, hundreds of KiB, to speed up
/// log lines that are rare.
#[derive(Default)]
struct RedactorState {
    fixed: VecDeque<String>,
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
    }

    /// Replaces every byte covered by any occurrence of any secret, so that
    /// secrets which overlap, or repeat into themselves, leave nothing out.
    fn redact(&self, input: &str) -> String {
        let mut covered: Vec<(usize, usize)> = Vec::new();
        for secret in &self.fixed {
            let mut from = 0;
            while let Some(at) = input[from..].find(secret.as_str()) {
                let start = from + at;
                covered.push((start, start + secret.len()));
                // The next occurrence may start inside this one.
                from = start + input[start..].chars().next().map_or(1, char::len_utf8);
            }
        }
        if covered.is_empty() {
            return input.to_owned();
        }
        covered.sort_unstable();
        let mut output = String::with_capacity(input.len());
        let mut written = 0;
        let mut ranges = covered.into_iter().peekable();
        while let Some((start, mut end)) = ranges.next() {
            while let Some(&(next, next_end)) = ranges.peek()
                && next <= end
            {
                end = end.max(next_end);
                ranges.next();
            }
            output.push_str(&input[written..start]);
            output.push_str("[REDACTED]");
            written = end;
        }
        output.push_str(&input[written..]);
        output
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
        assert_eq!(state.redact("fixed-secret-041"), "[REDACTED]");
        // The oldest ten were dropped.
        assert_eq!(state.redact("fixed-secret-005"), "fixed-secret-005");
    }

    #[test]
    fn every_occurrence_is_hidden_and_the_rest_kept() {
        let mut state = RedactorState::default();
        state.register_fixed("tok3n-é-value");
        assert_eq!(
            state.redact("a tok3n-é-value, b tok3n-é-value."),
            "a [REDACTED], b [REDACTED]."
        );
        assert_eq!(state.redact("nothing here"), "nothing here");
    }

    #[test]
    fn overlapping_secrets_leave_nothing_out() {
        let mut state = RedactorState::default();
        state.register_fixed("abcd1234");
        state.register_fixed("1234wxyz");
        assert_eq!(state.redact("<abcd1234wxyz>"), "<[REDACTED]>");
        state.register_fixed("zzzz");
        assert_eq!(state.redact("zzzzz!"), "[REDACTED]!");
    }
}
