use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::i18n;
use crate::logic::services::restart::{DiscoveryError, ServiceClass, ServiceDiscovery};
use crate::logic::summary::Coverage;
use crate::state::AppState;
use crate::theme::theme;

/// What: Lines describing the services the run touched.
///
/// Inputs:
/// - `app`: Application state (translations).
/// - `services`: Discovery result.
///
/// Output:
/// - Styled lines (empty when there is nothing to say).
///
/// Details:
/// - A failed discovery renders as "discovery failed", never as "no services".
/// - Missing systemd shows nothing; `s` then explains it in a toast.
/// - At most four units are listed; Excluded units are not listed.
fn service_lines(
    app: &AppState,
    services: &Result<ServiceDiscovery, DiscoveryError>,
) -> Vec<Line<'static>> {
    let th = theme();
    let mut lines = Vec::new();
    match services {
        Err(DiscoveryError::Failed(reason)) => {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                i18n::t_fmt1(app, "app.modals.service_restart.discovery_failed", reason),
                Style::default().fg(th.yellow),
            )));
        }
        Err(DiscoveryError::SystemdMissing) => {}
        Ok(discovery) => {
            let units: Vec<&str> = discovery
                .candidates
                .iter()
                .filter(|c| !matches!(c.class, ServiceClass::Excluded(_)))
                .map(|c| c.unit.as_str())
                .collect();
            if units.is_empty() {
                return lines;
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                i18n::t(app, "app.modals.post_summary.services_pending"),
                Style::default()
                    .fg(th.overlay1)
                    .add_modifier(Modifier::BOLD),
            )));
            for unit in units.iter().take(4) {
                lines.push(Line::from(Span::styled(
                    format!("  • {unit}"),
                    Style::default().fg(th.text),
                )));
            }
            if units.len() > 4 {
                let remaining = units.len() - 4;
                lines.push(Line::from(Span::styled(
                    format!("  ... and {remaining} more"),
                    Style::default().fg(th.subtext1),
                )));
            }
        }
    }
    lines
}

/// What: Build the summary footer from the actions that are available.
///
/// Inputs:
/// - `app`: Application state (translations).
/// - `can_restart`: Whether `s` would offer at least one service.
///
/// Output:
/// - Footer text such as `s: restart services  •  Enter/Esc: close`.
///
/// Details:
/// - Each action has its own locale part, so an unavailable action is never advertised
///   (A.16). Rollback is not offered yet.
fn post_summary_footer(app: &AppState, can_restart: bool) -> String {
    let mut parts = Vec::with_capacity(2);
    if can_restart {
        parts.push(i18n::t(app, "app.modals.post_summary.footer_restart"));
    }
    parts.push(i18n::t(app, "app.modals.post_summary.footer_close"));
    parts.join("  •  ")
}

