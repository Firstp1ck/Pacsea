use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossterm::event::Event as CEvent;
use tokio::sync::mpsc;

use crate::app::runtime::workers::UpdateCheckPayload;
use crate::app::runtime::workers::aur_vote::{
    AurVoteRequest, AurVoteResponse, AurVoteStateRequest, AurVoteStateResponse,
};
use crate::app::runtime::workers::pi_scan::{
    PiScanCancelMessage, PiScanProgressMessage, PiScanRequestMessage, PiScanResultMessage,
    PiScanRuntimeNotice, PiScanRuntimeOptions, PiScanSessionRegistration, PiScanShutdownMessage,
    PiScanUserPauseMessage,
};
use crate::app::runtime::workers::pi_scan_setup::{
    PiScanRollbackReport, PiScanRuntimeTransfer, PiScanSetupEvent, PiScanSetupRequest,
    PiScanSetupTimeout,
};
use crate::integrations::arch_toolkit::{ToolkitContext, ToolkitContextError};
use crate::state::types::NewsFeedPayload;
use crate::state::{
    ArchStatusColor, PackageDetails, PackageItem, PkgbuildCheckRequest, PkgbuildCheckResponse,
    QueryInput, SearchResults,
};

/// Result of the off-thread bounded wait for the previous Pi Scan runtime owner.
pub struct PiScanOwnerShutdownResult {
    /// Actionable failure, absent when the durability acknowledgement succeeded.
    pub(crate) failure: Option<PiScanOwnerShutdownFailure>,
}

/// Bounded shutdown failure with whether the previous owner is known to have stopped.
pub struct PiScanOwnerShutdownFailure {
    /// Actionable durability or liveness failure.
    pub(crate) reason: String,
    /// Whether restoring a replacement cannot duplicate a live owner.
    pub(crate) owner_stopped: bool,
}

/// Typed completion returned to the central event loop after nonblocking transfer work.
pub enum PiScanRuntimeTransferCompletion {
    /// Previous-owner shutdown finished and the retained transfer is ready for final handling.
    OwnerShutdown {
        /// Correlated candidate transfer retaining explicit rollback ownership.
        transfer: Box<PiScanRuntimeTransfer>,
        /// Exact previous options used if owner restoration becomes necessary.
        previous_options: Box<PiScanRuntimeOptions>,
        /// Bounded shutdown result.
        result: PiScanOwnerShutdownResult,
    },
    /// An abandoned transfer completed explicit rollback off the redraw path.
    Rollback(PiScanRollbackReport),
}

