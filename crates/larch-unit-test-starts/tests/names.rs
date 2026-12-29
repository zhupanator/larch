//! Each test on the list opens its allowance in its mode. That each is a test of the
//! executable is a unit test of `larch-cli` (`unit_test_starts.rs`).

use std::{
    fs,
    path::{Path, PathBuf},
};

/// The Rust files in `folder` and below.
fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("a folder") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// Whether `source` has `test` with the allowance of `mode`: a function that opens it, or
/// a line of a macro whose shared code does.
fn has(source: &str, test: &str, mode: &str) -> bool {
    let allowance = match mode {
        "-" => "larch_unit_test_starts::starting_programs",
        "child" => "larch_unit_test_starts::starting_programs_here_or_in_child(",
        // Two tests that also run without.
        "with-git" => "let _starts = with_git();",
        _ => return false,
    };
    let function = format!("fn {test}(");
    match source.split_once(&function) {
        Some((_, after)) => after
            .split("#[test]")
            .next()
            .is_some_and(|body| body.contains(allowance)),
        None => source.contains(&format!(" {test}:")) && source.contains(allowance),
    }
}

#[test]
fn each_listed_test_is_in_the_source_with_its_allowance() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../larch-cli/src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let files: Vec<_> = files
        .iter()
        .map(|file| {
            let place = file.strip_prefix(&root).expect("below it");
            (place, fs::read_to_string(file).expect("a source"))
        })
        .collect();
    let rows = larch_unit_test_starts::rows();
    assert_ne!(rows.len(), 0);
    let mut wrong: Vec<_> = rows
        .iter()
        .map(|row| (row.test, row.mode))
        .filter(|(name, mode)| {
            let (modules, test) = name.rsplit_once("::").unwrap_or(("", name));
            let first = modules.split("::").next().unwrap_or(modules);
            !files.iter().any(|(place, text)| {
                let module = place
                    .components()
                    .next()
                    .map(std::path::Component::as_os_str);
                let module = module.map(Path::new).and_then(Path::file_stem);
                module.is_some_and(|module| module == first) && has(text, test, mode)
            })
        })
        .collect();
    wrong.dedup();
    assert!(
        wrong.is_empty(),
        "starts.tsv lists tests that aren't there or start nothing: {wrong:#?}"
    );
}
