//! What `.github/codeql/rust.yml` leaves out of `CodeQL`'s Rust scan never ships.

use std::{collections::BTreeSet, fs, path::Path, sync::LazyLock};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex::Regex;
use syn::{
    ext::IdentExt as _,
    Attribute, Expr, ExprLit, ItemMod, Lit, LitStr, Macro, Meta, Token,
    punctuated::Punctuated,
    visit::{self, Visit},
};

fn repository_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
}

fn read(path: &str) -> String {
    fs::read_to_string(repository_root().join(path)).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// The Rust files below `directory`, by their path in the repository.
fn rust_files(directory: &str, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(repository_root().join(directory)).expect("source directory") {
        let entry = entry.expect("source");
        let path = format!("{directory}/{}", entry.file_name().to_string_lossy());
        if entry.file_type().expect("file type").is_dir() {
            rust_files(&path, found);
        } else if Path::new(&path).extension().is_some_and(|kind| kind == "rs") {
            found.insert(path);
        }
    }
}

/// What takes in a file, or asks for a feature, inside a macro's input.
static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bmod [^{};]*;|\binclude ! |# \[path\b|# \[cfg.*\bfeature = ").expect("a pattern")
});

/// Without these words a file neither takes in another one nor asks for a feature, and
/// needs no parsing.
static WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bmod\s[^{};]*;|\binclude\b|\bpath\s*=|\bfeature\b").expect("a pattern")
});

/// The files that the scan leaves out, after a look at the whole configuration.
fn left_out() -> GlobSet {
    let patterns = [
        "crates/larch-test-support/**",
        "crates/*/tests/**",
        "crates/*/src/**/tests/**",
        "crates/*/src/**/tests.rs",
        "crates/*/src/*/**/*_tests.rs",
    ];
    let listed = patterns.map(|pattern| format!("  - \"{pattern}\"\n")).concat();
    let settings: String = read(".github/codeql/rust.yml")
        .split_inclusive('\n')
        .filter(|line| !line.starts_with('#'))
        .collect();
    let counts = [
        "ast-consistency-counts",
        "cfg-consistency-counts",
        "data-flow-consistency-counts",
        "ssa-consistency-counts",
        "type-inference-consistency-counts",
        "unresolved-macro-calls",
    ];
    let counts = counts.map(|name| format!("        - rust/diagnostics/{name}\n")).concat();
    assert_eq!(
        settings,
        format!(
            "name: production code\npaths-ignore:\n{listed}query-filters:\n  - exclude:\n      \
             kind: metric\n  - exclude:\n      id:\n{counts}"
        )
    );
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = GlobBuilder::new(pattern).literal_separator(true).build();
        set.add(glob.expect("a pattern"));
    }
    set.build().expect("the patterns")
}

/// The conditions inside `all(...)`, `cfg(...)` and their like.
fn inside(condition: &Meta) -> Vec<Meta> {
    let Meta::List(list) = condition else {
        return Vec::new();
    };
    list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
        .map_or_else(|_| Vec::new(), |conditions| conditions.into_iter().collect())
}

/// Whether `condition` holds in a test build alone.
fn is_test_only(condition: &Meta) -> bool {
    let (path, nested) = (condition.path(), inside(condition));
    if path.is_ident("cfg") || path.is_ident("all") {
        nested.iter().any(is_test_only)
    } else if path.is_ident("any") {
        !nested.is_empty() && nested.iter().all(is_test_only)
    } else {
        path.is_ident("test")
    }
}

fn asks_for_an_absent_feature(condition: &Meta, negated: bool) -> bool {
    let negated = negated || condition.path().is_ident("not");
    condition.path().is_ident("feature") && negated
        || inside(condition)
            .iter()
            .any(|one| asks_for_an_absent_feature(one, negated))
}

/// The files that `#[path = "..."]` names, also below `cfg_attr`.
fn given_paths(attribute: &Meta) -> Vec<String> {
    match attribute {
        Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(path),
                ..
            }) => vec![path.value()],
            _ => panic!("a path that can't be followed"),
        },
        Meta::List(list) if list.path.is_ident("cfg_attr") => {
            inside(attribute).iter().flat_map(given_paths).collect()
        }
        _ => Vec::new(),
    }
}