/// What: Channel definitions for runtime communication.
///
/// Details:
/// - Contains all channel senders and receivers used for communication
///   between the main event loop and background workers
#[allow(dead_code)]
pub struct Channels {
    /// Shared arch-toolkit clients used by runtime workers.
    pub(crate) toolkit: ToolkitContext,
    /// Sender for terminal events (keyboard/mouse) from the event reading thread.
    pub event_tx: mpsc::UnboundedSender<CEvent>,
    /// Receiver for terminal events in the main event loop.
    pub event_rx: mpsc::UnboundedReceiver<CEvent>,
    /// Atomic flag to signal cancellation of the event reading thread.
    pub event_thread_cancelled: Arc<AtomicBool>,
    /// Sender for search results from the search worker.
    pub search_result_tx: mpsc::UnboundedSender<SearchResults>,
    /// Receiver for search results in the main event loop.
    pub results_rx: mpsc::UnboundedReceiver<SearchResults>,
    /// Sender for package details requests to the details worker.
    pub details_req_tx: mpsc::UnboundedSender<PackageItem>,
    /// Sender for package details responses from the details worker.
    pub details_res_tx: mpsc::UnboundedSender<PackageDetails>,
    /// Receiver for package details responses in the main event loop.
    pub details_res_rx: mpsc::UnboundedReceiver<PackageDetails>,
    /// Sender for tick events to trigger periodic UI updates.
    pub tick_tx: mpsc::UnboundedSender<()>,
    /// Receiver for tick events in the main event loop.
    pub tick_rx: mpsc::UnboundedReceiver<()>,
    /// Sender for network error messages from background workers.
    pub net_err_tx: mpsc::UnboundedSender<String>,
    /// Receiver for network error messages in the main event loop.
    pub net_err_rx: mpsc::UnboundedReceiver<String>,
    /// Sender for preview requests (package details for Recent pane).
    pub preview_tx: mpsc::UnboundedSender<PackageItem>,
    /// Receiver for preview responses in the main event loop.
    pub preview_rx: mpsc::UnboundedReceiver<PackageItem>,
    /// Sender for adding packages to the install list.
    pub add_tx: mpsc::UnboundedSender<PackageItem>,
    /// Receiver for add requests in the install list handler.
    pub add_rx: mpsc::UnboundedReceiver<PackageItem>,
    /// Sender for index update notifications.
    pub index_notify_tx: mpsc::UnboundedSender<()>,
    /// Receiver for index update notifications in the main event loop.
    pub index_notify_rx: mpsc::UnboundedReceiver<()>,
    /// Sender for PKGBUILD content requests.
    pub pkgb_req_tx: mpsc::UnboundedSender<PackageItem>,
    /// Sender for PKGBUILD content responses (package name, PKGBUILD content).
    pub pkgb_res_tx: mpsc::UnboundedSender<(String, String)>,
    /// Receiver for PKGBUILD content responses in the main event loop.
    pub pkgb_res_rx: mpsc::UnboundedReceiver<(String, String)>,
    /// Sender for PKGBUILD static check requests.
    pub pkgb_check_req_tx: mpsc::UnboundedSender<PkgbuildCheckRequest>,
    /// Receiver for PKGBUILD static check responses.
    pub pkgb_check_res_rx: mpsc::UnboundedReceiver<PkgbuildCheckResponse>,
    /// Sender for AUR comments requests (package name).
    pub comments_req_tx: mpsc::UnboundedSender<String>,
    /// Sender for AUR comments responses (package name, comments or error).
    pub comments_res_tx:
        mpsc::UnboundedSender<(String, Result<Vec<crate::state::types::AurComment>, String>)>,
    /// Receiver for AUR comments responses in the main event loop.
    pub comments_res_rx:
        mpsc::UnboundedReceiver<(String, Result<Vec<crate::state::types::AurComment>, String>)>,
    /// Sender for Arch Linux status updates (status text, color).
    pub status_tx: mpsc::UnboundedSender<(String, ArchStatusColor)>,
    /// Receiver for Arch Linux status updates in the main event loop.
    pub status_rx: mpsc::UnboundedReceiver<(String, ArchStatusColor)>,
    /// Sender for startup news popup items.
    pub news_tx: mpsc::UnboundedSender<Vec<crate::state::types::NewsFeedItem>>,
    /// Receiver for startup news popup items in the main event loop.
    pub news_rx: mpsc::UnboundedReceiver<Vec<crate::state::types::NewsFeedItem>>,
    /// Sender for news feed items plus last-seen state.
    pub news_feed_tx: mpsc::UnboundedSender<NewsFeedPayload>,
    /// Receiver for news feed payloads in the main event loop.
    pub news_feed_rx: mpsc::UnboundedReceiver<NewsFeedPayload>,
    /// Sender for incremental news items (background continuation).
    pub news_incremental_tx: mpsc::UnboundedSender<crate::state::types::NewsFeedItem>,
    /// Receiver for incremental news items in the main event loop.
    pub news_incremental_rx: mpsc::UnboundedReceiver<crate::state::types::NewsFeedItem>,
    /// Request channel for fetching news article content (URL).
    pub news_content_req_tx: mpsc::UnboundedSender<String>,
    /// Response channel for news article content (URL, content).
    pub news_content_res_rx: mpsc::UnboundedReceiver<(String, String)>,
    /// Sender for system updates information (payload includes count, names, authoritative flag).
    pub updates_tx: mpsc::UnboundedSender<UpdateCheckPayload>,
    /// Receiver for system updates information in the main event loop.
    pub updates_rx: mpsc::UnboundedReceiver<UpdateCheckPayload>,
    /// Sender for remote announcements.
    pub announcement_tx: mpsc::UnboundedSender<crate::announcements::RemoteAnnouncement>,
    /// Receiver for remote announcements in the main event loop.
    pub announcement_rx: mpsc::UnboundedReceiver<crate::announcements::RemoteAnnouncement>,
    /// Sender for dependency resolution requests (packages, action).
    pub deps_req_tx:
        mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for dependency resolution responses.
    pub deps_res_tx: mpsc::UnboundedSender<crate::state::modal::DependencyResolutionResult>,
    /// Receiver for dependency resolution responses in the main event loop.
    pub deps_res_rx: mpsc::UnboundedReceiver<crate::state::modal::DependencyResolutionResult>,
    /// Sender for file analysis requests (packages, action).
    pub files_req_tx:
        mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for file analysis responses.
    pub files_res_tx: mpsc::UnboundedSender<Vec<crate::state::modal::PackageFileInfo>>,
    /// Receiver for file analysis responses in the main event loop.
    pub files_res_rx: mpsc::UnboundedReceiver<Vec<crate::state::modal::PackageFileInfo>>,
    /// Sender for service impact analysis requests (packages, action).
    pub services_req_tx:
        mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for service impact analysis responses.
    pub services_res_tx: mpsc::UnboundedSender<Vec<crate::state::modal::ServiceImpact>>,
    /// Receiver for service impact analysis responses in the main event loop.
    pub services_res_rx: mpsc::UnboundedReceiver<Vec<crate::state::modal::ServiceImpact>>,
    /// Sender for sandbox analysis requests (packages).
    pub sandbox_req_tx: mpsc::UnboundedSender<Vec<PackageItem>>,
    /// Sender for sandbox analysis responses.
    pub sandbox_res_tx: mpsc::UnboundedSender<Vec<crate::logic::sandbox::SandboxInfo>>,
    /// Receiver for sandbox analysis responses in the main event loop.
    pub sandbox_res_rx: mpsc::UnboundedReceiver<Vec<crate::logic::sandbox::SandboxInfo>>,
    /// Sender for preflight summary requests (packages, action).
    pub summary_req_tx:
        mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for preflight summary responses.
    pub summary_res_tx: mpsc::UnboundedSender<crate::logic::preflight::PreflightSummaryOutcome>,
    /// Receiver for preflight summary responses in the main event loop.
    pub summary_res_rx: mpsc::UnboundedReceiver<crate::logic::preflight::PreflightSummaryOutcome>,
    /// Sender for executor requests (install/remove/downgrade operations).
    pub executor_req_tx: mpsc::UnboundedSender<crate::install::ExecutorRequest>,
    /// Receiver for executor responses in the main event loop.
    pub executor_res_rx: mpsc::UnboundedReceiver<crate::install::ExecutorOutput>,
    /// Sender for AUR vote requests (vote/unvote operations).
    pub aur_vote_req_tx: mpsc::UnboundedSender<AurVoteRequest>,
    /// Receiver for AUR vote responses in the main event loop.
    pub aur_vote_res_rx: mpsc::UnboundedReceiver<AurVoteResponse>,
    /// Sender for AUR vote-state requests.
    pub aur_vote_state_req_tx: mpsc::UnboundedSender<AurVoteStateRequest>,
    /// Receiver for AUR vote-state responses in the main event loop.
    pub aur_vote_state_res_rx: mpsc::UnboundedReceiver<AurVoteStateResponse>,
    /// Sender for post-summary computation requests (packages, success flag).
    pub post_summary_req_tx: mpsc::UnboundedSender<crate::logic::summary::PostSummaryRequest>,
    /// Receiver for post-summary computation results in the main event loop.
    pub post_summary_res_rx: mpsc::UnboundedReceiver<crate::logic::summary::PostSummaryData>,
    /// Sender for search queries to the search worker.
    pub query_tx: mpsc::UnboundedSender<QueryInput>,
    /// Sender for typed Pi scan queue and policy requests.
    pub(crate) pi_scan_request_tx: mpsc::UnboundedSender<PiScanRequestMessage>,
    /// Sender for user pause controls isolated from potentially blocking requests.
    pub(crate) pi_scan_user_pause_tx: mpsc::UnboundedSender<PiScanUserPauseMessage>,
    /// Sender for exact correlated Pi scan cancellation.
    pub(crate) pi_scan_cancel_tx: mpsc::UnboundedSender<PiScanCancelMessage>,
    /// Sender used by deferred execution to register a correlated WS2 process target.
    pub(crate) pi_scan_session_tx: mpsc::UnboundedSender<PiScanSessionRegistration>,
    /// Sender for bounded Pi scan shutdown acknowledgement.
    pub(crate) pi_scan_shutdown_tx: mpsc::UnboundedSender<PiScanShutdownMessage>,
    /// Receiver for typed Pi scan progress updates.
    pub(crate) pi_scan_progress_rx: mpsc::UnboundedReceiver<PiScanProgressMessage>,
    /// Receiver for typed Pi scan terminal results and rejections.
    pub(crate) pi_scan_result_rx: mpsc::UnboundedReceiver<PiScanResultMessage>,
    /// Receiver for provenance-bearing runtime policy notices.
    pub(crate) pi_scan_notice_rx: mpsc::UnboundedReceiver<PiScanRuntimeNotice>,
    /// Sender for nonblocking runtime-transfer follow-up completion.
    pub(crate) pi_scan_transfer_completion_tx:
        mpsc::UnboundedSender<PiScanRuntimeTransferCompletion>,
    /// Receiver for nonblocking runtime-transfer follow-up completion.
    pub(crate) pi_scan_transfer_completion_rx:
        mpsc::UnboundedReceiver<PiScanRuntimeTransferCompletion>,
    /// Whether central integration explicitly enabled the runtime worker.
    pub(crate) pi_scan_runtime_enabled: bool,
    /// Runtime options currently authoritative for rollback/restart.
    pub(crate) pi_scan_runtime_options: PiScanRuntimeOptions,
    /// Sender for guided setup probe/validate/apply requests.
    pub(crate) pi_scan_setup_request_tx: mpsc::UnboundedSender<PiScanSetupRequest>,
    /// Receiver for correlated guided setup events.
    pub(crate) pi_scan_setup_event_rx: mpsc::UnboundedReceiver<PiScanSetupEvent>,
    /// Receiver for post-persistence candidate runtime transfers.
    pub(crate) pi_scan_setup_transfer_rx: mpsc::UnboundedReceiver<PiScanRuntimeTransfer>,
    /// Receiver for correlated setup-controller deadline expiry.
    pub(crate) pi_scan_setup_timeout_rx: mpsc::UnboundedReceiver<PiScanSetupTimeout>,
}

