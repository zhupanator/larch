//! Each test on the list opens its allowance in its mode. That each is a test of the
//! executable is a unit test of `larch-cli` (`unit_test_starts.rs`).

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use syn::visit::{self, Visit};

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

/// The calls in some code: `path::of::it` or, with a text first, `path::of::it("text")`.
#[derive(Default)]
struct Calls(BTreeSet<String>);

fn joined(path: &syn::Path) -> String {
    let names = path.segments.iter().map(|part| part.ident.to_string());
    names.collect::<Vec<_>>().join("::")
}

impl<'ast> Visit<'ast> for Calls {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(function) = &*call.func {
            let mut text = joined(&function.path);
            if let Some(syn::Expr::Lit(first)) = call.args.first()
                && let syn::Lit::Str(first) = &first.lit
            {
                text = format!("{text}({:?})", first.value());
            }
            self.0.insert(text);
        }
        visit::visit_expr_call(self, call);
    }
}

/// The `#[test]` functions of a file by their names in it, with the calls in their own
/// bodies.
#[derive(Default)]
struct Tests {
    modules: Vec<String>,
    found: Vec<(String, BTreeSet<String>)>,
}

impl<'ast> Visit<'ast> for Tests {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        self.modules.push(module.ident.to_string());
        visit::visit_item_mod(self, module);
        self.modules.pop();
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        let is_test = |attribute: &syn::Attribute| {
            let name = attribute.path().segments.last();
            name.is_some_and(|name| name.ident == "test")
        };
        if function.attrs.iter().any(is_test) {
            let mut calls = Calls::default();
            calls.visit_block(&function.block);
            let mut name = self.modules.clone();
            name.push(function.sig.ident.to_string());
            self.found.push((name.join("::"), calls.0));
        }
    }
}

/// A file in the source, with the module that its first folder or its name tells.
struct Source {
    module: String,
    text: String,
    tests: Vec<(String, BTreeSet<String>)>,
}

/// Whether `source` has the listed `test` with the allowance of `mode`.
fn has(source: &Source, test: &str, mode: &str) -> bool {
    const STARTS: &str = "larch_unit_test_starts::starting_programs";
    if test.split("::").next() != Some(&source.module) {
        return false;
    }
    let here_or_in_child = format!("{STARTS}_here_or_in_child");
    let allowances = match mode {
        "-" => vec![STARTS.to_owned(), here_or_in_child],
        "child" => vec![here_or_in_child],
        // Two tests that also run without.
        "with-git" => vec!["with_git".to_owned()],
        _ => return false,
    };
    let own = |name: &str| test.ends_with(&format!("::{name}"));
    if let Some((_, calls)) = source.tests.iter().find(|(name, _)| own(name)) {
        return allowances.iter().any(|allowance| calls.contains(allowance));
    }
    // A line of a macro, whose shared code opens it.
    let name = test.rsplit("::").next().unwrap_or(test);
    mode == "-"
        && source.text.contains(&format!("\n    {name}:"))
        && source.text.contains(&format!("{STARTS}_if_listed(\"-\");"))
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
            let module = place.iter().next().map(Path::new).and_then(Path::file_stem);
            let text = fs::read_to_string(file).expect("a source");
            let mut tests = Tests::default();
            tests.visit_file(&syn::parse_file(&text).expect("Rust"));
            Source {
                module: module.expect("a name").to_string_lossy().into_owned(),
                text,
                tests: tests.found,
            }
        })
        .collect();
    let rows = larch_unit_test_starts::rows();
    assert_ne!(rows.len(), 0);
    let mut wrong: Vec<_> = rows
        .iter()
        .map(|row| (row.test, row.mode))
        .filter(|(test, mode)| !files.iter().any(|source| has(source, test, mode)))
        .collect();
    wrong.dedup();
    assert_eq!(
        wrong,
        [("", ""); 0],
        "starts.tsv lists tests that aren't there or start nothing"
    );
}
