//! Verify the configured editor receives the config path as one literal argument.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

/// What: Exercise the editor command using a recorder and a path containing shell syntax.
/// Inputs: Whether VISUAL or the EDITOR fallback selects the recorder.
/// Output: The recorder receives exactly one unchanged path and no shell expansion runs.
/// Details: A bounded non-login shell uses only fixture executables and no host editor.
fn assert_editor_argument(visual: bool) {
    let root = tempfile::tempdir().expect("editor fixture");
    let editor = root.path().join("record-editor");
    let captured = root.path().join("arguments");
    let marker = root.path().join("EXPANDED");
    std::fs::write(&editor, "#!/bin/sh\nprintf '%s\\0' \"$@\" > \"$CAPTURE\"\n")
        .expect("record editor");
    std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755))
        .expect("editor permissions");
    let path = root
        .path()
        .join("config space ' quote $(printf x > EXPANDED) \".conf");
    let command = pacsea::install::editor_open_config_command(&path);
    let mut shell = Command::new("/bin/bash");
    shell
        .args(["--noprofile", "--norc", "-c", &command])
        .current_dir(root.path())
        .env_clear()
        .env("PATH", root.path())
        .env("CAPTURE", &captured)
        .env(if visual { "VISUAL" } else { "EDITOR" }, "record-editor");
    if visual {
        shell.env("EDITOR", "must-not-run");
    }
    let output = crate::command_fixture::run(&mut shell, &[]);
    assert!(output.status.success(), "{output:?}");
    let mut expected = path.as_os_str().as_encoded_bytes().to_vec();
    expected.push(0);
    assert_eq!(std::fs::read(&captured).expect("recorded argv"), expected);
    assert!(!marker.exists());
}

/// VISUAL takes priority over EDITOR without reparsing the file path.
#[test]
fn integration_editor_visual_preserves_literal_path() {
    assert_editor_argument(true);
}

/// EDITOR provides the fallback without reparsing the file path.
#[test]
fn integration_editor_fallback_preserves_literal_path() {
    assert_editor_argument(false);
}