/// What: Event channel pair and cancellation flag.
struct EventChannels {
    /// Sender for terminal events.
    tx: mpsc::UnboundedSender<CEvent>,
    /// Receiver for terminal events.
    rx: mpsc::UnboundedReceiver<CEvent>,
    /// Cancellation flag for event thread.
    cancelled: Arc<AtomicBool>,
}

/// What: Search-related channels.
struct SearchChannels {
    /// Sender for search results.
    result_tx: mpsc::UnboundedSender<SearchResults>,
    /// Receiver for search results.
    results_rx: mpsc::UnboundedReceiver<SearchResults>,
    /// Sender for search queries.
    query_tx: mpsc::UnboundedSender<QueryInput>,
    /// Receiver for search queries.
    query_rx: mpsc::UnboundedReceiver<QueryInput>,
}

/// What: Package details channels.
struct DetailsChannels {
    /// Sender for package details requests.
    req_tx: mpsc::UnboundedSender<PackageItem>,
    /// Receiver for package details requests.
    req_rx: mpsc::UnboundedReceiver<PackageItem>,
    /// Sender for package details responses.
    res_tx: mpsc::UnboundedSender<PackageDetails>,
    /// Receiver for package details responses.
    res_rx: mpsc::UnboundedReceiver<PackageDetails>,
}

