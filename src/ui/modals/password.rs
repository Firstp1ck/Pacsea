use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::state::{AppState, PackageItem, modal::PasswordPurpose};
use crate::theme::theme;

/// What: Render the password prompt modal for sudo authentication.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `app`: Application state for translations
/// - `area`: Full screen area used to center the modal
/// - `purpose`: Purpose of the password prompt
/// - `items`: Packages involved in the operation
/// - `input`: Current password input (masked)
/// - `error`: Optional error message
///
/// Output:
/// - Draws the password prompt dialog with masked input field.
///
/// Details:
/// - Shows purpose-specific message, package list, and masked password input.
/// - Displays error message if password was incorrect.
#[allow(clippy::many_single_char_names)]
pub fn render_password_prompt(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    purpose: PasswordPurpose,
    items: &[PackageItem],
    input: &str,
    error: Option<&str>,
) {
    let th = theme();
    let auth_mode = crate::logic::password::resolve_auth_mode(&crate::theme::settings());
    let show_fingerprint_hint = matches!(auth_mode, crate::logic::privilege::AuthMode::Prompt)
        && crate::logic::privilege::is_fingerprint_available();
    // Calculate required height based on content
    let base_height = 8u16; // heading + empty + password label + input + empty + error space + empty + instructions
    let package_lines = if items.is_empty() {
        0u16
    } else {
        // package label + packages (max 4 shown) + empty
        u16::try_from(items.len().min(4) + 2).unwrap_or(6)
    };
    let error_lines = if error.is_some() { 2u16 } else { 0u16 };
    // After a wrong password the error line already states the attempts left.
    let faillock_warning = if error.is_none() {
        app.password_prompt_faillock_warning
            .map(|warning| faillock_warning_text(app, warning))
    } else {
        None
    };
    let faillock_lines = if faillock_warning.is_some() {
        2u16
    } else {
        0u16
    };
    let fingerprint_hint_lines = if show_fingerprint_hint {
        2u16 // hint text + empty line
    } else {
        0u16
    };
    let required_height =
        base_height + package_lines + error_lines + faillock_lines + fingerprint_hint_lines;
    let h = area
        .height
        .saturating_sub(6)
        .min(required_height.clamp(8, 16));
    let w = area.width.saturating_sub(6).min(65);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);

    let mut lines: Vec<Line<'static>> = Vec::new();

    // Purpose-specific heading
    let heading = match purpose {
        PasswordPurpose::Install => {
            crate::i18n::t(app, "app.modals.password_prompt.heading_install")
        }
        PasswordPurpose::Remove => crate::i18n::t(app, "app.modals.password_prompt.heading_remove"),
        PasswordPurpose::Update => crate::i18n::t(app, "app.modals.password_prompt.heading_update"),
        PasswordPurpose::Downgrade => {
            crate::i18n::t(app, "app.modals.password_prompt.heading_downgrade")
        }
        PasswordPurpose::FileSync => {
            crate::i18n::t(app, "app.modals.password_prompt.heading_file_sync")
        }
        PasswordPurpose::RepoApply => {
            crate::i18n::t(app, "app.modals.password_prompt.heading_repo_apply")
        }
        PasswordPurpose::RepoForeignMigrate => crate::i18n::t(
            app,
            "app.modals.password_prompt.heading_repo_foreign_migrate",
        ),
        PasswordPurpose::RestartServices => {
            crate::i18n::t(app, "app.modals.password_prompt.heading_restart_services")
        }
    };
    lines.push(Line::from(Span::styled(
        heading,
        Style::default().fg(th.subtext1),
    )));
    lines.push(Line::from(""));

    // Show package list if available
    if !items.is_empty() {
        let package_label = if items.len() == 1 {
            crate::i18n::t(app, "app.modals.password_prompt.package_label_singular")
        } else {
            crate::i18n::t(app, "app.modals.password_prompt.package_label_plural")
        };
        lines.push(Line::from(Span::styled(
            package_label,
            Style::default().fg(th.subtext1),
        )));
        // Show max 4 packages to keep dialog compact
        for p in items.iter().take(4) {
            let p_name = &p.name;
            lines.push(Line::from(Span::styled(
                format!("  • {p_name}"),
                Style::default().fg(th.text),
            )));
        }
        if items.len() > 4 {
            let remaining = items.len() - 4;
            lines.push(Line::from(Span::styled(
                crate::i18n::t_fmt1(app, "app.modals.password_prompt.and_more", remaining),
                Style::default().fg(th.subtext1),
            )));
        }
        lines.push(Line::from(""));
    }

    // Password input field (masked)
    let masked_input = "*".repeat(input.chars().count());
    lines.push(Line::from(Span::styled(
        crate::i18n::t(app, "app.modals.password_prompt.password_label"),
        Style::default().fg(th.subtext1),
    )));
    lines.push(Line::from(Span::styled(
        format!("  {masked_input}_"),
        Style::default().fg(th.mauve).add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));

    // Error message if present
    if let Some(err) = error {
        lines.push(Line::from(Span::styled(
            format!("⚠ {err}"),
            Style::default().fg(th.red).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
    }

    if let Some(warning) = faillock_warning {
        lines.push(Line::from(Span::styled(
            format!("⚠ {warning}"),
            Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
    }

    // Fingerprint hint (only in Prompt mode when fingerprint is detected)
    if show_fingerprint_hint {
        lines.push(Line::from(Span::styled(
            crate::i18n::t(app, "app.modals.password_prompt.fingerprint_hint"),
            Style::default().fg(th.yellow),
        )));
        lines.push(Line::from(""));
    }

    // Instructions: Enter submits here, so the shared "Enter or Esc to close" hint misled (B.9).
    lines.push(Line::from(Span::styled(
        crate::i18n::t(app, "app.modals.password_prompt.submit_hint"),
        Style::default().fg(th.overlay1),
    )));

    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    "Password Required",
                    Style::default().fg(th.mauve).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(th.mauve))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

/// What: Localized pre-typing faillock warning for the password prompt (B.9).
///
/// Inputs:
/// - `app`: Application state for translations.
/// - `warning`: Attempts left and the configured lock length.
///
/// Output:
/// - Text such as "2 attempts left before a 10-minute lock".
///
/// Details:
/// - The lock length rounds up to whole minutes, matching the lockout countdown.
/// - A lock without an end (`unlock_time = 0`/`never`) names the admin reset instead.
fn faillock_warning_text(
    app: &AppState,
    warning: crate::logic::faillock::FaillockAttemptWarning,
) -> String {
    let count = warning.attempts_left;
    match (
        warning.unlock_time_secs.map(|secs| secs.div_ceil(60)),
        count == 1,
    ) {
        (Some(minutes), true) => crate::i18n::t_fmt1(
            app,
            "app.modals.password_prompt.faillock_warning_timed_one",
            minutes,
        ),
        (Some(minutes), false) => crate::i18n::t_fmt2(
            app,
            "app.modals.password_prompt.faillock_warning_timed",
            count,
            minutes,
        ),
        (None, true) => {
            crate::i18n::t(app, "app.modals.password_prompt.faillock_warning_reset_one")
        }
        (None, false) => crate::i18n::t_fmt1(
            app,
            "app.modals.password_prompt.faillock_warning_reset",
            count,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// What: The password prompt says that Enter submits.
    ///
    /// Inputs:
    /// - Install password prompt rendered at 100x30 with the shipped English locale.
    ///
    /// Output:
    /// - The hint reads `Enter: submit` and no longer says Enter closes the prompt.
    ///
    /// Details:
    /// - Regression test for B.9: the shared "Press Enter or Esc to close" hint hid that
    ///   Enter sends the password.
    fn hint_says_enter_submits() {
        let app = english_app();
        let screen = render_screen(&app, None);
        assert!(screen.contains("Enter: submit"), "{screen}");
        assert!(!screen.contains("Press Enter or Esc to close"), "{screen}");
    }

    /// What: Build an `AppState` that uses the shipped English locale.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Default state with en-US translations and fallback.
    ///
    /// Details:
    /// - Reads `config/locales/en-US.yml` from the crate root.
    fn english_app() -> AppState {
        let mut app = AppState::default();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        let translations = crate::i18n::load_locale_file("en-US", &dir).expect("load en-US locale");
        app.translations = translations.clone();
        app.translations_fallback = translations;
        app
    }

    /// What: Render an install password prompt and return the screen text.
    ///
    /// Inputs:
    /// - `app`: State used for translations and the cached faillock warning.
    /// - `error`: Optional error line passed to the renderer.
    ///
    /// Output:
    /// - The 100x30 test buffer joined row by row.
    ///
    /// Details:
    /// - Uses ratatui's `TestBackend`, so nothing touches a real terminal.
    fn render_screen(app: &AppState, error: Option<&str>) -> String {
        use ratatui::{Terminal, backend::TestBackend};

        let mut term = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");
        term.draw(|f| {
            render_password_prompt(f, app, f.area(), PasswordPurpose::Install, &[], "", error);
        })
        .expect("draw password prompt");
        let buffer = term.backend().buffer();
        (0..buffer.area.height)
            .map(|row| {
                (0..buffer.area.width)
                    .map(|col| buffer[(col, row)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    /// What: The password prompt warns before typing when few faillock attempts remain.
    ///
    /// Inputs:
    /// - Cached warning of 2 attempts left with a 600 s `unlock_time`; then 1 attempt left
    ///   with a lock until reset; then no warning; then a warning plus an error line.
    ///
    /// Output:
    /// - The first two show the matching English warning; no warning shows when the state is
    ///   unknown or once an incorrect-password error already reports the attempts.
    ///
    /// Details:
    /// - Regression test for B.9 (faillock preview before typing).
    fn faillock_warning_shows_before_typing() {
        use crate::logic::faillock::FaillockAttemptWarning;

        let mut app = english_app();
        app.password_prompt_faillock_warning = Some(FaillockAttemptWarning {
            attempts_left: 2,
            unlock_time_secs: Some(600),
        });
        let screen = render_screen(&app, None);
        assert!(
            screen.contains("2 attempts left before a 10-minute lock"),
            "{screen}"
        );

        app.password_prompt_faillock_warning = Some(FaillockAttemptWarning {
            attempts_left: 1,
            unlock_time_secs: None,
        });
        let screen = render_screen(&app, None);
        assert!(
            screen.contains("1 attempt left before the account locks until reset"),
            "{screen}"
        );

        app.password_prompt_faillock_warning = None;
        assert!(!render_screen(&app, None).contains("left before"));

        app.password_prompt_faillock_warning = Some(FaillockAttemptWarning {
            attempts_left: 1,
            unlock_time_secs: Some(600),
        });
        let screen = render_screen(&app, Some("Incorrect password. 1 attempts remaining."));
        assert!(!screen.contains("left before"), "{screen}");
    }
}
