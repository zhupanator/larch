//! `count-starts` against a tree of processes whose starts are known.
#![cfg(target_os = "macos")]

use std::{path::Path, process::Command};

mod tree {
    use std::process::Command;

    /// Each comment says which starts are recorded. No other line of the tree
    /// starts anything that isn't.
    const TREE: &str = "
true # none: a part of the shell
/usr/bin/true # none: one of macOS's own programs starts a program by its path
missing-program 2>/dev/null # none: not found
cat /dev/null # one
cat /dev/null | sed -n p # two
sh -c 'cat /dev/null; git --version >/dev/null' # three
env -i PATH=\"$PATH\" bash -c 'cat /dev/null; :' # three, two of them without the test's name
";

    #[test]
    fn known_starts() {
        let status = Command::new("/bin/sh") // lint-subprocess-via-runner: ok the known tree
            .args(["-c", TREE])
            .status()
            .expect("the tree");
        assert!(status.success());
        // One, from a thread without a name and with an environment that names no recorder.
        let status = std::thread::spawn(|| {
            Command::new("cat") // lint-subprocess-via-runner: ok the known tree
                .arg("/dev/null")
                .env_clear()
                .env("PATH", std::env::var_os("PATH").expect("PATH"))
                .status()
        });
        assert!(status.join().expect("thread").expect("cat").success());
    }
}

#[test]
fn the_counter_finds_the_starts_of_a_known_tree() {
    let root = tempfile::tempdir().expect("root"); // lint-tempfile-dir: ok a disposable folder
    let output = Command::new(env!("CARGO_BIN_EXE_count-starts")) // lint-subprocess-via-runner: ok the program under test
        .arg("run")
        .arg(root.path().join("starts"))
        .arg("--")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("isolation/run-test.sh"))
        .arg(std::env::current_exe().expect("this test"))
        .args(["--exact", "tree::known_starts"])
        .output()
        .expect("count-starts");
    let said = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}{errors}");
    // Two starts by the test itself, and nine by shells.
    let rows: Vec<&str> = said.lines().filter(|line| line.contains('\t')).collect();
    let expected = [
        "total\tall\t11",
        "asked by\t(2 others)\t11",
        "program\t(6 others)\t11",
        "family\t(2 others)\t11",
    ];
    assert_eq!(rows, expected, "{errors}");
    let starts = std::fs::read_to_string(root.path().join("starts/starts.tsv")).expect("starts");
    let mut seen: Vec<String> = starts
        .lines()
        .map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            format!("{} {}", fields[1], fields[2])
        })
        .collect();
    seen.sort();
    let of_test = |program: &str| format!("tree::known_starts {program}");
    let mut known: Vec<String> = ["cat", "cat", "cat", "cat", "env", "git", "sed", "sh", "sh"]
        .map(of_test)
        .into();
    known.splice(0..0, ["- bash".to_owned(), "- cat".to_owned()]);
    assert_eq!(seen, known);
}
