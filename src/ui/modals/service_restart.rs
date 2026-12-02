//! Rendering of the post-transaction service restart dialog (A.16 wave 1).

use ratatui::{
    Frame,
    prelude::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};

use crate::i18n;
use crate::logic::services::restart::{CriticalReason, ServiceCandidate, ServiceClass};
use crate::state::AppState;
use crate::theme::theme;

/// What: Locale text for why a Critical unit can interrupt the user.
///
/// Inputs:
/// - `app`: Application state (translations).
/// - `reason`: Critical reason.
///
/// Output:
/// - Translated interruption text.
///
/// Details:
/// - Shown on the second confirmation screen.
fn reason_text(app: &AppState, reason: CriticalReason) -> String {
    let key = match reason {
        CriticalReason::GraphicalSession => "app.modals.service_restart.reason_graphical",
        CriticalReason::RemoteSession => "app.modals.service_restart.reason_ssh",
        CriticalReason::Network => "app.modals.service_restart.reason_network",
        CriticalReason::Session => "app.modals.service_restart.reason_session",
        CriticalReason::Unknown => "app.modals.service_restart.reason_unknown",
    };
    i18n::t(app, key)
}

/// What: One selectable row of the restart list.
///
/// Inputs:
/// - `app`: Application state (translations).
/// - `candidate`: Row data.
/// - `selected`: Whether the row is checked.
/// - `focused`: Whether the cursor is on the row.
///
/// Output:
/// - Styled line: checkbox, unit, causing package, and a class tag.
///
/// Details:
/// - Excluded rows have no checkbox and are dimmed.
fn candidate_line(
    app: &AppState,
    candidate: &ServiceCandidate,
    selected: bool,
    focused: bool,
) -> Line<'static> {
    let th = theme();
    let (mark, tag, color) = match candidate.class {
        ServiceClass::Normal => (if selected { "[x]" } else { "[ ]" }, None, th.text),
        ServiceClass::Critical(_) => (
            if selected { "[x]" } else { "[ ]" },
            Some(i18n::t(app, "app.modals.service_restart.critical_tag")),
            th.yellow,
        ),
        ServiceClass::Excluded(_) => (
            "   ",
            Some(i18n::t(app, "app.modals.service_restart.excluded_tag")),
            th.overlay1,
        ),
    };
    let mut style = Style::default().fg(color);
    if focused {
        style = style.bg(th.surface1).add_modifier(Modifier::BOLD);
    }
    let pointer = if focused { "›" } else { " " };
    let mut spans = vec![
        Span::styled(format!("{pointer} {mark} {}", candidate.unit), style),
        Span::styled(
            format!("  ({})", candidate.package),
            Style::default().fg(th.subtext1),
        ),
    ];
    if let Some(tag) = tag {
        spans.push(Span::styled(
            format!("  [{tag}]"),
            Style::default().fg(color),
        ));
    }
    Line::from(spans)
}

/// What: Body lines of the list screen.
///
/// Inputs:
/// - `app`, `candidates`, `selected`, `cursor`: Dialog state.
///
/// Output:
/// - Hint, blank line, then one row per candidate.
///
/// Details:
/// - No scrolling: the list is clipped by the dialog height (the plan expects a handful
///   of units).
fn list_lines(
    app: &AppState,
    candidates: &[ServiceCandidate],
    selected: &[bool],
    cursor: usize,
) -> Vec<Line<'static>> {
    let th = theme();
    let mut lines = vec![
        Line::from(Span::styled(
            i18n::t(app, "app.modals.service_restart.hint"),
            Style::default().fg(th.subtext1),
        )),
        Line::from(""),
    ];
    lines.extend(candidates.iter().enumerate().map(|(i, c)| {
        candidate_line(
            app,
            c,
            selected.get(i).copied().unwrap_or(false),
            i == cursor,
        )
    }));
    lines
}

/// What: Body lines of the second confirmation screen.
///
/// Inputs:
/// - `app`, `candidates`, `selected`: Dialog state.
///
/// Output:
/// - Warning, each selected Critical unit with its interruption, then the key hint.
///
/// Details:
/// - Shown only when a Critical unit is selected.
fn confirm_lines(
    app: &AppState,
    candidates: &[ServiceCandidate],
    selected: &[bool],
) -> Vec<Line<'static>> {
    let th = theme();
    let mut lines = vec![
        Line::from(Span::styled(
            i18n::t(app, "app.modals.service_restart.confirm_critical"),
            Style::default().fg(th.yellow).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
    ];
    for (candidate, _) in candidates.iter().zip(selected).filter(|(_, s)| **s) {
        if let ServiceClass::Critical(reason) = candidate.class {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  • {}", candidate.unit),
                    Style::default().fg(th.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(": {}", reason_text(app, reason)),
                    Style::default().fg(th.text),
                ),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        i18n::t(app, "app.modals.service_restart.confirm_hint"),
        Style::default()
            .fg(th.subtext1)
            .add_modifier(Modifier::BOLD),
    )));
    lines
}

