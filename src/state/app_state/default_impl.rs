//! Default implementation for `AppState`.

use std::collections::HashMap;

use super::AppState;
use super::defaults;
use super::defaults_cache;

impl Default for AppState {
    /// What: Construct a default, empty [`AppState`] with initialized paths, selection states, and timers.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - Returns an `AppState` instance with sensible defaults for all fields.
    ///
    /// Details:
    /// - Delegates initialization to helper functions that group related fields logically.
    /// - Initializes paths for persisted data (recent searches, cache, news, install list, etc.) under the configured lists directory.
    /// - Sets selection indices to zero, result buffers to empty, and UI flags to default visibility states.
    /// - All repository filters default to showing everything.
    /// - Initializes timers, scroll positions, and modal states to their default values.
    #[allow(clippy::too_many_lines)] // Function has 652 lines - initializes large AppState struct with many fields, delegating to helper functions for logical grouping; refactoring would reduce readability
    fn default() -> Self {
        let (
            recent_path,
            cache_path,
            news_read_path,
            news_read_ids_path,
            install_path,
            official_index_path,
            deps_cache_path,
            files_cache_path,
            services_cache_path,
            announcement_read_path,
            news_recent_path,
            news_bookmarks_path,
        ) = defaults::default_paths();
        let news_feed_path = crate::theme::lists_dir().join("news_feed.json");
        let news_content_cache_path = crate::theme::lists_dir().join("news_content_cache.json");
        let news_seen_pkg_versions_path =
            crate::theme::lists_dir().join("news_seen_pkg_updates.json");
        let news_seen_aur_comments_path =
            crate::theme::lists_dir().join("news_seen_aur_comments.json");
        let news_seen_pkg_versions: HashMap<String, String> =
            std::fs::read_to_string(&news_seen_pkg_versions_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
        let news_seen_aur_comments: HashMap<String, String> =
            std::fs::read_to_string(&news_seen_aur_comments_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
        let aur_vote_state_path = crate::theme::lists_dir().join("aur_vote_state.json");
        let aur_vote_state_by_pkgbase: HashMap<String, crate::state::app_state::AurVoteStateUi> =
            std::fs::read_to_string(&aur_vote_state_path)
                .ok()
                .and_then(|s| serde_json::from_str::<HashMap<String, bool>>(&s).ok())
                .map(|persisted| {
                    persisted
                        .into_iter()
                        .map(|(pkgbase, voted)| {
                            let state = if voted {
                                crate::state::app_state::AurVoteStateUi::Voted
                            } else {
                                crate::state::app_state::AurVoteStateUi::NotVoted
                            };
                            (pkgbase, state)
                        })
                        .collect()
                })
                .unwrap_or_default();

        // Load last startup timestamp and save current timestamp
        let last_startup_path = crate::theme::lists_dir().join("last_startup.txt");
        let last_startup_timestamp = std::fs::read_to_string(&last_startup_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        // Save current timestamp for next startup
        let current_timestamp = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d:%H%M%S")
            .to_string();
        let _ = std::fs::write(&last_startup_path, &current_timestamp);
        tracing::info!(
            previous = ?last_startup_timestamp,
            current = %current_timestamp,
            "startup timestamp tracking"
        );

        let (
            results_filter_show_aur,
            results_filter_show_core,
            results_filter_show_extra,
            results_filter_show_multilib,
            results_filter_show_eos,
            results_filter_show_cachyos,
            results_filter_show_artix,
            results_filter_show_artix_omniverse,
            results_filter_show_artix_universe,
            results_filter_show_artix_lib32,
            results_filter_show_artix_galaxy,
            results_filter_show_artix_world,
            results_filter_show_artix_system,
            results_filter_show_blackarch,
            results_filter_show_manjaro,
            filter_rects,
        ) = defaults::default_filters();
        let [
            results_filter_aur_rect,
            results_filter_core_rect,
            results_filter_extra_rect,
            results_filter_multilib_rect,
            results_filter_eos_rect,
            results_filter_cachyos_rect,
            results_filter_artix_rect,
            results_filter_artix_omniverse_rect,
            results_filter_artix_universe_rect,
            results_filter_artix_lib32_rect,
            results_filter_artix_galaxy_rect,
            results_filter_artix_world_rect,
            results_filter_artix_system_rect,
            results_filter_blackarch_rect,
            results_filter_manjaro_rect,
        ] = filter_rects;

        let (
            input,
            results,
            all_results,
            results_backup_for_toggle,
            selected,
            details,
            list_state,
            modal,
            previous_modal,
            dry_run,
            focus,
            last_input_change,
            last_saved_value,
            latest_query_id,
            next_query_id,
            search_cache_query,
            search_cache_fuzzy,
            search_cache_results,
        ) = defaults::default_search_state();

        let app_mode = defaults::default_app_mode();

        let (
            news_items,
            news_results,
            news_loading,
            news_ready,
            news_selected,
            news_list_state,
            news_search_input,
            news_search_caret,
            news_search_select_anchor,
            news_recent,
            news_recent_path,
            news_recent_dirty,
            news_filter_show_arch_news,
            news_filter_show_advisories,
            news_filter_show_pkg_updates,
            news_filter_show_aur_updates,
            news_filter_show_aur_comments,
            news_filter_installed_only,
            news_filter_read_status,
            news_filter_arch_rect,
            news_filter_advisory_rect,
            news_filter_installed_rect,
            news_filter_updates_rect,
            news_filter_aur_updates_rect,
            news_filter_aur_comments_rect,
            news_filter_read_rect,
            news_max_age_days,
            show_news_history_pane,
            show_news_bookmarks_pane,
            news_sort_mode,
            news_bookmarks,
            news_bookmarks_path,
            news_bookmarks_dirty,
            news_content_cache,
            news_content_cache_path,
            news_content_cache_dirty,
            news_content,
            news_content_loading,
            news_content_loading_since,
            news_content_debounce_timer,
            news_content_scroll,
            news_history_pending,
            news_history_pending_at,
            news_history_last_saved,
        ) = defaults::default_news_feed_state(
            news_recent_path,
            news_bookmarks_path,
            &news_feed_path,
            news_content_cache_path,
        );

        let (recent, history_state, recent_path, recent_dirty) =
            defaults::default_recent_state(recent_path);

        let (details_cache, cache_path, cache_dirty) =
            defaults::default_details_cache_state(cache_path);

        let (news_read_urls, news_read_path, news_read_dirty) =
            defaults::default_news_state(news_read_path);

        let (news_read_ids, news_read_ids_path, news_read_ids_dirty) =
            defaults::default_news_read_ids_state(news_read_ids_path);

        let (announcements_read_ids, announcement_read_path, announcement_dirty) =
            defaults::default_announcement_state(announcement_read_path);

        let (
            install_list,
            install_state,
            remove_list,
            remove_state,
            downgrade_list,
            downgrade_state,
            install_path,
            install_dirty,
            last_install_change,
            install_list_names,
            remove_list_names,
            downgrade_list_names,
        ) = defaults::default_install_lists_state(install_path);

        let (show_recent_pane, show_install_pane, show_keybinds_footer, pane_find) =
            defaults::default_ui_visibility_state();

        let (search_normal_mode, fuzzy_search_enabled, search_caret, search_select_anchor) =
            defaults::default_search_input_state();

        let (official_index_path, loading_index, details_focus) =
            defaults::default_index_state(official_index_path);

        let (scroll_moves, ring_resume_at, need_ring_prefetch) =
            defaults::default_scroll_prefetch_state();

        let (
            url_button_rect,
            vt_url_rect,
            install_import_rect,
            install_export_rect,
            arch_status_text,
            arch_status_rect,
            arch_status_color,
            updates_count,
            updates_list,
            updates_button_rect,
            news_button_rect,
            updates_loading,
            updates_last_check_authoritative,
            refresh_updates,
            pending_updates_modal,
            faillock_locked,
            faillock_lockout_until,
            faillock_remaining_minutes,
        ) = defaults::default_clickable_rects_state();

        let (
            pkgb_button_rect,
            pkgb_check_button_rect,
            pkgb_reload_button_rect,
            pkgb_visible,
            pkgb_text,
            pkgb_package_name,
            pkgb_reload_requested_at,
            pkgb_reload_requested_for,
            pkgb_scroll,
            pkgb_section_cycle,
            pkgb_rect,
            pkgb_run_checks_button_rect,
            pkgb_check_status,
            pkgb_check_findings,
            pkgb_check_raw_results,
            pkgb_check_missing_tools,
            pkgb_check_show_raw_output,
            pkgb_check_scroll,
            pkgb_check_raw_scroll,
            pkgb_check_last_package_name,
            pkgb_check_last_run_at,
            pkgb_check_last_error,
        ) = defaults::default_pkgbuild_state();

        let (
            comments_button_rect,
            comments_visible,
            comments,
            comments_package_name,
            comments_fetched_at,
            comments_scroll,
            comments_rect,
            comments_loading,
            comments_error,
            comments_urls,
            comments_authors,
            comments_dates,
        ) = defaults::default_comments_state();

        let (toast_message, toast_expires_at) = defaults::default_toast_state();

        let (
            layout_left_pct,
            layout_center_pct,
            layout_right_pct,
            keymap,
            locale,
            translations,
            translations_fallback,
            main_pane_order,
            vertical_layout_limits,
        ) = defaults::default_settings_state();

        let (
            results_rect,
            details_rect,
            details_scroll,
            recent_rect,
            install_rect,
            downgrade_rect,
            mouse_disabled_in_details,
            last_mouse_pos,
            mouse_capture_enabled,
        ) = defaults::default_mouse_hit_test_state();

        let (
            news_rect,
            news_list_rect,
            announcement_rect,
            announcement_urls,
            pending_announcements,
            pending_news,
            pending_startup_setup_steps,
            trigger_startup_news_fetch,
            updates_modal_rect,
            optional_deps_wizard_rect,
            optional_deps_modal_rect,
            system_update_modal_rect,
            repositories_modal_rect,
            ssh_setup_copy_key_rect,
            updates_modal_content_rect,
            help_scroll,
            help_rect,
            preflight_tab_rects,
            preflight_content_rect,
        ) = defaults::default_modal_rects_state();

        let (
            sort_mode,
            sort_menu_open,
            sort_button_rect,
            news_age_button_rect,
            sort_menu_rect,
            sort_menu_auto_close_at,
            options_menu_open,
            options_button_rect,
            options_menu_rect,
            panels_menu_open,
            panels_button_rect,
            panels_menu_rect,
            config_menu_open,
            artix_filter_menu_open,
            artix_filter_menu_rect,
            custom_repos_filter_menu_open,
            custom_repos_filter_menu_rect,
            config_button_rect,
            config_menu_rect,
            collapsed_menu_open,
            collapsed_menu_button_rect,
            collapsed_menu_rect,
            sort_cache_repo_name,
            sort_cache_aur_popularity,
            sort_cache_signature,
        ) = defaults::default_sorting_menus_state();

        let (installed_only_mode, right_pane_focus, package_marker) =
            defaults::default_results_mode_state();

        let (
            refresh_installed_until,
            next_installed_refresh_at,
            pending_install_names,
            pending_remove_names,
        ) = defaults_cache::default_cache_refresh_state();

        let (
            install_list_deps,
            remove_preflight_summary,
            remove_cascade_mode,
            deps_resolving,
            deps_cache_path,
            deps_cache_dirty,
        ) = defaults_cache::default_deps_cache_state(deps_cache_path);

        let (install_list_files, files_resolving, files_cache_path, files_cache_dirty) =
            defaults_cache::default_files_cache_state(files_cache_path);

        let (
            install_list_services,
            services_resolving,
            services_cache_path,
            services_cache_dirty,
            service_resolve_now,
            active_service_request,
            next_service_request_id,
            services_pending_signature,
            pending_service_plan,
        ) = defaults_cache::default_services_cache_state(services_cache_path);

        let (install_list_sandbox, sandbox_resolving, sandbox_cache_path, sandbox_cache_dirty) =
            defaults_cache::default_sandbox_cache_state();

        let (
            preflight_summary_items,
            preflight_deps_items,
            preflight_files_items,
            preflight_services_items,
            preflight_sandbox_items,
            preflight_summary_resolving,
            preflight_deps_resolving,
            preflight_files_resolving,
            preflight_services_resolving,
            preflight_sandbox_resolving,
            last_logged_preflight_deps_state,
            preflight_cancelled,
        ) = defaults_cache::default_preflight_state();

        Self {
            app_mode,
            config_editor_state: Box::new(crate::state::ConfigEditorState::load_persisted()),
            pi_scan: Box::new(crate::state::PiScanWorkspaceState::default()),
            input,
            results,
            all_results,
            results_backup_for_toggle,
            selected,
            details,
            list_state,
            modal,
            previous_modal,
            dry_run,
            recent,
            history_state,
            focus,
            last_input_change,
            last_saved_value,
            recent_path,
            recent_dirty,
            latest_query_id,
            next_query_id,
            search_cache_query,
            search_cache_fuzzy,
            search_cache_results,
            details_cache,
            cache_path,
            cache_dirty,
            news_read_urls,
            news_read_path,
            news_read_dirty,
            news_read_ids,
            news_read_ids_path,
            news_read_ids_dirty,
            news_items,
            news_results,
            news_loading,
            news_ready,
            news_selected,
            news_list_state,
            news_search_input,
            news_search_caret,
            news_search_select_anchor,
            news_recent,
            news_recent_path,
            news_recent_dirty,
            news_filter_show_arch_news,
            news_filter_show_advisories,
            news_filter_show_pkg_updates,
            news_filter_show_aur_updates,
            news_filter_show_aur_comments,
            news_filter_installed_only,
            news_filter_read_status,
            news_filter_arch_rect,
            news_filter_advisory_rect,
            news_filter_installed_rect,
            news_filter_updates_rect,
            news_filter_aur_updates_rect,
            news_filter_aur_comments_rect,
            news_filter_read_rect,
            news_max_age_days,
            show_news_history_pane,
            show_news_bookmarks_pane,
            news_sort_mode,
            news_bookmarks,
            news_bookmarks_path,
            news_bookmarks_dirty,
            news_content_cache,
            news_content_cache_path,
            news_content_cache_dirty,
            news_content,
            news_content_loading,
            news_content_loading_since,
            news_content_debounce_timer,
            news_content_scroll,
            news_feed_path,
            news_seen_pkg_versions,
            news_seen_pkg_versions_path,
            news_seen_pkg_versions_dirty: false,
            news_seen_aur_comments,
            news_seen_aur_comments_path,
            news_seen_aur_comments_dirty: false,
            news_history_pending,
            news_history_pending_at,
            news_history_last_saved,
            announcements_read_ids,
            announcement_read_path,
            announcement_dirty,
            last_startup_timestamp,
            last_startup_path,
            install_list,
            install_state,
            remove_list,
            remove_state,
            downgrade_list,
            downgrade_state,
            install_path,
            install_dirty,
            last_install_change,
            install_list_names,
            remove_list_names,
            downgrade_list_names,
            show_recent_pane,
            show_install_pane,
            show_keybinds_footer,
            pane_find,
            search_normal_mode,
            fuzzy_search_enabled,
            search_caret,
            search_select_anchor,
            official_index_path,
            loading_index,
            details_focus,
            scroll_moves,
            ring_resume_at,
            need_ring_prefetch,
            url_button_rect,
            vt_url_rect,
            install_import_rect,
            install_export_rect,
            arch_status_text,
            arch_status_rect,
            arch_status_color,
            updates_count,
            updates_list,
            updates_button_rect,
            news_button_rect,
            updates_loading,
            updates_last_check_authoritative,
            refresh_updates,
            pending_updates_modal,
            faillock_locked,
            faillock_lockout_until,
            faillock_remaining_minutes,
            pkgb_button_rect,
            pkgb_check_button_rect,
            pkgb_reload_button_rect,
            pkgb_visible,
            pkgb_text,
            pkgb_package_name,
            pkgb_reload_requested_at,
            pkgb_reload_requested_for,
            pkgb_scroll,
            pkgb_section_cycle,
            pkgb_rect,
            pkgb_run_checks_button_rect,
            pkgb_check_status,
            pkgb_check_findings,
            pkgb_check_raw_results,
            pkgb_check_missing_tools,
            pkgb_check_show_raw_output,
            pkgb_check_scroll,
            pkgb_check_raw_scroll,
            pkgb_check_last_package_name,
            pkgb_check_last_run_at,
            pkgb_check_last_error,
            comments_button_rect,
            comments_visible,
            comments,
            comments_package_name,
            comments_fetched_at,
            comments_scroll,
            comments_rect,
            comments_loading,
            comments_error,
            comments_urls,
            comments_authors,
            comments_dates,
            toast_message,
            toast_expires_at,
            executor_running: false,
            hidden_operation_modal: None,
            hidden_operation_repo_follow_ups: None,
            last_operation_success: None,
            active_transaction: None,
            last_transaction: None,
            next_transaction_id: 1,
            current_run_transaction_id: None,
            pending_service_restart_units: None,
            service_restart_return: None,
            service_restart_too_small: false,
            password_prompt_faillock_checked: false,
            password_prompt_faillock_warning: None,
            displayed_query_id: 0,
            exit_confirm_deadline: None,
            preflight_conflict_confirm_deadline: None,
            executor_install_sync_retry_eligible: false,
            pending_install_sync_refresh: None,
            layout_left_pct,
            layout_center_pct,
            layout_right_pct,
            main_pane_order,
            vertical_layout_limits,
            keymap,
            locale,
            translations,
            translations_fallback,
            results_rect,
            details_rect,
            details_scroll,
            recent_rect,
            install_rect,
            downgrade_rect,
            mouse_disabled_in_details,
            last_mouse_pos,
            mouse_capture_enabled,
            news_rect,
            news_list_rect,
            announcement_rect,
            announcement_urls,
            pending_announcements,
            pending_news,
            pending_startup_setup_steps,
            trigger_startup_news_fetch,
            long_run_auth_preflight_warned: false,
            updates_modal_rect,
            optional_deps_wizard_rect,
            optional_deps_modal_rect,
            system_update_modal_rect,
            repositories_modal_rect,
            ssh_setup_copy_key_rect,
            updates_modal_content_rect,
            updates_modal_entry_line_starts: Vec::new(),
            updates_modal_total_lines: 0,
            updates_modal_pending_g_at: None,
            help_scroll,
            help_rect,
            preflight_tab_rects,
            preflight_content_rect,
            sort_mode,
            installed_packages_mode: crate::state::types::InstalledPackagesMode::default(),
            sort_menu_open,
            sort_button_rect,
            news_age_button_rect,
            sort_menu_rect,
            sort_menu_auto_close_at,
            sort_cache_repo_name,
            sort_cache_aur_popularity,
            sort_cache_signature,
            options_menu_open,
            options_button_rect,
            options_menu_rect,
            panels_menu_open,
            panels_button_rect,
            panels_menu_rect,
            config_menu_open,
            artix_filter_menu_open,
            artix_filter_menu_rect,
            custom_repos_filter_menu_open,
            custom_repos_filter_menu_rect,
            config_button_rect,
            config_menu_rect,
            collapsed_menu_open,
            collapsed_menu_button_rect,
            collapsed_menu_rect,
            installed_only_mode,
            right_pane_focus,
            package_marker,
            aur_search_offline: false,
            results_filter_show_aur,
            results_filter_show_core,
            results_filter_show_extra,
            results_filter_show_multilib,
            results_filter_show_eos,
            results_filter_show_cachyos,
            results_filter_show_artix,
            results_filter_show_artix_omniverse,
            results_filter_show_artix_universe,
            results_filter_show_artix_lib32,
            results_filter_show_artix_galaxy,
            results_filter_show_artix_world,
            results_filter_show_artix_system,
            results_filter_show_blackarch,
            results_filter_show_manjaro,
            repo_results_filter_by_name: HashMap::new(),
            results_filter_dynamic: HashMap::new(),
            results_filter_aur_rect,
            results_filter_core_rect,
            results_filter_extra_rect,
            results_filter_multilib_rect,
            results_filter_eos_rect,
            results_filter_cachyos_rect,
            results_filter_artix_rect,
            results_filter_artix_omniverse_rect,
            results_filter_artix_universe_rect,
            results_filter_artix_lib32_rect,
            results_filter_artix_galaxy_rect,
            results_filter_artix_world_rect,
            results_filter_artix_system_rect,
            results_filter_blackarch_rect,
            results_filter_manjaro_rect,
            results_filter_custom_repos_rect: None,
            fuzzy_indicator_rect: None,
            refresh_installed_until,
            next_installed_refresh_at,
            pending_install_names,
            pending_remove_names,
            install_list_deps,
            remove_preflight_summary,
            remove_cascade_mode,
            deps_resolving,
            deps_requests_in_flight: 0,
            deps_cache_path,
            deps_cache_dirty,
            install_list_files,
            files_resolving,
            files_cache_path,
            files_cache_dirty,
            install_list_services,
            services_resolving,
            services_cache_path,
            services_cache_dirty,
            service_resolve_now,
            active_service_request,
            next_service_request_id,
            services_pending_signature,
            pending_service_plan,
            install_list_sandbox,
            sandbox_resolving,
            sandbox_cache_path,
            sandbox_cache_dirty,
            preflight_summary_items,
            preflight_deps_items,
            preflight_files_items,
            preflight_services_items,
            preflight_sandbox_items,
            preflight_summary_resolving,
            preflight_deps_resolving,
            preflight_files_resolving,
            preflight_services_resolving,
            preflight_sandbox_resolving,
            last_logged_preflight_deps_state,
            preflight_cancelled,
            pending_aur_vote_intent: None,
            pending_aur_vote_request: None,
            aur_vote_state_by_pkgbase,
            aur_vote_state_path,
            aur_vote_state_dirty: false,
            aur_vote_state_lookup_supported: true,
            pending_aur_vote_state_request: None,
            pending_executor_request: None,
            pending_exec_header_chips: None,
            pending_post_summary_items: None,
            pending_custom_command: None,
            pending_update_commands: None,
            pending_mirror_defaults: None,
            pending_repo_apply_commands: None,
            pending_repo_apply_summary: None,
            pending_repo_apply_overlap_check: None,
            pending_repositories_modal_resume: None,
            pending_foreign_migrate_commands: None,
            pending_foreign_migrate_summary: None,
            skip_aur_repo_dup_warning_once: false,
            pending_aur_update_command: None,
            pending_executor_password: None,
            pending_file_sync_result: None,
            pending_aur_ssh_help_check_result: None,
            aur_ssh_help_ready: None,
        }
    }
}
