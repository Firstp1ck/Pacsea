use crate::i18n;
use crate::state::AppState;

use super::types::TitleI18nStrings;

/// What: Build `TitleI18nStrings` from `AppState`.
///
/// Inputs:
/// - `app`: Application state for i18n
///
/// Output: `TitleI18nStrings` containing all pre-computed i18n strings.
///
/// Details: Extracts all i18n strings needed for title rendering in one place. The AUR
/// filter label becomes "AUR offline" while `app.aur_search_offline` is set.
pub(super) fn build_title_i18n_strings(app: &AppState) -> TitleI18nStrings {
    TitleI18nStrings {
        results_title: i18n::t(app, "app.results.title"),
        sort_button: i18n::t(app, "app.results.buttons.sort"),
        options_button: i18n::t(app, "app.results.buttons.options"),
        panels_button: i18n::t(app, "app.results.buttons.panels"),
        config_button: i18n::t(app, "app.results.buttons.config_lists"),
        menu_button: i18n::t(app, "app.results.buttons.menu"),
        // B.13: the chip keeps an "offline" marker after the per-query toast is gone.
        filter_aur: if app.aur_search_offline {
            i18n::t(app, "app.results.filters.aur_offline")
        } else {
            i18n::t(app, "app.results.filters.aur")
        },
        filter_core: i18n::t(app, "app.results.filters.core"),
        filter_extra: i18n::t(app, "app.results.filters.extra"),
        filter_multilib: i18n::t(app, "app.results.filters.multilib"),
        filter_eos: i18n::t(app, "app.results.filters.eos"),
        filter_cachyos: i18n::t(app, "app.results.filters.cachyos"),
        filter_artix: i18n::t(app, "app.results.filters.artix"),
        filter_artix_omniverse: i18n::t(app, "app.results.filters.artix_omniverse"),
        filter_artix_universe: i18n::t(app, "app.results.filters.artix_universe"),
        filter_artix_lib32: i18n::t(app, "app.results.filters.artix_lib32"),
        filter_artix_galaxy: i18n::t(app, "app.results.filters.artix_galaxy"),
        filter_artix_world: i18n::t(app, "app.results.filters.artix_world"),
        filter_artix_system: i18n::t(app, "app.results.filters.artix_system"),
        filter_blackarch: i18n::t(app, "app.results.filters.blackarch"),
        filter_manjaro: i18n::t(app, "app.results.filters.manjaro"),
        filter_custom_repos: i18n::t(app, "app.results.filters.custom_repos"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// What: The AUR filter chip reads "AUR offline" while the last AUR request failed.
    ///
    /// Inputs:
    /// - English translations; `aur_search_offline` false, then true.
    ///
    /// Output:
    /// - `filter_aur` is `AUR`, then `AUR offline`.
    ///
    /// Details:
    /// - B.13: layout, click area and rendering all use `filter_aur`, so the chip grows with
    ///   the label.
    fn filter_aur_label_marks_offline() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file("en-US", &dir).expect("load en-US locale");
        let mut app = AppState {
            translations: translations.clone(),
            translations_fallback: translations,
            ..AppState::default()
        };
        assert_eq!(build_title_i18n_strings(&app).filter_aur, "AUR");
        app.aur_search_offline = true;
        assert_eq!(build_title_i18n_strings(&app).filter_aur, "AUR offline");
    }
}
