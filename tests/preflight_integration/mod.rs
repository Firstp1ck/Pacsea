//! Integration tests for preflight modal optimization features.
//!
//! Tests cover:
//! - Out-of-order data arrival (stages completing in different orders)
//! - Cancellation support (aborting work when modal closes)
//! - Caching and data synchronization
//! - Package operations and management
//! - Tab switching and state management
//! - Error handling and edge cases
//! - Persistence across tabs
//! - Conflict resolution
//! - Skip preflight setting functionality
//! - Auto-scrolling logs in `PreflightExec`
//! - Risk calculation and scoring

#![cfg(test)]

mod cache_sync;
mod caching;
mod conflicts;
mod edge_cases;
mod error_handling;
mod helpers;
mod package_operations;
mod persistence;
mod risk_calculation;
mod tab_switching;
