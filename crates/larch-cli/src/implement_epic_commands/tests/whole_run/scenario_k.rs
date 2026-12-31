//! Scenario k, an upgrade in the middle (#9576 item 4), on both fake forges:
//! an epic of protocol 2 is begun by an installed release and goes on after a
//! newer one, which runs protocol 3 as well, was installed beside it. The newer
//! one gives way to the release that the run is pinned to, refuses the run once
//! that is removed, and the epic is finished by it once it is back.
//!
//! The release is the packaged plugin without the directory of `/implement`
//! (item 5): nothing in the run may read a file of that skill.
use super::{
    super::{names, phases::phases_tests::larch_runs},
    harness::{Harness, plugin_root, run_from},
    play::Session,
    scenario_a::{Acts, at_context, end_drained},
    served::serve,
};
use crate::implement_epic_commands::{
    bindings::set_test_var,
    version::{Release, set_test_release},
};
use larch_core::implement_epic::{
    blocks,
    forge::ForgeKind,
    table::{Step, StepKind},
};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

/// What `/implement-epic` needs of the package: its own directory, the texts
/// that skills share, the agents and the launcher.
const PACKAGE: [&str; 4] = [
    "skills/implement-epic",
    "skills/shared",
    "agents",
    "scripts/larch.sh",
];

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        fs::create_dir_all(to).expect("a folder");
        for entry in fs::read_dir(from).expect("a folder") {
            let path = entry.expect("an entry").path();
            copy(&path, &to.join(path.file_name().expect("a name")));
        }
    } else {
        fs::create_dir_all(to.parent().expect("a folder")).expect("a folder");
        fs::copy(from, to).expect("a copy");
    }
}

/// The packaged plugin of `version` without `/implement`, installed below
/// `cache`.
pub fn package(cache: &Path, version: &str) -> PathBuf {
    let root = cache.join(version);
    package_at(&root, version);
    root
}

/// The packaged plugin of `version` without `/implement`, in `root`.
pub fn package_at(root: &Path, version: &str) {
    for part in PACKAGE {
        copy(&plugin_root().join(part), &root.join(part));
    }
    for (path, text) in [
        ("bin/larch", format!("larch {version}")),
        (
            ".claude-plugin/plugin.json",
            format!("{{\"name\": \"larch\", \"version\": \"{version}\"}}\n"),
        ),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        fs::write(path, text).expect("a file");
    }
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(root.join("bin/larch"), mode).expect("mode");
    assert!(!root.join("skills/implement").exists());
}

/// A session of the loop, begun by the release that is running.
fn begin(harness: &Harness, n: u32) -> Session<'_> {
    let printed = harness.loop_start(None).expect("loop-start");
    assert!(printed.contains(&format!("session\t{n}")), "{printed:?}");
    let (run, _) = harness.start_session(n);
    harness.reviewers(Path::new(&run));
    let session = Session { harness, run };
    session.verb("waiting-check", &[]);
    session.verb("continuation-read", &[]);
    session
}