/// What: Render `Modal::ServiceRestart`.
///
/// Inputs:
/// - `f`: Frame.
/// - `app`: Application state (translations).
/// - `area`: Full screen area.
/// - `candidates`, `selected`, `cursor`, `confirm_critical`: Dialog state.
///
/// Output:
/// - Draws the list, or the critical confirmation screen.
///
/// Details:
/// - Each row names the package that caused it, so heuristic matches are explainable.
pub fn render_service_restart(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    candidates: &[ServiceCandidate],
    selected: &[bool],
    cursor: usize,
    confirm_critical: bool,
) {
    let th = theme();
    let lines = if confirm_critical {
        confirm_lines(app, candidates, selected)
    } else {
        list_lines(app, candidates, selected, cursor)
    };
    let wanted = u16::try_from(lines.len() + 4).unwrap_or(u16::MAX);
    let h = area.height.saturating_sub(2).min(wanted.max(8));
    let w = area.width.saturating_sub(8).min(80);
    let rect = Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    };
    f.render_widget(Clear, rect);
    let border = if confirm_critical {
        th.yellow
    } else {
        th.mauve
    };
    let widget = Paragraph::new(lines)
        .style(Style::default().fg(th.text).bg(th.mantle))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(Span::styled(
                    i18n::t(app, "app.modals.service_restart.title"),
                    Style::default().fg(border).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(border))
                .style(Style::default().bg(th.mantle)),
        );
    f.render_widget(widget, rect);
}

#[cfg(test)]
mod tests {
    use super::render_service_restart;
    use crate::logic::services::restart::{
        CriticalReason, ExcludedReason, ServiceCandidate, ServiceClass,
    };
    use crate::state::AppState;
    use ratatui::{Terminal, backend::TestBackend};

    /// What: Rows used by the render tests.
    ///
    /// Inputs: None.
    ///
    /// Output:
    /// - A Normal, a Critical (sshd) and an Excluded unit.
    ///
    /// Details:
    /// - Mirrors the order discovery produces.
    pub(in crate::ui::modals) fn sample_candidates() -> Vec<ServiceCandidate> {
        vec![
            ServiceCandidate {
                unit: "nginx.service".into(),
                package: "nginx".into(),
                class: ServiceClass::Normal,
                preselected: true,
            },
            ServiceCandidate {
                unit: "sshd.service".into(),
                package: "openssh".into(),
                class: ServiceClass::Critical(CriticalReason::RemoteSession),
                preselected: false,
            },
            ServiceCandidate {
                unit: "user@1000.service".into(),
                package: "systemd".into(),
                class: ServiceClass::Excluded(ExcludedReason::CoreSystem),
                preselected: false,
            },
        ]
    }

    /// What: Render the dialog and return its text.
    ///
    /// Inputs:
    /// - `selected`, `confirm_critical`: Dialog state.
    ///
    /// Output:
    /// - Screen text, one line per row.
    ///
    /// Details:
    /// - 100x16 test backend with English strings.
    pub(in crate::ui::modals) fn render_text(selected: &[bool], confirm_critical: bool) -> String {
        let mut app = AppState::default();
        let locales = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations =
            crate::i18n::load_locale_file("en-US", &locales).expect("English locale");
        let mut terminal = Terminal::new(TestBackend::new(100, 16)).expect("terminal");
        terminal
            .draw(|f| {
                let area = f.area();
                render_service_restart(
                    f,
                    &app,
                    area,
                    &sample_candidates(),
                    selected,
                    0,
                    confirm_critical,
                );
            })
            .expect("draw");
        crate::ui::modals::post_summary::tests::buffer_text(terminal.backend().buffer())
    }

    #[test]
    /// What: The list shows each unit with its package and class tag.
    ///
    /// Inputs:
    /// - nginx selected, sshd and the excluded unit not.
    ///
    /// Output:
    /// - `[x] nginx.service  (nginx)`, `[ ] sshd.service  (openssh)  [critical]`, and the
    ///   excluded row tagged "cannot be restarted".
    ///
    /// Details:
    /// - Text render via `TestBackend`.
    fn list_screen_rows() {
        let text = render_text(&[true, false, false], false);
        assert!(text.contains("[x] nginx.service  (nginx)"), "{text}");
        assert!(
            text.contains("[ ] sshd.service  (openssh)  [critical]"),
            "{text}"
        );
        assert!(
            text.contains("user@1000.service  (systemd)  [cannot be restarted]"),
            "{text}"
        );
    }

    #[test]
    /// What: The critical confirmation names each selected Critical unit and the risk.
    ///
    /// Inputs:
    /// - nginx and sshd selected, confirmation screen.
    ///
    /// Output:
    /// - The warning, `sshd.service: may drop SSH connections`, and no nginx row.
    ///
    /// Details:
    /// - Normal units are not repeated on the confirmation screen.
    fn confirm_screen_names_critical_units() {
        let text = render_text(&[true, true, false], true);
        assert!(text.contains("interrupt your session"), "{text}");
        assert!(
            text.contains("sshd.service: may drop SSH connections"),
            "{text}"
        );
        assert!(!text.contains("nginx.service"), "{text}");
    }
}