/// What: Preflight-related channels (dependencies, files, services, sandbox, summary).
struct PreflightChannels {
    /// Sender for dependency resolution requests.
    deps_req_tx: mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Receiver for dependency resolution requests.
    deps_req_rx: mpsc::UnboundedReceiver<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for dependency resolution responses.
    deps_res_tx: mpsc::UnboundedSender<crate::state::modal::DependencyResolutionResult>,
    /// Receiver for dependency resolution responses.
    deps_res_rx: mpsc::UnboundedReceiver<crate::state::modal::DependencyResolutionResult>,
    /// Sender for file analysis requests.
    files_req_tx: mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Receiver for file analysis requests.
    files_req_rx: mpsc::UnboundedReceiver<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for file analysis responses.
    files_res_tx: mpsc::UnboundedSender<Vec<crate::state::modal::PackageFileInfo>>,
    /// Receiver for file analysis responses.
    files_res_rx: mpsc::UnboundedReceiver<Vec<crate::state::modal::PackageFileInfo>>,
    /// Sender for service impact analysis requests.
    services_req_tx:
        mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Receiver for service impact analysis requests.
    services_req_rx:
        mpsc::UnboundedReceiver<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for service impact analysis responses.
    services_res_tx: mpsc::UnboundedSender<Vec<crate::state::modal::ServiceImpact>>,
    /// Receiver for service impact analysis responses.
    services_res_rx: mpsc::UnboundedReceiver<Vec<crate::state::modal::ServiceImpact>>,
    /// Sender for sandbox analysis requests.
    sandbox_req_tx: mpsc::UnboundedSender<Vec<PackageItem>>,
    /// Receiver for sandbox analysis requests.
    sandbox_req_rx: mpsc::UnboundedReceiver<Vec<PackageItem>>,
    /// Sender for sandbox analysis responses.
    sandbox_res_tx: mpsc::UnboundedSender<Vec<crate::logic::sandbox::SandboxInfo>>,
    /// Receiver for sandbox analysis responses.
    sandbox_res_rx: mpsc::UnboundedReceiver<Vec<crate::logic::sandbox::SandboxInfo>>,
    /// Sender for preflight summary requests.
    summary_req_tx: mpsc::UnboundedSender<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Receiver for preflight summary requests.
    summary_req_rx:
        mpsc::UnboundedReceiver<(Vec<PackageItem>, crate::state::modal::PreflightAction)>,
    /// Sender for preflight summary responses.
    summary_res_tx: mpsc::UnboundedSender<crate::logic::preflight::PreflightSummaryOutcome>,
    /// Receiver for preflight summary responses.
    summary_res_rx: mpsc::UnboundedReceiver<crate::logic::preflight::PreflightSummaryOutcome>,
}

/// What: Utility channels (tick, network errors, preview, add, index notify, PKGBUILD, status, news).
struct UtilityChannels {
    /// Sender for tick events.
    tick_tx: mpsc::UnboundedSender<()>,
    /// Receiver for tick events.
    tick_rx: mpsc::UnboundedReceiver<()>,
    /// Sender for network error messages.
    net_err_tx: mpsc::UnboundedSender<String>,
    /// Receiver for network error messages.
    net_err_rx: mpsc::UnboundedReceiver<String>,
    /// Sender for preview requests.
    preview_tx: mpsc::UnboundedSender<PackageItem>,
    /// Receiver for preview requests.
    preview_rx: mpsc::UnboundedReceiver<PackageItem>,
    /// Sender for add to install list requests.
    add_tx: mpsc::UnboundedSender<PackageItem>,
    /// Receiver for add to install list requests.
    add_rx: mpsc::UnboundedReceiver<PackageItem>,
    /// Sender for index update notifications.
    index_notify_tx: mpsc::UnboundedSender<()>,
    /// Receiver for index update notifications.
    index_notify_rx: mpsc::UnboundedReceiver<()>,
    /// Sender for PKGBUILD requests.
    pkgb_req_tx: mpsc::UnboundedSender<PackageItem>,
    /// Receiver for PKGBUILD requests.
    pkgb_req_rx: mpsc::UnboundedReceiver<PackageItem>,
    /// Sender for PKGBUILD responses.
    pkgb_res_tx: mpsc::UnboundedSender<(String, String)>,
    /// Receiver for PKGBUILD responses.
    pkgb_res_rx: mpsc::UnboundedReceiver<(String, String)>,
    /// Sender for PKGBUILD check requests.
    pkgb_check_req_tx: mpsc::UnboundedSender<PkgbuildCheckRequest>,
    /// Receiver for PKGBUILD check requests.
    pkgb_check_req_rx: mpsc::UnboundedReceiver<PkgbuildCheckRequest>,
    /// Sender for PKGBUILD check responses.
    pkgb_check_res_tx: mpsc::UnboundedSender<PkgbuildCheckResponse>,
    /// Receiver for PKGBUILD check responses.
    pkgb_check_res_rx: mpsc::UnboundedReceiver<PkgbuildCheckResponse>,
    /// Sender for AUR comments requests.
    comments_req_tx: mpsc::UnboundedSender<String>,
    /// Receiver for AUR comments requests.
    comments_req_rx: mpsc::UnboundedReceiver<String>,
    /// Sender for AUR comments responses.
    comments_res_tx:
        mpsc::UnboundedSender<(String, Result<Vec<crate::state::types::AurComment>, String>)>,
    /// Receiver for AUR comments responses.
    comments_res_rx:
        mpsc::UnboundedReceiver<(String, Result<Vec<crate::state::types::AurComment>, String>)>,
    /// Sender for Arch Linux status updates.
    status_tx: mpsc::UnboundedSender<(String, ArchStatusColor)>,
    /// Receiver for Arch Linux status updates.
    status_rx: mpsc::UnboundedReceiver<(String, ArchStatusColor)>,
    /// Sender for startup news popup items.
    news_tx: mpsc::UnboundedSender<Vec<crate::state::types::NewsFeedItem>>,
    /// Receiver for startup news popup items.
    news_rx: mpsc::UnboundedReceiver<Vec<crate::state::types::NewsFeedItem>>,
    /// Sender for news feed payloads.
    news_feed_tx: mpsc::UnboundedSender<NewsFeedPayload>,
    /// Receiver for news feed payloads.
    news_feed_rx: mpsc::UnboundedReceiver<NewsFeedPayload>,
    /// Sender for incremental news items.
    news_incremental_tx: mpsc::UnboundedSender<crate::state::types::NewsFeedItem>,
    /// Receiver for incremental news items.
    news_incremental_rx: mpsc::UnboundedReceiver<crate::state::types::NewsFeedItem>,
    /// Sender for news article content requests.
    news_content_req_tx: mpsc::UnboundedSender<String>,
    /// Receiver for news article content requests.
    news_content_req_rx: mpsc::UnboundedReceiver<String>,
    /// Sender for news article content responses.
    news_content_res_tx: mpsc::UnboundedSender<(String, String)>,
    /// Receiver for news article content responses.
    news_content_res_rx: mpsc::UnboundedReceiver<(String, String)>,
    /// Sender for system updates information.
    updates_tx: mpsc::UnboundedSender<UpdateCheckPayload>,
    /// Receiver for system updates information.
    updates_rx: mpsc::UnboundedReceiver<UpdateCheckPayload>,
    /// Sender for remote announcements.
    announcement_tx: mpsc::UnboundedSender<crate::announcements::RemoteAnnouncement>,
    /// Receiver for remote announcements.
    announcement_rx: mpsc::UnboundedReceiver<crate::announcements::RemoteAnnouncement>,
    /// Sender for executor requests.
    executor_req_tx: mpsc::UnboundedSender<crate::install::ExecutorRequest>,
    /// Receiver for executor requests.
    executor_req_rx: mpsc::UnboundedReceiver<crate::install::ExecutorRequest>,
    /// Sender for executor responses.
    executor_res_tx: mpsc::UnboundedSender<crate::install::ExecutorOutput>,
    /// Receiver for executor responses.
    executor_res_rx: mpsc::UnboundedReceiver<crate::install::ExecutorOutput>,
    /// Sender for AUR vote requests.
    aur_vote_req_tx: mpsc::UnboundedSender<AurVoteRequest>,
    /// Receiver for AUR vote requests.
    aur_vote_req_rx: mpsc::UnboundedReceiver<AurVoteRequest>,
    /// Sender for AUR vote responses.
    aur_vote_res_tx: mpsc::UnboundedSender<AurVoteResponse>,
    /// Receiver for AUR vote responses.
    aur_vote_res_rx: mpsc::UnboundedReceiver<AurVoteResponse>,
    /// Sender for AUR vote-state requests.
    aur_vote_state_req_tx: mpsc::UnboundedSender<AurVoteStateRequest>,
    /// Receiver for AUR vote-state requests.
    aur_vote_state_req_rx: mpsc::UnboundedReceiver<AurVoteStateRequest>,
    /// Sender for AUR vote-state responses.
    aur_vote_state_res_tx: mpsc::UnboundedSender<AurVoteStateResponse>,
    /// Receiver for AUR vote-state responses.
    aur_vote_state_res_rx: mpsc::UnboundedReceiver<AurVoteStateResponse>,
    /// Sender for post-summary computation requests.
    post_summary_req_tx: mpsc::UnboundedSender<crate::logic::summary::PostSummaryRequest>,
    /// Receiver for post-summary computation requests.
    post_summary_req_rx: mpsc::UnboundedReceiver<crate::logic::summary::PostSummaryRequest>,
    /// Sender for post-summary computation results.
    post_summary_res_tx: mpsc::UnboundedSender<crate::logic::summary::PostSummaryData>,
    /// Receiver for post-summary computation results.
    post_summary_res_rx: mpsc::UnboundedReceiver<crate::logic::summary::PostSummaryData>,
}