/// `path`, seen from `directory`, without its `..`.
fn joined(directory: &str, path: &str) -> String {
    let mut parts: Vec<_> = directory.split('/').collect();
    for part in path.split('/') {
        match part {
            "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// What a source file takes in, and where it asks for the absence of a feature.
struct Reader {
    path: String,
    directory: String,
    /// The folder of the modules that are declared here.
    folder: String,
    /// Inside a module that stands in the file.
    nested: bool,
    test_only: bool,
    /// Each file that this one can take in, and whether for tests alone.
    taken: Vec<(String, bool)>,
    absent_features: Vec<String>,
}

/// Nothing for a file without the `WORDS`.
fn read_source(path: &str, text: &str) -> Option<Reader> {
    if !WORDS.is_match(text) {
        return None;
    }
    let (directory, file) = path.rsplit_once('/').expect("a path");
    let stem = file.strip_suffix(".rs").expect("a Rust file");
    let is_root =
        matches!(stem, "lib" | "main" | "mod" | "build") || directory.ends_with("/src/bin");
    let mut reader = Reader {
        path: path.to_owned(),
        directory: directory.to_owned(),
        folder: if is_root {
            directory.to_owned()
        } else {
            format!("{directory}/{stem}")
        },
        nested: false,
        test_only: false,
        taken: Vec::new(),
        absent_features: Vec::new(),
    };
    let file = syn::parse_file(text).unwrap_or_else(|error| panic!("{path}: {error}"));
    reader.visit_file(&file);
    Some(reader)
}

impl<'ast> Visit<'ast> for Reader {
    fn visit_attribute(&mut self, attribute: &'ast Attribute) {
        let is_condition = ["cfg", "cfg_attr"].iter().any(|name| attribute.path().is_ident(name));
        if is_condition && asks_for_an_absent_feature(&attribute.meta, false) {
            let list = attribute.meta.require_list().expect("conditions");
            self.absent_features.push(list.tokens.to_string());
        }
    }

    fn visit_item_mod(&mut self, module: &'ast ItemMod) {
        let outer = (self.folder.clone(), self.nested, self.test_only);
        self.test_only |= module.attrs.iter().any(|one| is_test_only(&one.meta));
        let given: Vec<_> = module.attrs.iter().flat_map(|one| given_paths(&one.meta)).collect();
        let below = if self.nested { &self.folder } else { &self.directory };
        let given: Vec<_> = given.iter().map(|path| joined(below, path)).collect();
        let own = format!("{}/{}", self.folder, module.ident.unraw());
        if module.content.is_none() {
            let files = given.into_iter().chain([format!("{own}.rs"), format!("{own}/mod.rs")]);
            self.taken.extend(files.map(|file| (file, self.test_only)));
        } else {
            assert!(given.is_empty(), "{}: the folder of mod {}", self.path, module.ident);
            self.folder = own;
            self.nested = true;
        }
        visit::visit_item_mod(self, module);
        (self.folder, self.nested, self.test_only) = outer;
    }

    fn visit_macro(&mut self, called: &'ast Macro) {
        let name = &called.path.segments.last().expect("a macro's name").ident;
        let inside = called.tokens.to_string();
        if name == "include" {
            let file = called.parse_body::<LitStr>();
            let file = file.unwrap_or_else(|_| panic!("{}: include!({inside})", self.path));
            let file = joined(&self.directory, &file.value());
            self.taken.push((file, self.test_only));
        } else if name == "cfg" {
            let condition = called.parse_body::<Meta>();
            let condition = condition.unwrap_or_else(|_| panic!("{}: cfg!({inside})", self.path));
            if asks_for_an_absent_feature(&condition, false) {
                self.absent_features.push(inside);
            }
        } else if !self.test_only {
            // No reader follows what a macro makes of its input.
            assert!(!HIDDEN.is_match(&inside), "{}: {name}!({inside})", self.path);
        }
    }
}

/// Each file that the scan leaves out holds test code: below `src` it is reached only
/// through a module under `cfg(test)`, and Cargo builds what `tests` and
/// `larch-test-support` hold for tests alone.
#[test]
fn the_rust_scan_leaves_out_test_code_alone() {
    let left_out = left_out();
    let mut files = BTreeSet::new();
    rust_files("crates", &mut files);

    let mut test_modules = Vec::new();
    let mut absent_features = Vec::new();
    for path in files.iter().filter(|path| !left_out.is_match(path)) {
        let Some(reader) = read_source(path, &read(path)) else {
            continue;
        };
        for (file, test_only) in reader.taken {
            if files.contains(&file) && left_out.is_match(&file) {
                assert!(test_only, "{path} ships {file}, which the scan leaves out");
                test_modules.push(file);
            }
        }
        let absent = reader.absent_features.into_iter();
        absent_features.extend(absent.map(|condition| (path.as_str(), condition)));
    }
    let folders: Vec<_> = test_modules
        .iter()
        .map(|module| module.trim_end_matches(".rs").trim_end_matches("/mod"))
        .collect();
    let mut below_src = 0;
    for path in files.iter().filter(|path| left_out.is_match(path)) {
        if !path.contains("/src/") || path.starts_with("crates/larch-test-support/") {
            continue;
        }
        below_src += 1;
        let reached = test_modules.contains(path)
            || folders.iter().any(|folder| Path::new(path).starts_with(folder));
        assert!(
            reached,
            "no module under cfg(test) leads to {path}, which the scan leaves out"
        );
    }
    assert!(below_src > 100, "only {below_src} test modules found");

    // The scan reads the code with `test-support`, which larch-cli's tests turn on, and
    // with the default features. The three places below are the known ones it misses.
    let known = (
        "crates/larch-adapters/src/github/operations.rs",
        "not (any (test , feature = \"test-support\"))".to_owned(),
    );
    assert_eq!(
        absent_features,
        [known.clone(), known.clone(), known],
        "CodeQL doesn't scan this code"
    );
}

/// No crate has a feature that ships and that the scan doesn't turn on, and none builds
/// what lies in `tests`, or `larch-test-support`, into what ships.
#[test]
fn the_rust_scan_reads_each_target_and_feature_that_ships() {
    let left_out = left_out();
    let root = repository_root();
    let metadata = cargo_metadata::MetadataCommand::new()
        .current_dir(root)
        .no_deps()
        .other_options(["--locked".to_owned(), "--offline".to_owned()])
        .exec()
        .expect("the workspace");
    for package in &metadata.packages {
        let name = package.name.as_str();
        let default = package.features.get("default");
        for feature in package.features.keys() {
            let on = default.is_some_and(|default| default.contains(feature));
            assert!(
                on || matches!(feature.as_str(), "default" | "test-support"),
                "CodeQL doesn't scan what {name} has under {feature}"
            );
        }
        if name == "larch-test-support" {
            continue;
        }
        for target in package.targets.iter().filter(|target| !target.is_test()) {
            let path = target.src_path.strip_prefix(root).expect("a path in the workspace");
            assert!(!left_out.is_match(path.as_std_path()), "{name} ships {path}");
        }
        for dependency in &package.dependencies {
            assert!(
                dependency.name != "larch-test-support"
                    || dependency.kind == cargo_metadata::DependencyKind::Development,
                "{name} ships larch-test-support"
            );
        }
    }
}

#[test]
fn a_file_taken_in_is_found_in_each_form() {
    let taken = |text: &str| {
        let reader = read_source("crates/one/src/two.rs", text).expect("a file to read");
        reader
            .taken
            .into_iter()
            .filter(|(file, _)| !file.ends_with("/mod.rs"))
            .collect::<Vec<_>>()
    };
    for (text, file, test_only) in [
        ("mod a;", "crates/one/src/two/a.rs", false),
        ("pub(crate) mod a; // Shared.", "crates/one/src/two/a.rs", false),
        ("pub mod r#a;", "crates/one/src/two/a.rs", false),
        ("#[cfg(test)]\nmod a;", "crates/one/src/two/a.rs", true),
        ("#[cfg(all(unix, test))]\nmod a;", "crates/one/src/two/a.rs", true),
        ("#[cfg(any(unix, test))]\nmod a;", "crates/one/src/two/a.rs", false),
        ("#[cfg(not(test))]\nmod a;", "crates/one/src/two/a.rs", false),
        ("#[cfg(test)]\nmod b {\n    mod a;\n}", "crates/one/src/two/b/a.rs", true),
        ("fn b() {\n    include!(\"../tests/a.rs\");\n}", "crates/one/tests/a.rs", false),
    ] {
        assert_eq!(taken(text), [(file.to_owned(), test_only)], "{text}");
    }
    for text in [
        "#[path = \"../tests/a.rs\"]\nmod b; // Shared.",
        "#[cfg_attr(\n    unix,\n    path = \"../tests/a.rs\"\n)]\nmod b;",
    ] {
        assert!(taken(text).contains(&("crates/one/tests/a.rs".to_owned(), false)), "{text}");
    }
}

#[test]
fn an_absent_feature_is_found_in_each_form() {
    let absent = |text: &str| {
        let reader = read_source("crates/one/src/two.rs", text).expect("a file to read");
        reader.absent_features.len()
    };
    for text in [
        "#[cfg(not(feature = \"a\"))]\nfn b() {}",
        "#[cfg(all(\n    unix,\n    not(feature = \"a\")\n))]\nfn b() {}",
        "#[cfg_attr(not(feature = \"a\"), inline)]\nfn b() {}",
        "fn b() -> bool {\n    cfg!(not(any(test, feature = \"a\")))\n}",
    ] {
        assert_eq!(absent(text), 1, "{text}");
    }
    assert_eq!(absent("#[cfg(all(not(unix), feature = \"a\"))]\nfn b() {}"), 0);
}

#[test]
fn a_file_taken_in_out_of_sight_is_refused() {
    for text in [
        "macro_rules! a {\n    ($name:ident, $file:literal) => {\n        #[path = $file]\n        \
         mod $name;\n    };\n}",
        "a! {\n    mod b;\n}",
        "a! {\n    include!(\"b.rs\");\n}",
        "include!(concat!(\"b\", \".rs\"));",
        "#[cfg_attr(unix, path = \"../tests\")]\nmod b {\n    mod a;\n}",
        "#[path = concat!(\"b\", \".rs\")]\nmod b;",
    ] {
        let read = std::panic::catch_unwind(|| read_source("crates/one/src/two.rs", text));
        assert!(read.is_err(), "{text}");
    }
}
