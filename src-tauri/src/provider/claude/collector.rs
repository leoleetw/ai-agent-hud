//! Statusline collector entry point.
//!
//! Invoked as `ai-agent-hud collect-statusline` from the Claude Code
//! `statusLine` command that [`install_collector`](super::install_collector)
//! writes. Claude pipes its statusline JSON (which includes `rate_limits`) to
//! this process on stdin; we parse it and persist a [`ProviderSnapshot`] to the
//! same store the running app's [`ClaudeWatcher`](super::ClaudeWatcher)
//! observes, so the HUD updates in real time.
//!
//! Everything here is best-effort: any failure is swallowed so the surrounding
//! statusline chain (e.g. claude-hud) is never disturbed.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::{parse_statusline_with_times, ClaudeSnapshotStore, DEFAULT_CONTEXT_WINDOW_TOKENS};

/// Tauri application identifier — determines the roaming app-data directory
/// (`%APPDATA%\tw.leolee.ai-agent-hud`) that must match `tauri.conf.json` and
/// `app.path().app_data_dir()` so the collector writes where the watcher reads.
const APP_IDENTIFIER: &str = "tw.leolee.ai-agent-hud";

/// Upper bound on the statusline payload we will read from stdin.
const MAX_STDIN_BYTES: u64 = 256 * 1024;
const MAX_TRANSCRIPT_TAIL_BYTES: u64 = 4 * 1024 * 1024;

/// Read a Claude statusline JSON payload from stdin and persist the parsed
/// snapshot. Silently no-ops on any error.
pub fn run_statusline_collector() {
    let _ = collect();
}

fn collect() -> Option<()> {
    let mut raw = String::new();
    std::io::stdin()
        .take(MAX_STDIN_BYTES + 1)
        .read_to_string(&mut raw)
        .ok()?;

    let collected_at = DateTime::<Utc>::from(SystemTime::now());
    // Claude includes the transcript path in statusline input. Its mtime is a
    // source-side update timestamp and remains older for delayed output from a
    // previous session, allowing the store's CAS check to reject it.
    let transcript_path = serde_json::from_str::<TranscriptPath>(&raw)
        .ok()
        .and_then(|input| input.transcript_path);
    let observed_at = transcript_path
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|metadata| metadata.modified().ok())
        .map(DateTime::<Utc>::from)
        .unwrap_or(collected_at);
    let mut snapshot = parse_statusline_with_times(&raw, observed_at, collected_at).ok()?;
    if snapshot.context_usage_percentage.is_none() {
        if let Some((used_tokens, context_window)) = transcript_path
            .as_deref()
            .and_then(latest_transcript_context)
        {
            snapshot.context_used_tokens = Some(used_tokens);
            snapshot.context_window_tokens = Some(context_window);
            snapshot.context_usage_percentage =
                Some((used_tokens as f64 / context_window as f64 * 100.0).min(100.0));
        }
    }

    let store = ClaudeSnapshotStore::new(app_data_dir()?).ok()?;
    store.persist(&snapshot).ok()?;
    Some(())
}

#[derive(Deserialize)]
struct TranscriptPath {
    transcript_path: Option<String>,
}

#[derive(Deserialize)]
struct TranscriptLine {
    message: Option<TranscriptMessage>,
}

#[derive(Deserialize)]
struct TranscriptMessage {
    usage: Option<TranscriptUsage>,
}

#[derive(Deserialize)]
struct TranscriptUsage {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

/// Claude's statusline payload does not always include `context_window`, but
/// its active transcript records the same input-token accounting. Read only a
/// bounded tail so this remains cheap even for long-running sessions.
fn latest_transcript_context(path: &str) -> Option<(u64, u64)> {
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(MAX_TRANSCRIPT_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut reader = BufReader::new(file);
    if start > 0 {
        let mut partial = String::new();
        reader.read_line(&mut partial).ok()?;
    }

    let mut latest = None;
    for line in reader.lines().map_while(Result::ok) {
        let Ok(entry) = serde_json::from_str::<TranscriptLine>(&line) else {
            continue;
        };
        let Some(usage) = entry.message.and_then(|message| message.usage) else {
            continue;
        };
        let used_tokens = usage
            .input_tokens
            .unwrap_or(0)
            .saturating_add(usage.cache_creation_input_tokens.unwrap_or(0))
            .saturating_add(usage.cache_read_input_tokens.unwrap_or(0));
        latest = Some((used_tokens, DEFAULT_CONTEXT_WINDOW_TOKENS));
    }
    latest
}

/// Resolve `%APPDATA%\tw.leolee.ai-agent-hud` — the app-data directory the
/// running app uses for its provider snapshot store.
fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join(APP_IDENTIFIER))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_latest_context_usage_from_transcript_tail() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        writeln!(file, r#"{{"type":"assistant","message":{{"usage":{{"input_tokens":10,"cache_creation_input_tokens":1000,"cache_read_input_tokens":2000}}}}}}"#).unwrap();
        writeln!(file, "not json").unwrap();
        writeln!(file, r#"{{"type":"assistant","message":{{"usage":{{"input_tokens":20,"cache_creation_input_tokens":3000,"cache_read_input_tokens":4000}}}}}}"#).unwrap();
        file.flush().unwrap();

        assert_eq!(
            latest_transcript_context(file.path().to_str().unwrap()),
            Some((7_020, 200_000)),
        );
    }
}
