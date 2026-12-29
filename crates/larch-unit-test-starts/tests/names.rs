//! Each test on the list is there, by its name and in its module.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

/// The file and the last part of the test `name`: the longest beginning of its
/// modules that is a file.
fn file_of<'a>(sources: &Path, name: &'a str) -> Option<(PathBuf, &'a str)> {
    let (modules, test) = name.rsplit_once("::")?;
    let modules: Vec<&str> = modules.split("::").collect();
    (1..=modules.len()).rev().find_map(|length| {
        let module = sources.join(modules[..length].join("/"));
        [module.with_extension("rs"), module.join("mod.rs")]
            .into_iter()
            .find(|file| file.is_file())
            .map(|file| (file, test))
    })
}

#[test]
fn each_listed_test_is_in_the_source_with_its_allowance() {
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../larch-cli/src");
    let rows = larch_unit_test_starts::rows();
    assert!(!rows.is_empty());
    let mut texts = BTreeMap::new();
    let mut wrong = Vec::new();
    for row in &rows {
        let Some((file, test)) = file_of(&sources, row.test) else {
            wrong.push(row.test);
            continue;
        };
        let text = texts
            .entry(file)
            .or_insert_with_key(|file| fs::read_to_string(file).expect("a source"));
        // A test is a function, or a line of a macro that makes it.
        let there = text.contains(&format!("fn {test}(")) || text.contains(&format!(" {test}:"));
        if !there || !text.contains("larch_unit_test_starts::starting_programs") {
            wrong.push(row.test);
        }
    }
    assert!(
        wrong.is_empty(),
        "starts.tsv lists what isn't there: {wrong:#?}"
    );
}
