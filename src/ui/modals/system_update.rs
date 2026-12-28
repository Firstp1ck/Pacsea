//! System Update checklist and country picker.
use crate::{
    i18n,
    logic::mirror_countries::lookup,
    state::{
        AppState,
        mirrors::{Hit, Mirrors, Picker, Provider, Scope},
    },
    theme::{Theme, theme},
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

/// Resolve a label in the active locale.
fn label(app: &AppState, key: &str) -> String {
    i18n::t(app, &format!("app.modals.system_update.{key}"))
}

/// One terminal row inside a bounded panel.
fn row(area: Rect, index: u16) -> Rect {
    let y = area.y.saturating_add(index).min(area.bottom());
    Rect::new(area.x, y, area.width, u16::from(y < area.bottom()))
}

/// Reserve a right-aligned value without wrapping into the next hit target.
fn columns(area: Rect, width: u16) -> (Rect, Rect) {
    let right = width.min(area.width);
    let left = area.width - right;
    (
        Rect::new(area.x, area.y, left.saturating_sub(1), area.height),
        Rect::new(area.x + left, area.y, right, area.height),
    )
}

/// Visible terminal cells occupied by a label.
fn width(text: &str) -> u16 {
    u16::try_from(text.width()).unwrap_or(u16::MAX)
}

/// Highlight a full row without shifting the text.
fn style(th: &Theme, focused: bool) -> Style {
    if focused {
        Style::default()
            .fg(th.crust)
            .bg(th.lavender)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(th.text)
    }
}

/// Render one line, clipped to the allocated terminal cells.
fn put(f: &mut Frame, rect: Rect, text: impl Into<String>, style: Style) {
    f.render_widget(Paragraph::new(text.into()).style(style), rect);
}

/// What: Fit whole names and the omitted count on a single line.
/// Inputs: Filter, translated global label and cell budget.
/// Output: Selection summary.
/// Details: The complete selection remains available through Tab.
fn summary(scope: &Scope, world: &str, cells: u16) -> String {
    if *scope == Scope::Worldwide {
        return world.to_owned();
    }
    let names = scope.names();
    if names.is_empty() {
        return String::new();
    }
    for n in (1..=names.len().min(4)).rev() {
        let mut s = names[..n].join(", ");
        if n < names.len() {
            use std::fmt::Write as _;
            let _ = write!(s, "  +{}", names.len() - n);
        }
        if width(&s) <= cells {
            return s;
        }
    }
    format!("+{}", names.len())
}

/// What: Draw the active update view and record all mouse targets.
/// Inputs: Terminal, app, available area and current session choices.
/// Output: Rendered modal with refreshed hit rectangles.
/// Details: The two views share the same draft across resizes.
#[allow(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "The renderer mirrors the SystemUpdate modal fields."
)]
pub fn render_system_update(
    f: &mut Frame,
    app: &mut AppState,
    area: Rect,
    do_mirrors: bool,
    do_pacman: bool,
    force_sync: bool,
    do_aur: bool,
    do_cache: bool,
    mirrors: &mut Mirrors,
    count: u16,
    cursor: usize,
) {
    let th = theme();
    let picking = mirrors.picker.is_some();
    let w = area
        .width
        .saturating_sub(4)
        .min(if picking { 100 } else { 84 });
    let h = area
        .height
        .saturating_sub(2)
        .min(if picking { 24 } else { 14 });
    let outer = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    app.system_update_modal_rect = Some((outer.x, outer.y, w, h));
    mirrors.hits.clear();
    f.render_widget(Clear, outer);
    let title = label(app, if picking { "picker_title" } else { "heading" });
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(th.mauve))
        .style(Style::default().bg(th.mantle))
        .title(Span::styled(
            format!(" {title} "),
            Style::default().fg(th.mauve).add_modifier(Modifier::BOLD),
        ));
    let mut body = block.inner(outer);
    f.render_widget(block, outer);
    if body.width < 32 || body.height < 8 {
        put(
            f,
            row(body, 0),
            label(app, "resize"),
            Style::default().fg(th.yellow),
        );
        return;
    }
    body.x += 1;
    body.width -= 2;
    if let Some(picker) = &mut mirrors.picker {
        render_picker(
            f,
            app,
            body,
            picker,
            mirrors.provider,
            &mut mirrors.hits,
            &th,
        );
    } else {
        checklist(
            f,
            app,
            body,
            mirrors,
            [do_mirrors, do_pacman, do_aur, do_cache],
            force_sync,
            count,
            cursor,
            &th,
        );
    }
}

