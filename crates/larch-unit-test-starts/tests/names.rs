//! Each test on the list opens its allowance in its mode. That each is a test of the
//! executable is a unit test of `larch-cli` (`unit_test_starts.rs`).

use std::{
    collections::{BTreeMap, BTreeSet},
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

/// The functions called in some code: `path::of::it`.
#[derive(Default)]
struct Calls(BTreeSet<String>);

fn joined(path: &syn::Path) -> String {
    let names = path.segments.iter().map(|part| part.ident.to_string());
    names.collect::<Vec<_>>().join("::")
}

impl<'ast> Visit<'ast> for Calls {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(function) = &*call.func {
            self.0.insert(joined(&function.path));
        }
        visit::visit_expr_call(self, call);
    }
}

/// The `#[test]` functions of a file by their names in it, with the calls in their own
/// bodies.
#[derive(Default)]
struct Tests {
    modules: Vec<String>,
    /// The modules whose file `#[path]` names, with that file.
    placed: Vec<(String, String)>,
    found: Vec<(String, BTreeSet<String>)>,
}

impl<'ast> Visit<'ast> for Tests {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        for attribute in &module.attrs {
            if let syn::Meta::NameValue(pair) = &attribute.meta
                && pair.path.is_ident("path")
                && let syn::Expr::Lit(value) = &pair.value
                && let syn::Lit::Str(file) = &value.lit
            {
                let name = module.ident.to_string();
                self.placed.push((name, file.value()));
            }
        }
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

/// A file in the source, with the module that its place tells.
struct Source {
    module: String,
    text: String,
    tests: Vec<(String, BTreeSet<String>)>,
}

/// Whether `source` has the listed `test` with the allowance of `mode`.
fn has(source: &Source, test: &str, mode: &str) -> bool {
    const STARTS: &str = "larch_unit_test_starts::starting_programs";
    // The test's name in the file.
    let Some(name) = test.strip_prefix(&format!("{}::", source.module)) else {
        return false;
    };
    let here_or_in_child = format!("{STARTS}_here_or_in_child");
    let allowances = match mode {
        "-" => vec![STARTS.to_owned(), here_or_in_child],
        "child" => vec![here_or_in_child],
        // Two tests that also run without.
        "with-git" => vec!["with_git".to_owned()],
        _ => return false,
    };
    if let Some((_, calls)) = source.tests.iter().find(|(own, _)| own == name) {
        return allowances.iter().any(|allowance| calls.contains(allowance));
    }
    // A line of a macro, whose shared code opens it.
    let name = name.rsplit("::").next().unwrap_or(name);
    mode == "-"
        && source.text.contains(&format!("\n    {name}:"))
        && source.text.contains(&format!("{STARTS}_if_listed(\"-\");"))
}

#[test]
fn each_listed_test_is_in_the_source_with_its_allowance() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../larch-cli/src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    // Where `#[path]` puts a module's file, which its folders then don't tell.
    let mut placed = BTreeMap::new();
    let mut found = Vec::new();
    for file in files {
        let place = file
            .strip_prefix(&root)
            .expect("below it")
            .with_extension("");
        let mut module: Vec<_> = place
            .iter()
            .map(|part| part.to_string_lossy().into_owned())
            .collect();
        module.pop_if(|last| last == "mod");
        let module = module.join("::");
        let text = fs::read_to_string(&file).expect("a source");
        let mut tests = Tests::default();
        tests.visit_file(&syn::parse_file(&text).expect("Rust"));
        for (name, other) in tests.placed {
            placed.insert(file.with_file_name(other), format!("{module}::{name}"));
        }
        let tests = tests.found;
        found.push((
            file,
            Source {
                module,
                text,
                tests,
            },
        ));
    }
    let files: Vec<_> = found
        .into_iter()
        .map(|(file, mut source)| {
            if let Some(module) = placed.remove(&file) {
                source.module = module;
            }
            source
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