/// The scenario on one forge; the harness, for the coverage gate.
pub fn scenario_k(kind: ForgeKind) -> Harness {
    let harness = Harness::new(kind);
    let scratch = fs::canonicalize(harness.world.scratch()).expect("scratch");
    let state = scratch.join("state");
    set_test_var("XDG_STATE_HOME", &state.display().to_string());
    set_test_release(Some(Release {
        projection: Some("1".repeat(40)),
        source: Some("2".repeat(40)),
    }));
    let cache = scratch.join("cache");
    let own = package(&cache, "61.4.0");
    let n = names(kind);
    serve(&harness, n.app);
    let mut issues = BTreeMap::new();
    let mut steps = Vec::new();
    for (step, number, after) in [("k1", 5, None), ("k2", 6, Some("k1"))] {
        let issue = harness.child(n.app, number);
        let mut row = Step::new(step, StepKind::Issue, Some(&issue));
        row.blocked_by = after.into_iter().map(str::to_owned).collect();
        steps.push(row);
        issues.insert(step, issue);
    }
    harness.plan(steps);
    let mut acts = Acts::new(&harness, kind, issues, BTreeMap::new());

    run_from(&own);
    let session = begin(&harness, 1);
    assert_eq!(acts.pass(&session), "go");
    at_context(&harness, 1, 210_000);
    session.checkpoint();
    while acts.pass(&session) != "drain 0" {}
    let continuation = end_drained(&harness, &session, 1);
    let run = session.run;
    let ended = harness.loop_end().expect("loop-end");
    assert_eq!(ended, [format!("start\t{continuation}")]);

    // The upgrade: the newer larch would begin a new epic under protocol 3.
    let newer = package(&cache, "62.0.0");
    let epic = || harness.world.forge.state().issues[harness.epic].clone();
    let at_newer = |refused: &str| {
        let before = epic();
        larch_runs(3);
        run_from(&newer);
        let start = harness.loop_start(None);
        let verb = harness.run(&["show", "--run", &run]).map(|done| done.lines);
        larch_runs(2);
        if refused.is_empty() {
            let own = own.display();
            let there = format!("installation\t{own}\t{own}/skills/implement-epic/SKILL.md");
            assert_eq!(start, Ok(vec![there]));
            assert_eq!(verb, Err(format!("handed over to {own}")));
        } else {
            for why in [start, verb] {
                let why = why.expect_err("refused");
                assert!(why.contains(refused), "{why}");
                assert!(why.contains("needs larch 61.4.0"), "{why}");
                assert!(why.contains("found larch 62.0.0"), "{why}");
            }
        }
        let after = epic();
        assert_eq!(after.body, before.body);
        assert_eq!(after.comments, before.comments);
    };
    at_newer("");
    let removed = scratch.join("removed");
    fs::rename(&own, &removed).expect("uninstalled");
    at_newer("no longer installed");
    fs::rename(&removed, &own).expect("installed again");
    at_newer("");

    run_from(&own);
    let session = begin(&harness, 2);
    loop {
        match acts.pass(&session).as_str() {
            "go" => {}
            "done" => break,
            verdict => panic!("session 2 ended `{verdict}`: {:?}", acts.done),
        }
    }
    session.end_done(2, "Both steps landed.\n");
    assert_eq!(harness.loop_end().expect("loop-end")[0], "done");
    for step in ["k1", "k2"] {
        let start = format!("start {step} issue");
        assert_eq!(acts.done.iter().filter(|line| **line == start).count(), 1);
    }
    let block = blocks::read_block(&epic().body, "state").expect("state");
    assert_eq!(blocks::state_protocol(&block), Ok(2));
    assert!(!epic().open);
    drop(acts);
    harness.finish();
    harness
}

#[cfg(test)]
mod tests {
    use super::{PACKAGE, plugin_root};
    use regex::Regex;
    use std::{collections::BTreeSet, fs, path::Path};

    /// The Markdown files below `at`.
    fn texts(at: &Path) -> Vec<String> {
        if !at.is_dir() {
            return vec![fs::read_to_string(at).unwrap_or_default()];
        }
        let entries = fs::read_dir(at).expect("a folder");
        let paths = entries.map(|entry| entry.expect("an entry").path());
        paths
            .filter(|path| path.is_dir() || path.extension().is_some_and(|end| end == "md"))
            .flat_map(|path| texts(&path))
            .collect()
    }

    /// What `/implement-epic`'s own texts tell an agent to read is in the
    /// package that scenario k runs, so in none of `/implement`'s files.
    #[test]
    fn its_texts_name_no_file_outside_its_package() {
        let named = Regex::new(r"(?:skills|agents)/[A-Za-z0-9/_-]+\.md").expect("a pattern");
        let root = plugin_root();
        let mut texts = texts(&root.join("skills/implement-epic"));
        for agent in ["epic-owner", "epic-fixer"] {
            let text = fs::read_to_string(root.join(format!("agents/{agent}.md")));
            texts.push(text.expect("an agent"));
        }
        let files: BTreeSet<&str> = texts
            .iter()
            .flat_map(|text| named.find_iter(text).map(|found| found.as_str()))
            .collect();
        assert!(files.contains("skills/shared/red-main.md"), "{files:?}");
        for file in files {
            assert!(root.join(file).is_file(), "{file} is no file");
            assert!(
                PACKAGE.iter().any(|part| file.starts_with(part)),
                "{file} is not in the package"
            );
        }
    }
}
