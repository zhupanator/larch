//! The engine's boundary (contract 1 of #10465): its caller gives it subject and
//! evidence, so that a read-only audit can use it too.
#[cfg(test)]
mod review_engine_boundary_tests {
    use std::{fs, path::Path};

    /// What only the epic's own code may name: its table, run, session and forge.
    const REFUSED: [&str; 10] = [
        "&Run",
        "&'a Run",
        "RunForge",
        "StateTable",
        "WaitingRow",
        "looping",
        "session_command",
        "session_comments",
        "session_requests",
        "with_forge",
    ];

    /// The uses that are allowed, by file.
    const ALLOWED: [(&str, &str); 1] = [
        // Posts to the forge that its caller hands it.
        ("review_engine_commands/keeping.rs", "RunForge"),
    ];

    /// The refused names in the code of `text`, whose file is `file`.
    fn named(file: &str, text: &str) -> Vec<&'static str> {
        let code: Vec<&str> = (text.lines().map(str::trim))
            .filter(|line| !line.starts_with("//"))
            .collect();
        let code = code.join("\n");
        let part = |it: char| it.is_alphanumeric() || it == '_';
        let whole = |name: &&str| {
            (code.match_indices(*name)).any(|(at, _)| {
                !code[..at].ends_with(part) && !code[at + name.len()..].starts_with(part)
            })
        };
        let found = REFUSED.into_iter().filter(whole);
        found
            .filter(|name| !ALLOWED.contains(&(file, name)))
            .collect()
    }

    fn sources(dir: &Path, below: &str, all: &mut Vec<(String, String)>) {
        for one in fs::read_dir(dir).expect("a directory") {
            let path = one.expect("an entry").path();
            let name = path
                .file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned();
            let file = format!("{below}/{name}");
            if path.is_dir() {
                sources(&path, &file, all);
            } else if !name.ends_with("tests.rs") {
                all.push((file, fs::read_to_string(&path).expect("a source")));
            }
        }
    }

    #[test]
    fn the_engine_names_no_state_run_session_or_forge() {
        let cli = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/review_engine_commands");
        let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../larch-core/src/review_engine");
        let mut all = Vec::new();
        sources(&cli, "review_engine_commands", &mut all);
        sources(&core, "review_engine", &mut all);
        for (file, _) in ALLOWED {
            assert!(all.iter().any(|(there, _)| there == file), "{file}");
        }
        for (file, text) in &all {
            assert_eq!(named(file, text), [""; 0], "{file}");
        }
        let added = "use larch_core::implement_epic::table::StateTable;\nfn read(run: &Run) {}\n";
        assert_eq!(
            named("review_engine/rounds.rs", added),
            ["&Run", "StateTable"]
        );
        assert_eq!(named("review_engine/rounds.rs", "// a &Run\n"), [""; 0]);
    }
}
