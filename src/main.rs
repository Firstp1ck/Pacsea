//! Pacsea binary entrypoint kept minimal. The full runtime lives in `app`.

mod args;

use clap::Parser;
use pacsea::{app, theme, util};
use std::sync::OnceLock;
use std::{fmt, str::FromStr, time::SystemTime};

/// What: Custom time formatter for tracing logs.
///
/// Inputs: None (implements `FormatTime` trait).
///
/// Output: Formats timestamps as "YYYY-MM-DD-T HH:MM:SS".
///
/// Details: Custom time formatter that converts Unix timestamps to readable date-time strings.
struct PacseaTimer;

impl tracing_subscriber::fmt::time::FormatTime for PacseaTimer {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> fmt::Result {
        #[allow(clippy::cast_possible_wrap)]
        let secs = SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let s = util::ts_to_date(Some(secs)); // "YYYY-MM-DD HH:MM:SS"
        let ts = s.replacen(' ', "-T", 1); // "YYYY-MM-DD-T HH:MM:SS"
        w.write_str(&ts)
    }
}

/// Global log guard singleton for non-blocking file logging.
///
/// Details: Holds the worker guard to ensure log buffers are flushed before program exit.
static LOG_GUARD: OnceLock<tracing_appender::non_blocking::WorkerGuard> = OnceLock::new();

/// What: Build environment filter for tracing subscriber.
///
/// Inputs:
/// - `log_level`: Default log level string (e.g., "info", "debug").
///
/// Output: Configured `EnvFilter` for tracing.
///
/// Details: Creates an environment filter that respects `RUST_LOG` environment variable or uses the provided default level.
fn build_env_filter(log_level: &str) -> tracing_subscriber::EnvFilter {
    let mut filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(log_level));

    // Always clamp noisy HTML parsing crates to warn even when RUST_LOG is set.
    for directive in [
        "pacsea::logic::services=warn",
        "html5ever=warn",
        "html5ever::tokenizer=warn",
        "html5ever::tree_builder=warn",
        "selectors=warn",
        "selectors::matching=warn",
        "markup5ever=warn",
        "cssparser=warn",
        "kuchiki=warn",
        "scraper=warn",
    ] {
        if let Ok(parsed) = tracing_subscriber::filter::Directive::from_str(directive) {
            filter = filter.add_directive(parsed);
        }
    }

    filter
}

#[tokio::main]
async fn main() {
    let args = args::Args::parse();

    // Apply --config-dir before any path resolution (logging, settings, caches, lists).
    // Only the real binary may touch the user's config tree; library callers such as test
    // harnesses never reach this point and stay in an isolated per-process directory.
    if let Some(dir) = args.config_dir.as_deref() {
        theme::set_config_dir_override(Some(std::path::PathBuf::from(dir)));
    } else {
        theme::set_home_config_enabled(true);
    }

    // Determine log level (verbose flag overrides log_level)
    // PACSEA_PREFLIGHT_TRACE=1 enables TRACE level for detailed preflight timing
    let log_level = args::determine_log_level(&args);

    // Initialize tracing logger writing to ~/.config/pacsea/logs/pacsea.log
    {
        let mut log_path = theme::logs_dir();
        log_path.push("pacsea.log");
        // Ensure directory exists (theme::config_dir already ensures it)
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            Ok(file) => {
                let (non_blocking, guard) = tracing_appender::non_blocking(file);
                let env_filter = build_env_filter(&log_level);
                // File logger: always disable ANSI codes for clean log files
                tracing_subscriber::fmt()
                    .with_env_filter(env_filter)
                    .with_target(false)
                    .with_ansi(false) // Always disable ANSI for file output
                    .with_timer(PacseaTimer)
                    .with_writer(non_blocking)
                    .init();
                let _ = LOG_GUARD.set(guard);
                tracing::info!(path = %log_path.display(), "logging initialized");
            }
            Err(e) => {
                // Fallback: log to stderr only when it is not the terminal the TUI draws on;
                // otherwise every log line is printed across the panes (A.12). The TUI shows a
                // read-only config warning instead.
                use std::io::IsTerminal;
                let env_filter = build_env_filter(&log_level);
                let builder = tracing_subscriber::fmt()
                    .with_env_filter(env_filter)
                    .with_target(false)
                    .with_ansi(!args.no_color)
                    .with_timer(PacseaTimer);
                if std::io::stderr().is_terminal() {
                    builder.with_writer(std::io::sink).init();
                } else {
                    builder.init();
                    tracing::warn!(error = %e, "failed to open log file; using stderr");
                }
            }
        }
    }

    // Process command-line arguments (may exit early for search/clear-cache)
    let _ = args::process_args(&args);

    tracing::info!(dry_run = args.dry_run, "Pacsea starting");
    if let Err(err) = app::run(args.dry_run).await {
        tracing::error!(error = ?err, "Application error");
    }
    tracing::info!("Pacsea exited");
}

#[cfg(test)]
mod tests {
    /// What: Validate that the `PacseaTimer` formatter writes a timestamp without panicking.
    ///
    /// Inputs:
    /// - `writer`: In-memory tracing writer capturing formatted output
    ///
    /// Output:
    /// - Buffer contains at least one character after formatting succeeds.
    ///
    /// Details:
    /// - Calls [`PacseaTimer::format_time`] directly on an empty buffer to ensure it neither panics
    ///   nor leaves the buffer untouched.
    #[test]
    fn pacsea_timer_formats_time_without_panic() {
        use tracing_subscriber::fmt::time::FormatTime;
        // Smoke test FormatTime impl doesn't panic
        let mut buf = String::new();
        let mut writer = tracing_subscriber::fmt::format::Writer::new(&mut buf);
        let t = super::PacseaTimer;
        let _ = t.format_time(&mut writer);
        // Ensure something was written
        assert_ne!(buf, "");
    }
}
