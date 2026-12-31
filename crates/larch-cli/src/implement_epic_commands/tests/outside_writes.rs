//! The inventory of what `/implement-epic` writes outside this machine (#9576
//! item 2), `outside_writes.tsv`, against the code: a write that it
//! doesn't list fails here, and so does a line whose write is gone.
//!
//! Its lines, each cell after a tab:
//!
//! - `op <operation> read|write`: every operation of the forges' traits.
//! - `route <file> <function> <operations>`: each function of the adapters that
//!   sends a changing request, and the operations that it is for.
//! - `call <file> <function> <operation> <tests>`: each place that writes, and
//!   the tests that refuse the write, lose its answer or stop the run at it.
//!   A push by git is the operation `git-push`.
//! - `local <file> <function> <operation>`: a call of that name that changes a
//!   clone on this machine and nothing outside.
//!
//! The code is read as text: a function is named by its `fn` line, and what a
//! nested function holds is that one's.
#[cfg(test)]
mod outside_writes_tests {
    use crate::implement_epic_commands::tests::whole_run::harness::plugin_root;
    use regex::Regex;
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        path::{Path, PathBuf},
        sync::LazyLock,
    };

    const INVENTORY: &str = include_str!("outside_writes.tsv");

    /// Where the traits are, and their names.
    const TRAITS: [(&str, &str); 4] = [
        ("larch-core/src/implement_epic/forge.rs", "RunForge"),
        ("larch-core/src/implement_epic/forge.rs", "ApprovalLift"),
        ("larch-core/src/red_main/enter.rs", "RepairForge"),
        ("larch-core/src/red_main/land.rs", "LandForge"),
    ];

    /// The code that calls the forges for a run.
    const CALLERS: [&str; 5] = [
        "larch-cli/src/implement_epic_commands",
        "larch-cli/src/review_engine_commands",
        "larch-core/src/implement_epic",
        "larch-core/src/red_main",
        "larch-core/src/review_engine",
    ];

    /// The code that sends a run's requests.
    const ADAPTERS: [&str; 3] = [
        "larch-adapters/src/github/run_forge",
        "larch-adapters/src/gitlab/run_forge",
        "larch-adapters/src/gitlab/claim_ref",
    ];

    /// The clients that the adapters write through. Each function of them that
    /// changes something is known by `MARKS`, or, in the last two, by its name.
    const CLIENTS: [&str; 6] = [
        "larch-adapters/src/gitlab/rest",
        "larch-adapters/src/gitlab/graphql",
        "larch-adapters/src/gitlab/epic_forge",
        "larch-core/src/epic_forge",
        "larch-adapters/src/github/issue_mutation",
        "larch-adapters/src/gitlab/issue_mutation",
    ];

    /// What sends a changing request, wherever it stands.
    const MARKS: &str = r#"(?x) Method::(?:Post|Put|Patch|Delete|POST|PUT|PATCH|DELETE)\b
        | "mutation\( | Idempotency::Write | \.write_json\( | PushRequest\s\{"#;

    /// What pushes with git: the request, or a call that is waited for, as no
    /// push to a list is.
    const PUSHES: &str =
        r"PushRequest\s\{|\.push\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*\)\s*\.await";

    /// What only carries the requests of others.
    const TRANSPORTS: [&str; 2] = ["answer", "graphql"];

    fn crates() -> PathBuf {
        plugin_root().join("crates")
    }

    /// The files of the module `at`, without its tests, below [`crates`].
    fn files(at: &str) -> Vec<String> {
        fn below(dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(dir).into_iter().flatten() {
                let path = entry.expect("an entry").path();
                if path.is_dir() {
                    below(&path, found);
                } else {
                    found.push(path);
                }
            }
        }
        let root = crates();
        let mut found = vec![root.join(format!("{at}.rs"))];
        below(&root.join(at), &mut found);
        let mut files: Vec<String> = found
            .iter()
            .filter(|path| path.is_file())
            .map(|path| {
                path.strip_prefix(&root)
                    .expect("below")
                    .display()
                    .to_string()
            })
            .filter(|path| {
                !path.contains("tests") && Path::new(path).extension().is_some_and(|it| it == "rs")
            })
            .collect();
        files.sort();
        files
    }

    /// The head of a function.
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^( *)(?:pub(?:\([^)]*\))? )?(?:const )?(?:async )?(?:unsafe )?fn (\w+)")
            .expect("a pattern")
    });
    /// The head of a file's tests.
    static TESTS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:pub(?:\([^)]*\))? )?mod \w*tests?\b.*\{").expect("a pattern")
    });

    /// The functions of `file` with their own lines, its tests left out.
    fn functions(file: &str) -> Vec<(String, String)> {
        let text = fs::read_to_string(crates().join(file)).expect("a source");
        let mut all: Vec<(String, String)> = Vec::new();
        // The functions that this line is in, by their indents.
        let mut open: Vec<(usize, usize)> = Vec::new();
        for line in text.lines().take_while(|line| !TESTS.is_match(line)) {
            let indent = line.len() - line.trim_start().len();
            if let Some(found) = NAMED.captures(line) {
                open.retain(|(of, _)| *of < indent);
                open.push((indent, all.len()));
                all.push((found[2].to_owned(), String::new()));
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            if let Some((of, at)) = open.last().copied() {
                all[at].1.push_str(line);
                all[at].1.push('\n');
                if indent == of && line.trim_start() == "}" {
                    open.pop();
                }
            }
        }
        all
    }

    /// The operations of the traits, read off their declarations.
    fn operations() -> BTreeSet<String> {
        let mut all = BTreeSet::new();
        for (file, name) in TRAITS {
            let text = fs::read_to_string(crates().join(file)).expect("a source");
            let (_, body) = text
                .split_once(&format!("pub trait {name}:"))
                .expect("the trait");
            let (body, _) = body.split_once("\n}\n").expect("its end");
            let ops = body.lines().filter_map(|line| line.strip_prefix("    fn "));
            all.extend(ops.map(|op| op.split(['<', '(']).next().expect("a name").to_owned()));
        }
        all
    }

    fn rows(kind: &str) -> Vec<Vec<&'static str>> {
        INVENTORY
            .lines()
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .filter(|cells| cells[0] == kind)
            .map(|cells| cells[1..].to_vec())
            .collect()
    }

    /// The operations that write.
    fn written() -> BTreeSet<&'static str> {
        let writes = rows("op").into_iter().filter(|cells| cells[1] == "write");
        writes.map(|cells| cells[0]).collect()
    }

    /// What is `there` and not `listed`, and what is listed and not there.
    fn compare(there: &BTreeSet<String>, listed: &BTreeSet<String>) {
        let new: Vec<_> = there.difference(listed).collect();
        let gone: Vec<_> = listed.difference(there).collect();
        assert!(
            new.is_empty() && gone.is_empty(),
            "outside_writes.tsv lacks {new:#?}\nand lists what is gone: {gone:#?}"
        );
    }

    /// An operation that a trait gets has to be called a read or a write.
    #[test]
    fn every_operation_of_the_forges_is_a_read_or_a_write() {
        let listed = rows("op").iter().map(|cells| cells[0].to_owned()).collect();
        compare(&operations(), &listed);
        for cells in rows("op") {
            assert!(matches!(cells[1], "read" | "write"), "{cells:?}");
        }
    }

    /// A changing request is sent only for an operation that writes, so what
    /// the list calls a read is one.
    #[test]
    fn every_changing_request_is_for_an_operation_that_writes() {
        let marks = Regex::new(MARKS).expect("a pattern");
        let sends = |name: &str, body: &str| marks.is_match(body) && !TRANSPORTS.contains(&name);
        let mut writers: BTreeSet<String> = BTreeSet::new();
        let mut known = None;
        // Again until nothing is new: a function can stand before what it calls.
        while known != Some(writers.len()) {
            known = Some(writers.len());
            for client in CLIENTS {
                let own = client.ends_with("issue_mutation");
                let called = callers_of(&writers);
                for (name, body) in files(client).iter().flat_map(|file| functions(file)) {
                    // The owner of issue changes writes in all that isn't a read.
                    let changes = body.contains("pub async fn") && !name.starts_with("read_");
                    if sends(&name, &body) || own && changes || called.is_match(&body) {
                        writers.insert(name);
                    }
                }
            }
        }
        assert!(writers.contains("update_work_item") && writers.contains("apply"));
        let called = callers_of(&writers);
        let mut there = BTreeSet::new();
        for file in ADAPTERS.into_iter().flat_map(files) {
            for (name, body) in functions(&file) {
                if sends(&name, &body) || called.is_match(&body) {
                    there.insert(format!("{file} {name}"));
                }
            }
        }
        let listed = rows("route");
        compare(
            &there,
            &listed.iter().map(|cells| cells[..2].join(" ")).collect(),
        );
        let written = written();
        let mut served = BTreeSet::new();
        for cells in &listed {
            for op in cells[2].split(',') {
                assert!(written.contains(op), "{cells:?} is for no write");
                served.insert(op);
            }
        }
        compare(
            &served.into_iter().map(str::to_owned).collect(),
            &written.into_iter().map(str::to_owned).collect(),
        );
    }

    /// A pattern for the calls of the functions `names`.
    fn callers_of(names: &BTreeSet<String>) -> Regex {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        Regex::new(&format!(r"\.(?:{})\(", names.join("|"))).expect("a pattern")
    }

    /// Each place that writes is listed with the tests that interrupt it.
    #[test]
    fn every_write_of_a_run_is_interrupted_by_a_test() {
        let written = written().into_iter().map(str::to_owned).collect();
        let called = callers_of(&written);
        let pushes = Regex::new(PUSHES).expect("a pattern");
        for push in ["repo.push(branch).await?", "it.push(&named(of(x))).await?"] {
            assert!(pushes.is_match(push), "{push}");
        }
        assert!(!pushes.is_match("all.push(one);") && !pushes.is_match("all.push(it().await);"));
        let mut there = BTreeSet::new();
        // The forges' own file hands each operation on to its adapter.
        let callers = CALLERS.into_iter().flat_map(files);
        for file in callers.filter(|file| *file != TRAITS[0].0) {
            for (name, body) in functions(&file) {
                for found in called.find_iter(&body) {
                    let op = found.as_str().trim_matches(['.', '(']);
                    there.insert(format!("{file} {name} {op}"));
                }
                if pushes.is_match(&body) {
                    there.insert(format!("{file} {name} git-push"));
                }
            }
        }
        let listed = rows("call");
        let local = rows("local");
        let named = listed.iter().chain(&local);
        compare(&there, &named.map(|cells| cells[..3].join(" ")).collect());
        let mut tests: BTreeMap<&str, String> = BTreeMap::new();
        for cells in &listed {
            for test in cells[3].split(',') {
                let (file, name) = test.split_once("::").expect("a file and a test");
                let text = tests.entry(file).or_insert_with(|| {
                    fs::read_to_string(crates().join(file)).expect("a test's source")
                });
                assert!(
                    text.contains(&format!("fn {name}(")) || text.contains(&format!("{name}:\n")),
                    "{cells:?}: no such test"
                );
            }
        }
    }
}