/// What: Create event channels.
///
/// Output:
/// - Returns event channels and cancellation flag
fn create_event_channels() -> EventChannels {
    let (tx, rx) = mpsc::unbounded_channel::<CEvent>();
    let cancelled = Arc::new(AtomicBool::new(false));
    EventChannels { tx, rx, cancelled }
}

/// What: Create search-related channels.
///
/// Output:
/// - Returns search channels
fn create_search_channels() -> SearchChannels {
    let (result_tx, results_rx) = mpsc::unbounded_channel::<SearchResults>();
    let (query_tx, query_rx) = mpsc::unbounded_channel::<QueryInput>();
    SearchChannels {
        result_tx,
        results_rx,
        query_tx,
        query_rx,
    }
}

/// What: Create package details channels.
///
/// Output:
/// - Returns details channels
fn create_details_channels() -> DetailsChannels {
    let (req_tx, req_rx) = mpsc::unbounded_channel::<PackageItem>();
    let (res_tx, res_rx) = mpsc::unbounded_channel::<PackageDetails>();
    DetailsChannels {
        req_tx,
        req_rx,
        res_tx,
        res_rx,
    }
}

/// What: Create preflight-related channels.
///
/// Output:
/// - Returns preflight channels
fn create_preflight_channels() -> PreflightChannels {
    let (deps_req_tx, deps_req_rx) =
        mpsc::unbounded_channel::<(Vec<PackageItem>, crate::state::modal::PreflightAction)>();
    let (deps_res_tx, deps_res_rx) =
        mpsc::unbounded_channel::<crate::state::modal::DependencyResolutionResult>();
    let (files_req_tx, files_req_rx) =
        mpsc::unbounded_channel::<(Vec<PackageItem>, crate::state::modal::PreflightAction)>();
    let (files_res_tx, files_res_rx) =
        mpsc::unbounded_channel::<Vec<crate::state::modal::PackageFileInfo>>();
    let (services_req_tx, services_req_rx) =
        mpsc::unbounded_channel::<(Vec<PackageItem>, crate::state::modal::PreflightAction)>();
    let (services_res_tx, services_res_rx) =
        mpsc::unbounded_channel::<Vec<crate::state::modal::ServiceImpact>>();
    let (sandbox_req_tx, sandbox_req_rx) = mpsc::unbounded_channel::<Vec<PackageItem>>();
    let (sandbox_res_tx, sandbox_res_rx) =
        mpsc::unbounded_channel::<Vec<crate::logic::sandbox::SandboxInfo>>();
    let (summary_req_tx, summary_req_rx) =
        mpsc::unbounded_channel::<(Vec<PackageItem>, crate::state::modal::PreflightAction)>();
    let (summary_res_tx, summary_res_rx) =
        mpsc::unbounded_channel::<crate::logic::preflight::PreflightSummaryOutcome>();
    PreflightChannels {
        deps_req_tx,
        deps_req_rx,
        deps_res_tx,
        deps_res_rx,
        files_req_tx,
        files_req_rx,
        files_res_tx,
        files_res_rx,
        services_req_tx,
        services_req_rx,
        services_res_tx,
        services_res_rx,
        sandbox_req_tx,
        sandbox_req_rx,
        sandbox_res_tx,
        sandbox_res_rx,
        summary_req_tx,
        summary_req_rx,
        summary_res_tx,
        summary_res_rx,
    }
}

