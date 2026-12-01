use crossterm::{
    event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};

/// Result type alias for terminal operations.
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What: Enter raw mode and switch to the alternate screen with mouse capture and
/// bracketed paste enabled.
///
/// Inputs:
/// - None
///
/// Output:
/// - `Ok(())` if the terminal was prepared; `Err` on I/O or terminal backend failure.
///
/// Details:
/// - Bracketed paste makes the terminal deliver a paste as one `Event::Paste`
///   instead of keystrokes, so a pasted newline cannot act as Enter (A.3).
///
/// # Errors
///
/// Returns an error if raw mode cannot be enabled or the alternate screen cannot be entered.
pub fn setup_terminal() -> Result<()> {
    if std::env::var("PACSEA_TEST_HEADLESS").ok().as_deref() == Some("1") {
        // Skip raw TTY setup in headless/test mode
        // Explicitly disable mouse reporting to prevent mouse position escape sequences
        // from appearing in test output when mouse moves over terminal
        let _ = execute!(std::io::stdout(), DisableMouseCapture);
        return Ok(());
    }
    enable_raw_mode()?;
    execute!(
        std::io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    Ok(())
}

/// What: Restore terminal to normal mode, leave the alternate screen, and disable mouse capture.
///
/// Inputs:
/// - None
///
/// Output:
/// - `Ok(())` when restoration succeeds; `Err` if underlying terminal operations fail.
///
/// # Errors
///
/// Returns an error if raw mode cannot be disabled or the alternate screen cannot be left.
pub fn restore_terminal() -> Result<()> {
    if std::env::var("PACSEA_TEST_HEADLESS").ok().as_deref() == Some("1") {
        // Skip terminal restore in headless/test mode
        return Ok(());
    }
    disable_raw_mode()?;
    execute!(
        std::io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    Ok(())
}

/// What: Install a panic hook that restores the terminal before the panic message prints.
///
/// Inputs:
/// - None
///
/// Output:
/// - Replaces the process panic hook; the previous hook still runs afterwards.
///
/// Details:
/// - Without this, the default hook writes the panic text onto the alternate screen and the
///   restore guard then leaves that screen, so the user saw no explanation (A.1).
/// - The panic is also written to the log through `tracing::error!`.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_terminal();
        tracing::error!(panic = %info, "Pacsea panicked");
        previous(info);
    }));
}