/// Text and pointer regions for the checklist, including provider-specific counts.
#[allow(
    clippy::too_many_arguments,
    reason = "Frame, theme and mutable hit targets are separate borrows for one draw."
)]
fn checklist(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    m: &mut Mirrors,
    flags: [bool; 4],
    force: bool,
    count: u16,
    cursor: usize,
    th: &Theme,
) {
    let enabled = flags[0];
    let shift = u16::from(area.height == 8);
    if shift == 0 {
        put(
            f,
            row(area, 0),
            m.provider.tool(),
            Style::default().fg(th.mauve),
        );
    }
    let step = if area.height >= 11 {
        6
    } else if enabled {
        5
    } else {
        3
    };
    let ids = if enabled {
        [0, 4, 1, 2, 3].as_slice()
    } else {
        [0, 1, 2, 3].as_slice()
    };
    let names = [
        "entries.update_arch_mirrors",
        "entries.update_pacman",
        "entries.update_aur",
        "entries.remove_cache",
        "remember",
    ];
    for &id in ids {
        let pos = match id {
            0 => 1,
            4 => 4,
            _ => step + u16::try_from(id - 1).unwrap_or(0),
        };
        let rect = row(area, pos - shift);
        let active = cursor == id;
        let mark = if flags.get(id).copied().unwrap_or(m.remember) {
            "[x]"
        } else {
            "[ ]"
        };
        let prefix = if active { "▶" } else { " " };
        let text = format!("{prefix} {mark} {}", label(app, names[id]));
        let suffix = match id {
            0 => label(app, "edit"),
            1 => format!(
                "◀ {} ▶",
                label(
                    app,
                    if force {
                        "sync_mode.force"
                    } else {
                        "sync_mode.normal"
                    }
                )
            ),
            _ => String::new(),
        };
        if active {
            put(f, rect, "", style(th, true));
        }
        let available = rect.width.saturating_sub(width(&text).saturating_add(1));
        let (left, right) = columns(rect, width(&suffix).min(available));
        put(f, left, text, style(th, active));
        m.hits.push((rect, Hit::Toggle(id)));
        if !suffix.is_empty() {
            put(
                f,
                right,
                suffix,
                if active {
                    style(th, true)
                } else {
                    Style::default().fg(th.sapphire)
                },
            );
            m.hits.push((right, Hit::Edit(id)));
        }
    }
    let filter = row(area, 2 - shift);
    put(
        f,
        filter,
        format!(
            "      {}",
            summary(
                &m.scope,
                &label(app, "worldwide"),
                filter.width.saturating_sub(6)
            )
        ),
        Style::default().fg(if enabled { th.green } else { th.subtext1 }),
    );
    m.hits.push((filter, Hit::Edit(0)));
    if enabled && m.uses_count() {
        let key = match m.provider {
            Provider::Reflector => "latest",
            Provider::Manjaro => "fasttrack",
            Provider::Artix => "retest",
        };
        let (left, right) = columns(row(area, 3 - shift), 11);
        put(
            f,
            left,
            format!("      {}", label(app, key)),
            Style::default().fg(th.subtext1),
        );
        put(
            f,
            right,
            format!("[-] {count:>3} [+]"),
            Style::default().fg(th.sapphire),
        );
        m.hits
            .push((Rect::new(right.x, right.y, 3, 1), Hit::Count(-1)));
        m.hits.push((
            Rect::new(right.right().saturating_sub(3), right.y, 3, 1),
            Hit::Count(1),
        ));
    }
    put(
        f,
        row(area, area.height - 1),
        label(app, "footer_hint"),
        Style::default().fg(th.subtext1),
    );
}

