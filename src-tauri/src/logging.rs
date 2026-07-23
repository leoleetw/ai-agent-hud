use std::{
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

use tracing_appender::{non_blocking, non_blocking::WorkerGuard, rolling};
use tracing_subscriber::{
    fmt::MakeWriter, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter,
};

static LOG_GUARD: OnceLock<WorkerGuard> = OnceLock::new();

pub fn setup_logging(log_dir: &Path) {
    let file_appender = rolling::daily(log_dir, "ai-agent-hud.log");
    let (nb, guard) = non_blocking(file_appender);
    LOG_GUARD.set(guard).ok();

    let writer = RedactingWriter(Arc::new(Mutex::new(nb)));

    let _ = tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_ansi(false),
        )
        .try_init();
}

#[derive(Clone)]
struct RedactingWriter(Arc<Mutex<non_blocking::NonBlocking>>);

impl Write for RedactingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        let redacted = redact_sensitive(&text);
        self.0.lock().unwrap().write_all(redacted.as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

impl<'a> MakeWriter<'a> for RedactingWriter {
    type Writer = RedactingWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn redact_sensitive(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains("sk-ant-") && !s.contains("Bearer ") {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = s.to_owned();
    for prefix in &["sk-ant-", "Bearer "] {
        out = redact_after_prefix(out, prefix);
    }
    std::borrow::Cow::Owned(out)
}

fn redact_after_prefix(s: String, prefix: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut remaining = s.as_str();

    while let Some(idx) = remaining.find(prefix) {
        result.push_str(&remaining[..idx + prefix.len()]);
        let after = &remaining[idx + prefix.len()..];
        let token_len = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']' | '}'))
            .unwrap_or(after.len());
        let token = &after[..token_len];
        if token.len() >= 8 {
            result.push_str(&"*".repeat(token.len() - 4));
            result.push_str(&token[token.len() - 4..]);
        } else {
            result.push_str(token);
        }
        remaining = &after[token_len..];
    }
    result.push_str(remaining);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_claude_api_key() {
        let input = "auth with sk-ant-api03-AbCdEfGhIjKlMnOp end";
        let out = redact_sensitive(input).into_owned();
        assert!(out.contains("sk-ant-"), "prefix preserved");
        assert!(!out.contains("AbCdEfGhIjKl"), "middle redacted");
        assert!(out.contains("MnOp"), "last 4 chars kept");
        assert!(!out.contains("lMnOp"), "5th-from-end char redacted");
    }

    #[test]
    fn leaves_safe_strings_unchanged() {
        let input = "normal log message without secrets";
        let result = redact_sensitive(input);
        assert!(matches!(result, std::borrow::Cow::Borrowed(_)));
    }
}