/// What: Create utility channels.
///
/// Output:
/// - Returns utility channels
fn create_utility_channels() -> UtilityChannels {
    let (tick_tx, tick_rx) = mpsc::unbounded_channel::<()>();
    let (net_err_tx, net_err_rx) = mpsc::unbounded_channel::<String>();
    let (preview_tx, preview_rx) = mpsc::unbounded_channel::<PackageItem>();
    let (add_tx, add_rx) = mpsc::unbounded_channel::<PackageItem>();
    let (index_notify_tx, index_notify_rx) = mpsc::unbounded_channel::<()>();
    let (pkgb_req_tx, pkgb_req_rx) = mpsc::unbounded_channel::<PackageItem>();
    let (pkgb_res_tx, pkgb_res_rx) = mpsc::unbounded_channel::<(String, String)>();
    let (pkgb_check_req_tx, pkgb_check_req_rx) = mpsc::unbounded_channel::<PkgbuildCheckRequest>();
    let (pkgb_check_res_tx, pkgb_check_res_rx) = mpsc::unbounded_channel::<PkgbuildCheckResponse>();
    let (comments_req_tx, comments_req_rx) = mpsc::unbounded_channel::<String>();
    let (comments_res_tx, comments_res_rx) =
        mpsc::unbounded_channel::<(String, Result<Vec<crate::state::types::AurComment>, String>)>();
    let (status_tx, status_rx) = mpsc::unbounded_channel::<(String, ArchStatusColor)>();
    let (news_tx, news_rx) = mpsc::unbounded_channel::<Vec<crate::state::types::NewsFeedItem>>();
    let (news_feed_tx, news_feed_rx) = mpsc::unbounded_channel::<NewsFeedPayload>();
    let (news_incremental_tx, news_incremental_rx) =
        mpsc::unbounded_channel::<crate::state::types::NewsFeedItem>();
    let (news_content_req_tx, news_content_req_rx) = mpsc::unbounded_channel::<String>();
    let (news_content_res_tx, news_content_res_rx) = mpsc::unbounded_channel::<(String, String)>();
    let (updates_tx, updates_rx) = mpsc::unbounded_channel::<UpdateCheckPayload>();
    let (announcement_tx, announcement_rx) =
        mpsc::unbounded_channel::<crate::announcements::RemoteAnnouncement>();
    let (executor_req_tx, executor_req_rx) =
        mpsc::unbounded_channel::<crate::install::ExecutorRequest>();
    let (executor_res_tx, executor_res_rx) =
        mpsc::unbounded_channel::<crate::install::ExecutorOutput>();
    let (aur_vote_req_tx, aur_vote_req_rx) = mpsc::unbounded_channel::<AurVoteRequest>();
    let (aur_vote_res_tx, aur_vote_res_rx) = mpsc::unbounded_channel::<AurVoteResponse>();
    let (aur_vote_state_req_tx, aur_vote_state_req_rx) =
        mpsc::unbounded_channel::<AurVoteStateRequest>();
    let (aur_vote_state_res_tx, aur_vote_state_res_rx) =
        mpsc::unbounded_channel::<AurVoteStateResponse>();
    let (post_summary_req_tx, post_summary_req_rx) =
        mpsc::unbounded_channel::<crate::logic::summary::PostSummaryRequest>();
    let (post_summary_res_tx, post_summary_res_rx) =
        mpsc::unbounded_channel::<crate::logic::summary::PostSummaryData>();
    UtilityChannels {
        tick_tx,
        tick_rx,
        net_err_tx,
        net_err_rx,
        preview_tx,
        preview_rx,
        add_tx,
        add_rx,
        index_notify_tx,
        index_notify_rx,
        pkgb_req_tx,
        pkgb_req_rx,
        pkgb_res_tx,
        pkgb_res_rx,
        pkgb_check_req_tx,
        pkgb_check_req_rx,
        pkgb_check_res_tx,
        pkgb_check_res_rx,
        comments_req_tx,
        comments_req_rx,
        comments_res_tx,
        comments_res_rx,
        status_tx,
        status_rx,
        news_tx,
        news_rx,
        news_feed_tx,
        news_feed_rx,
        news_incremental_tx,
        news_incremental_rx,
        news_content_req_tx,
        news_content_req_rx,
        news_content_res_tx,
        news_content_res_rx,
        updates_tx,
        updates_rx,
        announcement_tx,
        announcement_rx,
        executor_req_tx,
        executor_req_rx,
        executor_res_tx,
        executor_res_rx,
        aur_vote_req_tx,
        aur_vote_req_rx,
        aur_vote_res_tx,
        aur_vote_res_rx,
        aur_vote_state_req_tx,
        aur_vote_state_req_rx,
        aur_vote_state_res_tx,
        aur_vote_state_res_rx,
        post_summary_req_tx,
        post_summary_req_rx,
        post_summary_res_tx,
        post_summary_res_rx,
    }
}

