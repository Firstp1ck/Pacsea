use ratatui::{Frame, prelude::Rect, widgets::Clear};
use std::convert::AsRef;

use crate::i18n;
use crate::state::{AppState, PreflightAction};

/// Footer rendering for preflight modal.
mod footer;
/// Header rendering for preflight modal.
mod header;
/// Helper utilities for preflight modal rendering.
mod helpers;
/// Tab rendering modules for preflight modal.
mod tabs;

use footer::render_footer;
use header::render_tab_header;
use helpers::{extract, layout, scroll, sync, tabs as tab_helpers, widget};

use ratatui::text::Line;

use crate::theme::theme;
use crate::ui::modals::preflight_accent::preflight_modal_border_color;

/// What: Sync all preflight data from app cache to modal state.
///
/// Inputs:
/// - `app`: Application state
/// - `fields`: Preflight fields extracted from modal
///
/// Output:
/// - Updates modal state with synced data.
fn sync_preflight_data(app: &AppState, fields: &mut extract::PreflightFields) {
    sync::sync_dependencies(
        app,
        fields.items,
        *fields.action,
        *fields.tab,
        fields.dependency_info,
        fields.dep_selected,
    );
    sync::sync_files(
        app,
        fields.items,
        *fields.tab,
        fields.file_info,
        fields.file_selected,
    );
    sync::sync_services(
        app,
        fields.items,
        *fields.action,
        fields.service_info,
        fields.service_selected,
        fields.services_loaded,
    );
    sync::sync_sandbox(
        app,
        fields.items,
        *fields.action,
        *fields.tab,
        fields.sandbox_info,
        fields.sandbox_loaded,
    );
}

/// What: Build content lines for preflight modal.
///
/// Inputs:
/// - `app`: Application state
/// - `fields`: Preflight fields
/// - `content_rect`: Content area rectangle
///
/// Output:
/// - Vector of lines to render.
fn build_preflight_content_lines(
    app: &mut AppState,
    fields: &mut extract::PreflightFields,
    content_rect: Rect,
) -> Vec<Line<'static>> {
    let mut ctx = header::TabHeaderContext {
        app,
        content_rect,
        current_tab: *fields.tab,
        header_chips: fields.header_chips,
        action: *fields.action,
        items: fields.items,
        summary: fields.summary.as_ref().map(AsRef::as_ref),
        file_info: fields.file_info,
        services_loaded: *fields.services_loaded,
        sandbox_info: fields.sandbox_info,
        sandbox_loaded: *fields.sandbox_loaded,
    };
    let (header_chips_line, tab_header_line) = render_tab_header(&mut ctx);
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(header_chips_line);
    lines.push(tab_header_line);
    lines.push(Line::from(""));
    let tab_lines = tab_helpers::render_tab_content(
        app,
        *fields.tab,
        fields.items,
        *fields.action,
        fields.summary.as_ref().map(AsRef::as_ref),
        fields.header_chips,
        fields.dependency_info,
        fields.dep_selected,
        fields.dep_tree_expanded,
        fields.deps_error.as_ref(),
        fields.file_info,
        fields.file_selected,
        fields.file_tree_expanded,
        fields.files_error.as_ref(),
        fields.service_info,
        fields.service_selected,
        *fields.services_loaded,
        fields.services_error.as_ref(),
        fields.sandbox_info,
        fields.sandbox_selected,
        fields.sandbox_tree_expanded,
        *fields.sandbox_loaded,
        fields.sandbox_error.as_ref(),
        fields.selected_optdepends,
        *fields.cascade_mode,
        content_rect,
    );
    lines.extend(tab_lines);
    lines
}