#[allow(clippy::too_many_arguments)]
/// What: Render the post-transaction summary modal summarizing results and follow-up actions.
///
/// Inputs:
/// - `f`: Frame to render into
/// - `area`: Full screen area used to center the modal
/// - `success`: Whether the transaction succeeded
/// - `changed_files`, `pacnew_count`, `pacsave_count`: File change metrics
/// - `services`: Running services the run touched, or why discovery failed
/// - `snapshot_label`: Optional snapshot identifier
/// - `coverage`: Whether the summary covers everything the run changed
///
/// Output:
/// - Draws the summary dialog highlighting status, file counts, and optional services list.
///
/// Details:
/// - Colors border based on success, truncates service lines to fit, notes partial coverage,
///   and advertises only the follow-up actions that are available (see [`post_summary_footer`]).
#[allow(clippy::many_single_char_names)]
pub fn render_post_summary(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    success: bool,
    changed_files: usize,
    pacnew_count: usize,
    pacsave_count: usize,
    services: &Result<ServiceDiscovery, DiscoveryError>,
    snapshot_label: Option<&String>,
    coverage: Coverage,
) {
    let th = theme();
    let services_block = service_lines(app, services);
    let coverage_partial = coverage == Coverage::Partial;
    // success + empty + changed_files + snapshot? + coverage? + services + empty + footer
    let content_lines = 5
        + usize::from(snapshot_label.is_some())
        + usize::from(coverage_partial)
        + services_block.len();
    let required_height = u16::try_from(content_lines + 2).unwrap_or(18);
    let h = area
        .height
        .saturating_sub(4)
        .min(required_height.clamp(9, 18));
    let w = area.width.saturating_sub(8).min(70);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    let rect = ratatui::prelude::Rect {
        x,
        y,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);

    let border_color = if success { th.green } else { th.red };
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        if success {
            i18n::t(app, "app.modals.post_summary.success")
        } else {
            i18n::t(app, "app.modals.post_summary.failed")
        },
        Style::default()
            .fg(border_color)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        i18n::t_fmt(
            app,
            "app.modals.post_summary.changed_files",
            &[
                &changed_files.to_string(),
                &pacnew_count.to_string(),
                &pacsave_count.to_string(),
            ],
        ),
        Style::default().fg(th.text),
    )));
    if let Some(label) = snapshot_label {
        lines.push(Line::from(Span::styled(
            i18n::t_fmt1(app, "app.modals.post_summary.snapshot", label),
            Style::default().fg(th.text),
        )));
    }
    if coverage_partial {
        lines.push(Line::from(Span::styled(
            i18n::t(app, "app.modals.post_summary.coverage_partial"),
            Style::default().fg(th.subtext1),
        )));
    }
    lines.extend(services_block);
    let can_restart = services
        .as_ref()
        .is_ok_and(ServiceDiscovery::has_selectable);
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        post_summary_footer(app, can_restart),
        Style::default()
            .fg(th.subtext1)
            .add_modifier(Modifier::BOLD),
    )));

    let boxw = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: true })
        .block(
            Block::default()
                .title(Span::styled(
                    format!(" {} ", i18n::t(app, "app.modals.post_summary.title")),
                    Style::default()
                        .fg(border_color)
                        .add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(border_color))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(boxw, rect);
}

#[cfg(test)]
pub(in crate::ui::modals) mod tests {
    use super::render_post_summary;
    use crate::logic::services::restart::{
        DiscoveryError, ServiceCandidate, ServiceClass, ServiceDiscovery,
    };
    use crate::logic::summary::Coverage;
    use crate::state::AppState;
    use ratatui::{Terminal, backend::TestBackend};

    /// What: Build an app with the English translations loaded.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Default `AppState` with en-US strings.
    ///
    /// Details:
    /// - Lets assertions match the user-visible footer text.
    fn english_app() -> AppState {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        app
    }

    /// What: Render the summary and return the screen text.
    ///
    /// Inputs:
    /// - `app`: Application state with translations.
    /// - `services`: Discovery result.
    /// - `coverage`: Summary coverage.
    ///
    /// Output:
    /// - The rendered buffer, one line per terminal row.
    ///
    /// Details:
    /// - Uses a 100x24 test backend.
    pub(in crate::ui::modals) fn render_screen(
        app: &AppState,
        services: &Result<ServiceDiscovery, DiscoveryError>,
        coverage: Coverage,
    ) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                render_post_summary(f, app, area, true, 3, 0, 0, services, None, coverage);
            })
            .expect("draw");
        buffer_text(terminal.backend().buffer())
    }

    /// What: Turn a test buffer into text lines.
    ///
    /// Inputs:
    /// - `buffer`: Rendered buffer.
    ///
    /// Output:
    /// - Rows joined by newlines, trailing spaces trimmed.
    ///
    /// Details:
    /// - Shared with the restart dialog tests.
    pub(in crate::ui::modals) fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
        let width = usize::from(buffer.area.width);
        buffer
            .content
            .chunks(width)
            .map(|row| {
                row.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What: A discovery with one Normal unit.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - `Ok` discovery with the Normal unit `nginx.service`.
    ///
    /// Details:
    /// - Full coverage.
    fn one_service() -> ServiceDiscovery {
        ServiceDiscovery {
            candidates: vec![ServiceCandidate {
                unit: "nginx.service".into(),
                package: "nginx".into(),
                class: ServiceClass::Normal,
                preselected: true,
            }],
            coverage: Coverage::Full,
        }
    }

    /// What: A discovery with no candidates.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - Empty `Ok` discovery.
    ///
    /// Details:
    /// - Full coverage.
    const fn no_services() -> ServiceDiscovery {
        ServiceDiscovery {
            candidates: Vec::new(),
            coverage: Coverage::Full,
        }
    }

    #[test]
    /// What: The footer never advertises rollback, and restart only with services.
    ///
    /// Inputs:
    /// - Summary without services, then with one service.
    ///
    /// Output:
    /// - No `r: rollback` in either; `s: restart services` only in the second.
    ///
    /// Details:
    /// - Regression test for A.16 wave 0: placeholders must not be advertised.
    fn footer_shows_only_available_actions() {
        let app = english_app();
        let none = render_screen(&app, &Ok(no_services()), Coverage::Full);
        assert!(!none.contains("rollback"), "{none}");
        assert!(!none.contains("restart services"), "{none}");
        assert!(none.contains("Enter/Esc: close"), "{none}");
        let some = render_screen(&app, &Ok(one_service()), Coverage::Full);
        assert!(!some.contains("rollback"), "{some}");
        assert!(some.contains("s: restart services"), "{some}");
        assert!(some.contains("nginx.service"), "{some}");
    }

    #[test]
    /// What: A failed discovery renders as such, never as "no services", and hides `s`.
    ///
    /// Inputs:
    /// - `Err(Failed)` with partial coverage.
    ///
    /// Output:
    /// - "Service discovery failed" with the reason and the partial-coverage note; no
    ///   restart hint.
    ///
    /// Details:
    /// - Plan A.16 wave 1, Detection step 4.
    fn failed_discovery_is_not_no_services() {
        let app = english_app();
        let text = render_screen(
            &app,
            &Err(DiscoveryError::Failed("boom".into())),
            Coverage::Partial,
        );
        assert!(text.contains("Service discovery failed: boom"), "{text}");
        assert!(text.contains("requested packages only"), "{text}");
        assert!(!text.contains("restart services"), "{text}");
    }
}
