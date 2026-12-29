//! Each test on the list opens its allowance in its mode. That each is a test of the
//! executable is a unit test of `larch-cli` (`unit_test_starts.rs`).

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
use syn::visit::{self, Visit};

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

/// A file of the executable, with its module's path, its `#[test]` functions by their
/// names in it, and the calls in their own bodies.
struct Source {
    module: Vec<String>,
    text: String,
    tests: Vec<(String, BTreeSet<String>)>,
}

/// Reads a file and those of the modules that it declares, as the compiler does.
struct Reader {
    file: PathBuf,
    /// Where the files of its modules are.
    folder: PathBuf,
    /// The path of its module, then those of the modules in it on the way.
    module: Vec<String>,
    own: usize,
    tests: Vec<(String, BTreeSet<String>)>,
    found: Vec<Source>,
}

impl Reader {
    fn read(file: PathBuf, folder: PathBuf, module: Vec<String>) -> Vec<Source> {
        let text = fs::read_to_string(&file).expect("a source");
        let mut reader = Self {
            file,
            folder,
            own: module.len(),
            module,
            tests: Vec::new(),
            found: Vec::new(),
        };
        reader.visit_file(&syn::parse_file(&text).expect("Rust"));
        reader.found.push(Source {
            module: reader.module,
            text,
            tests: reader.tests,
        });
        reader.found
    }

    /// The folder for the files of modules declared here.
    fn here(&self) -> PathBuf {
        let inside = self.module[self.own..].iter();
        inside.fold(self.folder.clone(), |folder, name| folder.join(name))
    }
}

/// What `#[path = "…"]` says.
fn given_path(module: &syn::ItemMod) -> Option<String> {
    module.attrs.iter().find_map(|attribute| {
        if let syn::Meta::NameValue(pair) = &attribute.meta
            && pair.path.is_ident("path")
            && let syn::Expr::Lit(value) = &pair.value
            && let syn::Lit::Str(file) = &value.lit
        {
            return Some(file.value());
        }
        None
    })
}

impl<'ast> Visit<'ast> for Reader {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        let name = module.ident.to_string();
        self.module.push(name.clone());
        if module.content.is_some() {
            visit::visit_item_mod(self, module);
            self.module.pop();
            return;
        }
        let path = self.module.clone();
        self.module.pop();
        let here = self.here();
        let (file, folder) = if let Some(given) = given_path(module) {
            // In a module of this file it counts from that one's folder.
            let from = if self.module.len() == self.own {
                self.file.parent().expect("a folder").to_owned()
            } else {
                here
            };
            let file = from.join(given);
            let folder = file.parent().expect("a folder").to_owned();
            (file, folder)
        } else {
            let folder = here.join(&name);
            let own = here.join(format!("{name}.rs"));
            let file = if own.exists() {
                own
            } else {
                folder.join("mod.rs")
            };
            (file, folder)
        };
        self.found.extend(Self::read(file, folder, path));
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        let is_test = |attribute: &syn::Attribute| {
            let name = attribute.path().segments.last();
            name.is_some_and(|name| name.ident == "test")
        };
        if function.attrs.iter().any(is_test) {
            let mut calls = Calls::default();
            calls.visit_block(&function.block);
            let mut name = self.module[self.own..].to_vec();
            name.push(function.sig.ident.to_string());
            self.tests.push((name.join("::"), calls.0));
        }
    }
}

/// Whether `source` has the listed `test` with the allowance of `mode`.
fn has(source: &Source, test: &str, mode: &str) -> bool {
    const STARTS: &str = "larch_unit_test_starts::starting_programs";
    let module: String = source
        .module
        .iter()
        .map(|part| format!("{part}::"))
        .collect();
    // The test's name in the file.
    let Some(name) = test.strip_prefix(&module) else {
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
    let files = Reader::read(root.join("main.rs"), root, Vec::new());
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