/// What: Build the preflight modal title naming the packages being acted on.
///
/// Inputs:
/// - `app`: Application state for translations.
/// - `action`: Install, remove or downgrade.
/// - `items`: Packages under review, in queue order.
/// - `is_installed`: Lookup that reports whether a package name is installed.
///
/// Output:
/// - For example ` Preflight: Install — acl (reinstall) ` or
///   ` Preflight: Remove — vim +2 more `; just the action title when `items` is empty.
///
/// Details:
/// - B.2: Enter on a highlighted row can act on a package the user did not expect, so the
///   title names the target. "(reinstall)" is added only for installs where every item is
///   already installed; a mixed list is not marked.
fn preflight_title(
    app: &AppState,
    action: PreflightAction,
    items: &[crate::state::PackageItem],
    is_installed: impl Fn(&str) -> bool,
) -> String {
    let base = match action {
        PreflightAction::Install => i18n::t(app, "app.modals.preflight.title_install"),
        PreflightAction::Remove => i18n::t(app, "app.modals.preflight.title_remove"),
        PreflightAction::Downgrade => i18n::t(app, "app.modals.preflight.title_downgrade"),
        PreflightAction::RestartServices => {
            i18n::t(app, "app.modals.preflight_exec.title_restart_services")
        }
    };
    let Some(first) = items.first() else {
        return base;
    };
    let mut target = if items.len() == 1 {
        first.name.clone()
    } else {
        i18n::t_fmt2(
            app,
            "app.modals.preflight.title_target_more",
            &first.name,
            items.len() - 1,
        )
    };
    if action == PreflightAction::Install && items.iter().all(|item| is_installed(&item.name)) {
        target.push(' ');
        target.push_str(&i18n::t(app, "app.modals.preflight.title_reinstall"));
    }
    format!("{} — {target} ", base.trim_end())
}