/// What: Render the filter and fixed controls around a scrollable list.
/// Inputs: Current picker, tool, theme and empty frame hit map.
/// Output: Updated page size and clickable controls.
/// Details: On narrow terminals the selected list collapses to a summary.
fn render_picker(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    p: &mut Picker,
    provider: Provider,
    hits: &mut Vec<(Rect, Hit)>,
    th: &Theme,
) {
    let items = p.matches();
    let short = area.height < 10;
    let wide = area.width >= 84 && !short;
    let search = row(area, 0);
    let (input, total) = columns(search, 12);
    let value = if p.editing {
        let mut visible = p.query.as_str();
        while width(visible) > input.width.saturating_sub(3) {
            let Some(ch) = visible.chars().next() else {
                break;
            };
            visible = &visible[ch.len_utf8()..];
        }
        format!("{visible}▏")
    } else if p.query.is_empty() {
        label(app, "search")
    } else {
        p.query.clone()
    };
    put(
        f,
        input,
        format!("/ {value}"),
        Style::default().fg(if p.editing { th.yellow } else { th.sapphire }),
    );
    put(
        f,
        total,
        format!("{:>4} / {}", items.len(), p.total()),
        Style::default().fg(th.subtext1),
    );
    hits.push((search, Hit::Search));
    let world = label(app, "worldwide");
    let mark = if p.draft == Scope::Worldwide {
        "(●)"
    } else {
        "( )"
    };
    let global = row(area, if short { 1 } else { 2 });
    let focus = p.row == 0 && !p.editing;
    put(
        f,
        global,
        format!("{} {mark} {world}", if focus { "▶" } else { " " }),
        style(th, focus),
    );
    hits.push((global, Hit::Worldwide));
    let top = if short {
        3
    } else if wide {
        4
    } else {
        5
    };
    let (list, side) = if wide {
        columns(area, area.width * 2 / 5)
    } else {
        (area, row(area, if short { 2 } else { 3 }))
    };
    let names = p.draft.names();
    selected_panel(f, app, side, &p.draft, provider, hits, th, wide);
    let title = if p.selected_only {
        "selected"
    } else {
        "countries"
    };
    put(
        f,
        row(list, top),
        label(app, title),
        Style::default().fg(th.mauve),
    );
    let page = usize::from(area.height.saturating_sub(top + 4)).max(1);
    let start = p
        .row
        .saturating_sub(1 + page / 2)
        .min(items.len().saturating_sub(page));
    if items.is_empty() {
        put(
            f,
            row(list, top + 1),
            label(
                app,
                if p.selected_only && p.query.is_empty() {
                    "no_selection"
                } else {
                    "empty"
                },
            ),
            Style::default().fg(th.yellow),
        );
    }
    for (index, name) in items.into_iter().enumerate().skip(start).take(page) {
        let active = index + 1 == p.row;
        let mark = if names.contains(name) { "[x]" } else { "[ ]" };
        let code = lookup(name).map_or("  ", |pair| pair.0);
        let rect = row(
            list,
            top + 1 + u16::try_from(index - start).unwrap_or_default(),
        );
        let (left, right) = columns(rect, 3);
        if active && !p.editing {
            put(f, rect, "", style(th, true));
        }
        let mut paint = style(th, active && !p.editing);
        if p.editing && active {
            paint = paint.fg(th.yellow);
        }
        put(
            f,
            left,
            format!(
                "{} {mark} {name}",
                if active && !p.editing { "▶" } else { " " }
            ),
            paint,
        );
        put(f, right, code, paint);
        hits.push((rect, Hit::Country(name.clone())));
    }
    p.page = page;
    picker_footer(f, app, area, p, provider, hits, th);
}