impl Channels {
    /// What: Create all channels used for runtime communication.
    ///
    /// Inputs:
    /// - `index_path`: Path to official package index (for search worker)
    ///
    /// Output:
    /// - Returns initialized channels or an actionable toolkit-client construction error.
    #[allow(
        dead_code,
        reason = "retained for tests and default-off constructor compatibility"
    )]
    pub fn new(index_path: std::path::PathBuf) -> Result<Self, ToolkitContextError> {
        Self::new_with_pi_scan(
            index_path,
            crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions::default(),
        )
    }

    /// What: Create runtime channels with an explicitly validated Pi scanner configuration.
    ///
    /// Inputs:
    /// - `index_path`: Path to the official package index.
    /// - `pi_scan_options`: Default-off, dry-run, platform, and private persistence settings.
    ///
    /// Output:
    /// - Initialized channels. A Pi-state load failure degrades only the optional scanner
    ///   to its inert default-off worker and leaves Pacsea usable.
    ///
    /// Details:
    /// - The scanner is marked enabled only when its worker loaded successfully and the
    ///   compiled platform/setting gate is effective.
    #[allow(
        clippy::too_many_lines,
        reason = "legacy channel assembly remains centralized; Pi selection adds no branching to worker setup"
    )]
    pub fn new_with_pi_scan(
        index_path: std::path::PathBuf,
        pi_scan_options: crate::app::runtime::workers::pi_scan::PiScanRuntimeOptions,
    ) -> Result<Self, ToolkitContextError> {
        let toolkit = ToolkitContext::new()?;
        let event_channels = create_event_channels();
        let search_channels = create_search_channels();
        let details_channels = create_details_channels();
        let preflight_channels = create_preflight_channels();
        let utility_channels = create_utility_channels();
        let setup_root = pi_scan_options.state_path.parent().map_or_else(
            || crate::theme::config_dir().join("pi_scan"),
            Path::to_path_buf,
        );
        let setup_channels =
            crate::app::runtime::workers::pi_scan_setup::spawn_pi_scan_setup_controller(
                crate::app::runtime::workers::pi_scan_setup::PiScanSetupControllerOptions {
                    dry_run: pi_scan_options.dry_run,
                    settings_path: crate::theme::resolved_config_path(
                        crate::theme::ConfigFile::Settings,
                    ),
                    consent_path: setup_root.join("consent-v1.json"),
                    state_path: pi_scan_options.state_path.clone(),
                    quarantine_dir: pi_scan_options.quarantine_dir.clone(),
                },
            );
        let current_pi_scan_options = pi_scan_options.clone();
        let requested_pi_scan_enabled = pi_scan_options.effective_enabled();
        let (pi_scan_transfer_completion_tx, pi_scan_transfer_completion_rx) =
            mpsc::unbounded_channel();
        let production_requested =
            requested_pi_scan_enabled && pi_scan_options.production.is_some();
        let pi_scan_spawn = if production_requested {
            crate::pi_scan_production::spawn_production_pi_scan_worker(&pi_scan_options)
        } else {
            crate::app::runtime::workers::pi_scan::spawn_pi_scan_worker(pi_scan_options)
                .map_err(|error| error.to_string())
        };
        let (pi_scan_channels, pi_scan_runtime_enabled) = match pi_scan_spawn {
            Ok(channels) => (channels, requested_pi_scan_enabled),
            Err(error) => {
                tracing::warn!(%error, "Pi scanner state is unavailable; continuing with the optional scanner disabled");
                (
                    crate::app::runtime::workers::pi_scan::spawn_default_off_pi_scan_worker(),
                    false,
                )
            }
        };

        // Spawn background workers
        crate::app::runtime::workers::details::spawn_details_worker(
            &utility_channels.net_err_tx,
            details_channels.req_rx,
            details_channels.res_tx.clone(),
            toolkit.clone(),
        );
        crate::app::runtime::workers::details::spawn_pkgbuild_worker(
            utility_channels.pkgb_req_rx,
            utility_channels.pkgb_res_tx.clone(),
            toolkit.clone(),
        );
        crate::app::runtime::workers::details::spawn_pkgbuild_checks_worker(
            utility_channels.pkgb_check_req_rx,
            utility_channels.pkgb_check_res_tx.clone(),
        );
        crate::app::runtime::workers::comments::spawn_comments_worker(
            utility_channels.comments_req_rx,
            utility_channels.comments_res_tx.clone(),
            toolkit.clone(),
        );
        crate::app::runtime::workers::news_content::spawn_news_content_worker(
            utility_channels.news_content_req_rx,
            utility_channels.news_content_res_tx.clone(),
        );
        crate::app::runtime::workers::preflight::spawn_dependency_worker(
            preflight_channels.deps_req_rx,
            preflight_channels.deps_res_tx.clone(),
        );
        crate::app::runtime::workers::preflight::spawn_file_worker(
            preflight_channels.files_req_rx,
            preflight_channels.files_res_tx.clone(),
        );
        crate::app::runtime::workers::preflight::spawn_service_worker(
            preflight_channels.services_req_rx,
            preflight_channels.services_res_tx.clone(),
        );
        crate::app::runtime::workers::preflight::spawn_sandbox_worker(
            preflight_channels.sandbox_req_rx,
            preflight_channels.sandbox_res_tx.clone(),
            toolkit.clone(),
        );
        crate::app::runtime::workers::preflight::spawn_summary_worker(
            preflight_channels.summary_req_rx,
            preflight_channels.summary_res_tx.clone(),
        );
        crate::app::runtime::workers::search::spawn_search_worker(
            search_channels.query_rx,
            search_channels.result_tx.clone(),
            &utility_channels.net_err_tx,
            index_path,
            toolkit.clone(),
        );
        crate::app::runtime::workers::executor::spawn_executor_worker(
            utility_channels.executor_req_rx,
            utility_channels.executor_res_tx.clone(),
        );
        crate::app::runtime::workers::aur_vote::spawn_aur_vote_worker(
            utility_channels.aur_vote_req_rx,
            utility_channels.aur_vote_res_tx.clone(),
        );
        crate::app::runtime::workers::aur_vote::spawn_aur_vote_state_worker(
            utility_channels.aur_vote_state_req_rx,
            utility_channels.aur_vote_state_res_tx.clone(),
        );
        spawn_post_summary_worker(
            utility_channels.post_summary_req_rx,
            utility_channels.post_summary_res_tx.clone(),
        );

        Ok(Self {
            toolkit,
            event_tx: event_channels.tx,
            event_rx: event_channels.rx,
            event_thread_cancelled: event_channels.cancelled,
            search_result_tx: search_channels.result_tx,
            results_rx: search_channels.results_rx,
            details_req_tx: details_channels.req_tx,
            details_res_tx: details_channels.res_tx,
            details_res_rx: details_channels.res_rx,
            tick_tx: utility_channels.tick_tx,
            tick_rx: utility_channels.tick_rx,
            net_err_tx: utility_channels.net_err_tx,
            net_err_rx: utility_channels.net_err_rx,
            preview_tx: utility_channels.preview_tx,
            preview_rx: utility_channels.preview_rx,
            add_tx: utility_channels.add_tx,
            add_rx: utility_channels.add_rx,
            index_notify_tx: utility_channels.index_notify_tx,
            index_notify_rx: utility_channels.index_notify_rx,
            pkgb_req_tx: utility_channels.pkgb_req_tx,
            pkgb_res_tx: utility_channels.pkgb_res_tx,
            pkgb_res_rx: utility_channels.pkgb_res_rx,
            pkgb_check_req_tx: utility_channels.pkgb_check_req_tx,
            pkgb_check_res_rx: utility_channels.pkgb_check_res_rx,
            comments_req_tx: utility_channels.comments_req_tx,
            comments_res_tx: utility_channels.comments_res_tx,
            comments_res_rx: utility_channels.comments_res_rx,
            status_tx: utility_channels.status_tx,
            status_rx: utility_channels.status_rx,
            news_tx: utility_channels.news_tx,
            news_rx: utility_channels.news_rx,
            news_feed_tx: utility_channels.news_feed_tx,
            news_feed_rx: utility_channels.news_feed_rx,
            news_incremental_tx: utility_channels.news_incremental_tx,
            news_incremental_rx: utility_channels.news_incremental_rx,
            news_content_req_tx: utility_channels.news_content_req_tx,
            news_content_res_rx: utility_channels.news_content_res_rx,
            updates_tx: utility_channels.updates_tx,
            updates_rx: utility_channels.updates_rx,
            announcement_tx: utility_channels.announcement_tx,
            announcement_rx: utility_channels.announcement_rx,
            deps_req_tx: preflight_channels.deps_req_tx,
            deps_res_tx: preflight_channels.deps_res_tx,
            deps_res_rx: preflight_channels.deps_res_rx,
            files_req_tx: preflight_channels.files_req_tx,
            files_res_tx: preflight_channels.files_res_tx,
            files_res_rx: preflight_channels.files_res_rx,
            services_req_tx: preflight_channels.services_req_tx,
            services_res_tx: preflight_channels.services_res_tx,
            services_res_rx: preflight_channels.services_res_rx,
            sandbox_req_tx: preflight_channels.sandbox_req_tx,
            sandbox_res_tx: preflight_channels.sandbox_res_tx,
            sandbox_res_rx: preflight_channels.sandbox_res_rx,
            summary_req_tx: preflight_channels.summary_req_tx,
            summary_res_tx: preflight_channels.summary_res_tx,
            summary_res_rx: preflight_channels.summary_res_rx,
            executor_req_tx: utility_channels.executor_req_tx,
            executor_res_rx: utility_channels.executor_res_rx,
            aur_vote_req_tx: utility_channels.aur_vote_req_tx,
            aur_vote_res_rx: utility_channels.aur_vote_res_rx,
            aur_vote_state_req_tx: utility_channels.aur_vote_state_req_tx,
            aur_vote_state_res_rx: utility_channels.aur_vote_state_res_rx,
            post_summary_req_tx: utility_channels.post_summary_req_tx,
            post_summary_res_rx: utility_channels.post_summary_res_rx,
            query_tx: search_channels.query_tx,
            pi_scan_request_tx: pi_scan_channels.request_tx,
            pi_scan_user_pause_tx: pi_scan_channels.user_pause_tx,
            pi_scan_cancel_tx: pi_scan_channels.cancel_tx,
            pi_scan_session_tx: pi_scan_channels.session_tx,
            pi_scan_shutdown_tx: pi_scan_channels.shutdown_tx,
            pi_scan_progress_rx: pi_scan_channels.progress_rx,
            pi_scan_result_rx: pi_scan_channels.result_rx,
            pi_scan_notice_rx: pi_scan_channels.notice_rx,
            pi_scan_transfer_completion_tx,
            pi_scan_transfer_completion_rx,
            pi_scan_runtime_enabled,
            pi_scan_runtime_options: current_pi_scan_options,
            pi_scan_setup_request_tx: setup_channels.request_tx,
            pi_scan_setup_event_rx: setup_channels.event_rx,
            pi_scan_setup_transfer_rx: setup_channels.transfer_rx,
            pi_scan_setup_timeout_rx: setup_channels.timeout_rx,
        })
    }
}

/// What: Spawn background worker for post-summary computation.
///
/// Inputs:
/// - `req_rx`: Channel receiver for post-summary requests (items, result, `pacman.log` delta)
/// - `res_tx`: Channel sender for post-summary results
///
/// Details:
/// - Runs `compute_post_summary` in a blocking task to avoid blocking the UI
fn spawn_post_summary_worker(
    mut req_rx: mpsc::UnboundedReceiver<crate::logic::summary::PostSummaryRequest>,
    res_tx: mpsc::UnboundedSender<crate::logic::summary::PostSummaryData>,
) {
    tokio::spawn(async move {
        while let Some(request) = req_rx.recv().await {
            let res_tx = res_tx.clone();
            tokio::task::spawn_blocking(move || {
                let data = crate::logic::compute_post_summary(&request);
                let _ = res_tx.send(data);
            });
        }
    });
}
