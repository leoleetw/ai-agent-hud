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

use std::io::Read;
use std::path::PathBuf;
use std::time::SystemTime;

use chrono::{DateTime, Utc};

use super::{parse_statusline, ClaudeSnapshotStore};

/// Tauri application identifier — determines the roaming app-data directory
/// (`%APPDATA%\tw.leolee.ai-agent-hud`) that must match `tauri.conf.json` and
/// `app.path().app_data_dir()` so the collector writes where the watcher reads.
const APP_IDENTIFIER: &str = "tw.leolee.ai-agent-hud";

/// Upper bound on the statusline payload we will read from stdin.
const MAX_STDIN_BYTES: u64 = 256 * 1024;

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

    let now = DateTime::<Utc>::from(SystemTime::now());
    let snapshot = parse_statusline(&raw, now).ok()?;

    let store = ClaudeSnapshotStore::new(app_data_dir()?).ok()?;
    store.persist(&snapshot).ok()?;
    Some(())
}

/// Resolve `%APPDATA%\tw.leolee.ai-agent-hud` — the app-data directory the
/// running app uses for its provider snapshot store.
fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| PathBuf::from(appdata).join(APP_IDENTIFIER))
}
