//! What the unit tests of `design_step0_commands` answer for `bash`, given by the
//! installed one.

use std::process::Command;

#[test]
fn bash_quotes_as_the_unit_tests_say() {
    for (value, quoted) in [
        ("", "''"),
        ("a\tb", "$'a\\tb'"),
        ("it's a test", "it\\'s\\ a\\ test"),
        ("two words", "two\\ words"),
        // The letters that the tests take for plain.
        (
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789/._-:",
            "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789/._-:",
        ),
    ] {
        let output = Command::new("bash")
            .args(["-c", "printf \"%q\" \"$1\"", "_", value])
            .output()
            .expect("bash");
        assert!(output.status.success(), "{value:?}: {output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), quoted);
    }
}
