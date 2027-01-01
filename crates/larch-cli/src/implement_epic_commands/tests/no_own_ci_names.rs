//! `/implement-epic` works on every repository, so nothing it goes by names a
//! workflow of larch's own CI (#10622).
#[cfg(test)]
mod no_own_ci_names_tests {
    use crate::implement_epic_commands::tests::whole_run::harness::plugin_root;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    /// The code and the texts of the rule for a red default branch and of
    /// `/implement-epic`, below the plugin's root.
    const PLACES: [&str; 13] = [
        "crates/larch-adapters/src/github/run_forge",
        "crates/larch-adapters/src/github/run_forge.rs",
        "crates/larch-adapters/src/gitlab/run_forge",
        "crates/larch-adapters/src/gitlab/run_forge.rs",
        "crates/larch-cli/src/implement_epic_commands",
        "crates/larch-cli/src/implement_epic_commands.rs",
        "crates/larch-cli/src/red_main_commands",
        "crates/larch-cli/src/red_main_commands.rs",
        "crates/larch-core/src/implement_epic",
        "crates/larch-core/src/red_main",
        "crates/larch-core/src/red_main.rs",
        "skills/implement-epic",
        "skills/shared/red-main.md",
    ];

    /// The code and the texts at `path`, without the files of tests.
    fn files(path: &Path, found: &mut Vec<PathBuf>) {
        let name = path.file_name().expect("a name").to_string_lossy();
        if name.trim_end_matches(".rs").ends_with("tests") {
            return;
        }
        if path.is_dir() {
            for entry in fs::read_dir(path).expect("a directory") {
                files(&entry.expect("an entry").path(), found);
            }
        } else if path.extension().is_some_and(|it| it == "rs" || it == "md") {
            found.push(path.to_owned());
        }
    }

    /// The file names of larch's workflows, and their names as code or a text
    /// would quote them.
    fn names(root: &Path) -> Vec<String> {
        let mut names = Vec::new();
        for entry in fs::read_dir(root.join(".github/workflows")).expect("workflows") {
            let path = entry.expect("an entry").path();
            if path
                .extension()
                .is_none_or(|it| it != "yaml" && it != "yml")
            {
                continue;
            }
            names.push(path.file_name().expect("a name").display().to_string());
            let text = fs::read_to_string(&path).expect("a workflow");
            let name = text.lines().find_map(|line| line.strip_prefix("name: "));
            let name = name.expect("its name").trim_matches('"');
            names.extend([format!("\"{name}\""), format!("`{name}`")]);
        }
        names
    }

    /// The lines of `text` that name one of `names`: of code without its tests
    /// and its comments.
    fn naming<'a>(text: &'a str, names: &[String], is_code: bool) -> Vec<&'a str> {
        let mut in_tests = false;
        let mut is_left_out = |line: &str| {
            if !line.starts_with(' ') {
                // Only the module of the tests ends with it.
                let was_in = in_tests && line != "}";
                in_tests = was_in || (line.contains("mod ") && line.ends_with("tests {"));
            }
            in_tests || line.trim_start().starts_with("//")
        };
        text.lines()
            .filter(|line| !(is_code && is_left_out(line)))
            .filter(|line| names.iter().any(|name| line.contains(name.as_str())))
            .collect()
    }

    #[test]
    fn nothing_that_implement_epic_goes_by_names_a_workflow_of_larch() {
        let root = plugin_root();
        let names = names(&root);
        for name in ["\"CI\"", "`CodeQL`", "main-from-nothing.yaml"] {
            let line = format!("const WORKFLOWS: &str = {name};");
            assert_eq!(naming(&line, &names, true).len(), 1, "{names:?}");
        }
        // Code that comes after the tests counts too.
        let line = "    let name = \"CI\";";
        let text = format!("mod x_tests {{\n{line}\n\n{line}\n}}\n\nfn own() {{\n{line}\n}}\n");
        assert_eq!(naming(&text, &names, true), [line]);
        let mut found = Vec::new();
        for place in PLACES {
            files(&root.join(place), &mut found);
        }
        for text in ["red_main/enter.rs", "v3/session.md", "shared/red-main.md"] {
            assert!(found.iter().any(|it| it.ends_with(text)), "{text}");
        }
        let mut told = Vec::new();
        for path in &found {
            let text = fs::read_to_string(path).expect("a file");
            let is_code = path.extension().is_some_and(|it| it == "rs");
            for line in naming(&text, &names, is_code) {
                told.push(format!("{}: {}", path.display(), line.trim()));
            }
        }
        assert!(told.is_empty(), "{told:#?}");
    }
}
