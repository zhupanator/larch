//! What larch prints or asks for as a line of a shell, read by one.
#![cfg(unix)]

use larch_core::implement_epic::looping::raise_line;
use std::{fs, path::Path, process::Command};

/// What the shell prints for `line`.
fn shell(line: &str) -> String {
    let output = Command::new("/bin/sh").arg("-c").arg(line).output();
    let output = output.expect("sh");
    assert!(output.status.success(), "{line}: {output:?}");
    String::from_utf8(output.stdout).expect("text")
}

/// The unit test `a_tripwire_stop_prints_its_trip_and_a_command_that_runs` holds that
/// the loop's end prints this line.
#[test]
fn the_printed_raise_command_runs() {
    let root = tempfile::tempdir().expect("root");
    let root = root.path().join("plugin root");
    fs::create_dir_all(root.join("scripts")).expect("scripts");
    larch_test_support::write_program(
        &root.join("scripts/larch.sh"),
        "#!/bin/sh\nfor word in \"$@\"; do printf '%s\\n' \"$word\"; done\n",
    );
    let run = "/runs/run it's";
    let line = raise_line(root.to_str(), run);
    let line = line.strip_prefix("raise\t").expect("raise line");
    assert_eq!(
        shell(&line.replace("<dollars>", "25")),
        format!("implement-epic\ntripwire\n--run\n{run}\n--set\n25\n")
    );
}

/// The form in which the session's brief appends to a step's note.
#[test]
fn the_note_append_form_passes_a_rule_note_through_a_shell_whole() {
    let brief = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../skills/implement-epic/references/v2/session.md");
    let brief = fs::read_to_string(brief).expect("session brief");
    let rules = brief
        .lines()
        .find(|line| line.starts_with("- `set` replaces the whole note"))
        .expect("the brief's bullet");
    let form = rules
        .split('`')
        .find(|span| span.starts_with("set --handle $HANDLE <step> '"))
        .expect("the note-append form");
    assert!(
        rules.contains("each `'` in the note written `'\\''`"),
        "{rules}"
    );
    let note = "\"merge acme/widgets#12 by hand, it's urgent\" (2026-01-02, step s4, answering q3)";
    let line = form
        .replace("set --handle $HANDLE <step> ", "")
        .replace("<its note>", &note.replace('\'', "'\\''"))
        .replace("<what you add>", "left: the docs");
    assert_eq!(
        shell(&format!("printf '%s\\n' {line}")),
        format!("note={note} ; left: the docs\n")
    );
}