/// What: Render the preflight modal summarizing dependency/file checks before install/remove.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `area`: Full screen area used to center the modal
/// - `app`: Mutable application state (stores tab rects/content rects)
/// - `modal`: Mutable modal state containing all preflight data
///
/// Output:
/// - Draws the modal content for the chosen tab and updates cached data along with clickable rects.
///
/// Details:
/// - Lazily resolves dependencies/files when first accessed, lays out tab headers, records tab
///   rectangles for mouse navigation, and tailors summaries per tab with theming cues.
pub fn render_preflight(
    f: &mut Frame,
    area: Rect,
    app: &mut AppState,
    modal: &mut crate::state::Modal,
) {
    let render_start = std::time::Instant::now();
    let Some(mut fields) = extract::extract_preflight_fields(modal) else {
        return;
    };

    let th = theme();
    if tracing::enabled!(tracing::Level::TRACE) {
        tracing::trace!(
            "[UI] render_preflight START: tab={:?}, items={}, deps={}, files={}, services={}, sandbox={}, cache_deps={}, cache_files={}",
            fields.tab,
            fields.items.len(),
            fields.dependency_info.len(),
            fields.file_info.len(),
            fields.service_info.len(),
            fields.sandbox_info.len(),
            app.install_list_deps.len(),
            app.install_list_files.len()
        );
    }

    sync_preflight_data(app, &mut fields);

    if tracing::enabled!(tracing::Level::TRACE) {
        tracing::trace!(
            "[UI] render_preflight AFTER SYNC: tab={:?}, deps={}, files={}, cache_deps={}, cache_files={}, resolving_deps={}, resolving_files={}",
            fields.tab,
            fields.dependency_info.len(),
            fields.file_info.len(),
            app.install_list_deps.len(),
            app.install_list_files.len(),
            app.preflight_deps_resolving || app.deps_resolving,
            app.preflight_files_resolving || app.files_resolving
        );
    }

    let (rect, content_rect, keybinds_rect) = layout::calculate_modal_layout(area);
    f.render_widget(Clear, rect);

    let title = preflight_title(
        app,
        *fields.action,
        fields.items,
        crate::index::is_installed,
    );
    let border_color = preflight_modal_border_color(*fields.action, &th);
    let bg_color = th.crust;

    let lines = build_preflight_content_lines(app, &mut fields, content_rect);
    let scroll_offset = scroll::calculate_scroll_offset(app, *fields.tab);

    let content_widget = widget::ParagraphBuilder::new()
        .with_lines(lines)
        .with_title(title)
        .with_scroll(scroll_offset)
        .with_text_color(th.text)
        .with_bg_color(bg_color)
        .with_border_color(border_color)
        .build();
    f.render_widget(content_widget, content_rect);

    render_footer(
        f,
        app,
        fields.items,
        *fields.action,
        *fields.tab,
        content_rect,
        keybinds_rect,
        bg_color,
        border_color,
    );

    let render_duration = render_start.elapsed();
    if render_duration.as_millis() > 50 {
        tracing::warn!("[UI] render_preflight took {:?} (slow!)", render_duration);
    } else if tracing::enabled!(tracing::Level::TRACE) {
        tracing::trace!("[UI] render_preflight completed in {:?}", render_duration);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What: Build an app state with the shipped English translations.
    ///
    /// Inputs:
    /// - None.
    ///
    /// Output:
    /// - `AppState` whose translations come from `config/locales/en-US.yml`.
    ///
    /// Details:
    /// - Keeps title assertions tied to the real shipped strings.
    fn english_app() -> AppState {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file("en-US", &dir).expect("load en-US locale");
        AppState {
            translations: translations.clone(),
            translations_fallback: translations,
            ..AppState::default()
        }
    }

    /// What: Build a minimal official package item with the given name.
    ///
    /// Inputs:
    /// - `name`: Package name.
    ///
    /// Output:
    /// - `PackageItem` from the `extra` repository.
    ///
    /// Details:
    /// - Only the name matters for the title.
    fn pkg(name: &str) -> crate::state::PackageItem {
        crate::state::PackageItem {
            name: name.to_string(),
            version: "1.0".to_string(),
            description: String::new(),
            source: crate::state::Source::Official {
                repo: "extra".to_string(),
                arch: "x86_64".to_string(),
            },
            popularity: None,
            out_of_date: None,
            orphaned: false,
        }
    }

    #[test]
    /// What: The preflight title names one package and marks a reinstall.
    ///
    /// Inputs:
    /// - Install of `acl` while `acl` is installed; install of `ripgrep` while it is not.
    ///
    /// Output:
    /// - ` Preflight: Install — acl (reinstall) ` and ` Preflight: Install — ripgrep `.
    ///
    /// Details:
    /// - B.2: Enter on an empty query opened a reinstall of `acl` without naming it.
    fn preflight_title_names_single_target_and_reinstall() {
        let app = english_app();
        let installed = |name: &str| name == "acl";
        assert_eq!(
            preflight_title(&app, PreflightAction::Install, &[pkg("acl")], installed),
            " Preflight: Install — acl (reinstall) "
        );
        assert_eq!(
            preflight_title(&app, PreflightAction::Install, &[pkg("ripgrep")], installed),
            " Preflight: Install — ripgrep "
        );
    }

    #[test]
    /// What: The preflight title summarises several packages as "first +N more".
    ///
    /// Inputs:
    /// - Removal of three installed packages; install of a mixed list.
    ///
    /// Output:
    /// - ` Preflight: Remove — vim +2 more ` (removals are never marked reinstall) and
    ///   ` Preflight: Install — acl +1 more ` (mixed list, no reinstall mark).
    ///
    /// Details:
    /// - B.2 title format for multi-package actions.
    fn preflight_title_summarises_multiple_targets() {
        let app = english_app();
        let all_installed = |_: &str| true;
        assert_eq!(
            preflight_title(
                &app,
                PreflightAction::Remove,
                &[pkg("vim"), pkg("nano"), pkg("ed")],
                all_installed,
            ),
            " Preflight: Remove — vim +2 more "
        );
        assert_eq!(
            preflight_title(
                &app,
                PreflightAction::Install,
                &[pkg("acl"), pkg("ripgrep")],
                |name: &str| name == "acl",
            ),
            " Preflight: Install — acl +1 more "
        );
    }

    #[test]
    /// What: An empty item list keeps the plain action title.
    ///
    /// Inputs:
    /// - Downgrade with no items.
    ///
    /// Output:
    /// - ` Preflight: Downgrade `.
    ///
    /// Details:
    /// - Guards the fallback branch.
    fn preflight_title_without_items_is_plain() {
        let app = english_app();
        assert_eq!(
            preflight_title(&app, PreflightAction::Downgrade, &[], |_: &str| false),
            " Preflight: Downgrade "
        );
    }
}
