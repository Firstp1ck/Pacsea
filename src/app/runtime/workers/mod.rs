/// AUR vote execution worker.
pub mod aur_vote;
/// Auxiliary background workers (status, news, tick, index updates).
pub mod auxiliary;
/// AUR comments fetching worker.
pub mod comments;
/// Package details fetching worker.
pub mod details;
/// Package installation/removal executor worker.
pub mod executor;
/// Mirror-default persistence after a successful mirror refresh in a system update.
#[cfg(not(target_os = "windows"))]
pub mod mirror_defaults;
/// News feed filtering and worker functions.
pub mod news;
/// News article content fetching worker.
pub mod news_content;
/// Optional Pi scanner queue and lifecycle worker.
#[allow(
    dead_code,
    reason = "typed request variants and the concrete Pi registration seam are consumed by deferred WS4 execution wiring"
)]
pub mod pi_scan;
/// Typed setup-only protocol and controller for the Pi Scan setup wizard.
#[allow(
    dead_code,
    reason = "Wave 0 contract surface; consumed by WS1/WS2 wizard implementation and integration wiring"
)]
pub mod pi_scan_setup;
/// Preflight analysis workers (dependencies, files, services, sandbox, summary).
pub mod preflight;
/// Package search worker.
pub mod search;
/// Package update checking, parsing, and worker functions.
pub mod updates;
/// Helper functions for update checking (system checks, temp DB).
mod updates_helpers;
/// [`UpdateCheckPayload`] sent from the updates worker to the UI event loop.
pub use updates_helpers::UpdateCheckPayload;
/// Parsing functions for update command output.
mod updates_parsing;
