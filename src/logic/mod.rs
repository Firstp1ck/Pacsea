//! Core non-UI logic split into modular submodules.

pub mod aur_official_catalog_dup;
pub mod deps;
pub mod distro;
pub mod doas_persist_setup;
pub mod faillock;
pub mod files;
pub mod filter;
pub mod gating;
pub mod lists;
pub mod long_run_auth;
/// Country names and codes shared by mirror tools and configuration.
pub(crate) mod mirror_countries;
pub mod password;
pub mod pi_scan;
pub mod pkgbuild_checks;
pub mod prefetch;
pub mod preflight;
pub mod privilege;
pub mod query;
pub mod repos;
pub mod sandbox;
pub mod selection;
pub mod services;
pub mod sort;
pub mod ssh_setup;
pub mod sudo_timestamp_setup;
pub mod summary;
pub mod transaction_log;

// Re-export public APIs to preserve existing import paths (crate::logic::...)
pub use aur_official_catalog_dup::aur_pkgnames_also_in_official_catalog;
pub use filter::apply_filters_and_sort_preserve_selection;
pub use gating::{is_allowed, set_allowed_only_selected, set_allowed_ring};
pub use lists::{add_to_downgrade_list, add_to_install_list, add_to_remove_list};
pub use pkgbuild_checks::{
    clear_stale_pkgbuild_checks_for_selection, pkgbuild_check_response_matches_selection,
};
pub use prefetch::ring_prefetch_from_selected;
pub use query::{results_match_query, send_query};
pub use selection::move_sel_cached;
pub use services::resolve_service_impacts;
pub use sort::{invalidate_sort_caches, sort_results_preserve_selection};
pub use summary::compute_post_summary;