/// Keep shortcuts and actions in fixed rows when search results change.
fn picker_footer(
    f: &mut Frame,
    app: &AppState,
    area: Rect,
    p: &Picker,
    provider: Provider,
    hits: &mut Vec<(Rect, Hit)>,
    th: &Theme,
) {
    let warning = if !p.draft.valid() {
        Some("no_selection")
    } else if p.unsupported(provider) {
        Some("unsupported")
    } else if provider == Provider::Artix && p.draft != Scope::Worldwide {
        Some("artix")
    } else {
        None
    };
    if let Some(key) = warning {
        put(
            f,
            row(area, area.height - 3),
            label(app, key),
            Style::default().fg(th.yellow),
        );
    }
    let foot = row(area, area.height - 1);
    let back = label(
        app,
        if p.editing || !p.query.is_empty() {
            "clear"
        } else {
            "back"
        },
    );
    let apply = if p.editing || !p.draft.valid() || p.unsupported(provider) {
        String::new()
    } else {
        label(app, "apply")
    };
    let (left, right) = columns(foot, width(&apply));
    let (shortcuts, esc) = columns(left, width(&back));
    if p.editing {
        let key = if p.matches().is_empty() {
            "no_match_hint"
        } else if p.query.trim().is_empty() {
            "empty_hint"
        } else {
            "filter_hint"
        };
        put(
            f,
            shortcuts,
            label(app, key),
            Style::default().fg(th.sapphire),
        );
    } else {
        let mut x = shortcuts.x;
        let switch = if p.selected_only {
            "all_hint"
        } else {
            "selected_hint"
        };
        for (key, hit) in [
            ("search_hint", Hit::Search),
            ("toggle_hint", Hit::Current),
            (switch, Hit::Selected),
        ] {
            let text = label(app, key);
            let cells = width(&text).min(shortcuts.right().saturating_sub(x));
            if cells == 0 {
                break;
            }
            let rect = Rect::new(x, shortcuts.y, cells, 1);
            put(f, rect, text, Style::default().fg(th.sapphire));
            hits.push((rect, hit));
            x = x.saturating_add(cells + 2);
        }
    }
    put(f, esc, back, Style::default().fg(th.subtext1));
    hits.push((esc, Hit::Back));
    if !apply.is_empty() {
        put(f, right, apply, Style::default().fg(th.crust).bg(th.green));
        hits.push((right, Hit::Apply));
    }
}

/// What: Show selected countries independently of the current filter.
/// Inputs: Sidebar or compact summary area and the full draft.
/// Output: Selected entries, with removal targets in the wide layout.
/// Details: Tab always exposes the full list when space runs out.
#[allow(
    clippy::too_many_arguments,
    reason = "Frame, theme and mutable hit targets are separate borrows for one draw."
)]
fn selected_panel(
    f: &mut Frame,
    app: &AppState,
    side: Rect,
    scope: &Scope,
    provider: Provider,
    hits: &mut Vec<(Rect, Hit)>,
    th: &Theme,
    wide: bool,
) {
    let selected = label(app, "selected");
    let names = scope.names();
    let top = 4;
    let world = label(app, "worldwide");
    if wide {
        put(
            f,
            row(side, top),
            format!("{selected} ({})", names.len()),
            Style::default().fg(th.mauve),
        );
        for (i, name) in names.iter().take(5).enumerate() {
            let rect = row(side, top + 1 + u16::try_from(i).unwrap_or_default());
            if rect.y >= side.bottom() - 3 {
                break;
            }
            let (left, right) = columns(rect, 2);
            put(f, left, name.as_str(), Style::default().fg(th.green));
            put(f, right, "×", Style::default().fg(th.subtext1));
            hits.push((rect, Hit::Country(name.clone())));
        }
        if names.len() > 5 && side.height > 13 {
            hits.push((row(side, 10), Hit::Selected));
            put(
                f,
                row(side, 10),
                format!("+{}  · Tab", names.len() - 5),
                Style::default().fg(th.subtext1),
            );
        }
        if *scope == Scope::Worldwide {
            put(f, row(side, top + 1), world, Style::default().fg(th.green));
        }
        if side.height > 15 {
            put(
                f,
                row(side, 12),
                provider.tool(),
                Style::default().fg(th.subtext1),
            );
        }
    } else {
        let prefix = format!("{selected} ({})  ", names.len());
        put(
            f,
            side,
            format!(
                "{prefix}{}",
                summary(scope, &world, side.width.saturating_sub(width(&prefix)))
            ),
            Style::default().fg(th.green),
        );
    }
}

/// In-memory checks of terminal rows, localized key shortcuts and clickable areas.
#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    /// Render the active modal without touching the user's terminal.
    fn draw(app: &mut AppState, cols: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, 24)).expect("terminal");
        terminal
            .draw(|frame| super::super::render_modals(frame, app, frame.area()))
            .expect("render");
        terminal
            .backend()
            .buffer()
            .content
            .chunks(usize::from(cols))
            .map(|row| {
                row.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Create a session with deterministic locale data and country choices.
    fn session(locale: &str) -> AppState {
        let mut app = AppState::default();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config/locales");
        app.translations = crate::i18n::load_locale_file(locale, &dir).expect("locale");
        let mirrors = Mirrors {
            scope: Scope::parse("China, Japan, Custom Region"),
            ..Mirrors::default()
        };
        app.modal = crate::state::Modal::SystemUpdate {
            do_mirrors: true,
            do_pacman: true,
            do_aur: true,
            force_sync: false,
            do_cache: false,
            mirrors,
            mirror_count: 20,
            cursor: 0,
        };
        app
    }

    /// Mutable fixture view, failing if the active modal was lost during rendering.
    fn session_mirrors(app: &mut AppState) -> &mut Mirrors {
        let crate::state::Modal::SystemUpdate { mirrors, .. } = &mut app.modal else {
            panic!("modal closed")
        };
        mirrors
    }

    /// All checked actions remain visible and separate from the footer at 80×12.
    #[test]
    fn mirror_picker_short_checklist_keeps_cache_visible() {
        let mut app = session("en-US");
        let mut terminal = Terminal::new(TestBackend::new(80, 12)).expect("terminal");
        terminal
            .draw(|frame| super::super::render_modals(frame, &mut app, frame.area()))
            .expect("render");
        let content: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(content.contains("Remove Cache"));
        assert!(content.contains(&label(&app, "footer_hint")));
    }

    /// Search, summary, footer actions and the insertion caret survive resize.
    #[test]
    fn mirror_picker_narrow_wide_and_empty() {
        for locale in ["en-US", "de-DE", "hu-HU"] {
            let mut app = session(locale);
            let home = draw(&mut app, 80);
            assert!(home.contains("China, Japan, Custom Region"));
            assert!(home.contains(&label(&app, "remember")));
            if let crate::state::Modal::SystemUpdate { force_sync, .. } = &mut app.modal {
                *force_sync = true;
            }
            let forced = draw(&mut app, 80);
            assert!(forced.contains(&label(&app, "sync_mode.force")));
            assert!(summary(&Scope::Countries(Vec::new()), "Worldwide", 32).is_empty());
            session_mirrors(&mut app).open();
            for cols in [80, 120] {
                let content = draw(&mut app, cols);
                assert!(content.contains("Custom Region"));
                assert!(content.contains(&label(&app, "apply")));
                assert!(content.contains(&label(&app, "back")));
                assert!(content.contains("[x] China"));
            }
            let p = session_mirrors(&mut app).picker.as_mut().expect("draft");
            p.filter(Some('z'));
            p.filter(Some('z'));
            for cols in [80, 120] {
                let empty = draw(&mut app, cols);
                assert!(empty.contains("zz▏"));
                assert!(empty.contains(&label(&app, "empty")));
                assert!(!empty.contains(&label(&app, "apply")));
            }
        }
    }
}
